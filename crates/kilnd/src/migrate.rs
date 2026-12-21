//! Moving what kilnd 0.7 kept by VM name into each VM's storage
//! directory, named by its ID.
//!
//! kilnd 0.7 kept a VM's UEFI variables and TPM in `<state>/vms/<name>/`,
//! its configuration history in `<state>/history/<name>/` and its snapshots
//! in `<state>/snapshots/<name>/`. All of it moves to
//! `<state>/vms/<id>/`, the UEFI variables renamed to
//! [`kiln_plan::NVRAM_FILE`]. Each entry moves by itself with a rename, so
//! a migration cut short picks up where it stopped. Nothing is
//! overwritten: an entry that is already in both places is left in both,
//! and reported. A VM that runs is not touched (swtpm rewrites its TPM
//! files by path); it moves before its next start.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use kiln_plan::NVRAM_FILE;
use kiln_spec::VmId;

use crate::daemon::Daemon;

/// What kilnd 0.7 called the UEFI variables.
const OLD_NVRAM: &str = "OVMF_VARS.fd";

/// Why a VM's storage did not move.
#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error("虚拟机正在运行或正在做别的操作，停止后再迁移")]
    Busy,
    #[error("{} 在新旧两处都有，没有覆盖，请手动确认后删掉一处：{}", .what, .to.display())]
    Both { what: String, to: PathBuf },
    #[error("移动 {} 失败：{error}", .from.display())]
    Move { from: PathBuf, error: io::Error },
}

/// Gives every VM file its ID (written in when missing) and returns the
/// VM of each ID. Files that cannot give one are left out, with a warning.
pub fn ids(d: &Daemon) -> BTreeMap<VmId, String> {
    let mut out = BTreeMap::new();
    let Ok(list) = crate::vms::list(d) else {
        return out;
    };
    for vm in list {
        match crate::vms::ensure_id(d, &vm.name) {
            Ok(id) => {
                out.insert(id, vm.name);
            }
            Err(e) => {
                tracing::warn!(vm = %vm.name, error = %e, "VM has no usable ID");
                d.machines
                    .log()
                    .warn(None, format!("{} 没有可用的虚拟机 ID：{e}", vm.name));
            }
        }
    }
    out
}

/// Moves the storage of every VM that is not running. Returns what moved
/// or why not, per VM that had something to move.
pub fn all(d: &Daemon, ids: &BTreeMap<VmId, String>) -> Vec<(String, Result<usize, MigrateError>)> {
    ids.iter()
        .filter_map(|(id, name)| {
            let r = vm(d, name, id);
            match &r {
                Ok(0) => None,
                _ => Some((name.clone(), r)),
            }
        })
        .collect()
}

/// Moves VM `name`'s storage from the 0.7 layout, unless it runs.
/// Returns how many entries moved.
pub fn vm(d: &Daemon, name: &str, id: &VmId) -> Result<usize, MigrateError> {
    let state = &d.state_dir();
    let sources = old_places(state, name);
    if sources.iter().all(|s| fs::symlink_metadata(s).is_err()) {
        return Ok(0);
    }
    let _held = d.machines.hold_stopped(id).ok_or(MigrateError::Busy)?;
    let to = d.machines.layout().vm_state(id);
    let moved = move_all(state, name, &to);
    let log = d.machines.log();
    match &moved {
        Ok(n) if *n > 0 => {
            tracing::info!(vm = %name, %id, entries = n, "moved storage to the ID layout");
            log.info(
                Some((id, name)),
                format!("存储目录已迁移到 {}（{n} 项）", to.display()),
            );
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(vm = %name, error = %e, "storage migration stopped");
            log.warn(Some((id, name)), format!("存储目录迁移没有做完：{e}"));
        }
    }
    moved
}

fn old_places(state: &Path, name: &str) -> [PathBuf; 3] {
    [
        state.join("vms").join(name),
        state.join("history").join(name),
        state.join("snapshots").join(name),
    ]
}

