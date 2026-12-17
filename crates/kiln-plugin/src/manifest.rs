//! `plugin.toml`: what a plugin is and how to run it.

use std::path::{Component, Path};

use kiln_plan::PLAN_VERSION;
use serde::{Deserialize, Serialize};

pub const MANIFEST_FILE: &str = "plugin.toml";
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Same as the plugin's directory name and the `name` in VM configs.
    pub name: String,
    pub version: String,
    /// The plan format the plugin reads and writes.
    pub plan_version: u32,
    /// Executable to run, relative to the plugin directory.
    pub entry: String,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let m: Manifest =
            toml::from_str(text).map_err(|e| format!("{MANIFEST_FILE} 格式错误：{e}"))?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<(), String> {
        if !kiln_spec::valid_name(&self.name) {
            return Err(format!(
                "插件名「{}」无效：只能用小写字母、数字、- 和 _",
                self.name
            ));
        }
        if self.version.is_empty()
            || self.version.len() > 64
            || self.version.chars().any(char::is_control)
        {
            return Err("version 不能为空，且不超过 64 个字符".into());
        }
        if self.plan_version != PLAN_VERSION {
            return Err(format!(
                "插件使用计划格式 v{}，这个版本的 Kiln 使用 v{PLAN_VERSION}",
                self.plan_version
            ));
        }
        let entry = Path::new(&self.entry);
        if self.entry.is_empty()
            || !entry
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(format!("entry「{}」必须是插件目录内的相对路径", self.entry));
        }
        if !(100..=MAX_TIMEOUT_MS).contains(&self.timeout_ms) {
            return Err(format!("timeout_ms 必须在 100 到 {MAX_TIMEOUT_MS} 之间"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_checks() {
        let m = Manifest::parse(
            "name = \"asset-tag\"\nversion = \"1.0.0\"\nplan_version = 1\nentry = \"asset-tag\"\n",
        )
        .unwrap();
        assert_eq!(m.timeout_ms, DEFAULT_TIMEOUT_MS);
        for (text, expect) in [
            (
                "name = \"A\"\nversion = \"1\"\nplan_version = 1\nentry = \"x\"",
                "插件名",
            ),
            (
                "name = \"a\"\nversion = \"1\"\nplan_version = 9\nentry = \"x\"",
                "v9",
            ),
            (
                "name = \"a\"\nversion = \"1\"\nplan_version = 1\nentry = \"../x\"",
                "相对路径",
            ),
            (
                "name = \"a\"\nversion = \"1\"\nplan_version = 1\nentry = \"/bin/sh\"",
                "相对路径",
            ),
            (
                "name = \"a\"\nversion = \"1\"\nplan_version = 1\nentry = \"x\"\ntimeout_ms = 0",
                "timeout_ms",
            ),
            (
                "name = \"a\"\nversion = \"1\"\nplan_version = 1\nentry = \"x\"\nnet = true",
                "格式错误",
            ),
        ] {
            let e = Manifest::parse(text).unwrap_err();
            assert!(e.contains(expect), "{expect}: {e}");
        }
    }
}
