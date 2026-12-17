//! Settings that can change while a VM runs: where its threads run, their
//! priority, and host tuning. Everything else needs a restart.

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

use crate::{CpuList, Pinning, SpecError, VmSpec};

/// Changes to a running VM. A field left out stays as it is; for the
/// optional settings `null` goes back to the default.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Tune {
    /// `cpu.pin`: `exclusive`, `shared`, `none` or a host CPU list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub pin: Option<Pinning>,
    /// `cpu.emulator_cpus`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>, nullable)]
    pub emulator_cpus: Option<Option<CpuList>>,
    /// `cpu.iothread_cpus`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>, nullable)]
    pub iothread_cpus: Option<Option<CpuList>>,
    /// `cpu.vcpu_nice`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<i32>, nullable)]
    pub vcpu_nice: Option<Option<i32>>,
    /// `cpu.isolate_host`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolate_host: Option<bool>,
    /// `cpu.migrate_irqs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrate_irqs: Option<bool>,
    /// `cpu.performance`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performance: Option<bool>,
    /// `kvm.halt_poll_ns`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<u32>, nullable)]
    pub halt_poll_ns: Option<Option<u32>>,
}

/// A field that is present, `null` included.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl Tune {
    pub fn is_empty(&self) -> bool {
        *self == Tune::default()
    }

    /// `spec` with these changes, checked like a configuration file.
    pub fn apply(&self, spec: &VmSpec) -> Result<VmSpec, SpecError> {
        let mut s = spec.clone();
        let c = &mut s.cpu;
        if let Some(v) = &self.pin {
            c.pin = v.clone();
        }
        if let Some(v) = &self.emulator_cpus {
            c.emulator_cpus = v.clone();
        }
        if let Some(v) = &self.iothread_cpus {
            c.iothread_cpus = v.clone();
        }
        if let Some(v) = self.vcpu_nice {
            c.vcpu_nice = v;
        }
        if let Some(v) = self.isolate_host {
            c.isolate_host = v;
        }
        if let Some(v) = self.migrate_irqs {
            c.migrate_irqs = v;
        }
        if let Some(v) = self.performance {
            c.performance = v;
        }
        if let Some(v) = self.halt_poll_ns {
            s.kvm.halt_poll_ns = v;
        }
        let issues = crate::validate::validate(&s);
        if issues.is_empty() {
            Ok(s)
        } else {
            Err(SpecError { issues })
        }
    }

    /// Writes these changes into a configuration file, keeping the rest of
    /// it, comments included. A setting going back to its default is
    /// removed. The file is migrated to the current schema first.
    pub fn write_into(&self, text: &str) -> Result<String, SpecError> {
        let text = crate::migrate_text(text)?;
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e: toml_edit::TomlError| SpecError::one("", e.to_string().trim_end()))?;
        let mut set = |table: &str, key: &str, value: Option<toml_edit::Value>| {
            match value {
                Some(v) => {
                    let t = doc
                        .entry(table)
                        .or_insert_with(toml_edit::table)
                        .as_table_like_mut();
                    match t {
                        Some(t) => match t.get_mut(key) {
                            // Keep the comments and spacing around it.
                            Some(item) if item.is_value() => {
                                let old = item.as_value().unwrap().decor().clone();
                                let mut v = v;
                                *v.decor_mut() = old;
                                *item = toml_edit::Item::Value(v);
                            }
                            _ => {
                                t.insert(key, toml_edit::Item::Value(v));
                            }
                        },
                        None => return Err(SpecError::one(table, format!("{table} 不是一个表"))),
                    }
                }
                None => {
                    if let Some(t) = doc.get_mut(table).and_then(|t| t.as_table_like_mut()) {
                        t.remove(key);
                    }
                }
            }
            Ok(())
        };
        let s = |v: String| Some(toml_edit::Value::from(v));
        let b = |v: bool| v.then(|| toml_edit::Value::from(true));
        if let Some(v) = &self.pin {
            set(
                "cpu",
                "pin",
                match v {
                    Pinning::Exclusive => None,
                    other => s(pin_text(other)),
                },
            )?;
        }
        if let Some(v) = &self.emulator_cpus {
            set(
                "cpu",
                "emulator_cpus",
                v.as_ref().and_then(|l| s(l.to_string())),
            )?;
        }
        if let Some(v) = &self.iothread_cpus {
            set(
                "cpu",
                "iothread_cpus",
                v.as_ref().and_then(|l| s(l.to_string())),
            )?;
        }
        if let Some(v) = self.vcpu_nice {
            set("cpu", "vcpu_nice", v.map(|n| i64::from(n).into()))?;
        }
        if let Some(v) = self.isolate_host {
            set("cpu", "isolate_host", b(v))?;
        }
        if let Some(v) = self.migrate_irqs {
            set("cpu", "migrate_irqs", b(v))?;
        }
        if let Some(v) = self.performance {
            set("cpu", "performance", b(v))?;
        }
        if let Some(v) = self.halt_poll_ns {
            set("kvm", "halt_poll_ns", v.map(|n| i64::from(n).into()))?;
            if doc
                .get("kvm")
                .and_then(|t| t.as_table_like())
                .is_some_and(|t| t.is_empty())
            {
                doc.remove("kvm");
            }
        }
        let out = doc.to_string();
        crate::parse(&out)?;
        Ok(out)
    }
}

fn pin_text(p: &Pinning) -> String {
    match serde_json::to_value(p) {
        Ok(serde_json::Value::String(s)) => s,
        _ => unreachable!("a pinning serializes to a string"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"schema = 2
name = "w"

[cpu]
cores = 2
# Where the vCPUs run.
pin = "exclusive"  # whole cores
vcpu_nice = -5

[memory]
size = "2G"

[kvm]
halt_poll_ns = 50000
"#;

    #[test]
    fn changes_are_written_with_comments_kept() {
        let tune: Tune = serde_json::from_str(
            r#"{"pin": "4,12", "vcpu_nice": null, "isolate_host": true, "halt_poll_ns": null}"#,
        )
        .unwrap();
        let out = tune.write_into(TEXT).unwrap();
        assert!(
            out.contains("# Where the vCPUs run.\npin = \"4,12\"  # whole cores\n"),
            "{out}"
        );
        assert!(!out.contains("vcpu_nice"), "{out}");
        assert!(out.contains("isolate_host = true"), "{out}");
        assert!(!out.contains("[kvm]"), "{out}");

        let spec = crate::parse(TEXT).unwrap();
        let tuned = tune.apply(&spec).unwrap();
        assert_eq!(crate::parse(&out).unwrap(), tuned);
        assert_eq!(tuned.cpu.vcpu_nice, None);
        assert_eq!(tuned.kvm.halt_poll_ns, None);

        // Left out means unchanged; the default pin is removed.
        let back: Tune = serde_json::from_str(r#"{"pin": "exclusive"}"#).unwrap();
        let out = back.write_into(&out).unwrap();
        assert!(!out.contains("pin ="), "{out}");
        assert!(out.contains("isolate_host = true"), "{out}");
    }

    #[test]
    fn bad_values_are_refused() {
        let spec = crate::parse(TEXT).unwrap();
        let tune: Tune = serde_json::from_str(r#"{"vcpu_nice": 40}"#).unwrap();
        let e = tune.apply(&spec).unwrap_err();
        assert!(e.to_string().contains("vcpu_nice"), "{e}");
        assert!(tune.write_into(TEXT).is_err());
        assert!(serde_json::from_str::<Tune>(r#"{"memory": 1}"#).is_err());
    }
}
