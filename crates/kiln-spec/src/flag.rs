//! A QEMU command-line option, in the one form every check compares.

use std::fmt;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A QEMU option such as `-device`. QEMU reads `--device` as `-device`,
/// so both are taken and kept as `-device`: every rule about options sees
/// what QEMU will.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
#[schema(value_type = String)]
pub struct Flag(String);

/// Why text is not a QEMU option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFlag(pub String);

impl fmt::Display for BadFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "「{}」不是 QEMU 选项，应写成 -device 这样", self.0)
    }
}

impl std::error::Error for BadFlag {}

impl Flag {
    /// `-name` or `--name`, the name being letters, digits, `-`, `_` and
    /// `.`, not starting with `-`.
    pub fn new(text: &str) -> Result<Flag, BadFlag> {
        let bad = || BadFlag(text.to_string());
        let rest = text.strip_prefix('-').ok_or_else(bad)?;
        let name = rest.strip_prefix('-').unwrap_or(rest);
        let mut chars = name.chars();
        let first = chars.next().ok_or_else(bad)?;
        if first == '-'
            || !std::iter::once(first)
                .chain(chars)
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(bad());
        }
        Ok(Flag(format!("-{name}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for Flag {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Flag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for Flag {
    type Error = BadFlag;
    fn try_from(s: String) -> Result<Flag, BadFlag> {
        Flag::new(&s)
    }
}

impl From<Flag> for String {
    fn from(f: Flag) -> String {
        f.0
    }
}

impl PartialEq<str> for Flag {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Flag {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_dashes_are_one() {
        assert_eq!(Flag::new("--qmp").unwrap(), "-qmp");
        assert_eq!(Flag::new("-no-user-config").unwrap(), "-no-user-config");
        assert_eq!(Flag::new("-S").unwrap(), "-S");
        for bad in ["", "-", "--", "---qmp", "qmp", "-a b", "-a=b", "-a,b"] {
            assert!(Flag::new(bad).is_err(), "{bad}");
        }
        let f: Flag = serde_json::from_str("\"--action\"").unwrap();
        assert_eq!(f.as_str(), "-action");
    }
}
