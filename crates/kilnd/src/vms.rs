//! VM configuration files: `<config_dir>/vms/<name>.toml`.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kiln_api::{ConfigVersion, ConfigVersionText, VmDocument, VmSummary};
use kiln_spec::{Identity, Issue, Seed, SpecError, VmId, VmName};

use crate::daemon::Daemon;
use crate::identities::Register;

/// Old versions kept per VM.
pub const HISTORY_KEPT: usize = 50;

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

#[derive(Debug)]
struct Entry {
    stamp: crate::daemon::FileStamp,
    text: String,
    id: Option<VmId>,
}

/// One owner per ID. Refresh under the configuration write lock so a
/// hand-copied TOML cannot become an alias between API calls.
#[derive(Debug, Default)]
pub struct Index {
    files: BTreeMap<VmName, Entry>,
    owners: BTreeMap<VmId, String>,
}

fn index(d: &Daemon) -> Result<std::sync::MutexGuard<'_, Index>, StoreError> {
    let mut idx = d.config_writes.lock().unwrap_or_else(|e| e.into_inner());
    idx.refresh(d)?;
    Ok(idx)
}

impl Index {
    fn refresh(&mut self, d: &Daemon) -> Result<(), StoreError> {
        let rd = match std::fs::read_dir(d.vms_dir()) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *self = Self::default();
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let mut files = BTreeMap::new();
        let mut candidates: BTreeMap<VmId, Vec<String>> = BTreeMap::new();
        for entry in rd {
            let entry = entry?;
            let file = entry.file_name();
            let Some(name) = file
                .to_str()
                .and_then(|f| f.strip_suffix(".toml"))
                .and_then(|n| VmName::try_from(n.to_owned()).ok())
            else {
                continue;
            };
            let path = entry.path();
            let Some(stamp) = crate::daemon::FileStamp::of(&path)? else {
                continue;
            };
            let file = match self.files.remove(&name) {
                Some(f) if f.stamp == stamp => f,
                _ => {
                    let text = std::fs::read_to_string(&path)?;
                    Entry {
                        stamp,
                        id: stored_id(&text),
                        text,
                    }
                }
            };
            if let Some(id) = &file.id {
                candidates
                    .entry(id.clone())
                    .or_default()
                    .push(name.to_string());
            }
            files.insert(name, file);
        }
        let mut owners = BTreeMap::new();
        for (id, names) in candidates {
            // A live run and then an already established owner take precedence.
            // On a cold start with ambiguous files, neither wins by sort order.
            let owner = d
                .machines
                .run_name(&id)
                .or_else(|| self.owners.get(&id).filter(|n| names.contains(n)).cloned())
                .or_else(|| (names.len() == 1).then(|| names[0].clone()));
            if let Some(owner) = owner {
                owners.insert(id, owner);
            }
        }
        self.owners = owners;
        self.files = files;
        Ok(())
    }

    fn check(&self, name: &str, id: &VmId) -> Result<(), StoreError> {
        let other = match self.owners.get(id) {
            Some(owner) if owner == name => None,
            Some(owner) => Some(owner.as_str()),
            None => self
                .files
                .iter()
                .find(|(n, f)| n.as_str() != name && f.id.as_ref() == Some(id))
                .map(|(n, _)| n.as_str()),
        };
        if let Some(other) = other {
            return Err(StoreError::Invalid(vec![duplicate(other)]));
        }
        Ok(())
    }

    fn lookup(&self, name: &str) -> Result<Option<VmId>, StoreError> {
        let f = self.files.get(name).ok_or(StoreError::NotFound)?;
        if let Some(id) = &f.id {
            self.check(name, id)?;
        }
        Ok(f.id.clone())
    }

