//! Files QEMU reads by name: copied where QEMU's user may read them.

use kiln_plan::ResourceId;

use super::*;

/// Copies `src` into `dir` as `id` (a plain file name), readable by
/// QEMU's user only; returns the copy's path.
pub(super) fn copy_for_qemu(
    src: &str,
    dir: &Path,
    id: &ResourceId,
    run_as: &RunAs,
) -> Result<PathBuf, String> {
    let to = dir.join(id.as_str());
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
