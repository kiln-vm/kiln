//! Edits that keep the user's formatting and comments.

use std::fmt;
use std::str::FromStr;

use crate::SpecError;

/// The identity seed: 32 bytes, written as 64 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Seed([u8; 32]);

impl Seed {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Seed(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Seed({self})")
    }
}

impl FromStr for Seed {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("种子应为 64 位十六进制数".into());
        }
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
            let hex = std::str::from_utf8(chunk).expect("ASCII");
            out[i] = u8::from_str_radix(hex, 16).expect("checked hex");
        }
        Ok(Seed(out))
    }
}

/// Adds `identity.seed` to a configuration file that has none, keeping the
/// rest of the text as written. Returns `None` when a seed is already set.
pub fn ensure_seed(text: &str, seed: Seed) -> Result<Option<String>, SpecError> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| SpecError::one("", e.to_string().trim_end()))?;
    let identity = doc
        .entry("identity")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| SpecError::one("identity", "identity 应为表"))?;
    if identity.contains_key("seed") {
        return Ok(None);
    }
    identity.insert("seed", toml_edit::value(seed.to_string()));
    Ok(Some(doc.to_string()))
}

/// Writes `id` into a file that has none, with the other top-level keys,
/// comments and layout kept; `None` when it has one already.
pub fn ensure_id(text: &str, id: &crate::VmId) -> Result<Option<String>, SpecError> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| SpecError::one("", e.to_string().trim_end()))?;
    if doc.contains_key("id") {
        return Ok(None);
    }
    doc.insert("id", toml_edit::value(id.to_string()));
    Ok(Some(doc.to_string()))
}

/// One step in a path through a configuration file: a key, or a position
/// in an array (`[[disk]]` sections included).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(untagged)]
pub enum KeyPart {
    Index(usize),
    Key(String),
}

impl fmt::Display for KeyPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyPart::Index(i) => write!(f, "[{i}]"),
            KeyPart::Key(k) => f.write_str(k),
        }
    }
}

/// Sets or removes one setting.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct TextEdit {
    /// Where, e.g. `["cpu", "cores"]` or `["disk", 0, "path"]`. A position
    /// equal to the array's length appends.
    pub path: Vec<KeyPart>,
    /// The new value; absent or `null` removes the setting (a section left
    /// empty goes too). An object makes a section, an array of objects a
    /// list of sections (`[[disk]]`).
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

fn path_text(path: &[KeyPart]) -> String {
    let mut out = String::new();
    for p in path {
        if matches!(p, KeyPart::Key(_)) && !out.is_empty() {
            out.push('.');
        }
        out.push_str(&p.to_string());
    }
    out
}

/// Applies edits to a configuration file in order, keeping everything else
/// as written, comments included. The file is migrated to the current schema
/// first. The result is not validated.
pub fn edit_text(text: &str, edits: &[TextEdit]) -> Result<String, SpecError> {
    edit_raw(&crate::migrate_text(text)?, edits)
}

/// [`edit_text`] for any TOML file (such as `host.toml`): no migration.
pub fn edit_raw(text: &str, edits: &[TextEdit]) -> Result<String, SpecError> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| SpecError::one("", e.to_string().trim_end()))?;
    for e in edits {
        if e.path.is_empty() {
            return Err(SpecError::one("", "路径不能为空"));
        }
        apply(doc.as_item_mut(), &e.path, e.value.as_ref())
            .map_err(|m| SpecError::one(&path_text(&e.path), m))?;
    }
    Ok(doc.to_string())
}

