//! Sockets QEMU and its helpers listen on.

use kiln_plan::ResourceId;

use super::*;

/// Where socket `id` goes in `dir`: the ID is a plain file name.
pub(super) fn path(dir: &Path, id: &ResourceId) -> Result<PathBuf, String> {
    let path = dir.join(format!("{id}.sock"));
    // A Unix socket path has room for 107 bytes.
    if path.as_os_str().len() > 107 {
        return Err(format!(
            "路径超过 Unix socket 的 107 字节上限：{}",
            path.display()
        ));
    }
    Ok(path)
}

/// Removes a socket left over from an earlier run. Anything else at that
/// path is an error: kilnd never deletes what it did not create.
pub(in crate::machines) fn remove_stale(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
        Ok(m) if m.file_type().is_socket() => fs::remove_file(path).map_err(|e| e.to_string()),
        Ok(_) => Err("已存在，但不是 socket".into()),
    }
}
