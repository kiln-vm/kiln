//! Memory sizes written with binary units: `8G`, `512M`, `8GiB`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A memory size, stored in MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemSize {
    mib: u64,
}

impl MemSize {
    pub const fn from_mib(mib: u64) -> Self {
        MemSize { mib }
    }

    pub const fn mib(self) -> u64 {
        self.mib
    }
}

impl fmt::Display for MemSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mib != 0 && self.mib.is_multiple_of(1024 * 1024) {
            write!(f, "{}T", self.mib / (1024 * 1024))
        } else if self.mib != 0 && self.mib.is_multiple_of(1024) {
            write!(f, "{}G", self.mib / 1024)
        } else {
            write!(f, "{}M", self.mib)
        }
    }
}

/// Why a size did not parse. Says nothing of what the size is for; the
/// caller adds that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SizeError {
    /// No number in front.
    NotANumber(String),
    /// A unit other than M, G or T.
    BadUnit(String),
    TooLarge(String),
}

impl fmt::Display for SizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SizeError::NotANumber(s) => write!(f, "「{s}」不是大小，应写成 8G、512M 这样"),
            SizeError::BadUnit(s) => write!(f, "「{s}」的单位应为 M、G 或 T"),
            SizeError::TooLarge(s) => write!(f, "「{s}」太大"),
        }
    }
}

impl std::error::Error for SizeError {}

impl FromStr for MemSize {
    type Err = SizeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t = s.trim();
        let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
        let (num, unit) = t.split_at(split);
        let n: u64 = num
            .parse()
            .map_err(|_| SizeError::NotANumber(s.to_string()))?;
        let factor = match unit.trim().to_ascii_uppercase().as_str() {
            "M" | "MB" | "MIB" => 1,
            "G" | "GB" | "GIB" => 1024,
            "T" | "TB" | "TIB" => 1024 * 1024,
            _ => return Err(SizeError::BadUnit(s.to_string())),
        };
        n.checked_mul(factor)
            .map(MemSize::from_mib)
            .ok_or_else(|| SizeError::TooLarge(s.to_string()))
    }
}

impl Serialize for MemSize {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MemSize {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units() {
        assert_eq!("8G".parse::<MemSize>().unwrap().mib(), 8192);
        assert_eq!("512M".parse::<MemSize>().unwrap().mib(), 512);
        assert_eq!("1 TiB".parse::<MemSize>().unwrap().mib(), 1024 * 1024);
        assert!("8".parse::<MemSize>().is_err());
        assert!("8X".parse::<MemSize>().is_err());
        assert!("G".parse::<MemSize>().is_err());
    }

    #[test]
    fn formats_largest_whole_unit() {
        assert_eq!(MemSize::from_mib(8192).to_string(), "8G");
        assert_eq!(MemSize::from_mib(1536).to_string(), "1536M");
    }
}
