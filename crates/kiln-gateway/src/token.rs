//! The gateway's login token: a random secret in a 0600 file, readable only by
//! the user the gateway runs as.

use std::fmt;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use subtle::ConstantTimeEq;

/// Bytes of randomness in a token or session id.
const SECRET_BYTES: usize = 32;

/// Returns `SECRET_BYTES` random bytes, URL-safe base64 encoded.
pub fn random_secret() -> String {
    let mut buf = [0u8; SECRET_BYTES];
    getrandom::fill(&mut buf).expect("the OS random number generator failed");
    URL_SAFE_NO_PAD.encode(buf)
}

#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn generate() -> Self {
        Self(random_secret())
    }

    /// Compares in constant time (for equal lengths).
    pub fn matches(&self, candidate: &str) -> bool {
        self.0.as_bytes().ct_eq(candidate.as_bytes()).into()
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// `$XDG_CONFIG_HOME/kiln/gateway-token`, falling back to `~/.config`.
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("kiln").join("gateway-token")
}

/// Reads the token at `path`, creating it on first use.
pub fn load_or_create(path: &Path) -> anyhow::Result<Token> {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                bail!(
                    "{} is readable by other users (mode {mode:o}); run `chmod 600 {}`",
                    path.display(),
                    path.display()
                );
            }
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            let token = text.trim();
            if token.len() < 32 {
                bail!(
                    "{} holds a token shorter than 32 characters; run `kiln-gateway rotate-token`",
                    path.display()
                );
            }
            Ok(Token(token.to_owned()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => write_new(path, false),
        Err(e) => Err(e).with_context(|| format!("inspecting {}", path.display())),
    }
}

/// Replaces the token at `path` with a fresh one; existing sessions survive
/// until the gateway restarts.
pub fn rotate(path: &Path) -> anyhow::Result<Token> {
    write_new(path, true)
}

fn write_new(path: &Path, replace: bool) -> anyhow::Result<Token> {
    let dir = path
        .parent()
        .context("token path has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let token = Token::generate();
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    writeln!(file, "{}", token.expose())?;
    file.sync_all()?;
    if !replace && path.exists() {
        let _ = std::fs::remove_file(&tmp);
        bail!("{} appeared while creating it; try again", path.display());
    }
    std::fs::rename(&tmp, path).with_context(|| format!("installing {}", path.display()))?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_a_private_file_and_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kiln/gateway-token");
        let first = load_or_create(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let again = load_or_create(&path).unwrap();
        assert!(again.matches(first.expose()));
        assert!(first.expose().len() >= 43);
    }

    #[test]
    fn refuses_a_token_file_others_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t");
        std::fs::write(&path, "x".repeat(64)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = load_or_create(&path).unwrap_err().to_string();
        assert!(err.contains("chmod 600"), "{err}");
    }

    #[test]
    fn rotate_changes_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t");
        let a = load_or_create(&path).unwrap();
        let b = rotate(&path).unwrap();
        assert!(!a.matches(b.expose()));
        assert!(load_or_create(&path).unwrap().matches(b.expose()));
    }

    #[test]
    fn matching_is_exact() {
        let t = Token("a".repeat(40));
        assert!(t.matches(&"a".repeat(40)));
        assert!(!t.matches(&"a".repeat(39)));
        assert!(!t.matches(""));
        assert_eq!(format!("{t:?}"), "Token(<redacted>)");
    }
}
