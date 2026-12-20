//! What a VM keeps across runs, in its state directory.

use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use super::*;

/// Makes `path` from `template` when it does not exist yet. A file that
/// exists is the VM's own and stays as it is.
pub(super) fn file(path: &Path, template: Option<&str>) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => return Ok(()),
        Ok(_) => return Err("已存在，但不是普通文件".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let Some(from) = template else {
        return fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map(drop)
            .map_err(|e| e.to_string());
    };
    // Copy under a temporary name, so a failed copy leaves nothing that
    // looks complete.
    let tmp = path.with_extension("kiln-tmp");
    fs::copy(from, &tmp)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)))
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("从 {from} 复制：{e}")
        })
}

/// Makes directory `path` and gives it, with what is inside, to QEMU's
/// user.
pub(super) fn dir(path: &Path, run_as: &RunAs) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => return Err("已存在，但不是目录".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|e| e.to_string())?;
        }
        Err(e) => return Err(e.to_string()),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    give(path, run_as)
}

/// Gives directory `dir` and what is inside to QEMU's user.
pub(super) fn give(dir: &Path, run_as: &RunAs) -> Result<(), String> {
    let Some((uid, gid)) = run_as.ids() else {
        return Ok(());
    };
    nix::unistd::chown(
        dir,
        Some(nix::unistd::Uid::from_raw(uid)),
        Some(nix::unistd::Gid::from_raw(gid)),
    )
    .map_err(|e| e.to_string())?;
    contents(dir, uid, gid, 0)
}

/// Hands what is already inside a QEMU directory to QEMU's user too: TPM
/// state written while QEMU still ran as root (Kiln before 0.7) or copied
/// in by hand. Only plain files and directories with a single link are
/// changed, never through a symbolic link, so QEMU's user cannot plant a
/// link that makes kilnd hand over some other file.
fn contents(dir: &Path, uid: u32, gid: u32, depth: u32) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("读不了 {}：{e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let kind = meta.file_type();
        if !(kind.is_file() || kind.is_dir()) || (kind.is_file() && meta.nlink() != 1) {
            continue;
        }
        if meta.uid() != uid || meta.gid() != gid {
            nix::unistd::fchownat(
                nix::fcntl::AT_FDCWD,
                &path,
                Some(nix::unistd::Uid::from_raw(uid)),
                Some(nix::unistd::Gid::from_raw(gid)),
                nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
            )
            .map_err(|e| format!("{}：{e}", path.display()))?;
        }
        if kind.is_dir() {
            contents(&path, uid, gid, depth + 1)?;
        }
    }
    Ok(())
}
