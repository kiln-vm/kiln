//! The plan engine: a VM configuration plus host facts become a plan — the
//! QEMU command line, helper processes, files to prepare, host changes with
//! their current values, and vCPU placement — together with notes on
//! anything wrong or worth knowing.
//!
//! [`plan`] is a pure function: no I/O, no clock, no randomness, no root.
//! The same inputs always give the same plan, which is what the snapshot
//! tests rely on. Applying a plan is `kiln-exec`'s job (M3).

mod advice;
mod build;
mod clock;
mod edits;
mod identity;
mod placement;
mod plugin;
pub mod qemu;

use std::collections::BTreeMap;

use kiln_hostinfo::HostInfo;
use kiln_spec::{CpuList, VmSpec};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use advice::{HostAdvice, advise};
pub use edits::{SOURCE_CONFIG, SOURCE_ONCE, apply_arg_edits, skip_plugins};
pub use placement::{PinMode, Placement, host_reserved};
pub use plugin::{
    FORBIDDEN_FLAGS, PATH_FLAGS, PATH_KEYS, PROTECTED_ARGS, PluginInfo, PluginInput, PluginOutput,
    SchemaSide, merge_plugin_output, plugin_json_schema,
};

/// Version of the plan format. Changes within a version only add optional
/// fields; anything incompatible becomes version 2.
pub const PLAN_VERSION: u32 = 1;
pub use qemu::{Arg, Opts};

/// Daemon-side settings the plan depends on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanContext {
    /// Default QEMU executable.
    pub qemu_binary: String,
    pub swtpm_binary: String,
    /// Persistent state root; each VM gets `<state_dir>/vms/<name>`.
    pub state_dir: String,
    /// Runtime root for sockets; each VM gets `<run_dir>/vms/<name>`.
    pub run_dir: String,
    /// Host-wide settings from `host.toml`.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub host_config: kiln_spec::HostConfig,
    /// CPUs held by running VMs, by VM name; a VM's own entry is ignored
    /// when planning it.
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, String>)]
    pub held: BTreeMap<String, kiln_spec::CpuList>,
    /// Where the VM runs now, when it is being adjusted while it runs: an
    /// exclusive VM keeps its cores while they stay free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Placement>,
}

impl Default for PlanContext {
    fn default() -> Self {
        PlanContext {
            qemu_binary: "/usr/bin/qemu-system-x86_64".into(),
            swtpm_binary: "/usr/bin/swtpm".into(),
            state_dir: "/var/lib/kiln".into(),
            run_dir: "/run/kiln".into(),
            host_config: kiln_spec::HostConfig::default(),
            held: BTreeMap::new(),
            current: None,
        }
    }
}

/// Everything needed to start one VM, computed before anything is touched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Format version, see [`PLAN_VERSION`].
    pub plan_version: u32,
    pub vm: String,
    /// No error notes: the plan can be applied.
    pub ok: bool,
    pub qemu: QemuCommand,
    /// Helper processes started before QEMU, e.g. swtpm.
    pub helpers: Vec<Helper>,
    /// Directories and files to create before starting.
    pub prepare: Vec<Prepare>,
    /// Host changes, each undone in reverse order when the VM stops.
    pub host_changes: Vec<HostChangeEntry>,
    pub placement: Placement,
    pub identity: ResolvedIdentity,
    /// Plugins still to run, in order.
    pub plugins: Vec<String>,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QemuCommand {
    pub binary: String,
    pub args: Vec<Arg>,
    /// Time zone QEMU runs in (its `TZ`), which a real-time clock that
    /// starts from local time follows; without it, the host's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// `binary` and `args` rendered, ready for exec.
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Helper {
    pub name: String,
    pub argv: Vec<String>,
    /// Unix socket the helper creates once it is ready; QEMU starts after
    /// it appears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Prepare {
    /// Create the directory (and parents) with this mode if missing.
    Dir {
        path: String,
        mode: String,
        /// Owned by the user QEMU and its helpers run as, who write in it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        qemu: bool,
    },
    /// Copy `from` to `to` unless `to` already exists, e.g. a UEFI
    /// variable store from its template.
    CopyIfMissing { from: String, to: String },
}

/// One host change with its identity in the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostChangeEntry {
    /// Unique within the plan, e.g. `vfio:0000:01:00.0`, `kvm:halt_poll_ns`.
    pub id: String,
    /// Who set it: `kiln`, `plugin:<name>`, or `kiln+plugin:<name>` when a
    /// plugin changed Kiln's. Kilnd works this out by comparing plans, so a
    /// plugin may leave it out or empty.
    #[serde(default)]
    pub source: String,
    pub change: HostChange,
}

