//! VM configuration files: `<config_dir>/vms/<name>.toml`.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use kiln_api::{VmDocument, VmSummary};
use kiln_spec::{Issue, Seed, SpecError};

use crate::daemon::Daemon;

#[derive(Debug)]
pub enum StoreError {
    NotFound,
    Invalid(Vec<Issue>),
    Io(std::io::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound => f.write_str("no such VM"),
            StoreError::Invalid(i) => write!(f, "{} problem(s) in the configuration", i.len()),
            StoreError::Io(e) => write!(f, "{e}"),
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
            text,
            spec: None,
            issues,
        });
    }
    Ok(VmDocument {
        name: name.into(),
        text,
        spec,
        issues,
    })
}

/// Validates and stores a configuration. A missing identity seed is
/// generated; a file from an older schema is stored upgraded, comments
/// and layout kept.
pub fn write(d: &Daemon, name: &str, text: &str) -> Result<VmDocument, StoreError> {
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
    // An older file is stored upgraded, with the user's comments kept.
    let mut stored = kiln_spec::migrate_text(text).map_err(|e| StoreError::Invalid(e.issues))?;
    if let Some(with_seed) =
        kiln_spec::ensure_seed(&stored, new_seed()?).map_err(|e| StoreError::Invalid(e.issues))?
    {
        stored = with_seed;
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
}
