//! Files QEMU reads by name: copied where QEMU's user may read them.

use kiln_plan::ResourceId;

use super::*;

/// Copies `src` into `dir`, readable by QEMU's user only; returns the
/// copy's path.
pub(super) fn copy_for_qemu(
    src: &str,
    dir: &Path,
    id: &ResourceId,
    run_as: &RunAs,
) -> Result<PathBuf, String> {
    let to = dir.join(file_name(id));
    fs::copy(src, &to).map_err(|e| e.to_string())?;
    if let Some((uid, gid)) = run_as.ids() {
        nix::unistd::chown(
            &to,
            Some(nix::unistd::Uid::from_raw(uid)),
            Some(nix::unistd::Gid::from_raw(gid)),
        )
        .map_err(|e| format!("{}：{e}", to.display()))?;
    }
    fs::set_permissions(&to, fs::Permissions::from_mode(0o400))
        .map_err(|e| format!("{}：{e}", to.display()))?;
    Ok(to)
}

/// The copy's file name: the resource ID with `:` as `+`. Some options
/// read `:` as a list separator (`-acpitable file=a:b` is two tables), and
/// `+` is not allowed in IDs, so names stay apart.
fn file_name(id: &ResourceId) -> String {
    id.as_str().replace(':', "+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_named_without_colons() {
        let id = ResourceId::new("file:acpitable0").unwrap();
        assert_eq!(file_name(&id), "file+acpitable0");
        let other = ResourceId::new("file.acpitable0").unwrap();
        assert_ne!(file_name(&id), file_name(&other));
    }
}
