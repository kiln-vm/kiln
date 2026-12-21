//! Ordered provenance. Only the v2 wire representation joins tags with '+'.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgSource {
    Kiln,
    Config,
    Once,
    Plugin(String),
    // Plans written by other versions may contain additional labels.
    Other(String),
}

impl fmt::Display for ArgSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kiln => f.write_str("kiln"),
            Self::Config => f.write_str("config"),
            Self::Once => f.write_str("once"),
            Self::Plugin(name) => write!(f, "plugin:{name}"),
            Self::Other(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources(Vec<ArgSource>);

impl Sources {
    pub fn iter(&self) -> impl Iterator<Item = &ArgSource> {
        self.0.iter()
    }

    pub(crate) fn user_touched(&self) -> bool {
        self.iter()
            .any(|s| matches!(s, ArgSource::Config | ArgSource::Once))
    }

    pub(crate) fn add(&mut self, source: &ArgSource) {
        if !self.0.contains(source) {
            self.0.push(source.clone());
        }
    }
}

impl From<ArgSource> for Sources {
    fn from(source: ArgSource) -> Self {
        Self(vec![source])
    }
}

impl fmt::Display for Sources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, source) in self.iter().enumerate() {
            if i != 0 {
                f.write_str("+")?;
            }
            write!(f, "{source}")?;
        }
        Ok(())
    }
}

impl Serialize for Sources {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Sources {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.is_empty() {
            return Ok(Self::default());
        }
        Ok(Self(
            text.split('+')
                .map(|s| match s {
                    "kiln" => ArgSource::Kiln,
                    "config" => ArgSource::Config,
                    "once" => ArgSource::Once,
                    _ => match s.strip_prefix("plugin:") {
                        Some(name) => ArgSource::Plugin(name.into()),
                        None => ArgSource::Other(s.into()),
                    },
                })
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v2_sources_preserve_order_and_ignore_repeated_edits() {
        for s in ["", "kiln+plugin:demo", "new+config+once"] {
            let mut src: Sources = serde_json::from_value(serde_json::json!(s)).unwrap();
            assert_eq!(src.user_touched(), s.ends_with("once"));
            if src.user_touched() {
                src.add(&ArgSource::Config);
            }
            assert_eq!(serde_json::to_value(src).unwrap(), s);
        }
    }
}
