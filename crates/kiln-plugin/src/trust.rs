//! Who may have written the files kilnd is about to run or hand to QEMU.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

/// Most entries a plugin directory may hold.
const MAX_ENTRIES: usize = 10_000;

/// Owned by root or by the current user, and not writable by group or
/// others: then only those two could have put it there.
pub fn check_owner(path: &Path, meta: &std::fs::Metadata) -> Result<(), String> {
    let me = nix::unistd::geteuid().as_raw();
    if meta.uid() != 0 && meta.uid() != me {
        return Err(format!("{} 的所有者不是 root", path.display()));
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(format!("{} 可被其他用户写入", path.display()));
    }
    Ok(())
}

/// Checks a directory and everything under it: trusted owner and mode,
/// only directories and regular files (no symlinks, devices or sockets).
pub fn check_tree(root: &Path) -> Result<(), String> {
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(path) = stack.pop() {
        let meta =
            std::fs::symlink_metadata(&path).map_err(|e| format!("{}：{e}", path.display()))?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(format!(
                "{} 不是普通文件或目录（不允许符号链接）",
                path.display()
            ));
        }
        check_owner(&path, &meta)?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(&path).map_err(|e| format!("{}：{e}", path.display()))?
            {
                seen += 1;
                if seen > MAX_ENTRIES {
                    return Err(format!("{} 里的文件超过 {MAX_ENTRIES} 个", root.display()));
                }
                stack.push(entry.map_err(|e| e.to_string())?.path());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn rejects_writable_files_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("p");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let f = root.join("f");
        std::fs::write(&f, "x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        check_tree(&root).unwrap();

        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(check_tree(&root).unwrap_err().contains("可被其他用户写入"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();

        std::os::unix::fs::symlink("/etc/passwd", root.join("l")).unwrap();
        assert!(check_tree(&root).unwrap_err().contains("符号链接"));
    }
}