fn move_all(state: &Path, name: &str, to: &Path) -> Result<usize, MigrateError> {
    // A name that reads as an ID would be its own new directory.
    if name.parse::<VmId>().is_ok() {
        return Ok(0);
    }
    let [vms, history, snapshots] = old_places(state, name);
    let mut n = 0;
    mkdir(to, 0o711)?;
    for entry in entries(&vms)? {
        let file = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let dest = to.join(if file == OLD_NVRAM { NVRAM_FILE } else { &file });
        n += rename(&entry, &dest)?;
    }
    remove_empty(&vms);
    let to_history = to.join("history");
    for entry in entries(&history)? {
        mkdir(&to_history, 0o755)?;
        n += rename(
            &entry,
            &to_history.join(entry.file_name().unwrap_or_default()),
        )?;
    }
    remove_empty(&history);
    let to_snapshots = to.join("snapshots");
    for snap in entries(&snapshots)? {
        // A snapshot's copy of the guest state uses the new names too.
        let saved = snap.join("state").join(OLD_NVRAM);
        if fs::symlink_metadata(&saved).is_ok() {
            rename(&saved, &snap.join("state").join(NVRAM_FILE))?;
        }
        mkdir(&to_snapshots, 0o755)?;
        n += rename(
            &snap,
            &to_snapshots.join(snap.file_name().unwrap_or_default()),
        )?;
    }
    remove_empty(&snapshots);
    Ok(n)
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, MigrateError> {
    match fs::read_dir(dir) {
        Ok(rd) => {
            let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            v.sort();
            Ok(v)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(MigrateError::Move {
            from: dir.to_owned(),
            error,
        }),
    }
}

fn mkdir(dir: &Path, mode: u32) -> Result<(), MigrateError> {
    use std::os::unix::fs::PermissionsExt;
    let made = match fs::create_dir(dir) {
        Ok(()) => fs::set_permissions(dir, fs::Permissions::from_mode(mode)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(dir)
            .and_then(|()| fs::set_permissions(dir, fs::Permissions::from_mode(mode))),
        Err(e) => Err(e),
    };
    made.map_err(|error| MigrateError::Move {
        from: dir.to_owned(),
        error,
    })
}

/// Moves `from` to `to` unless `to` is there; 1 when it moved.
fn rename(from: &Path, to: &Path) -> Result<usize, MigrateError> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(MigrateError::Both {
            what: from.display().to_string(),
            to: to.to_owned(),
        });
    }
    fs::rename(from, to).map_err(|error| MigrateError::Move {
        from: from.to_owned(),
        error,
    })?;
    Ok(1)
}

fn remove_empty(dir: &Path) {
    let _ = fs::remove_dir(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(dir: &Path) -> Daemon {
        Daemon::with_config_dir(dir.join("etc")).with_layout(crate::machines::Layout {
            state: dir.join("state"),
            run: dir.join("run"),
        })
    }

    const VM: &str = "schema = 2\nname = \"a\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n";

    #[test]
    fn the_old_layout_moves_under_the_id_and_a_cut_short_run_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let d = daemon(dir.path());
        // A file from before IDs, as kilnd 0.7 left it.
        fs::create_dir_all(d.vms_dir()).unwrap();
        fs::write(d.vm_path("a"), VM).unwrap();
        let state = d.state_dir();
        let old = state.join("vms/a");
        fs::create_dir_all(old.join("tpm")).unwrap();
        fs::write(old.join(OLD_NVRAM), "vars").unwrap();
        fs::write(old.join("tpm/tpm2-00.permall"), "tpm").unwrap();
        fs::create_dir_all(state.join("history/a")).unwrap();
        fs::write(state.join("history/a/1.toml"), "old").unwrap();
        fs::create_dir_all(state.join("snapshots/a/7/state")).unwrap();
        fs::write(state.join("snapshots/a/7/meta.json"), "{}").unwrap();
        fs::write(state.join("snapshots/a/7/state").join(OLD_NVRAM), "snap").unwrap();

        let ids = ids(&d);
        let (id, name) = ids.iter().next().unwrap();
        assert_eq!(name, "a");
        assert!(
            fs::read_to_string(d.vm_path("a"))
                .unwrap()
                .contains(&format!("id = \"{id}\""))
        );
        // Cut short: one entry already moved by an earlier run.
        let new = d.machines.layout().vm_state(id);
        fs::create_dir_all(&new).unwrap();
        fs::rename(old.join("tpm"), new.join("tpm")).unwrap();

        let done = all(&d, &ids);
        assert!(matches!(done[..], [(_, Ok(3))]), "{done:?}");
        assert_eq!(fs::read_to_string(new.join(NVRAM_FILE)).unwrap(), "vars");
        assert_eq!(
            fs::read_to_string(new.join("tpm/tpm2-00.permall")).unwrap(),
            "tpm"
        );
        assert_eq!(
            fs::read_to_string(new.join("history/1.toml")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(new.join("snapshots/7/state").join(NVRAM_FILE)).unwrap(),
            "snap"
        );
        for gone in ["vms/a", "history/a", "snapshots/a"] {
            assert!(!state.join(gone).exists(), "{gone}");
        }
        // Nothing left to move.
        assert!(all(&d, &ids).is_empty());
        // The history is found by name again.
        assert_eq!(crate::vms::history(&d, "a").unwrap().len(), 1);

        // Both places: nothing is overwritten.
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join(OLD_NVRAM), "other").unwrap();
        let done = all(&d, &ids);
        assert!(
            matches!(done[..], [(_, Err(MigrateError::Both { .. }))]),
            "{done:?}"
        );
        assert_eq!(fs::read_to_string(new.join(NVRAM_FILE)).unwrap(), "vars");
        assert_eq!(fs::read_to_string(old.join(OLD_NVRAM)).unwrap(), "other");
    }
}
