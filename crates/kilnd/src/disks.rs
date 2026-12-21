//! New disk images: empty qcow2 files made with `qemu-img`, never over an
//! existing file.

use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use kiln_api::{CreatedDisk, DiskStorage, NewDisk};
use kiln_spec::MemSize;

use crate::daemon::Daemon;
use crate::tool::ToolError;

/// The largest image Kiln makes: 64 TiB.
const MAX_MIB: u64 = 64 * 1024 * 1024;

/// Why a disk image was not made.
#[derive(Debug, thiserror::Error)]
pub enum DiskError {
    #[error("路径要写完整，从 / 开始")]
    NotAbsolute,
    #[error("路径里不能有 ..")]
    ParentDir,
    #[error("文件名要以 .qcow2 结尾")]
    NotQcow2,
    #[error("磁盘大小写错了：{0}")]
    BadSize(kiln_spec::SizeError),
    #[error("磁盘大小要在 1M 到 64T 之间")]
    SizeOutOfRange,
    /// Something is at that path already.
    #[error("{} 已经存在，Kiln 不会覆盖它", .0.display())]
    Exists(PathBuf),
    /// A directory other than the default one that does not exist.
    #[error("目录 {} 不存在；Kiln 只会自动建默认目录", .0.display())]
    NoDirectory(PathBuf),
    #[error("建不了目录 {}：{error}", .dir.display())]
    MakeDirectory { dir: PathBuf, error: std::io::Error },
    #[error(transparent)]
    QemuImg(#[from] ToolError),
    #[error("改不了权限：{0}")]
    Permissions(std::io::Error),
}

impl DiskError {
    /// Whether the request itself is wrong, rather than the host.
    pub fn is_bad_request(&self) -> bool {
        match self {
            DiskError::NotAbsolute
            | DiskError::ParentDir
            | DiskError::NotQcow2
            | DiskError::BadSize(_)
            | DiskError::SizeOutOfRange
            | DiskError::NoDirectory(_) => true,
            DiskError::Exists(_)
            | DiskError::MakeDirectory { .. }
            | DiskError::QemuImg(_)
            | DiskError::Permissions(_) => false,
        }
    }
}

/// `<state_dir>/disks`.
pub fn default_dir(d: &Daemon) -> PathBuf {
    d.state_dir().join("disks")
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
        return Err(DiskError::NotAbsolute);
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(DiskError::ParentDir);
    }
    if path.extension().and_then(|e| e.to_str()) != Some("qcow2") {
        return Err(DiskError::NotQcow2);
    }
    let size: MemSize = req.size.parse().map_err(DiskError::BadSize)?;
    let mib = size.mib();
    if mib == 0 || mib > MAX_MIB {
        return Err(DiskError::SizeOutOfRange);
    }
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(DiskError::Exists(path));
    }
    // An absolute path that ends in a file name has a parent.
    let parent = path.parent().unwrap_or(Path::new("/"));
    if parent == default_dir(d) {
        std::fs::create_dir_all(parent).map_err(|error| DiskError::MakeDirectory {
            dir: parent.to_path_buf(),
            error,
        })?;
    } else if !parent.is_dir() {
        return Err(DiskError::NoDirectory(parent.to_path_buf()));
    }
    Ok((path, mib))
}

/// Makes an empty qcow2 image. The file is readable and writable by its
/// owner only, since it will hold the guest's data.
pub async fn create(d: &Daemon, req: &NewDisk) -> Result<CreatedDisk, DiskError> {
    let (path, mib) = check(d, req)?;
    let size = format!("{mib}M");
    let args: [&std::ffi::OsStr; 6] = [
        "create".as_ref(),
        "-q".as_ref(),
        "-f".as_ref(),
        "qcow2".as_ref(),
        path.as_os_str(),
        size.as_ref(),
    ];
    if let Err(e) = crate::tool::run(&d.qemu_img, args, Duration::from_secs(60)).await {
        // Leave nothing half-made behind; qemu-img that never ran made
        // nothing.
        if !matches!(e, ToolError::Unrunnable { .. }) {
            let _ = std::fs::remove_file(&path);
        }
        return Err(e.into());
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(DiskError::Permissions)?;
    let made = CreatedDisk {
        path: path.display().to_string(),
        size_mib: mib,
    };
    d.machines.log().info(
        None,
        format!(
            "建了磁盘镜像 {}（{}）",
            made.path,
            MemSize::from_mib(made.size_mib)
        ),
    );
    Ok(made)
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
