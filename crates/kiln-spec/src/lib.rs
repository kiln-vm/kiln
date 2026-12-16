//! Kiln's virtual machine configuration: the TOML structure, field-level
//! validation and schema migration. Pure data: no I/O, no host access.
//!
//! [`parse`] is the single entry point for a configuration file: it checks
//! the schema version, migrates older files, deserializes (rejecting unknown
//! keys) and validates.

mod cpulist;
mod edit;
mod migrate;
mod model;
mod size;
mod validate;

pub use cpulist::{CpuList, MAX_CPU};
pub use edit::{Seed, ensure_seed};
pub use migrate::{Migration, migrate_with};
pub use model::*;
pub use size::MemSize;
pub use validate::{
    HYPERV_ENLIGHTENMENTS, Issue, PortForward, Protocol, RESERVED_ID_PREFIX, guess_format,
    normalize_pci_address, normalize_usb_id, parse_forward, parse_resolution, valid_mac,
    valid_name,
};

use serde::Serialize;
use utoipa::ToSchema;

/// Why a configuration file was not accepted.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SpecError {
    /// Every problem found; for a syntax error there is exactly one.
    pub issues: Vec<Issue>,
}

impl SpecError {
    fn one(path: &str, message: impl Into<String>) -> Self {
        SpecError {
            issues: vec![Issue::new(path, message)],
        }
    }
}

impl std::fmt::Display for SpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, issue) in self.issues.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{issue}")?;
        }
        Ok(())
    }
}

impl std::error::Error for SpecError {}

/// Parses, migrates and validates a configuration file.
pub fn parse(text: &str) -> Result<VmSpec, SpecError> {
    let table: toml::Table =
        toml::from_str(text).map_err(|e| SpecError::one("", toml_message(&e)))?;
    let table = migrate::migrate(table)?;
    let spec: VmSpec = table
        .try_into()
        .map_err(|e: toml::de::Error| SpecError::one("", toml_message(&e)))?;
    let issues = validate::validate(&spec);
    if issues.is_empty() {
        Ok(spec)
    } else {
        Err(SpecError { issues })
    }
}

/// Serializes a configuration back to TOML.
pub fn to_toml(spec: &VmSpec) -> String {
    toml::to_string_pretty(spec).expect("a VmSpec always serializes")
}

fn toml_message(e: &toml::de::Error) -> String {
    e.to_string().trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
schema = 1
name = "demo"

[cpu]
cores = 2

[memory]
size = "2G"
"#;

    #[test]
    fn minimal_file_gets_defaults() {
        let s = parse(MINIMAL).unwrap();
        assert_eq!(s.cpu.vcpus(), 2);
        assert_eq!(s.cpu.model, "host");
        assert_eq!(s.cpu.pin, Pinning::Auto);
        assert_eq!(s.memory.size.mib(), 2048);
        assert_eq!(s.display.kind, DisplayKind::Vnc);
        assert_eq!(s.guest.os, GuestOs::Other);
    }

    #[test]
    fn unknown_keys_are_rejected_with_location() {
        let text = MINIMAL.replace("cores = 2", "cores = 2\ncorez = 4");
        let e = parse(&text).unwrap_err();
        assert!(e.to_string().contains("corez"), "{e}");
    }

    #[test]
    fn round_trips_through_toml() {
        let s = parse(MINIMAL).unwrap();
        assert_eq!(parse(&to_toml(&s)).unwrap(), s);
    }
}
