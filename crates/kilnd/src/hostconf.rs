//! Reading and saving `host.toml`.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Mutex;

use kiln_api::HostConfigDocument;
use kiln_spec::Issue;

use crate::daemon::Daemon;
use crate::vms::{StoreError, revision};

static WRITES: Mutex<()> = Mutex::new(());

/// What a new host.toml starts as.
const EMPTY: &str = "schema = 1\n";

pub fn read(d: &Daemon) -> Result<HostConfigDocument, StoreError> {
    let (exists, text) = match std::fs::read_to_string(d.host_config_path()) {
        Ok(t) => (true, t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, EMPTY.to_string()),
        Err(e) => return Err(e.into()),
    };
    let (config, issues) = parse(&text);
    Ok(HostConfigDocument {
        exists,
        revision: revision(if exists { &text } else { "" }),
        text,
        config,
        issues,
        kilnd_qemu: d.plan.qemu_binary.clone(),
    })
}

pub fn parse(text: &str) -> (Option<kiln_spec::HostConfig>, Vec<Issue>) {
    match kiln_spec::parse_host(text) {
        Ok(c) => (Some(c), Vec::new()),
        Err(e) => (None, e.issues),
    }
}

/// Validates and stores host.toml, as written. `want` is the revision the
/// edit started from.
pub fn write(d: &Daemon, text: &str, want: Option<&str>) -> Result<HostConfigDocument, StoreError> {
    kiln_spec::parse_host(text).map_err(|e| StoreError::Invalid(e.issues))?;
    let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let path = d.host_config_path();
    let current = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    if let Some(want) = want
        && revision(&current) != want
    {
        return Err(StoreError::Changed);
    }
    std::fs::create_dir_all(&d.config_dir)?;
    let tmp = d.config_dir.join(".host.toml.tmp");
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    drop(_guard);
    read(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_defaults_and_saves_with_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Daemon::with_config_dir(dir.path());
        d.plan.qemu_binary = "/kilnd/qemu".into();
        let doc = read(&d).unwrap();
        assert!(!doc.exists);
        assert_eq!(doc.text, EMPTY);
        assert_eq!(d.default_qemu(), "/kilnd/qemu");

        let text = "schema = 1\n# ours\n[qemu]\nbinary = \"/opt/q/qemu\"\n";
        let saved = write(&d, text, Some(&doc.revision)).unwrap();
        assert!(saved.exists);
        assert_eq!(saved.text, text);
        assert_eq!(d.default_qemu(), "/opt/q/qemu");
        // The old revision is stale now.
        assert!(matches!(
            write(&d, text, Some(&doc.revision)),
            Err(StoreError::Changed)
        ));
        // Invalid files are refused.
        assert!(matches!(
            write(&d, "schema = 1\n[qemu]\nbinary = \"q\"\n", None),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(read(&d).unwrap().text, text);
    }
}
