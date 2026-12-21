//! The QEMU command line as structured data, so the plan can be inspected,
//! snapshot-tested and edited by plugins before it is rendered to argv.
//!
//! An option value is either text or a reference to one of the plan's
//! resources, written `@{id}` and only as a whole value: `filename=@{image:disk0}`.
//! The executor replaces references with what it delivered (an fd set, a
//! path). Text that starts with `@` followed by `{` is written with one
//! more `@` (`@@{`), so it never reads as a reference.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use utoipa::ToSchema;

use crate::ResourceId;
pub use kiln_spec::{BadFlag, Flag};

/// One `-flag [value]` pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Arg {
    /// Unique within the plan; what plugins refer to. QEMU device IDs are
    /// used as is; other kinds are prefixed (`netdev:net0`, `blockdev:disk0-file`)
    /// or named after the flag (`machine`, `cpu`).
    pub id: String,
    /// `-device`, `-machine`, …; `--device` is read as `-device`.
    #[schema(value_type = String)]
    pub flag: Flag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub value: Option<Opts>,
    /// Who set it: `kiln`, `config` (from `qemu.extra_args`), `plugin:<name>`,
    /// or e.g. `kiln+plugin:<name>` when a plugin changed it. Kilnd works
    /// this out by comparing plans, so a plugin may leave it out or empty.
    #[serde(default)]
    #[schema(value_type = String)]
    pub source: crate::Sources,
}

impl Arg {
    /// An argument with one of Kiln's own flags, which must be valid.
    pub fn new(id: impl Into<String>, flag: &str, value: Option<Opts>) -> Self {
        let flag = Flag::new(flag).expect("Kiln's own flags are valid");
        Arg::with_flag(id, flag, value)
    }

    pub fn with_flag(id: impl Into<String>, flag: Flag, value: Option<Opts>) -> Self {
        Arg {
            id: id.into(),
            flag,
            value,
            source: crate::ArgSource::Kiln.into(),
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
    pub value: OptValue,
}

/// The value of an option.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum OptValue {
    Text(String),
    /// A resource of the plan, by ID.
    Resource(ResourceId),
}

/// A value that starts like a reference (`@{`) but is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadReference {
    /// The value as written.
    pub value: String,
}

impl fmt::Display for BadReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "「{}」以 @{{ 开头，却不是一个完整的资源引用：引用要写成整个值 @{{ID}}，ID 只能用字母、数字和 . _ - :，不能以 . 开头，最长 {} 个字符；要写以 @{{ 开头的文字，多加一个 @",
            self.value,
            ResourceId::MAX_LEN
        )
    }
}

impl std::error::Error for BadReference {}

impl OptValue {
    /// Reads the written form: `@{id}` is a reference, `@@{…}` text
    /// starting with `@{`. Anything else that starts with `@{` is an
    /// error, never text that looks like a reference.
    pub fn parse(s: &str) -> Result<OptValue, BadReference> {
        if escaped(s) {
            return Ok(OptValue::Text(s[1..].to_string()));
        }
        if let Some(rest) = s.strip_prefix("@{") {
            return rest
                .strip_suffix('}')
                .and_then(|id| ResourceId::new(id).ok())
                .map(OptValue::Resource)
                .ok_or_else(|| BadReference {
                    value: s.to_string(),
                });
        }
        Ok(OptValue::Text(s.to_string()))
    }

    /// The text, `None` for a reference.
    pub fn text(&self) -> Option<&str> {
        match self {
            OptValue::Text(t) => Some(t),
            OptValue::Resource(_) => None,
        }
    }

    /// The resource it refers to.
    pub fn resource(&self) -> Option<&ResourceId> {
        match self {
            OptValue::Resource(id) => Some(id),
            OptValue::Text(_) => None,
        }
    }
}

/// `@` repeated at least twice, then `{`: text that needs one `@` taken off.
fn escaped(s: &str) -> bool {
    let ats = s.bytes().take_while(|b| *b == b'@').count();
    ats >= 2 && s.as_bytes().get(ats) == Some(&b'{')
}

