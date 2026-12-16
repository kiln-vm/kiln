//! Schema versions. Every file carries `schema = N`; a file written by an
//! older Kiln is upgraded step by step before it is deserialized, and a file
//! from a newer Kiln is refused rather than half-understood.

use crate::SpecError;
use crate::model::CURRENT_SCHEMA;

/// Upgrades a file from schema `from` to `from + 1`.
pub struct Migration {
    pub from: u32,
    pub apply: fn(&mut toml::Table) -> Result<(), String>,
}

/// The upgrade steps, in order. Schema 1 is the first, so there are none
/// yet; each later schema adds one entry here.
const MIGRATIONS: &[Migration] = &[];

pub(crate) fn migrate(table: toml::Table) -> Result<toml::Table, SpecError> {
    migrate_with(table, CURRENT_SCHEMA, MIGRATIONS)
}

/// Brings `table` up to schema `current` using `migrations`.
pub fn migrate_with(
    mut table: toml::Table,
    current: u32,
    migrations: &[Migration],
) -> Result<toml::Table, SpecError> {
    let mut version = match table.get("schema") {
        None => {
            return Err(SpecError::one(
                "schema",
                format!("缺少 schema 字段，当前版本应写 schema = {current}"),
            ));
        }
        Some(toml::Value::Integer(n)) if *n >= 1 => *n as u64,
        Some(_) => return Err(SpecError::one("schema", "schema 应为正整数")),
    };
    if version > u64::from(current) {
        return Err(SpecError::one(
            "schema",
            format!("这个文件来自更新版本的 Kiln（schema {version}），当前只支持到 {current}"),
        ));
    }
    while version < u64::from(current) {
        let step = migrations
            .iter()
            .find(|m| u64::from(m.from) == version)
            .ok_or_else(|| {
                SpecError::one("schema", format!("没有从 schema {version} 升级的方法"))
            })?;
        (step.apply)(&mut table)
            .map_err(|e| SpecError::one("schema", format!("从 schema {version} 升级失败：{e}")))?;
        version += 1;
        table.insert("schema".into(), toml::Value::Integer(version as i64));
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rename_ram(t: &mut toml::Table) -> Result<(), String> {
        let ram = t.remove("ram").ok_or("缺少 ram")?;
        let mut mem = toml::Table::new();
        mem.insert("size".into(), ram);
        t.insert("memory".into(), toml::Value::Table(mem));
        Ok(())
    }

    fn noop(_: &mut toml::Table) -> Result<(), String> {
        Ok(())
    }

    const STEPS: &[Migration] = &[
        Migration {
            from: 1,
            apply: rename_ram,
        },
        Migration {
            from: 2,
            apply: noop,
        },
    ];

    #[test]
    fn upgrades_step_by_step() {
        let t: toml::Table = toml::from_str("schema = 1\nram = \"4G\"").unwrap();
        let t = migrate_with(t, 3, STEPS).unwrap();
        assert_eq!(t["schema"].as_integer(), Some(3));
        assert_eq!(t["memory"]["size"].as_str(), Some("4G"));
    }

    #[test]
    fn refuses_newer_and_missing_versions() {
        let newer: toml::Table = toml::from_str("schema = 9").unwrap();
        assert!(
            migrate_with(newer, 3, STEPS)
                .unwrap_err()
                .to_string()
                .contains("更新版本")
        );
        let none: toml::Table = toml::from_str("name = \"x\"").unwrap();
        assert!(migrate_with(none, 3, STEPS).is_err());
    }

    #[test]
    fn reports_failed_step() {
        let t: toml::Table = toml::from_str("schema = 1").unwrap();
        assert!(
            migrate_with(t, 3, STEPS)
                .unwrap_err()
                .to_string()
                .contains("缺少 ram")
        );
    }
}
