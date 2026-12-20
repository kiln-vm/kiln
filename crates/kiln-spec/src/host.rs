//! Host-wide settings shared by every VM: `/etc/kiln/host.toml`.
//!
//! The file is optional; without it every setting takes its default.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::cpulist::CpuList;
use crate::{Issue, SpecError};

/// The host schema version this build writes and understands.
pub const HOST_SCHEMA: u32 = 1;

/// The contents of `host.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    pub schema: u32,
    #[serde(default)]
    pub cpu: HostCpu,
    #[serde(default)]
    pub shutdown: HostShutdown,
    #[serde(default)]
    pub qemu: HostQemu,
}

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            schema: HOST_SCHEMA,
            cpu: HostCpu::default(),
            shutdown: HostShutdown::default(),
            qemu: HostQemu::default(),
        }
    }
}

/// QEMU for every VM that does not name its own.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostQemu {
    /// Absolute path of `qemu-system-x86_64`. A VM's own `[qemu] binary`
    /// wins over it; without either, kilnd's `--qemu` is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// QEMU's seccomp sandbox (`-sandbox`): on unless `false`. Turning it
    /// off is for troubleshooting, or for QEMU features that start other
    /// programs (`smb=`, tap scripts, `qemu-bridge-helper`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<bool>,
}

/// What happens to running VMs when the host shuts down.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostShutdown {
    /// How long guests get to shut down by themselves before they are
    /// stopped, e.g. `"2m"` or `"90s"`; at most 9 minutes.
    #[serde(default)]
    #[schema(value_type = String)]
    pub timeout: ShutdownTimeout,
}

/// A duration written as `"90s"` or `"2m"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownTimeout(pub std::time::Duration);

impl ShutdownTimeout {
    /// kilnd.service gives kilnd 10 minutes to stop; keep a margin.
    pub const MAX: std::time::Duration = std::time::Duration::from_secs(9 * 60);
}

impl Default for ShutdownTimeout {
    fn default() -> Self {
        ShutdownTimeout(std::time::Duration::from_secs(120))
    }
}

impl std::str::FromStr for ShutdownTimeout {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let t = s.trim();
        let (num, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len()));
        let n: u64 = num
            .parse()
            .map_err(|_| format!("「{t}」不是时长，应写成 \"90s\" 或 \"2m\""))?;
        let secs = match unit.trim() {
            "s" => n,
            "m" => n.saturating_mul(60),
            _ => return Err(format!("「{t}」不是时长，应写成 \"90s\" 或 \"2m\"")),
        };
        let d = std::time::Duration::from_secs(secs);
        if d.is_zero() || d > Self::MAX {
            return Err(format!("关机等待时间「{t}」应在 1 秒到 9 分钟之间"));
        }
        Ok(ShutdownTimeout(d))
    }
}

impl std::fmt::Display for ShutdownTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let secs = self.0.as_secs();
        if secs.is_multiple_of(60) {
            write!(f, "{}m", secs / 60)
        } else {
            write!(f, "{secs}s")
        }
    }
}

impl Serialize for ShutdownTimeout {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ShutdownTimeout {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostCpu {
    /// CPUs kept for the host: never given to a VM's vCPUs, and where the
    /// QEMU threads of exclusive VMs run.
    #[serde(default)]
    #[schema(value_type = String)]
    pub reserved: Reserved,
}

/// Which CPUs the host keeps.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Reserved {
    /// One physical core (with its SMT siblings) in each L3 cache domain:
    /// the lowest-numbered one.
    #[default]
    Auto,
    /// Exactly these CPUs.
    Cpus(CpuList),
}

impl Serialize for Reserved {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Reserved::Auto => s.serialize_str("auto"),
            Reserved::Cpus(l) => s.collect_str(l),
        }
    }
}

impl<'de> Deserialize<'de> for Reserved {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.trim() {
            "auto" => Ok(Reserved::Auto),
            other => other.parse().map(Reserved::Cpus).map_err(|e| {
                serde::de::Error::custom(format!("reserved 应为 auto 或 CPU 列表：{e}"))
            }),
        }
    }
}

/// Parses `host.toml`.
pub fn parse_host(text: &str) -> Result<HostConfig, SpecError> {
    let table: toml::Table = toml::from_str(text)
        .map_err(|e| SpecError::one("", e.to_string().trim_end().to_string()))?;
    match table.get("schema") {
        None => {
            return Err(SpecError::one(
                "schema",
                format!("缺少 schema 字段，当前版本应写 schema = {HOST_SCHEMA}"),
            ));
        }
        Some(toml::Value::Integer(n)) if *n == i64::from(HOST_SCHEMA) => {}
        Some(toml::Value::Integer(n)) if *n > i64::from(HOST_SCHEMA) => {
            return Err(SpecError::one(
                "schema",
                format!("这个文件来自更新版本的 Kiln（schema {n}），当前只支持到 {HOST_SCHEMA}"),
            ));
        }
        Some(_) => {
            return Err(SpecError::one(
                "schema",
                format!("schema 应为 {HOST_SCHEMA}"),
            ));
        }
    }
    let config: HostConfig = table
        .try_into()
        .map_err(|e: toml::de::Error| SpecError::one("", e.to_string().trim_end().to_string()))?;
    let mut issues = Vec::new();
    if let Reserved::Cpus(list) = &config.cpu.reserved
        && list.is_empty()
    {
        issues.push(Issue::new("cpu.reserved", "不能为空：宿主机至少要留一个核"));
    }
    if let Some(b) = &config.qemu.binary
        && !b.starts_with('/')
    {
        issues.push(Issue::new("qemu.binary", "要写完整路径，从 / 开始"));
    }
    if issues.is_empty() {
        Ok(config)
    } else {
        Err(SpecError { issues })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_defaults_lists_and_rejects_mistakes() {
        let c = parse_host("schema = 1").unwrap();
        assert_eq!(c.cpu.reserved, Reserved::Auto);
        let c = parse_host("schema = 1\n[cpu]\nreserved = \"0-1,16-17\"").unwrap();
        assert_eq!(c.cpu.reserved, Reserved::Cpus("0-1,16-17".parse().unwrap()));
        assert_eq!(c.shutdown.timeout.0, std::time::Duration::from_secs(120));
        let c = parse_host("schema = 1\n[shutdown]\ntimeout = \"90s\"").unwrap();
        assert_eq!(c.shutdown.timeout.0, std::time::Duration::from_secs(90));
        assert_eq!(c.shutdown.timeout.to_string(), "90s");
        let c = parse_host("schema = 1\n[qemu]\nbinary = \"/opt/q/qemu\"").unwrap();
        assert_eq!(c.qemu.binary.as_deref(), Some("/opt/q/qemu"));
        for (text, wants) in [
            ("[cpu]\nreserved = \"auto\"", "缺少 schema"),
            ("schema = 2", "更新版本"),
            ("schema = 1\n[cpu]\nreserved = \"x\"", "reserved 应为"),
            ("schema = 1\n[cpu]\nreserve = \"auto\"", "unknown field"),
            ("schema = 1\n[shutdown]\ntimeout = \"10m\"", "9 分钟"),
            ("schema = 1\n[shutdown]\ntimeout = \"2h\"", "不是时长"),
            ("schema = 1\n[shutdown]\ntimeout = \"0s\"", "1 秒"),
            ("schema = 1\n[qemu]\nbinary = \"qemu\"", "完整路径"),
        ] {
            let e = parse_host(text).unwrap_err().to_string();
            assert!(e.contains(wants), "{text}: {e}");
        }
    }
}