impl fmt::Display for OptValue {
    /// The written form; see [`OptValue::parse`].
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OptValue::Resource(id) => write!(f, "@{{{id}}}"),
            OptValue::Text(t) => {
                let ats = t.bytes().take_while(|b| *b == b'@').count();
                if ats >= 1 && t.as_bytes().get(ats) == Some(&b'{') {
                    f.write_str("@")?;
                }
                f.write_str(t)
            }
        }
    }
}

impl From<String> for OptValue {
    fn from(s: String) -> Self {
        OptValue::Text(s)
    }
}

impl From<&str> for OptValue {
    fn from(s: &str) -> Self {
        OptValue::Text(s.to_string())
    }
}

impl From<&String> for OptValue {
    fn from(s: &String) -> Self {
        OptValue::Text(s.clone())
    }
}

impl Opts {
    /// Starts with a bare value: `Opts::head("virtio-net-pci")`.
    pub fn head(v: impl Into<String>) -> Self {
        Opts(vec![Opt {
            key: None,
            value: OptValue::Text(v.into()),
        }])
    }

    /// Starts with a reference to resource `id`.
    pub fn head_ref(id: ResourceId) -> Self {
        Opts(vec![Opt {
            key: None,
            value: OptValue::Resource(id),
        }])
    }

    pub fn empty() -> Self {
        Opts(Vec::new())
    }

    /// Appends `key=value`.
    pub fn kv(mut self, k: &str, v: impl ToString) -> Self {
        self.0.push(Opt {
            key: Some(k.to_string()),
            value: OptValue::Text(v.to_string()),
        });
        self
    }

