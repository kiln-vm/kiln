//! The undo journal: one JSON file per owner (a VM), written to disk before
//! each change is made, so every exit path, a killed kilnd included, can
//! undo what was done.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ExecError;

/// Format version of journal files.
pub const JOURNAL_VERSION: u32 = 1;

/// One low-level change and how to undo it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// A sysfs or procfs file was written. Undo writes `before` back, but
    /// only while the file still holds `after`: a value someone else set
    /// since is left alone.
    Write {
        /// The plan's host change this belongs to.
        change: String,
        /// Absolute path on the host, e.g. `/sys/module/kvm/parameters/halt_poll_ns`.
        path: String,
        before: String,
        /// What was written; replaced by the kernel's own reading of it
        /// once the write succeeded.
        after: String,
    },
    /// IRQs get `after` as their affinity when they appear while the
    /// default for new IRQs is changed. Undo gives `restore`, the default
    /// before, to every IRQ not in `known` that still has `after`.
    NewIrqs {
        change: String,
        known: Vec<String>,
        after: String,
        restore: String,
    },
    /// A PCI function was moved to vfio-pci. Undo unbinds it from
    /// vfio-pci, restores `driver_override` and, when it had a driver,
    /// lets the kernel bind that driver again.
    Bind {
        change: String,
        /// `0000:01:00.0`
        address: String,
        /// The driver it had; `None` when it had none.
        driver: Option<String>,
        /// Its `driver_override` before; `None` when unset.
        driver_override: Option<String>,
    },
    /// Kiln loaded this kernel module. Undo unloads it when no device uses
    /// it any more, then those of `also` (modules it brought in, or that
    /// QEMU loads for it) that nothing uses.
    Module {
        change: String,
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        also: Vec<String>,
    },
    /// A systemd unit's `AllowedCPUs` was set (until the next boot). Undo
    /// sets `before` back while the unit still has `after`; empty means
    /// unrestricted.
    AllowedCpus {
        change: String,
        unit: String,
        before: String,
        after: String,
    },
    /// A systemd service that was off was started. Undo stops it.
    Service { change: String, unit: String },
}

impl Step {
    pub fn change(&self) -> &str {
        match self {
            Step::Write { change, .. }
            | Step::NewIrqs { change, .. }
            | Step::Bind { change, .. }
            | Step::Module { change, .. }
            | Step::AllowedCpus { change, .. }
            | Step::Service { change, .. } => change,
        }
    }
}

/// The journal file's contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalFile {
    pub version: u32,
    pub owner: String,
    /// `/proc/sys/kernel/random/boot_id` when the changes were made. After
    /// a reboot, none of them is in effect any more.
    pub boot_id: String,
    /// In the order they were made.
    pub steps: Vec<Step>,
}

/// An open journal: changes in memory are written through to `path`.
#[derive(Debug)]
pub struct Journal {
    pub(crate) path: PathBuf,
    pub(crate) file: JournalFile,
}

/// Where the journal of `owner` lives under `dir`.
pub fn path_of(dir: &Path, owner: &str) -> PathBuf {
    dir.join(format!("{owner}.json"))
}

impl Journal {
    /// Starts a new journal; refuses when one exists already (its changes
    /// must be undone first).
    pub(crate) fn create(dir: &Path, owner: &str, boot_id: &str) -> Result<Journal, ExecError> {
        if !valid_owner(owner) {
            return Err(ExecError::Invalid(format!(
                "回滚日志的名称「{owner}」不合法"
            )));
        }
        let path = path_of(dir, owner);
        if path.exists() {
            return Err(ExecError::JournalExists(path));
        }
        fs::create_dir_all(dir).map_err(|e| ExecError::journal(dir, e))?;
        let journal = Journal {
            path,
            file: JournalFile {
                version: JOURNAL_VERSION,
                owner: owner.to_string(),
                boot_id: boot_id.to_string(),
                steps: Vec::new(),
            },
        };
        journal.save()?;
        Ok(journal)
    }

    pub(crate) fn load(path: &Path) -> Result<Journal, ExecError> {
        let text = fs::read_to_string(path).map_err(|e| ExecError::journal(path, e))?;
        let file: JournalFile = serde_json::from_str(&text)
            .map_err(|e| ExecError::BadJournal(path.to_path_buf(), e.to_string()))?;
        if file.version != JOURNAL_VERSION {
            return Err(ExecError::BadJournal(
                path.to_path_buf(),
                format!("版本 {}，只认 {JOURNAL_VERSION}", file.version),
            ));
        }
        Ok(Journal {
            path: path.to_path_buf(),
            file,
        })
    }

    pub fn steps(&self) -> &[Step] {
        &self.file.steps
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the journal: to a temporary file, synced, then renamed over
    /// the old one, so a crash leaves either the old or the new journal.
    pub(crate) fn save(&self) -> Result<(), ExecError> {
        let tmp = self.path.with_extension("json.tmp");
        let body = serde_json::to_vec_pretty(&self.file).expect("a journal serializes");
        let write = || -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&body)?;
            f.sync_all()?;
            fs::rename(&tmp, &self.path)?;
            if let Some(dir) = self.path.parent() {
                fs::File::open(dir)?.sync_all()?;
            }
            Ok(())
        };
        write().map_err(|e| ExecError::journal(&self.path, e))
    }

    pub(crate) fn remove(self) -> Result<(), ExecError> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ExecError::journal(&self.path, e)),
        }
    }
}

/// Owners are VM names or `_`-prefixed internal names: no path separators.
fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= 64
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
