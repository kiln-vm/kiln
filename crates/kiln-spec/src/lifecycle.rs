//! A VM's own ID and what kilnd does with it over time: `[lifecycle]`.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Kiln's own ID of a VM: a UUID in lower case. It names the VM's storage
/// and runs, and stays when the VM is renamed. It has nothing to do with
/// `identity.uuid`, which the guest sees.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
#[schema(value_type = String)]
pub struct VmId(String);

impl VmId {
    /// A new random ID (UUID version 4) from 16 random bytes.
    pub fn from_random(mut b: [u8; 16]) -> VmId {
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
        VmId(format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for VmId {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let groups: Vec<&str> = s.split('-').collect();
        let ok = groups.len() == 5
            && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| {
                g.len() == n
                    && g.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
        if ok {
            Ok(VmId(s.to_string()))
        } else {
            Err(format!(
                "「{s}」不是虚拟机 ID：应为小写 UUID，例如 0f8e3c2a-5b1d-4c7e-9a2f-6d4b8e1c3a70；删掉 id 这一行，保存时会重新生成"
            ))
        }
    }
}

impl TryFrom<String> for VmId {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}

impl From<VmId> for String {
    fn from(id: VmId) -> String {
        id.0
    }
}

impl fmt::Display for VmId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What kilnd does with the VM over time.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Lifecycle {
    /// Start it when the host has booted.
    #[serde(default)]
    pub autostart: bool,
    /// Lower starts first.
    #[serde(default)]
    pub autostart_order: i32,
    /// After starting it, how long to wait before the next VM, e.g.
    /// `"30s"`.
    #[serde(default)]
    #[schema(value_type = String)]
    pub autostart_delay: Delay,
    /// What to do when QEMU exits by itself or the guest crashes.
    #[serde(default)]
    pub on_crash: OnCrash,
    /// At most this many restarts within the window, e.g. `"3/10m"`; past
    /// it the VM stays stopped and the event log says why.
    #[serde(default)]
    #[schema(value_type = String)]
    pub restart_limit: RestartLimit,
    /// systemd services that are on while the VM runs, for setup of one's
    /// own, e.g. taking a graphics card from the desktop: started in this
    /// order before Kiln changes anything on the host, stopped after its
    /// changes are undone. The VM starts without one that fails or is
    /// missing. Only units named `kiln-<name>.service`: root installs
    /// them, so whoever may edit a VM cannot switch other services.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
}

/// Whether `unit` may be a VM's service: `kiln-<name>.service`, the name
/// of lower-case letters, digits, `-` and `_`, at most 48 of them.
pub fn valid_service(unit: &str) -> bool {
    unit.strip_prefix("kiln-")
        .and_then(|u| u.strip_suffix(".service"))
        .is_some_and(|name| {
            (1..=48).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        })
}

/// What to do when QEMU exits without being asked or the guest crashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OnCrash {
    #[default]
    Stop,
    Restart,
}

/// A time span written as `"30s"`, `"10m"` or `"1h"`; 0 to 24 hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Delay(pub Duration);

/// Reads `"30s"`, `"10m"`, `"1h"`.
fn duration(s: &str) -> Result<Duration, String> {
    let t = s.trim();
    let bad = || format!("「{t}」不是时长，应写成 \"30s\"、\"10m\" 或 \"1h\"");
    let at = t.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?;
    let (num, unit) = t.split_at(at);
    let n: u64 = num.parse().map_err(|_| bad())?;
    let secs = match unit {
        "s" => n,
        "m" => n.saturating_mul(60),
        "h" => n.saturating_mul(3600),
        _ => return Err(bad()),
    };
    if secs > 24 * 3600 {
        return Err(format!("时长「{t}」超过 24 小时"));
    }
    Ok(Duration::from_secs(secs))
}

fn write_duration(f: &mut fmt::Formatter<'_>, d: Duration) -> fmt::Result {
    let s = d.as_secs();
    if s != 0 && s.is_multiple_of(3600) {
        write!(f, "{}h", s / 3600)
    } else if s != 0 && s.is_multiple_of(60) {
        write!(f, "{}m", s / 60)
    } else {
        write!(f, "{s}s")
    }
}

impl FromStr for Delay {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        duration(s).map(Delay)
    }
}

impl fmt::Display for Delay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_duration(f, self.0)
    }
}

/// At most `count` restarts within `window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartLimit {
    pub count: u32,
    pub window: Duration,
}

impl Default for RestartLimit {
    fn default() -> Self {
        RestartLimit {
            count: 3,
            window: Duration::from_secs(600),
        }
    }
}

impl FromStr for RestartLimit {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("「{s}」应写成「次数/时长」，例如 \"3/10m\"");
        let (count, window) = s.trim().split_once('/').ok_or_else(bad)?;
        let count: u32 = count.trim().parse().map_err(|_| bad())?;
        let window = duration(window)?;
        if count == 0 || count > 100 || window.is_zero() {
            return Err(format!("「{s}」：次数应在 1 到 100 之间，时长不能为 0"));
        }
        Ok(RestartLimit { count, window })
    }
}

impl fmt::Display for RestartLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/", self.count)?;
        write_duration(f, self.window)
    }
}

macro_rules! as_string {
    ($t:ty) => {
        impl Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d)?
                    .parse()
                    .map_err(serde::de::Error::custom)
            }
        }
    };
}

as_string!(Delay);
as_string!(RestartLimit);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_lower_case_uuids() {
        let id = VmId::from_random([0xab; 16]);
        assert_eq!(id.as_str(), "abababab-abab-4bab-abab-abababababab");
        assert_eq!(id.as_str().parse::<VmId>(), Ok(id));
        for bad in [
            "",
            "ABABABAB-ABAB-4BAB-ABAB-ABABABABABAB",
            "abababab-abab-4bab-abab",
            "../etc",
        ] {
            assert!(bad.parse::<VmId>().is_err(), "{bad}");
        }
    }

    #[test]
    fn services_are_units_made_for_kiln() {
        for good in [
            "kiln-gpu-handoff.service",
            "kiln-a.service",
            "kiln-9_b.service",
        ] {
            assert!(valid_service(good), "{good}");
        }
        let long = format!("kiln-{}.service", "a".repeat(49));
        for bad in [
            "",
            "sshd.service",
            "kilnd.service",
            "kiln-.service",
            "kiln-a",
            "kiln-a.socket",
            "kiln-A.service",
            "kiln-a@b.service",
            "kiln-a/b.service",
            "kiln-a.service.service",
            long.as_str(),
        ] {
            assert!(!valid_service(bad), "{bad}");
        }
    }

    #[test]
    fn limits_and_delays_read_and_write_back() {
        let l: RestartLimit = "3/10m".parse().unwrap();
        assert_eq!(l, RestartLimit::default());
        assert_eq!(l.to_string(), "3/10m");
        assert_eq!("5/1h".parse::<RestartLimit>().unwrap().to_string(), "5/1h");
        for bad in ["3", "0/10m", "3/0s", "3/10x", "x/10m"] {
            assert!(bad.parse::<RestartLimit>().is_err(), "{bad}");
        }
        assert_eq!("90s".parse::<Delay>().unwrap().to_string(), "90s");
        assert_eq!("0s".parse::<Delay>().unwrap(), Delay::default());
        assert!("25h".parse::<Delay>().is_err());
    }
}