/// A change to host state. `from` is the value seen when planning; the
/// executor records the actual value before changing it. Only these kinds
/// exist: a new kind is a core change in `kiln-exec`, with its own undo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostChange {
    /// Rebind a PCI function to vfio-pci.
    VfioBind {
        address: String,
        from_driver: Option<String>,
    },
    /// Set a KVM module parameter.
    KvmParam {
        name: String,
        from: Option<String>,
        to: String,
    },
    /// Set the cpufreq governor of these CPUs.
    CpuGovernor {
        #[schema(value_type = String)]
        cpus: CpuList,
        from: Option<String>,
        to: String,
    },
    /// Restrict these systemd units to `allowed_cpus`.
    IsolateHost {
        #[schema(value_type = String)]
        allowed_cpus: CpuList,
        units: Vec<String>,
    },
    /// Move host IRQs to `cpus`; IRQs of VFIO devices stay where they are.
    IrqAffinity {
        #[schema(value_type = String)]
        cpus: CpuList,
    },
}

/// The identity the guest sees.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolvedIdentity {
    pub uuid: String,
    pub serial: String,
    pub board_serial: String,
    /// Network adapter ID → MAC.
    pub macs: BTreeMap<String, String>,
    /// Disk ID → serial number.
    pub disk_serials: BTreeMap<String, String>,
    /// The seed was missing, so these values are temporary.
    pub temporary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub level: Level,
    /// Stable identifier, e.g. `pci.group_incomplete`.
    pub code: String,
    pub message: String,
    /// `kiln` or `plugin:<name>`.
    pub source: String,
}

/// Collects notes while planning.
#[derive(Debug, Default)]
pub(crate) struct Notes(Vec<Note>);

impl Notes {
    fn push(&mut self, level: Level, code: &str, message: impl Into<String>) {
        self.0.push(Note {
            level,
            code: code.into(),
            message: message.into(),
            source: "kiln".into(),
        });
    }
    pub fn info(&mut self, code: &str, message: impl Into<String>) {
        self.push(Level::Info, code, message);
    }
    pub fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.push(Level::Warn, code, message);
    }
    pub fn error(&mut self, code: &str, message: impl Into<String>) {
        self.push(Level::Error, code, message);
    }
}

/// Builds the plan for `spec` on `host`.
///
/// `spec` must have passed [`kiln_spec::parse`]. When it has no identity
/// seed, a fixed placeholder is used and the identity is marked temporary.
pub fn plan(spec: &VmSpec, host: &HostInfo, ctx: &PlanContext) -> Plan {
    build::build(spec, host, ctx)
}

impl Plan {
    /// Recomputes `ok` and `qemu.argv` after the args or notes changed.
    pub(crate) fn refresh(&mut self) {
        self.ok = !self.notes.iter().any(|n| n.level == Level::Error);
        self.qemu.argv = qemu::render(&self.qemu.binary, &self.qemu.args);
    }

    /// Adds an error note, so the plan cannot be started.
    pub fn reject(&mut self, code: &str, message: impl Into<String>) {
        self.notes.push(Note {
            level: Level::Error,
            code: code.into(),
            message: message.into(),
            source: "kiln".into(),
        });
        self.refresh();
    }

    pub fn arg(&self, id: &str) -> Option<&Arg> {
        self.qemu.args.iter().find(|a| a.id == id)
    }

    pub fn host_change(&self, id: &str) -> Option<&HostChange> {
        self.host_changes
            .iter()
            .find(|h| h.id == id)
            .map(|h| &h.change)
    }
}
