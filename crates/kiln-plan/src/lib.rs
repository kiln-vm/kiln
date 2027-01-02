//! The plan engine: a VM configuration plus host facts become a plan — the
//! host resources QEMU needs, the QEMU command line that refers to them,
//! helper processes, host changes with their current values, and vCPU
//! placement — together with notes on anything wrong or worth knowing.
//!
//! A plan holds no path of kilnd's own: where the VM's sockets and state
//! live is the executor's business. The command line names resources
//! (`@{id}`, see [`qemu`]); the executor delivers each one and renders the
//! final argv.
//!
//! [`plan`] is a pure function: no I/O, no clock, no randomness, no root.
//! The same inputs always give the same plan, which is what the snapshot
//! tests rely on. Applying a plan is `kiln-exec`'s job (M3).

mod advice;
mod build;
mod clock;
mod edits;
mod guest;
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
pub use edits::{SOURCE_CONFIG, SOURCE_ONCE, apply_arg_edits, note_arg_sets, skip_plugins};
pub use guest::{GuestIdentity, GuestPart};
pub use placement::{PinMode, Placement, host_reserved};
pub use plugin::{
    FORBIDDEN_FLAGS, PROTECTED_ARGS, PluginInfo, PluginInput, PluginOutput, SchemaSide,
    merge_plugin_output, plugin_json_schema,
};
pub use resources::{ImageFormat, InvalidResourceId, Resource, ResourceId};

mod resources;
mod source;
pub use source::{ArgSource, Sources};

/// Version of the plan format. Changes within a version only add optional
/// fields; anything incompatible becomes the next version.
pub const PLAN_VERSION: u32 = 2;
pub use qemu::{Arg, BadReference, OptValue, Opts, RenderError};

/// The controller and bus used both at boot and for QMP hotplug.
#[derive(Clone, Copy, Debug)]
pub enum UsbBus {
    Xhci,
}

impl UsbBus {
    pub const fn controller(self) -> &'static str {
        match self {
            Self::Xhci => "kiln-xhci",
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Xhci => "kiln-xhci.0",
        }
    }
}

/// The UEFI variables in a VM's storage directory.
pub const NVRAM_FILE: &str = "nvram.fd";
/// The TPM state in a VM's storage directory.
pub const TPM_DIR: &str = "tpm";
/// What the guest keeps in its VM's storage directory besides its disks;
/// a snapshot copies these.
pub const GUEST_STATE: [&str; 2] = [NVRAM_FILE, TPM_DIR];

/// Daemon-side settings the plan depends on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanContext {
    /// Default QEMU executable.
    pub qemu_binary: String,
    pub swtpm_binary: String,
    /// Host-wide settings from `host.toml`.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub host_config: kiln_spec::HostConfig,
    /// CPUs held by running VMs, by ID with a display name; a VM's own entry is ignored
    /// when planning it.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub held: BTreeMap<kiln_spec::VmId, (String, CpuList)>,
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
    /// The VM's own ID, which names its storage and runs; a configuration
    /// that was never saved has none, and its plan does not start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm_id: Option<kiln_spec::VmId>,
    /// No error notes: the plan can be applied.
    pub ok: bool,
    /// What QEMU and the helpers get from the host, by ID; arguments refer
    /// to them as `@{id}`.
    pub resources: Vec<Resource>,
    pub qemu: QemuCommand,
    /// Helper processes started before QEMU, e.g. swtpm.
    pub helpers: Vec<Helper>,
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
    /// The environment QEMU runs with.
    #[serde(default, skip_serializing_if = "QemuEnv::is_empty")]
    pub env: QemuEnv,
    /// The socket resource of the QMP control channel.
    pub qmp: ResourceId,
    /// The socket resource of the VNC screen, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc: Option<ResourceId>,
}

/// QEMU's environment: only what a plan may set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QemuEnv {
    /// Time zone QEMU runs in, which a real-time clock that starts from
    /// local time follows; without it, the host's.
    #[serde(rename = "TZ", default, skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
}

impl QemuEnv {
    pub fn is_empty(&self) -> bool {
        self.tz.is_none()
    }

    /// As name–value pairs for exec.
    pub fn vars(&self) -> Vec<(&'static str, &str)> {
        self.tz
            .as_deref()
            .map(|tz| ("TZ", tz))
            .into_iter()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Helper {
    pub name: String,
    pub binary: String,
    /// Each argument; may refer to resources like QEMU's.
    #[schema(value_type = Vec<String>)]
    pub args: Vec<Opts>,
    /// The socket resource the helper creates once it is ready; QEMU
    /// starts after it appears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<ResourceId>,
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
    #[schema(value_type = String)]
    pub source: Sources,
    pub change: HostChange,
}

/// A change to host state. `from` is the value seen when planning; the
/// executor records the actual value before changing it. Only these kinds
/// exist: a new kind is a core change in `kiln-exec`, with its own undo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostChange {
    /// Have this systemd service on while the VM runs. Made before every
    /// other change and undone after them; a service that is on already
    /// stays on. The VM starts without one that fails.
    Service { unit: String },
    /// Rebind a PCI function to vfio-pci.
    VfioBind {
        address: String,
        from_driver: Option<String>,
        /// Also when the host is using it (`[[pci]] force`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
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

/// The identity Kiln worked out from the configuration. Edits and plugins
/// may give the guest another: what it sees is [`Plan::guest_identity`].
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
    /// The brand asked for, one a plugin of this VM offers; that plugin
    /// makes the guest's computer one of this brand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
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
    /// Rechecks the resources and recomputes `ok` after the args, resources
    /// or notes changed.
    pub(crate) fn refresh(&mut self) {
        self.notes.retain(|n| n.code != "plan.resource");
        for message in resources::problems(self) {
            self.notes.push(Note {
                level: Level::Error,
                code: "plan.resource".into(),
                message,
                source: "kiln".into(),
            });
        }
        self.ok = !self.notes.iter().any(|n| n.level == Level::Error);
    }

    /// The QEMU command line as planned, references written `@{id}`; for
    /// showing. The executor renders the real one.
    pub fn command_line(&self) -> Vec<String> {
        let mut argv = vec![self.qemu.binary.clone()];
        for a in &self.qemu.args {
            argv.push(a.flag.to_string());
            if let Some(v) = &a.value {
                argv.push(v.to_string());
            }
        }
        argv
    }

    pub fn resource(&self, id: &str) -> Option<&Resource> {
        self.resources.iter().find(|r| r.id() == id)
    }

    /// What is wrong with the plan's resources and references: IDs that
    /// are not unique or not valid, references to nothing, control sockets
    /// that are not sockets, backing images that do not exist.
    pub fn resource_problems(&self) -> Vec<String> {
        resources::problems(self)
    }

    /// Adds a warning; the plan can be started all the same.
    pub fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.notes.push(Note {
            level: Level::Warn,
            code: code.into(),
            message: message.into(),
            source: "kiln".into(),
        });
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
