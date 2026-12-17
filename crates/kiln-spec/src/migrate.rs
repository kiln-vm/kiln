//! Schema versions. Every file carries `schema = N`; a file written by an
//! older Kiln is upgraded step by step before it is deserialized, and a file
//! from a newer Kiln is refused rather than half-understood.
//!
//! Migrations edit the document itself (`toml_edit`), so the comments and
//! layout the user wrote survive an upgrade.

use toml_edit::{DocumentMut, Item, Key, Table, value};

use crate::SpecError;
use crate::model::CURRENT_SCHEMA;

/// Upgrades a file from schema `from` to `from + 1`.
pub struct Migration {
    pub from: u32,
    pub apply: fn(&mut DocumentMut) -> Result<(), String>,
}

/// The upgrade steps, in order; each later schema adds one entry here.
const MIGRATIONS: &[Migration] = &[Migration {
    from: 1,
    apply: schema_2,
}];

/// Schema 2:
/// - CPUs are allocated by the host: `cpu.pin = "auto"` became
///   `"exclusive"` (whole free cores of its own, picked when the VM starts);
/// - switches with an automatic setting take `"on"`, `"off"` or `"auto"`:
///   `firmware.secure_boot`, `tpm.enable`, `hyperv.enable`;
/// - `[tuning]` is split by domain: its CPU keys move to `[cpu]`
///   (`cpu_performance` → `performance`, `cpu_pm` → `guest_pm`) and
///   `halt_poll_ns` to `[kvm]`.
fn schema_2(doc: &mut DocumentMut) -> Result<(), String> {
    pin_auto_is_exclusive(doc)?;
    for (section, key) in [
        ("firmware", "secure_boot"),
        ("tpm", "enable"),
        ("hyperv", "enable"),
    ] {
        if let Some(item) = doc.get_mut(section).and_then(|t| t.get_mut(key))
            && let Some(b) = item.as_bool()
        {
            replace_keeping_decor(item, if b { "on" } else { "off" });
        }
    }
    split_tuning(doc)
}

fn replace_keeping_decor(item: &mut Item, new: &str) {
    let decor = item.as_value().map(|v| v.decor().clone());
    *item = value(new);
    if let (Some(decor), Some(v)) = (decor, item.as_value_mut()) {
        *v.decor_mut() = decor;
    }
}

fn split_tuning(doc: &mut DocumentMut) -> Result<(), String> {
    let Some(tuning) = doc.remove("tuning") else {
        return Ok(());
    };
    let Item::Table(mut tuning) = tuning else {
        return Err("tuning 应该是一节（[tuning]）".into());
    };
    let keys: Vec<String> = tuning.iter().map(|(k, _)| k.to_string()).collect();
    for name in keys {
        let (key, item) = tuning.remove_entry(&name).expect("listed above");
        let (section, new_name) = match name.as_str() {
            "isolate_host" | "migrate_irqs" | "vcpu_nice" => ("cpu", name.as_str()),
            "cpu_performance" => ("cpu", "performance"),
            "cpu_pm" => ("cpu", "guest_pm"),
            "halt_poll_ns" => ("kvm", "halt_poll_ns"),
            // Unknown keys are reported by validation, under [tuning].
            _ => ("tuning", name.as_str()),
        };
        let target = doc
            .entry(section)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| format!("{section} 应该是一节（[{section}]）"))?;
        let new_key = Key::new(new_name).with_leaf_decor(key.leaf_decor().clone());
        target.insert_formatted(&new_key, item);
    }
    Ok(())
}

fn pin_auto_is_exclusive(doc: &mut DocumentMut) -> Result<(), String> {
    if let Some(pin) = doc.get_mut("cpu").and_then(|c| c.get_mut("pin"))
        && pin.as_str() == Some("auto")
    {
        let decor = pin.as_value().map(|v| v.decor().clone());
        *pin = value("exclusive");
        if let (Some(decor), Some(v)) = (decor, pin.as_value_mut()) {
            *v.decor_mut() = decor;
        }
    }
    Ok(())
}

/// Brings a configuration file up to the current schema, keeping its
/// comments; returns the upgraded text.
pub fn migrate_text(text: &str) -> Result<String, SpecError> {
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| SpecError::one("", e.to_string().trim_end()))?;
    migrate_with(&mut doc, CURRENT_SCHEMA, MIGRATIONS)?;
    Ok(doc.to_string())
}

