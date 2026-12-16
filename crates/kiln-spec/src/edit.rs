//! Edits that keep the user's formatting and comments.

use std::fmt;
use std::str::FromStr;

use crate::SpecError;

/// The identity seed: 32 bytes, written as 64 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Seed([u8; 32]);

impl Seed {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Seed(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Seed({self})")
    }
}

impl FromStr for Seed {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("种子应为 64 位十六进制数".into());
        }
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
            let hex = std::str::from_utf8(chunk).expect("ASCII");
            out[i] = u8::from_str_radix(hex, 16).expect("checked hex");
        }
        Ok(Seed(out))
    }
}

/// Adds `identity.seed` to a configuration file that has none, keeping the
/// rest of the text as written. Returns `None` when a seed is already set.
pub fn ensure_seed(text: &str, seed: Seed) -> Result<Option<String>, SpecError> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| SpecError::one("", e.to_string().trim_end()))?;
    let identity = doc
        .entry("identity")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| SpecError::one("identity", "identity 应为表"))?;
    if identity.contains_key("seed") {
        return Ok(None);
    }
    identity.insert("seed", toml_edit::value(seed.to_string()));
    Ok(Some(doc.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: Seed = Seed::from_bytes([0xab; 32]);

    #[test]
    fn seed_round_trips() {
        let s = SEED.to_string();
        assert_eq!(s.len(), 64);
        assert_eq!(s.parse::<Seed>().unwrap(), SEED);
        assert!("abc".parse::<Seed>().is_err());
    }

    #[test]
    fn adds_seed_and_keeps_comments() {
        let text = "# my vm\nschema = 1 # version\nname = \"a\"\n";
        let out = ensure_seed(text, SEED).unwrap().unwrap();
        assert!(out.starts_with("# my vm\nschema = 1 # version\n"), "{out}");
        assert!(
            out.contains(&format!("[identity]\nseed = \"{SEED}\"")),
            "{out}"
        );
    }

    #[test]
    fn extends_existing_identity_table() {
        let text = "schema = 1\n[identity]\nserial = \"X1\"\n";
        let out = ensure_seed(text, SEED).unwrap().unwrap();
        assert!(out.contains("serial = \"X1\"\nseed = "), "{out}");
        assert_eq!(ensure_seed(&out, SEED).unwrap(), None);
    }
}
