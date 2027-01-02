//! Kiln's virtual machine configuration: the TOML structure, field-level
//! validation and schema migration. Pure data: no I/O, no host access.
//!
//! [`parse`] is the single entry point for a configuration file: it checks
//! the schema version, migrates older files, deserializes (rejecting unknown
//! keys) and validates.

mod arg_sets;
pub mod checked;
mod cpulist;
mod edit;
mod flag;
mod host;
mod ids;
pub use ids::{UsbId, VmName};
mod lifecycle;
mod migrate;
mod model;
mod size;
mod tune;
mod validate;

pub use cpulist::{CpuList, MAX_CPU};
pub use edit::{KeyPart, Seed, TextEdit, edit_raw, edit_text, ensure_id, ensure_seed};
pub use flag::{BadFlag, Flag};
pub use host::{
    HOST_SCHEMA, HostConfig, HostCpu, HostQemu, HostShutdown, Reserved, ShutdownTimeout, parse_host,
};
pub use lifecycle::{Delay, Lifecycle, OnCrash, RestartLimit, VmId, valid_service};
pub use migrate::{Migration, migrate_text, migrate_with};
pub use model::*;
pub use size::{MemSize, SizeError};
pub use tune::Tune;
pub use validate::{
    HYPERV_ENLIGHTENMENTS, Issue, PortForward, Protocol, RESERVED_ID_PREFIX, check_arg_edits,
    guess_format, normalize_pci_address, normalize_usb_id, parse_forward, parse_resolution,
    valid_mac, valid_name,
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
    // Catch syntax errors with toml's clearer messages first.
    toml::from_str::<toml::Table>(text).map_err(|e| SpecError::one("", toml_message(&e)))?;
    let text = migrate::migrate_text(text)?;
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| SpecError::one("", toml_message(&e)))?;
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
        assert_eq!(s.cpu.pin, Pinning::Exclusive);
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

    #[test]
    fn a_brand_is_a_plain_name() {
        let with = |brand: &str| parse(&format!("{MINIMAL}\n[identity]\nbrand = \"{brand}\"\n"));
        assert_eq!(
            with("dell").unwrap().identity.brand.as_deref(),
            Some("dell")
        );
        for bad in ["", "Dell", "dell inc"] {
            assert_eq!(with(bad).unwrap_err().issues[0].path, "identity.brand");
        }
    }

    #[test]
    fn clock_section() {
        let spec = parse(&format!(
            "{}\n[clock]\nsource = \"tsc\"\nhpet = \"off\"\ntsc_frequency = \"2.5GHz\"\nrtc_base = \"utc\"\n",
            MINIMAL.replace("schema = 1", "schema = 2")
        ))
        .unwrap();
        assert_eq!(spec.clock.source, ClockSource::Tsc);
        assert_eq!(spec.clock.hpet, Switch::Off);
        assert_eq!(spec.clock.invtsc, Switch::Auto);
        assert_eq!(spec.clock.tsc_frequency, TscFrequency::Hz(2_500_000_000));
        assert_eq!(spec.clock.tsc_frequency.to_string(), "2500000kHz");

        for (text, hz) in [("2495286kHz", 2_495_286_000), ("3000MHz", 3_000_000_000)] {
            assert_eq!(text.parse::<TscFrequency>(), Ok(TscFrequency::Hz(hz)));
        }
        assert_eq!("auto".parse::<TscFrequency>(), Ok(TscFrequency::Auto));
        assert!(
            "50MHz"
                .parse::<TscFrequency>()
                .unwrap_err()
                .contains("超出范围")
        );
        assert!("fast".parse::<TscFrequency>().is_err());
        let wrong = parse(&format!("{}\n[clock]\nhpet = \"yes\"\n", MINIMAL)).unwrap_err();
        assert!(wrong.to_string().contains("clock.hpet"), "{wrong}");
    }
}
