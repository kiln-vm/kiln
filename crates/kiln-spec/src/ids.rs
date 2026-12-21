//! Values used as file names and USB identifiers.
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct VmName(String);

impl TryFrom<String> for VmName {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        crate::valid_name(&s)
            .then_some(Self(s))
            .ok_or("名称只能用小写字母、数字、- 和 _，以字母或数字开头，最长 63 个字符")
    }
}

impl VmName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for VmName {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for VmName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One USB vendor or product number. QMP uses integers, the plan uses hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UsbId(pub u16);

impl FromStr for UsbId {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let s = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        if s.len() <= 4
            && s.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(id) = u16::from_str_radix(s, 16)
        {
            return Ok(Self(id));
        }
        Err("应为 1–4 位十六进制数，如 0x258a")
    }
}

impl TryFrom<String> for UsbId {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl fmt::Display for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:04x}", self.0)
    }
}

impl fmt::LowerHex for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}

impl From<UsbId> for String {
    fn from(id: UsbId) -> String {
        id.to_string()
    }
}