fn apply(
    item: &mut toml_edit::Item,
    path: &[KeyPart],
    value: Option<&serde_json::Value>,
) -> Result<(), String> {
    let value = value.filter(|v| !v.is_null());
    let (head, rest) = path.split_first().expect("not empty");
    match head {
        KeyPart::Key(key) => {
            let table = item
                .as_table_like_mut()
                .ok_or_else(|| format!("{key} 的上一级不是表"))?;
            if rest.is_empty() {
                match value {
                    None => {
                        table.remove(key);
                    }
                    Some(v) => match (table.get_mut(key), to_item(v)?) {
                        // A plain value is replaced in place: that keeps the
                        // comments above it and the spacing around it.
                        (Some(toml_edit::Item::Value(old)), toml_edit::Item::Value(mut new)) => {
                            *new.decor_mut() = old.decor().clone();
                            *old = new;
                        }
                        (_, new) => {
                            table.insert(key, new);
                        }
                    },
                }
                return Ok(());
            }
            if !table.contains_key(key) {
                if value.is_none() {
                    return Ok(());
                }
                let fresh = match rest[0] {
                    KeyPart::Index(_) => {
                        toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new())
                    }
                    // Left out of the text while it only holds sections,
                    // so `[[qemu.arg]]` comes without an empty `[qemu]`.
                    KeyPart::Key(_) => {
                        let mut t = toml_edit::Table::new();
                        t.set_implicit(true);
                        toml_edit::Item::Table(t)
                    }
                };
                table.insert(key, fresh);
            }
            let child = table.get_mut(key).expect("just checked");
            apply(child, rest, value)?;
            let empty = match child {
                toml_edit::Item::Table(t) => t.is_empty(),
                toml_edit::Item::ArrayOfTables(a) => a.is_empty(),
                _ => false,
            };
            if empty && value.is_none() {
                table.remove(key);
            }
            Ok(())
        }
        KeyPart::Index(n) => {
            let n = *n;
            match item {
                toml_edit::Item::ArrayOfTables(list) => {
                    let len = list.len();
                    if n > len || (n == len && value.is_none()) {
                        return if value.is_none() {
                            Ok(())
                        } else {
                            Err(format!("位置 {n} 超出了 {len} 项"))
                        };
                    }
                    if rest.is_empty() {
                        match value {
                            None => {
                                list.remove(n);
                            }
                            Some(v) => {
                                let t = to_table(v)?;
                                if n == len {
                                    list.push(t);
                                } else {
                                    *list.get_mut(n).expect("in range") = t;
                                }
                            }
                        }
                        return Ok(());
                    }
                    if n == len {
                        list.push(toml_edit::Table::new());
                    }
                    let mut slot =
                        toml_edit::Item::Table(std::mem::take(list.get_mut(n).expect("in range")));
                    let result = apply(&mut slot, rest, value);
                    if let toml_edit::Item::Table(t) = slot {
                        *list.get_mut(n).expect("in range") = t;
                    }
                    result
                }
                toml_edit::Item::Value(toml_edit::Value::Array(arr)) if rest.is_empty() => {
                    let len = arr.len();
                    match value {
                        None if n < len => {
                            arr.remove(n);
                        }
                        None => {}
                        Some(v) if n == len => arr.push(to_value(v)?),
                        Some(v) if n < len => {
                            arr.replace(n, to_value(v)?);
                        }
                        Some(_) => return Err(format!("位置 {n} 超出了 {len} 项")),
                    }
                    Ok(())
                }
                _ => Err("这里不是列表".into()),
            }
        }
    }
}

fn to_value(v: &serde_json::Value) -> Result<toml_edit::Value, String> {
    use serde_json::Value as J;
    Ok(match v {
        J::Null => return Err("列表里不能有空值".into()),
        J::Bool(b) => (*b).into(),
        J::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().ok_or("数字超出范围")?.into(),
        },
        J::String(s) => s.as_str().into(),
        J::Array(items) => {
            let mut a = toml_edit::Array::new();
            for i in items {
                a.push(to_value(i)?);
            }
            toml_edit::Value::Array(a)
        }
        J::Object(map) => {
            let mut t = toml_edit::InlineTable::new();
            for (k, v) in map {
                if !v.is_null() {
                    t.insert(k, to_value(v)?);
                }
            }
            toml_edit::Value::InlineTable(t)
        }
    })
}

/// A section; tables inside it are written inline (`set = { a = "1" }`),
/// lists of tables as sections.
fn to_table(v: &serde_json::Value) -> Result<toml_edit::Table, String> {
    let map = v.as_object().ok_or("这里要一个表")?;
    let mut t = toml_edit::Table::new();
    for (k, v) in map {
        if v.is_object() {
            t.insert(k, toml_edit::Item::Value(to_value(v)?));
        } else if !v.is_null() {
            t.insert(k, to_item(v)?);
        }
    }
    Ok(t)
}

