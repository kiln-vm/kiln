//! VM configuration files: `<config_dir>/vms/<name>.toml`.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use std::path::PathBuf;
use std::sync::Mutex;

use kiln_api::{ConfigVersion, ConfigVersionText, VmDocument, VmSummary};
use kiln_spec::{Issue, Seed, SpecError};

use crate::daemon::Daemon;

/// Old versions kept per VM.
pub const HISTORY_KEPT: usize = 50;

/// Writes, deletes and their history entries happen one at a time.
static WRITES: Mutex<()> = Mutex::new(());

/// How a write may go ahead.
#[derive(Debug, Clone, Default)]
pub struct WriteCheck {
    /// Only when no VM of that name exists.
    pub create: bool,
    /// Only when the stored file is still this revision.
    pub revision: Option<String>,
}

/// Names the content of a file: the first 16 hex digits of its SHA-256.
pub fn revision(text: &str) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(text.as_bytes());
    hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
pub enum StoreError {
    NotFound,
    Invalid(Vec<Issue>),
    Io(std::io::Error),
    /// Creating, and a VM of that name exists.
    Exists,
    /// The file changed since the given revision was read.
    Changed,
    /// Deleting a VM that is not stopped.
    Running,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound => f.write_str("no such VM"),
            StoreError::Invalid(i) => write!(f, "{} problem(s) in the configuration", i.len()),
            StoreError::Io(e) => write!(f, "{e}"),
            StoreError::Exists => f.write_str("已经有同名的虚拟机"),
            StoreError::Changed => f.write_str(
                "配置文件在你编辑期间被改过（可能是「应用并保存」或别的窗口），请重新读取后再改",
            ),
            StoreError::Running => f.write_str("虚拟机没有停止，不能删除"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// Every VM file, sorted by name. Files whose names are not valid VM names
/// are ignored.
pub fn list(d: &Daemon) -> Result<Vec<VmSummary>, StoreError> {
    let rd = match std::fs::read_dir(d.vms_dir()) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in rd {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".toml") else {
            continue;
        };
        if !kiln_spec::valid_name(name) {
            continue;
        }
        let doc = read(d, name)?;
        out.push(VmSummary {
            state: d.machines.state(&doc.name),
            name: doc.name,
            description: doc
                .spec
                .as_ref()
                .map(|s| s.description.clone())
                .unwrap_or_default(),
            valid: doc.spec.is_some(),
            os: doc.spec.as_ref().map(|s| s.guest.os),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn read(d: &Daemon, name: &str) -> Result<VmDocument, StoreError> {
    if !kiln_spec::valid_name(name) {
        return Err(StoreError::NotFound);
    }
    let text = match std::fs::read_to_string(d.vm_path(name)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(StoreError::NotFound),
        Err(e) => return Err(e.into()),
    };
    let (spec, mut issues) = match kiln_spec::parse(&text) {
        Ok(s) => (Some(s), Vec::new()),
        Err(SpecError { issues }) => (None, issues),
    };
    if let Some(s) = &spec
        && s.name != name
    {
        issues.push(Issue::new(
            "name",
            format!("文件名是 {name}.toml，但 name 写的是「{}」", s.name),
        ));
        return Ok(VmDocument {
            name: name.into(),
            revision: revision(&text),
            text,
            spec: None,
            issues,
        });
    }
    Ok(VmDocument {
        name: name.into(),
        revision: revision(&text),
        text,
        spec,
        issues,
    })
}

/// Validates and stores a configuration. A missing identity seed is
/// generated; a file from an older schema is stored upgraded, comments
/// and layout kept. The version it replaces goes into the history.
pub fn write(d: &Daemon, name: &str, text: &str) -> Result<VmDocument, StoreError> {
    write_checked(d, name, text, &WriteCheck::default())
}

/// [`write`], refused when `check` does not hold.
pub fn write_checked(
    d: &Daemon,
    name: &str,
    text: &str,
    check: &WriteCheck,
) -> Result<VmDocument, StoreError> {
    if !kiln_spec::valid_name(name) {
        return Err(StoreError::Invalid(vec![Issue::new(
            "name",
            "名称只能用小写字母、数字、- 和 _",
        )]));
    }
    let spec = kiln_spec::parse(text).map_err(|e| StoreError::Invalid(e.issues))?;
    if spec.name != name {
        return Err(StoreError::Invalid(vec![Issue::new(
            "name",
            format!("地址里的名称是 {name}，文件里写的是「{}」", spec.name),
        )]));
    }
    let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let old = match std::fs::read_to_string(d.vm_path(name)) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };

    // An older file is stored upgraded, with the user's comments kept.
    let mut stored = kiln_spec::migrate_text(text).map_err(|e| StoreError::Invalid(e.issues))?;
    // Without a seed the VM keeps the one it has (restoring a version from
    // before the seed was added must not change its serials, UUID and MAC);
    // a new VM gets a new one.
    let seed = match old.as_deref().and_then(stored_seed) {
        Some(s) => s,
        None => new_seed()?,
    };
    if let Some(with_seed) =
        kiln_spec::ensure_seed(&stored, seed).map_err(|e| StoreError::Invalid(e.issues))?
    {
        stored = with_seed;
    }
    if check.create && old.is_some() {
        return Err(StoreError::Exists);
    }
    if let Some(want) = &check.revision
        && old.as_deref().map(revision).as_ref() != Some(want)
    {
        return Err(StoreError::Changed);
    }
    if let Some(old) = &old
        && *old != stored
    {
        keep_version(d, name, old)?;
    }

    let dir = d.vms_dir();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{name}.toml.tmp"));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&tmp)?;
        f.write_all(stored.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, d.vm_path(name))?;
    read(d, name)
}

/// Removes a stopped VM's configuration. The file goes into the history,
/// so it can be brought back; disks and UEFI / TPM state stay where they
/// are.
pub fn delete(d: &Daemon, name: &str) -> Result<(), StoreError> {
    if !kiln_spec::valid_name(name) {
        return Err(StoreError::NotFound);
    }
    let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    if d.machines.state(name) != kiln_api::VmState::Stopped {
        return Err(StoreError::Running);
    }
    let text = match std::fs::read_to_string(d.vm_path(name)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(StoreError::NotFound),
        Err(e) => return Err(e.into()),
    };
    keep_version(d, name, &text)?;
    std::fs::remove_file(d.vm_path(name))?;
    Ok(())
}

fn history_dir(d: &Daemon, name: &str) -> PathBuf {
    PathBuf::from(&d.plan.state_dir).join("history").join(name)
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_millis() as u64)
        .unwrap_or(0)
}

/// Stores `text` as the version replaced now, and drops the oldest beyond
/// [`HISTORY_KEPT`].
fn keep_version(d: &Daemon, name: &str, text: &str) -> Result<(), StoreError> {
    let dir = history_dir(d, name);
    std::fs::create_dir_all(&dir)?;
    let mut time = now_ms();
    // Two saves within a millisecond still get their own entries.
    while dir.join(format!("{time}.toml")).exists() {
        time += 1;
    }
    let tmp = dir.join(format!(".{time}.toml.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, dir.join(format!("{time}.toml")))?;
    let all = versions(&dir)?;
    for old in all.iter().skip(HISTORY_KEPT) {
        let _ = std::fs::remove_file(dir.join(format!("{}.toml", old.id)));
    }
    Ok(())
}

/// Entries in a history directory, newest first.
fn versions(dir: &std::path::Path) -> Result<Vec<ConfigVersion>, StoreError> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in rd {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(time) = file
            .strip_suffix(".toml")
            .and_then(|t| t.parse::<u64>().ok())
        else {
            continue;
        };
        out.push(ConfigVersion {
            id: time.to_string(),
            time,
            size: entry.metadata().map(|m| m.len()).unwrap_or(0),
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.time));
    Ok(out)
}

/// Saved earlier versions of a VM's configuration, newest first. A VM
/// that was deleted still has its history.
pub fn history(d: &Daemon, name: &str) -> Result<Vec<ConfigVersion>, StoreError> {
    if !kiln_spec::valid_name(name) {
        return Err(StoreError::NotFound);
    }
    versions(&history_dir(d, name))
}

/// One saved version.
pub fn history_version(d: &Daemon, name: &str, id: &str) -> Result<ConfigVersionText, StoreError> {
    let time: u64 = id.parse().map_err(|_| StoreError::NotFound)?;
    if !kiln_spec::valid_name(name) {
        return Err(StoreError::NotFound);
    }
    match std::fs::read_to_string(history_dir(d, name).join(format!("{time}.toml"))) {
        Ok(text) => Ok(ConfigVersionText {
            id: time.to_string(),
            time,
            text,
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound),
        Err(e) => Err(e.into()),
    }
}

/// The identity seed a stored file sets, if any.
fn stored_seed(text: &str) -> Option<Seed> {
    kiln_spec::parse(text).ok()?.identity.seed?.parse().ok()
}

fn new_seed() -> Result<Seed, StoreError> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| StoreError::Io(std::io::Error::other(e.to_string())))?;
    Ok(Seed::from_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VM: &str =
        "# keep me\nschema = 1\nname = \"a\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n";

    #[test]
    fn write_adds_seed_and_keeps_comments() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        let doc = write(&d, "a", VM).unwrap();
        assert!(doc.text.starts_with("# keep me\n"));
        // VM is a schema 1 file: stored upgraded, comment kept.
        assert!(doc.text.contains("schema = 2\n"), "{}", doc.text);
        let seed = doc.spec.unwrap().identity.seed.unwrap();
        // Saving again keeps the seed.
        let again = write(&d, "a", &doc.text).unwrap();
        assert_eq!(again.spec.unwrap().identity.seed.unwrap(), seed);
        assert_eq!(
            list(&d).unwrap(),
            vec![VmSummary {
                name: "a".into(),
                description: String::new(),
                valid: true,
                os: Some(kiln_spec::GuestOs::Other),
                state: kiln_api::VmState::Stopped,
            }]
        );
    }

    #[test]
    fn rejects_invalid_and_mismatched_names() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        assert!(matches!(write(&d, "b", VM), Err(StoreError::Invalid(i)) if i[0].path == "name"));
        assert!(matches!(
            write(&d, "a", "schema = 1"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(read(&d, "../etc"), Err(StoreError::NotFound)));
        assert!(matches!(read(&d, "a"), Err(StoreError::NotFound)));
    }

    #[test]
    fn invalid_files_are_listed_and_explained() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        std::fs::create_dir_all(d.vms_dir()).unwrap();
        std::fs::write(d.vm_path("bad"), "schema = 1\nname = \"bad\"").unwrap();
        let doc = read(&d, "bad").unwrap();
        assert!(doc.spec.is_none() && !doc.issues.is_empty());
        assert!(!list(&d).unwrap()[0].valid);
    }

    #[test]
    fn saves_keep_history_and_check_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        let create = WriteCheck {
            create: true,
            revision: None,
        };
        let first = write_checked(&d, "a", VM, &create).unwrap();
        assert!(matches!(
            write_checked(&d, "a", VM, &create),
            Err(StoreError::Exists)
        ));
        assert!(history(&d, "a").unwrap().is_empty());

        // A save with the current revision goes through and keeps the old file.
        let second_text = first.text.replace("size = \"1G\"", "size = \"2G\"");
        let check = WriteCheck {
            create: false,
            revision: Some(first.revision.clone()),
        };
        let second = write_checked(&d, "a", &second_text, &check).unwrap();
        assert_ne!(second.revision, first.revision);
        let h = history(&d, "a").unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(history_version(&d, "a", &h[0].id).unwrap().text, first.text);
        // The same revision again is stale now.
        assert!(matches!(
            write_checked(&d, "a", VM, &check),
            Err(StoreError::Changed)
        ));
        // A version without a seed keeps the stored one.
        let seedless = write(&d, "a", VM).unwrap();
        assert_eq!(
            seedless.spec.unwrap().identity.seed,
            second.spec.clone().unwrap().identity.seed
        );
        let second = write(&d, "a", &second.text).unwrap();
        // Saving the same text adds nothing.
        let before = history(&d, "a").unwrap().len();
        write(&d, "a", &second.text).unwrap();
        assert_eq!(history(&d, "a").unwrap().len(), before);

        // Only the newest are kept.
        for i in 0..HISTORY_KEPT + 3 {
            let t = second.text.replace("2G", &format!("{}M", 256 + i));
            write(&d, "a", &t).unwrap();
        }
        let h = history(&d, "a").unwrap();
        assert_eq!(h.len(), HISTORY_KEPT);
        assert!(h.windows(2).all(|w| w[0].time > w[1].time));

        // Deleting keeps the file in the history.
        delete(&d, "a").unwrap();
        assert!(matches!(read(&d, "a"), Err(StoreError::NotFound)));
        let h = history(&d, "a").unwrap();
        assert!(
            history_version(&d, "a", &h[0].id)
                .unwrap()
                .text
                .contains(&format!("size = \"{}M\"", 256 + HISTORY_KEPT + 2))
        );
        assert!(matches!(delete(&d, "a"), Err(StoreError::NotFound)));
        assert!(matches!(
            history_version(&d, "a", "../x"),
            Err(StoreError::NotFound)
        ));
    }
}