    fn document(&self, name: &str) -> Result<VmDocument, StoreError> {
        let text = self
            .files
            .get(name)
            .ok_or(StoreError::NotFound)?
            .text
            .clone();
        let (mut spec, mut issues) = match kiln_spec::parse(&text) {
            Ok(s) => (Some(s), Vec::new()),
            Err(SpecError { issues }) => (None, issues),
        };
        if let Err(StoreError::Invalid(errors)) = self.lookup(name) {
            issues.extend(errors);
            spec = None;
        }
        if let Some(s) = &spec
            && s.name.as_str() != name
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
}

pub fn list(d: &Daemon) -> Result<Vec<VmSummary>, StoreError> {
    let idx = index(d)?;
    idx.files
        .keys()
        .map(|name| {
            let name = name.as_str();
            let doc = idx.document(name)?;
            Ok(VmSummary {
                state: idx
                    .lookup(name)
                    .ok()
                    .flatten()
                    .map_or(kiln_api::VmState::Stopped, |id| d.machines.state(&id)),
                name: doc.name,
                description: doc
                    .spec
                    .as_ref()
                    .map(|s| s.description.clone())
                    .unwrap_or_default(),
                valid: doc.spec.is_some(),
                os: doc.spec.as_ref().map(|s| s.guest.os),
            })
        })
        .collect()
}

pub fn read(d: &Daemon, name: &str) -> Result<VmDocument, StoreError> {
    index(d)?.document(name)
}

pub(crate) fn id_owner(d: &Daemon, id: &VmId) -> Option<String> {
    index(d).ok()?.owners.get(id).cloned()
}

pub fn name_of(d: &Daemon, id: &VmId) -> Result<String, StoreError> {
    let idx = index(d)?;
    idx.owners
        .get(id)
        .filter(|name| idx.files.get(name.as_str()).and_then(|e| e.id.as_ref()) == Some(id))
        .cloned()
        .ok_or(StoreError::NotFound)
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
    let spec = kiln_spec::parse(text).map_err(|e| StoreError::Invalid(e.issues))?;
    if spec.name.as_str() != name {
        return Err(StoreError::Invalid(vec![Issue::new(
            "name",
            format!("地址里的名称是 {name}，文件里写的是「{}」", spec.name),
        )]));
    }
    let mut idx = index(d)?;
    let old = idx.files.get(name).map(|f| f.text.clone());
    // The VM keeps its ID; a file without one (a new VM, a version from
    // before IDs) gets the stored one or a new one.
    let old_id = idx.files.get(name).and_then(|f| f.id.clone());
    let id = match (&spec.id, old_id) {
        (Some(new), Some(old)) if *new != old => {
            return Err(StoreError::Invalid(vec![Issue::new(
                "id",
                format!("虚拟机 ID 不能改：它是 {old}"),
            )]));
        }
        (Some(id), _) => id.clone(),
        // Removing the id from a hand-copied file repairs the copy.
        // An established owner always keeps its id, even on older input.
        (None, Some(old)) if idx.owners.get(&old).is_some_and(|owner| owner != name) => new_id()?,
        (None, Some(old)) => old,
        (None, None) => new_id()?,
    };
    idx.check(name, &id)?;
    if let Some(owner) = d.machines.run_name(&id)
        && owner != name
    {
        return Err(StoreError::Invalid(vec![duplicate(&owner)]));
    }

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
    if let Some(with_id) =
        kiln_spec::ensure_id(&stored, &id).map_err(|e| StoreError::Invalid(e.issues))?
    {
        stored = with_id;
    }
    if check.create && old.is_some() {
        return Err(StoreError::Exists);
    }
    if let Some(want) = &check.revision
        && old.as_deref().map(revision).as_ref() != Some(want)
    {
        return Err(StoreError::Changed);
    }
    // Read before the history may drop its oldest version.
    let identities = known_identities(d, &id, idx.files.get(name));
    if let Some(old) = &old
        && *old != stored
    {
        keep_version(&history_dir(d, &id), old)?;
    }

    store(d, name, &stored)?;
    idx.refresh(d)?;
    let running = d.machines.state(&id) != kiln_api::VmState::Stopped;
    d.machines.log().info(
        Some((&id, name)),
        if old.is_none() {
            "配置：新建"
        } else if running {
            "配置：已保存，下次启动时生效"
        } else {
            "配置：已保存"
        },
    );
    keep_identities(d, &id, name, identities, &idx.files[name]);
    idx.document(name)
}

/// Removes a stopped VM's configuration. The file goes into the history,
/// so it can be brought back; disks and UEFI / TPM state stay where they
/// are.
pub fn delete(d: &Daemon, name: &str) -> Result<(), StoreError> {
    let mut idx = index(d)?;
    if let Some(id) = idx.lookup(name)? {
        let _held = d.machines.hold_stopped(&id).ok_or(StoreError::Running)?;
        keep_version(&history_dir(d, &id), &idx.files[name].text)?;
        std::fs::remove_file(d.vm_path(name))?;
        d.machines
            .log()
            .warn(Some((&id, name)), "配置：已删除（旧配置留在历史里）");
    } else {
        std::fs::remove_file(d.vm_path(name))?;
    }
    idx.refresh(d)
}

/// A read-only lookup. In particular GETs never assign a fresh identity.
pub fn stored_id_of(d: &Daemon, name: &str) -> Result<Option<VmId>, StoreError> {
    index(d)?.lookup(name)
}

pub fn id_of(d: &Daemon, name: &str) -> Result<VmId, StoreError> {
    stored_id_of(d, name)?.ok_or_else(no_id)
}

fn no_id() -> StoreError {
    StoreError::Invalid(vec![Issue::new("id", "配置还没有 ID，请先保存一次")])
}

/// Only migration and an explicit start may upgrade a file in place.
pub fn ensure_id(d: &Daemon, name: &str) -> Result<VmId, StoreError> {
    let mut idx = index(d)?;
    if let Some(id) = idx.lookup(name)? {
        return Ok(id);
    }
    let doc = idx.document(name)?;
    if doc.spec.is_none() {
        return Err(StoreError::Invalid(doc.issues));
    }
    let id = new_id()?;
    if let Some(text) =
        kiln_spec::ensure_id(&doc.text, &id).map_err(|e| StoreError::Invalid(e.issues))?
    {
        store(d, name, &text)?;
        idx.refresh(d)?;
    }
    idx.lookup(name)?.ok_or(StoreError::Changed)
}

fn duplicate(first: &str) -> Issue {
    Issue::new(
        "id",
        format!(
            "这个虚拟机 ID 已经属于虚拟机 {first}（配置可能是复制来的）：删掉 id 这一行再保存，会生成新的 ID"
        ),
    )
}

/// Writes a VM file in place, atomically.
fn store(d: &Daemon, name: &str, text: &str) -> Result<(), StoreError> {
    Ok(replace_file(&d.vm_path(name), text.as_bytes())?)
}

/// Replaces the file at `path` in one step, and makes its directory when
/// there is none: even after a crash it holds the old or the new content.
pub(crate) fn replace_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&tmp)?;
        f.write_all(content)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn history_dir(d: &Daemon, id: &VmId) -> PathBuf {
    d.machines.layout().vm_state(id).join("history")
}