fn to_item(v: &serde_json::Value) -> Result<toml_edit::Item, String> {
    match v {
        serde_json::Value::Object(_) => Ok(toml_edit::Item::Table(to_table(v)?)),
        serde_json::Value::Array(items)
            if !items.is_empty() && items.iter().all(serde_json::Value::is_object) =>
        {
            let mut list = toml_edit::ArrayOfTables::new();
            for i in items {
                list.push(to_table(i)?);
            }
            Ok(toml_edit::Item::ArrayOfTables(list))
        }
        _ => Ok(toml_edit::Item::Value(to_value(v)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: Seed = Seed::from_bytes([0xab; 32]);

    #[test]
    fn seed_round_trips() {
        let s = SEED.to_string();
        assert_eq!(s.len(), 64);
        assert_eq!(s.parse::<Seed>().unwrap(), SEED);
        assert!("abc".parse::<Seed>().is_err());
    }

    #[test]
    fn adds_seed_and_keeps_comments() {
        let text = "# my vm\nschema = 1 # version\nname = \"a\"\n";
        let out = ensure_seed(text, SEED).unwrap().unwrap();
        assert!(out.starts_with("# my vm\nschema = 1 # version\n"), "{out}");
        assert!(
            out.contains(&format!("[identity]\nseed = \"{SEED}\"")),
            "{out}"
        );
    }

    #[test]
    fn extends_existing_identity_table() {
        let text = "schema = 1\n[identity]\nserial = \"X1\"\n";
        let out = ensure_seed(text, SEED).unwrap().unwrap();
        assert!(out.contains("serial = \"X1\"\nseed = "), "{out}");
        assert_eq!(ensure_seed(&out, SEED).unwrap(), None);
    }

    fn ed(path: serde_json::Value, value: serde_json::Value) -> TextEdit {
        TextEdit {
            path: serde_json::from_value(path).unwrap(),
            value: Some(value),
        }
    }

    const VM: &str = "# my vm\nschema = 2\nname = \"a\" # short\n\n[cpu]\n# as many as the game uses\ncores = 2 # two\n\n[memory]\nsize = \"1G\"\n\n[[disk]]\npath = \"/a.qcow2\" # system\n\n[[disk]]\npath = \"/b.iso\"\nmedia = \"cdrom\"\n";

    #[test]
    fn edits_keep_comments() {
        let out = edit_text(
            VM,
            &[
                ed(serde_json::json!(["cpu", "cores"]), serde_json::json!(4)),
                ed(
                    serde_json::json!(["memory", "hugepages"]),
                    serde_json::json!(true),
                ),
                ed(
                    serde_json::json!(["disk", 0, "path"]),
                    serde_json::json!("/c.qcow2"),
                ),
                ed(
                    serde_json::json!(["tpm", "enable"]),
                    serde_json::json!("on"),
                ),
                ed(
                    serde_json::json!(["hyperv", "exclude"]),
                    serde_json::json!(["stimer"]),
                ),
            ],
        )
        .unwrap();
        assert!(
            out.starts_with("# my vm\nschema = 2\nname = \"a\" # short\n"),
            "{out}"
        );
        assert!(
            out.contains("[cpu]\n# as many as the game uses\ncores = 4 # two\n"),
            "{out}"
        );
        assert!(out.contains("size = \"1G\"\nhugepages = true\n"), "{out}");
        assert!(out.contains("path = \"/c.qcow2\" # system\n"), "{out}");
        assert!(out.contains("[tpm]\nenable = \"on\"\n"), "{out}");
        assert!(out.contains("exclude = [\"stimer\"]"), "{out}");
        crate::parse(&out).unwrap();
    }

    #[test]
    fn appends_and_removes_sections() {
        let out = edit_text(
            VM,
            &[
                ed(
                    serde_json::json!(["usb", 0]),
                    serde_json::json!({"vendor": "046d", "product": "c52b", "optional": true}),
                ),
                TextEdit {
                    path: serde_json::from_value(serde_json::json!(["disk", 1])).unwrap(),
                    value: None,
                },
                TextEdit {
                    path: serde_json::from_value(serde_json::json!(["memory", "size"])).unwrap(),
                    value: Some(serde_json::Value::Null),
                },
            ],
        )
        .unwrap();
        let table: toml::Table = out.parse().unwrap();
        assert_eq!(table["usb"][0]["vendor"].as_str(), Some("046d"));
        assert_eq!(table["usb"][0]["optional"].as_bool(), Some(true));
        assert!(!out.contains("b.iso"), "{out}");
        assert!(!out.contains("[memory]"), "an emptied section goes: {out}");
        // Removing what is not there changes nothing.
        let same = edit_text(
            VM,
            &[TextEdit {
                path: serde_json::from_value(serde_json::json!(["kvm", "halt_poll_ns"])).unwrap(),
                value: None,
            }],
        )
        .unwrap();
        assert_eq!(same, VM);
    }

    #[test]
    fn nested_lists_come_without_an_empty_parent_and_inline_tables() {
        let out = edit_text(
            VM,
            &[ed(
                serde_json::json!(["qemu", "arg", 0]),
                serde_json::json!({"id": "rtc", "set": {"base": "localtime"}}),
            )],
        )
        .unwrap();
        assert!(!out.contains("[qemu]"), "{out}");
        assert!(out.contains("[[qemu.arg]]"), "{out}");
        assert!(out.contains(r#"set = { base = "localtime" }"#), "{out}");
        let spec = crate::parse(&out).unwrap();
        assert_eq!(spec.qemu.arg[0].set["base"], "localtime");
    }

    #[test]
    fn bad_paths_say_where() {
        let err = edit_text(
            VM,
            &[ed(
                serde_json::json!(["disk", 5, "path"]),
                serde_json::json!("x"),
            )],
        )
        .unwrap_err();
        assert_eq!(err.issues[0].path, "disk[5].path");
        let err = edit_text(
            VM,
            &[ed(serde_json::json!(["name", "x"]), serde_json::json!(1))],
        )
        .unwrap_err();
        assert!(err.issues[0].message.contains("不是表"), "{err}");
    }
}