    /// Appends `key=@{id}`: a reference to resource `id`.
    pub fn kv_ref(mut self, k: &str, id: ResourceId) -> Self {
        self.0.push(Opt {
            key: Some(k.to_string()),
            value: OptValue::Resource(id),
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

    /// The text of the first `key=`; `None` when missing or a reference.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.value(key).and_then(OptValue::text)
    }

    /// The value of the first `key=`.
    pub fn value(&self, key: &str) -> Option<&OptValue> {
        self.0
            .iter()
            .find(|o| o.key.as_deref() == Some(key))
            .map(|o| &o.value)
    }

    /// The bare first value, such as a driver name.
    pub fn first(&self) -> Option<&OptValue> {
        self.0.first().filter(|o| o.key.is_none()).map(|o| &o.value)
    }

    /// Every resource referred to.
    pub fn resources(&self) -> impl Iterator<Item = &ResourceId> {
        self.0.iter().filter_map(|o| o.value.resource())
    }

    /// Replaces the first `key=` or appends it.
    pub fn set(&mut self, key: &str, value: impl Into<OptValue>) {
        let value = value.into();
        match self.0.iter_mut().find(|o| o.key.as_deref() == Some(key)) {
            Some(o) => o.value = value,
            None => self.0.push(Opt {
                key: Some(key.to_string()),
                value,
            }),
        }
    }

    /// Removes every `key=`; returns whether any was there.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|o| o.key.as_deref() != Some(key));
        before != self.0.len()
    }

    /// Parses QEMU syntax; `,,` is a literal comma. Fails on a value that
    /// starts like a reference but is not one.
    pub fn parse(s: &str) -> Result<Opts, BadReference> {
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
        parts
            .into_iter()
            .map(|p| {
                Ok(match p.split_once('=') {
                    Some((k, v)) => Opt {
                        key: Some(k.to_string()),
                        value: OptValue::parse(v)?,
                    },
                    None => Opt {
                        key: None,
                        value: OptValue::parse(&p)?,
                    },
                })
            })
            .collect::<Result<_, _>>()
            .map(Opts)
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
            f.write_str(&o.value.to_string().replace(',', ",,"))?;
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
        Opts::parse(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// Renders arguments to argv, binary first, with each reference replaced
/// by `deliver(id)`. Fails with the first ID `deliver` does not know.
pub fn render(
    binary: &str,
    args: &[Arg],
    deliver: &dyn Fn(&ResourceId) -> Option<String>,
) -> Result<Vec<String>, RenderError> {
    let mut argv = vec![binary.to_string()];
    for a in args {
        argv.push(a.flag.to_string());
        if let Some(v) = &a.value {
            argv.push(render_opts(v, deliver)?);
        }
    }
    Ok(argv)
}

/// A reference [`render`] had no value for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderError {
    pub resource: ResourceId,
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "资源 @{{{}}} 没有可写进参数的值", self.resource)
    }
}

impl std::error::Error for RenderError {}

/// One option list as text, references replaced by `deliver(id)`.
pub fn render_opts(
    v: &Opts,
    deliver: &dyn Fn(&ResourceId) -> Option<String>,
) -> Result<String, RenderError> {
    let mut out = Opts::empty();
    for o in &v.0 {
        let value = match &o.value {
            OptValue::Text(t) => t.clone(),
            OptValue::Resource(id) => deliver(id).ok_or_else(|| RenderError {
                resource: id.clone(),
            })?,
        };
        out.0.push(Opt {
            key: o.key.clone(),
            value: OptValue::Text(value),
        });
    }
    // Delivered values are plain text: escape only commas, as QEMU reads them.
    Ok(out
        .0
        .iter()
        .map(|o| {
            let text = o.value.text().unwrap_or_default().replace(',', ",,");
            match &o.key {
                Some(k) => format!("{k}={text}"),
                None => text,
            }
        })
        .collect::<Vec<_>>()
        .join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_commas_in_values() {
        let o = Opts::head("usb-host").kv("product", "A, B").kv("port", 1);
        assert_eq!(o.to_string(), "usb-host,product=A,, B,port=1");
        assert_eq!(Opts::parse(&o.to_string()), Ok(o));
    }

    #[test]
    fn set_and_remove() {
        let mut o = Opts::parse("host,migratable=off,kvm=on").unwrap();
        o.set("kvm", "off");
        o.set("new", "1");
        assert!(o.remove("migratable"));
        assert!(!o.remove("missing"));
        assert_eq!(o.to_string(), "host,kvm=off,new=1");
        assert_eq!(o.get("new"), Some("1"));
    }

    #[test]
    fn references_are_whole_values_and_text_can_escape_them() {
        let o = Opts::parse("file,filename=@{image:disk0},x=@@{y},z=a@{b}").unwrap();
        assert_eq!(
            o.value("filename"),
            Some(&OptValue::Resource(ResourceId::new("image:disk0").unwrap()))
        );
        assert_eq!(o.get("x"), Some("@{y}"));
        assert_eq!(o.get("z"), Some("a@{b}"));
        let text = Opts::empty().kv("a", "@{b}").kv("c", "@@{d}");
        assert_eq!(text.to_string(), "a=@@{b},c=@@@{d}");
        assert_eq!(Opts::parse(&text.to_string()), Ok(text));
        let delivered = render_opts(&o, &|id| {
            (id == "image:disk0").then(|| "/dev/fdset/1".into())
        });
        assert_eq!(
            delivered.unwrap(),
            "file,filename=/dev/fdset/1,x=@{y},z=a@{b}"
        );
        let gone = ResourceId::new("gone").unwrap();
        assert_eq!(
            render_opts(&Opts::head_ref(gone.clone()), &|_| None),
            Err(RenderError { resource: gone })
        );
        // What starts like a reference is one, or an error: never text.
        for bad in ["x=@{a/b}", "x=@{.a}", "x=@{a", "x=@{a}b", "@{}"] {
            let e = Opts::parse(bad).unwrap_err();
            assert!(bad.ends_with(&e.value), "{bad}: {e}");
        }
        assert!(serde_json::from_str::<Opts>("\"x=@{a b}\"").is_err());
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
