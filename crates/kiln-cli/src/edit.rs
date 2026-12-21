//! Interactive `$VISUAL` / `$EDITOR` editing for TOML configurations stored in `kilnd`.

use std::fs::OpenOptions;
use std::future::Future;
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, bail};

/// Outcome of an interactive edit session.
pub enum EditOutcome<T> {
    Unchanged,
    Saved(T),
}

/// Opens `initial` in the user's editor and passes the edited text to `save`.
///
/// When `save` fails with a 422 validation error on an interactive terminal,
/// offers to reopen the editor with the user's changes preserved.
pub async fn edit_and_save<T, F, Fut>(
    label: &str,
    initial: &str,
    mut save: F,
) -> anyhow::Result<EditOutcome<T>>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<T, kiln_client::Error>>,
{
    let tmp = TempToml::create(label, initial)?;
    let mut current = initial.to_string();

    loop {
        run_editor(tmp.path())?;
        let edited = std::fs::read_to_string(tmp.path())
            .with_context(|| format!("reading edited file {}", tmp.path().display()))?;
        if edited == initial {
            return Ok(EditOutcome::Unchanged);
        }
        if edited == current && current != initial {
            // Re-opened after an error without making any edits: treat as cancel.
            bail!("aborted: no changes made on retry");
        }
        current = edited.clone();
        match save(edited).await {
            Ok(doc) => return Ok(EditOutcome::Saved(doc)),
            Err(err @ kiln_client::Error::Api { status, .. })
                if status == 422 && io::stdin().is_terminal() =>
            {
                eprintln!("kiln: {err}");
                if !ask_retry()? {
                    return Err(err.into());
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
}

fn editor_command() -> String {
    for var in ["VISUAL", "EDITOR"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "vi".to_string()
}

fn run_editor(path: &Path) -> anyhow::Result<()> {
    let editor = editor_command();
    // Run via `sh -c '<editor> "$1"'` so values like `code --wait` or `nvim -u NONE` work.
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("kiln-edit")
        .arg(path)
        .status()
        .with_context(|| format!("launching editor `{editor}`"))?;
    if !status.success() {
        bail!("editor `{editor}` exited with {status}");
    }
    Ok(())
}

fn ask_retry() -> anyhow::Result<bool> {
    eprint!("Re-edit? [Y/n] ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer.is_empty() || answer == "y" || answer == "yes")
}

/// A `0600` temporary `.toml` file removed automatically on drop.
struct TempToml {
    path: PathBuf,
}

impl TempToml {
    fn create(label: &str, content: &str) -> anyhow::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let safe_label: String = label
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let pid = std::process::id();
        let dir = std::env::temp_dir();

        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = dir.join(format!("kiln-{safe_label}-{pid}-{now}-{n}.toml"));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(mut f) => {
                    f.write_all(content.as_bytes())
                        .with_context(|| format!("writing {}", path.display()))?;
                    f.sync_all()
                        .with_context(|| format!("syncing {}", path.display()))?;
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("creating temp file {}", path.display()));
                }
            }
        }
        bail!("could not create temporary file in {}", dir.display())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempToml {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn temp_toml_has_0600_mode_and_cleans_up() {
        let path = {
            let tmp = TempToml::create("vm/test", "name = \"x\"\n").unwrap();
            let p = tmp.path().to_path_buf();
            let meta = std::fs::metadata(&p).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::read_to_string(&p).unwrap(), "name = \"x\"\n");
            p
        };
        assert!(!path.exists());
    }
}
