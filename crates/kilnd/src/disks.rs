//! New disk images: empty qcow2 files made with `qemu-img`, never over an
//! existing file.

use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use kiln_api::{CreatedDisk, DiskStorage, NewDisk};
use kiln_spec::MemSize;

use crate::daemon::Daemon;

/// The largest image Kiln makes: 64 TiB.
const MAX_MIB: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub enum DiskError {
    /// The request does not describe an image Kiln makes.
    Bad(String),
    /// Something is at that path already.
    Exists(String),
    /// qemu-img or the file system failed.
    Failed(String),
}

impl std::fmt::Display for DiskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiskError::Bad(m) | DiskError::Exists(m) | DiskError::Failed(m) => f.write_str(m),
        }
    }
}

/// `<state_dir>/disks`.
pub fn default_dir(d: &Daemon) -> PathBuf {
    PathBuf::from(&d.plan.state_dir).join("disks")
}

/// The default directory and the free space where it is (or would be).
pub fn storage(d: &Daemon) -> DiskStorage {
    let dir = default_dir(d);
    let mut probe: &Path = &dir;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => break,
        }
    }
    let free_bytes = nix::sys::statvfs::statvfs(probe)
        .ok()
        .map(|s| s.blocks_available().saturating_mul(s.fragment_size()));
    DiskStorage {
        dir: dir.display().to_string(),
        free_bytes,
    }
}

/// Checks the request: an absolute `.qcow2` path without `..`, a size from
/// 1M to 64T, nothing there yet, and a directory to put it in (the default
/// directory is made when missing; any other must exist).
fn check(d: &Daemon, req: &NewDisk) -> Result<(PathBuf, u64), DiskError> {
    let path = PathBuf::from(req.path.trim());
    if !path.is_absolute() {
        return Err(DiskError::Bad("路径要写完整，从 / 开始".into()));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(DiskError::Bad("路径里不能有 ..".into()));
    }
    if path.extension().and_then(|e| e.to_str()) != Some("qcow2") {
        return Err(DiskError::Bad("文件名要以 .qcow2 结尾".into()));
    }
    let size: MemSize = req
        .size
        .parse()
        .map_err(|e: String| DiskError::Bad(e.replace("内存大小", "磁盘大小")))?;
    let mib = size.mib();
    if mib == 0 || mib > MAX_MIB {
        return Err(DiskError::Bad("磁盘大小要在 1M 到 64T 之间".into()));
    }
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(DiskError::Exists(format!(
            "{} 已经存在，Kiln 不会覆盖它",
            path.display()
        )));
    }
    let parent = path
        .parent()
        .ok_or_else(|| DiskError::Bad("路径不对".into()))?;
    if parent == default_dir(d) {
        std::fs::create_dir_all(parent)
            .map_err(|e| DiskError::Failed(format!("建不了目录 {}：{e}", parent.display())))?;
    } else if !parent.is_dir() {
        return Err(DiskError::Bad(format!(
            "目录 {} 不存在；Kiln 只会自动建默认目录",
            parent.display()
        )));
    }
    Ok((path, mib))
}

/// Makes an empty qcow2 image. The file is readable and writable by its
/// owner only, since it will hold the guest's data.
pub async fn create(d: &Daemon, req: &NewDisk) -> Result<CreatedDisk, DiskError> {
    let (path, mib) = check(d, req)?;
    let out = tokio::process::Command::new(&d.qemu_img)
        .args(["create", "-q", "-f", "qcow2"])
        .arg(&path)
        .arg(format!("{mib}M"))
        .kill_on_drop(true)
        .output();
    let failed = |m: String| {
        // Leave nothing half-made behind.
        let _ = std::fs::remove_file(&path);
        DiskError::Failed(m)
    };
    match tokio::time::timeout(Duration::from_secs(60), out).await {
        Ok(Ok(o)) if o.status.success() => {}
        Ok(Ok(o)) => {
            return Err(failed(format!(
                "qemu-img 失败：{}",
                String::from_utf8_lossy(&o.stderr).trim()
            )));
        }
        Ok(Err(e)) => {
            return Err(DiskError::Failed(format!(
                "运行不了 {}：{e}",
                d.qemu_img.display()
            )));
        }
        Err(_) => return Err(failed("qemu-img 60 秒内没有完成".into())),
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| DiskError::Failed(format!("改不了权限：{e}")))?;
    Ok(CreatedDisk {
        path: path.display().to_string(),
        size_mib: mib,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(dir: &Path) -> Daemon {
        Daemon::with_config_dir(dir)
    }

    fn req(path: impl Into<String>, size: &str) -> NewDisk {
        NewDisk {
            path: path.into(),
            size: size.into(),
        }
    }

    #[test]
    fn refuses_bad_requests() {
        let dir = tempfile::tempdir().unwrap();
        let d = daemon(dir.path());
        let ok = default_dir(&d).join("a.qcow2").display().to_string();
        for (r, want) in [
            (req("a.qcow2", "8G"), "从 / 开始"),
            (
                req(format!("{}/../x.qcow2", dir.path().display()), "8G"),
                "..",
            ),
            (req(ok.replace(".qcow2", ".img"), "8G"), ".qcow2"),
            (req(ok.clone(), "8X"), "单位"),
            (req(ok.clone(), "0G"), "1M"),
            (req(ok.clone(), "65T"), "64T"),
            (req("/nonexistent-kiln-dir/a.qcow2", "8G"), "不存在"),
        ] {
            let err = check(&d, &r).unwrap_err().to_string();
            assert!(err.contains(want), "{err}");
        }
        std::fs::create_dir_all(default_dir(&d)).unwrap();
        std::fs::write(&ok, "x").unwrap();
        assert!(matches!(
            check(&d, &req(ok, "8G")),
            Err(DiskError::Exists(_))
        ));
    }

    #[tokio::test]
    async fn creates_an_image_once() {
        let dir = tempfile::tempdir().unwrap();
        let d = daemon(dir.path());
        if !d.qemu_img.exists() {
            eprintln!("skipped: no qemu-img here");
            return;
        }
        let path = default_dir(&d).join("vm.qcow2");
        let made = create(&d, &req(path.display().to_string(), "2G"))
            .await
            .unwrap();
        assert_eq!(made.size_mib, 2048);
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let head = std::fs::read(&path).unwrap();
        assert_eq!(&head[..4], b"QFI\xfb");
        // A second time is refused and the image is left alone.
        let err = create(&d, &req(path.display().to_string(), "4G"))
            .await
            .unwrap_err();
        assert!(matches!(err, DiskError::Exists(_)), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), head);
        assert!(storage(&d).free_bytes.unwrap() > 0);
    }
}
