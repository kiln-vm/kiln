//! QEMU firmware descriptors (QEMU's docs/interop/firmware.json): JSON
//! files in `/usr/share/qemu/firmware`, overridable by file name from
//! `/etc/qemu/firmware`. They say which UEFI images exist and what each
//! supports, so Kiln never guesses OVMF paths.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const DIRS: &[&str] = &["usr/share/qemu/firmware", "etc/qemu/firmware"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FirmwareInterface {
    Uefi,
    Bios,
    Other,
}

/// One x86_64 firmware image.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct FirmwareDescriptor {
    /// The descriptor file it came from.
    pub descriptor: String,
    pub description: String,
    pub interface: FirmwareInterface,
    /// `flash` (pflash, with a variable store), `memory` or `kernel`.
    pub device: String,
    /// Executable image.
    pub executable: Option<String>,
    /// Variable store template to copy per VM.
    pub nvram_template: Option<String>,
    /// Machine-type patterns, e.g. `pc-q35-*`.
    pub machines: Vec<String>,
    /// `secure-boot`, `requires-smm`, `enrolled-keys`, `amd-sev`, …
    pub features: Vec<String>,
}

impl FirmwareDescriptor {
    pub fn has_feature(&self, f: &str) -> bool {
        self.features.iter().any(|x| x == f)
    }

    /// Whether one of the descriptor's machine patterns matches `machine`.
    pub fn supports_machine(&self, machine: &str) -> bool {
        self.machines.iter().any(|p| glob(p, machine))
    }
}

/// `*` matches any run of characters; nothing else is special.
fn glob(pattern: &str, s: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == s,
        Some((head, tail)) => {
            let Some(rest) = s.strip_prefix(head) else {
                return false;
            };
            (0..=rest.len())
                .filter(|i| rest.is_char_boundary(*i))
                .any(|i| glob(tail, &rest[i..]))
        }
    }
}

#[derive(Deserialize)]
struct RawDescriptor {
    #[serde(default)]
    description: String,
    #[serde(rename = "interface-types", default)]
    interface_types: Vec<String>,
    mapping: RawMapping,
    #[serde(default)]
    targets: Vec<RawTarget>,
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Deserialize)]
struct RawMapping {
    device: String,
    executable: Option<RawFile>,
    #[serde(rename = "nvram-template")]
    nvram_template: Option<RawFile>,
    filename: Option<String>,
}

#[derive(Deserialize)]
struct RawFile {
    filename: String,
}

#[derive(Deserialize)]
struct RawTarget {
    architecture: String,
    #[serde(default)]
    machines: Vec<String>,
}

pub(crate) fn probe(root: &Path, problems: &mut Vec<String>) -> Vec<FirmwareDescriptor> {
    // File name → path; later directories override earlier ones.
    let mut files: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    for dir in DIRS {
        let Ok(rd) = fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".json") {
                files.insert(name, entry.path());
            }
        }
    }
    let mut out = Vec::new();
    for (name, path) in files {
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                problems.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        // An empty file in /etc hides the descriptor of the same name.
        if text.trim().is_empty() {
            continue;
        }
        let raw: RawDescriptor = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(e) => {
                problems.push(format!("firmware descriptor {name}: {e}"));
                continue;
            }
        };
        let machines: Vec<String> = raw
            .targets
            .into_iter()
            .filter(|t| t.architecture == "x86_64")
            .flat_map(|t| t.machines)
            .collect();
        if machines.is_empty() {
            continue;
        }
        let interface = if raw.interface_types.iter().any(|i| i == "uefi") {
            FirmwareInterface::Uefi
        } else if raw.interface_types.iter().any(|i| i == "bios") {
            FirmwareInterface::Bios
        } else {
            FirmwareInterface::Other
        };
        out.push(FirmwareDescriptor {
            descriptor: path
                .strip_prefix(root)
                .map(|p| format!("/{}", p.display()))
                .unwrap_or_default(),
            description: raw.description,
            interface,
            device: raw.mapping.device,
            executable: raw
                .mapping
                .executable
                .map(|f| f.filename)
                .or(raw.mapping.filename),
            nvram_template: raw.mapping.nvram_template.map(|f| f.filename),
            machines,
            features: raw.features,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_machine_patterns() {
        assert!(glob("pc-q35-*", "pc-q35-11.1"));
        assert!(glob("pc-q35-*", "pc-q35-"));
        assert!(!glob("pc-q35-*", "pc-i440fx-9.0"));
        assert!(glob("*", "anything"));
        assert!(glob("a*c*e", "abcde"));
    }
}