pub(crate) fn now_ms() -> u64 {
    epoch_ms(std::time::SystemTime::now())
}

fn epoch_ms(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_millis() as u64)
        .unwrap_or(0)
}

/// Stores `text` as the version replaced now, and drops the oldest beyond
/// [`HISTORY_KEPT`].
fn keep_version(dir: &std::path::Path, text: &str) -> Result<(), StoreError> {
    std::fs::create_dir_all(dir)?;
    let mut time = now_ms();
    // Two saves within a millisecond still get their own entries.
    while dir.join(format!("{time}.toml")).exists() {
        time += 1;
    }
    let tmp = dir.join(format!(".{time}.toml.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, dir.join(format!("{time}.toml")))?;
    let all = versions(dir)?;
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

/// Saved earlier versions of a VM's configuration, newest first. They
/// stay in the VM's storage directory when it is deleted.
pub fn history(d: &Daemon, name: &str) -> Result<Vec<ConfigVersion>, StoreError> {
    versions(&history_dir(d, &id_of(d, name)?))
}

/// One saved version.
pub fn history_version(d: &Daemon, name: &str, id: &str) -> Result<ConfigVersionText, StoreError> {
    let time: u64 = id.parse().map_err(|_| StoreError::NotFound)?;
    let dir = history_dir(d, &id_of(d, name)?);
    match std::fs::read_to_string(dir.join(format!("{time}.toml"))) {
        Ok(text) => Ok(ConfigVersionText {
            id: time.to_string(),
            time,
            text,
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound),
        Err(e) => Err(e.into()),
    }
}

/// VM `id`'s identities up to `file`, its current one. They are kept in a
/// register of their own; before there is one, they come from the history.
fn known_identities(d: &Daemon, id: &VmId, file: Option<&Entry>) -> Result<Register, StoreError> {
    let mut known = match Register::load(&d.machines.layout().vm_state(id))? {
        Some(r) => r,
        None => from_history(&history_dir(d, id))?,
    };
    if let Some(f) = file {
        known.add(stored_identity(&f.text), epoch_ms(f.stamp.modified()));
    }
    Ok(known)
}

fn from_history(dir: &Path) -> Result<Register, StoreError> {
    let mut known = Register::default();
    // A version is named after the time it was replaced, and the next one
    // came then. Of the oldest that time is all there is to know.
    let mut since = None;
    for v in versions(dir)?.iter().rev() {
        let text = std::fs::read_to_string(dir.join(format!("{}.toml", v.id)))?;
        known.add(stored_identity(&text), since.unwrap_or(v.time));
        since = Some(v.time);
    }
    Ok(known)
}

/// Adds the identity in `file` to the `known` ones and writes them down.
/// Without that the VM runs all the same, so a failure is only logged.
fn keep_identities(
    d: &Daemon,
    id: &VmId,
    name: &str,
    known: Result<Register, StoreError>,
    file: &Entry,
) {
    let kept = known.and_then(|mut known| {
        known.add(stored_identity(&file.text), epoch_ms(file.stamp.modified()));
        Ok(known.save(&d.machines.layout().vm_state(id))?)
    });
    if let Err(e) = kept {
        d.machines.log().warn(
            Some((id, name)),
            format!("身份：没能记下现在这一套，以后可能换不回来：{e}"),
        );
    }
}

/// A VM's configuration and every identity it has had, the one in the file
/// included.
pub(crate) fn identities(d: &Daemon, name: &str) -> Result<(VmDocument, Register), StoreError> {
    let idx = index(d)?;
    let id = idx.lookup(name)?.ok_or_else(no_id)?;
    let known = known_identities(d, &id, idx.files.get(name))?;
    Ok((idx.document(name)?, known))
}

/// Writes down the identity VM `id` is about to start with: its file may
/// have been edited by hand.
pub(crate) fn keep_identity(d: &Daemon, id: &VmId, name: &str) -> Result<(), StoreError> {
    let idx = index(d)?;
    if let Some(file) = idx.files.get(name) {
        keep_identities(d, id, name, known_identities(d, id, None), file);
    }
    Ok(())
}

fn stored_id(text: &str) -> Option<VmId> {
    let doc: toml::Table = text.parse().ok()?;
    doc.get("id")?.as_str()?.parse().ok()
}

pub(crate) fn new_id() -> Result<VmId, StoreError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| StoreError::Io(std::io::Error::other(e.to_string())))?;
    Ok(VmId::from_random(b))
}

/// The identity a stored file sets, also when something else in the file is
/// not valid (any more).
fn stored_identity(text: &str) -> Option<Identity> {
    let doc: toml::Table = text.parse().ok()?;
    doc.get("identity")?.clone().try_into().ok()
}

/// The identity seed a stored file sets, if any.
fn stored_seed(text: &str) -> Option<Seed> {
    stored_identity(text)?.seed?.parse().ok()
}

pub(crate) fn new_seed() -> Result<Seed, StoreError> {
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
    fn ids_are_written_in_kept_and_never_shared() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        let a = write(&d, "a", VM).unwrap();
        let id = a.spec.clone().unwrap().id.unwrap();
        assert!(a.text.starts_with("# keep me\n"));
        assert_eq!(id_of(&d, "a").unwrap(), id);
        // Saving without it keeps it; changing it is refused.
        assert_eq!(
            write(&d, "a", VM).unwrap().spec.unwrap().id,
            Some(id.clone())
        );
        let other = a
            .text
            .replace(id.as_str(), "00000000-0000-4000-8000-000000000000");
        let e = write(&d, "a", &other).unwrap_err();
        assert!(
            matches!(&e, StoreError::Invalid(i) if i[0].path == "id"),
            "{e}"
        );

        // A copied file keeps the ID: the copy is refused until it drops it.
        let copy = a.text.replace("name = \"a\"", "name = \"b\"");
        let e = write(&d, "b", &copy).unwrap_err();
        assert!(
            matches!(&e, StoreError::Invalid(i) if i[0].message.contains("a")),
            "{e}"
        );
        std::fs::write(d.vm_path("b"), &copy).unwrap();
        let b = read(&d, "b").unwrap();
        assert!(b.spec.is_none() && b.issues[0].path == "id");
        assert!(matches!(id_of(&d, "b"), Err(StoreError::Invalid(_))));
        assert_eq!(id_of(&d, "a").unwrap(), id, "the first keeps it");

        let earlier = a.text.replace("name = \"a\"", "name = \"0copy\"");
        std::fs::write(d.vm_path("0copy"), earlier).unwrap();
        assert!(stored_id_of(&d, "0copy").is_err());
        assert!(delete(&d, "b").is_err());
        assert_eq!(name_of(&d, &id).unwrap(), "a");
        let cold = Daemon::with_config_dir(dir.path());
        assert!(id_of(&cold, "a").is_err());
        assert!(id_of(&cold, "b").is_err());
        // Dropping the duplicate ID through the editor repairs only that copy.
        let repaired = write(&d, "b", &VM.replace("name = \"a\"", "name = \"b\"")).unwrap();
        assert_ne!(repaired.spec.unwrap().id.unwrap(), id);
        assert_eq!(id_of(&d, "a").unwrap(), id);
        // A file from before IDs gets one written in when first used.
        std::fs::write(d.vm_path("c"), VM.replace("name = \"a\"", "name = \"c\"")).unwrap();
        let before = std::fs::read(d.vm_path("c")).unwrap();
        assert!(id_of(&d, "c").is_err());
        assert!(history(&d, "c").is_err());
        assert_eq!(std::fs::read(d.vm_path("c")).unwrap(), before);
        let c = ensure_id(&d, "c").unwrap();
        assert_ne!(c, id);
        let text = std::fs::read_to_string(d.vm_path("c")).unwrap();
        assert!(text.starts_with("# keep me\n") && text.contains(c.as_str()));
        assert_eq!(id_of(&d, "c").unwrap(), c);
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

        // Deleting keeps the file in the history, in the VM's storage
        // directory: no longer tied to the name.
        let id = id_of(&d, "a").unwrap();
        delete(&d, "a").unwrap();
        assert!(matches!(read(&d, "a"), Err(StoreError::NotFound)));
        assert!(matches!(history(&d, "a"), Err(StoreError::NotFound)));
        let kept = versions(&history_dir(&d, &id)).unwrap();
        let text =
            std::fs::read_to_string(history_dir(&d, &id).join(format!("{}.toml", kept[0].id)))
                .unwrap();
        assert!(text.contains(&format!("size = \"{}M\"", 256 + HISTORY_KEPT + 2)));
        // A new VM of the same name is a new VM.
        let again = write(&d, "a", VM).unwrap();
        assert_ne!(again.spec.unwrap().id, Some(id));
        assert!(history(&d, "a").unwrap().is_empty());
        delete(&d, "a").unwrap();
        assert!(matches!(delete(&d, "a"), Err(StoreError::NotFound)));
        assert!(matches!(
            history_version(&d, "a", "../x"),
            Err(StoreError::NotFound)
        ));
    }
}