/// Brings `doc` up to schema `current` using `migrations`.
pub fn migrate_with(
    doc: &mut DocumentMut,
    current: u32,
    migrations: &[Migration],
) -> Result<(), SpecError> {
    let mut version = match doc.get("schema").map(|i| i.as_integer()) {
        None => {
            return Err(SpecError::one(
                "schema",
                format!("缺少 schema 字段，当前版本应写 schema = {current}"),
            ));
        }
        Some(Some(n)) if n >= 1 => n as u64,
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
        (step.apply)(doc)
            .map_err(|e| SpecError::one("schema", format!("从 schema {version} 升级失败：{e}")))?;
        version += 1;
        let item: &mut Item = &mut doc["schema"];
        let decor = item.as_value().map(|v| v.decor().clone());
        *item = value(version as i64);
        if let (Some(decor), Some(v)) = (decor, item.as_value_mut()) {
            *v.decor_mut() = decor;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_2_splits_tuning_and_spells_out_switches() {
        let old = "schema = 1\nname = \"w\"\n\n[cpu]\ncores = 4\n\n[memory]\nsize = \"1G\"\n\n[firmware]\nsecure_boot = false # 不要安全启动\n\n[tpm]\nenable = true\n\n[tuning]\n# 隔离宿主机\nisolate_host = true\ncpu_performance = true\ncpu_pm = true\nhalt_poll_ns = 50000 # 轮询\nvcpu_nice = -10\n";
        let new: DocumentMut = migrate_text(old).unwrap().parse().unwrap();
        let text = new.to_string();
        assert!(new.get("tuning").is_none(), "{text}");
        assert_eq!(new["cpu"]["isolate_host"].as_bool(), Some(true));
        assert_eq!(new["cpu"]["performance"].as_bool(), Some(true));
        assert_eq!(new["cpu"]["guest_pm"].as_bool(), Some(true));
        assert_eq!(new["cpu"]["vcpu_nice"].as_integer(), Some(-10));
        assert_eq!(new["kvm"]["halt_poll_ns"].as_integer(), Some(50000));
        assert_eq!(new["firmware"]["secure_boot"].as_str(), Some("off"));
        assert_eq!(new["tpm"]["enable"].as_str(), Some("on"));
        assert!(text.contains("# 隔离宿主机\nisolate_host = true"), "{text}");
        assert!(text.contains("halt_poll_ns = 50000 # 轮询"), "{text}");
        assert!(
            text.contains("secure_boot = \"off\" # 不要安全启动"),
            "{text}"
        );
        crate::parse(&text).unwrap();
    }

    fn rename_ram(doc: &mut DocumentMut) -> Result<(), String> {
        let ram = doc.remove("ram").ok_or("缺少 ram")?;
        let mut mem = toml_edit::Table::new();
        mem.insert("size", ram);
        doc.insert("memory", Item::Table(mem));
        Ok(())
    }

    fn noop(_: &mut DocumentMut) -> Result<(), String> {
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

    fn doc(text: &str) -> DocumentMut {
        text.parse().unwrap()
    }

    #[test]
    fn upgrades_step_by_step() {
        let mut d = doc("schema = 1\nram = \"4G\"");
        migrate_with(&mut d, 3, STEPS).unwrap();
        assert_eq!(d["schema"].as_integer(), Some(3));
        assert_eq!(d["memory"]["size"].as_str(), Some("4G"));
    }

    #[test]
    fn refuses_newer_and_missing_versions() {
        let e = migrate_with(&mut doc("schema = 9"), 3, STEPS).unwrap_err();
        assert!(e.to_string().contains("更新版本"));
        assert!(migrate_with(&mut doc("name = \"x\""), 3, STEPS).is_err());
    }

    #[test]
    fn reports_failed_step() {
        let e = migrate_with(&mut doc("schema = 1"), 3, STEPS).unwrap_err();
        assert!(e.to_string().contains("缺少 ram"));
    }

    #[test]
    fn schema_2_pin_auto_is_the_default() {
        let spec = crate::parse(
            "schema = 2\nname = \"a\"\n[cpu]\ncores = 2\npin = \"auto\"\n[memory]\nsize = \"1G\"\n",
        )
        .unwrap();
        assert_eq!(spec.cpu.pin, crate::Pinning::Exclusive);
    }

    #[test]
    fn schema_1_pin_auto_becomes_exclusive_keeping_comments() {
        let text = "# line 3 HMI\nschema = 1  # format\n[cpu]\npin = \"auto\"  # let Kiln choose\n";
        assert_eq!(
            migrate_text(text).unwrap(),
            "# line 3 HMI\nschema = 2  # format\n[cpu]\npin = \"exclusive\"  # let Kiln choose\n"
        );
        let list = migrate_text("schema = 1\n[cpu]\npin = \"0-3\"\n").unwrap();
        assert_eq!(list, "schema = 2\n[cpu]\npin = \"0-3\"\n");
    }
}
