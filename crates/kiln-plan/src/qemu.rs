//! The QEMU command line as structured data, so the plan can be inspected,
//! snapshot-tested and edited by plugins before it is rendered to argv.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use utoipa::ToSchema;

/// One `-flag [value]` pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Arg {
    /// Unique within the plan; what plugins refer to. QEMU device IDs are
    /// used as is; other kinds are prefixed (`netdev:net0`, `blockdev:disk0-file`)
    /// or named after the flag (`machine`, `cpu`).
    pub id: String,
    /// `-device`, `-machine`, …
    pub flag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub value: Option<Opts>,
    /// Who set it: `kiln`, `config` (from `qemu.extra_args`), `plugin:<name>`,
    /// or e.g. `kiln+plugin:<name>` when a plugin changed it. Kilnd works
    /// this out by comparing plans, so a plugin may leave it out or empty.
    #[serde(default)]
    pub source: String,
}

impl Arg {
    pub fn new(id: impl Into<String>, flag: &str, value: Option<Opts>) -> Self {
        Arg {
            id: id.into(),
            flag: flag.to_string(),
            value,
            source: "kiln".into(),
        }
    }
}

/// A comma-separated QEMU option string: `driver,key=value,…`. Two are
/// equal when QEMU gets the same text: `head("a=b")` and `parse("a=b")`
/// are, so a plan read back from JSON equals the one written.
#[derive(Debug, Clone, Default)]
pub struct Opts(pub Vec<Opt>);

impl PartialEq for Opts {
    fn eq(&self, other: &Self) -> bool {
        self.to_string() == other.to_string()
    }
}

impl Eq for Opts {}

/// One option: `key=value`, or a bare value such as a driver name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opt {
    pub key: Option<String>,
    pub value: String,
}

impl Opts {
    /// Starts with a bare value: `Opts::head("virtio-net-pci")`.
    pub fn head(v: impl Into<String>) -> Self {
        Opts(vec![Opt {
            key: None,
            value: v.into(),
        }])
    }

    pub fn empty() -> Self {
        Opts(Vec::new())
    }

    /// Appends `key=value`.
    pub fn kv(mut self, k: &str, v: impl ToString) -> Self {
        self.0.push(Opt {
            key: Some(k.to_string()),
            value: v.to_string(),
        });
        self
    }

    /// Appends `key=value` when `v` is `Some`.
    pub fn kv_opt(self, k: &str, v: Option<impl ToString>) -> Self {
        match v {
            Some(v) => self.kv(k, v),
            None => self,
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|o| o.key.as_deref() == Some(key))
            .map(|o| o.value.as_str())
    }

    /// Replaces the first `key=` or appends it.
    pub fn set(&mut self, key: &str, value: &str) {
        match self.0.iter_mut().find(|o| o.key.as_deref() == Some(key)) {
            Some(o) => o.value = value.to_string(),
            None => self.0.push(Opt {
                key: Some(key.to_string()),
                value: value.to_string(),
            }),
        }
    }

    /// Removes every `key=`; returns whether any was there.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|o| o.key.as_deref() != Some(key));
        before != self.0.len()
    }

    /// Parses QEMU syntax; `,,` is a literal comma.
    pub fn parse(s: &str) -> Opts {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == ',' {
                if chars.peek() == Some(&',') {
                    chars.next();
                    cur.push(',');
                } else {
                    parts.push(std::mem::take(&mut cur));
                }
            } else {
                cur.push(c);
            }
        }
        parts.push(cur);
        Opts(
            parts
                .into_iter()
                .map(|p| match p.split_once('=') {
                    Some((k, v)) => Opt {
                        key: Some(k.to_string()),
                        value: v.to_string(),
                    },
                    None => Opt {
                        key: None,
                        value: p,
                    },
                })
                .collect(),
        )
    }
}

impl fmt::Display for Opts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, o) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            if let Some(k) = &o.key {
                write!(f, "{k}=")?;
            }
            f.write_str(&o.value.replace(',', ",,"))?;
        }
        Ok(())
    }
}

impl Serialize for Opts {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Opts {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Opts::parse(&String::deserialize(d)?))
    }
}

/// Renders arguments to argv, binary first.
pub fn render(binary: &str, args: &[Arg]) -> Vec<String> {
    let mut argv = vec![binary.to_string()];
    for a in args {
        argv.push(a.flag.clone());
        if let Some(v) = &a.value {
            argv.push(v.to_string());
        }
    }
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_commas_in_values() {
        let o = Opts::head("usb-host").kv("product", "A, B").kv("port", 1);
        assert_eq!(o.to_string(), "usb-host,product=A,, B,port=1");
        assert_eq!(Opts::parse(&o.to_string()), o);
    }

    #[test]
    fn set_and_remove() {
        let mut o = Opts::parse("host,migratable=off,kvm=on");
        o.set("kvm", "off");
        o.set("new", "1");
        assert!(o.remove("migratable"));
        assert!(!o.remove("missing"));
        assert_eq!(o.to_string(), "host,kvm=off,new=1");
        assert_eq!(o.get("new"), Some("1"));
    }
}

#[cfg(test)]
mod round_trip {
    use super::*;

    #[test]
    fn a_plan_read_back_is_equal() {
        let a = Arg::new(
            "global:x",
            "-global",
            Some(Opts::head("kvm-pit.lost_tick_policy=discard")),
        );
        let back: Arg = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
        let comma = Opts::head("a,b").kv("k", "c,d");
        let back: Opts = serde_json::from_str(&serde_json::to_string(&comma).unwrap()).unwrap();
        assert_eq!(back, comma);
    }
}
