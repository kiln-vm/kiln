//! Wire types shared by `kilnd`, `kiln-gateway` and the `kiln` CLI.
//!
//! Everything here is plain data: serde for the JSON encoding and utoipa for
//! the OpenAPI schema that the web UI's TypeScript types are generated from.

use serde::{Deserialize, Serialize};

pub use kiln_hostinfo::{HostInfo, HostStatus};
pub use kiln_plan::{HostAdvice, Level, Plan};
pub use kiln_spec::{Issue, KeyPart, TextEdit, VmSpec, valid_name as valid_vm_name};
use utoipa::ToSchema;

/// Version segment of every daemon route (`/v1/...`).
pub const API_VERSION: &str = "v1";

/// Where `kilnd` listens unless told otherwise.
pub const DEFAULT_SOCKET: &str = "/run/kiln/kilnd.sock";

/// Answer of `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Health {
    pub status: HealthStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
}

/// Answer of `GET /v1/version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VersionInfo {
    /// Always `kilnd`.
    pub name: String,
    /// The daemon's crate version.
    pub version: String,
    /// The API version segment, e.g. `v1`.
    pub api_version: String,
}

/// Answer of `GET /v1/whoami`: who the daemon believes is calling, read from
/// the socket's peer credentials (`SO_PEERCRED`), never from the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Peer {
    pub uid: u32,
    pub gid: u32,
    pub pid: Option<i32>,
    pub authorized_by: AuthReason,
}

/// Why the daemon accepted a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthReason {
    /// The caller runs as root.
    Root,
    /// The caller runs as the same user as the daemon (development setups).
    DaemonUser,
    /// The caller's uid is listed with `--allow-uid`.
    AllowedUser,
    /// The caller is a member of the daemon's socket group (`kiln` by default).
    Group,
}

/// Body of every error response, from the daemon and the gateway alike.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    /// Stable, machine-readable code such as `forbidden` or `not_found`.
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
    /// Problems in a submitted configuration, field by field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            issues: Vec::new(),
        }
    }

    pub fn with_issues(mut self, issues: Vec<Issue>) -> Self {
        self.issues = issues;
        self
    }
}

/// One VM configuration file, as listed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The file parses and validates.
    pub valid: bool,
    /// `guest.os`; absent when the file does not validate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<kiln_spec::GuestOs>,
    /// Whether it runs.
    #[serde(default)]
    pub state: VmState,
}

/// A VM's run state as kilnd sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmState {
    /// Not running.
    #[default]
    Stopped,
    /// Being prepared and started.
    Starting,
    Running,
    Paused,
    /// The power button was pressed; waiting for the guest to shut down.
    ShuttingDown,
    /// QEMU is exiting.
    Stopping,
}

/// A change of state; also what `GET /v1/events` sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StateChange {
    pub vm: String,
    pub state: VmState,
}

/// One entry of kilnd's event log (`GET /v1/log`); new entries also come
/// as `log` events on `GET /v1/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogEntry {
    /// Increases by one per entry since kilnd started.
    pub seq: u64,
    /// When it happened, in milliseconds since the Unix epoch.
    pub time: u64,
    /// The VM it is about; none for the host or kilnd itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm: Option<String>,
    pub level: Level,
    pub message: String,
}

/// One owner of host changes in effect and what it did, from its undo
/// journal (`GET /v1/host/changes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HostChangeGroup {
    /// A VM's name for its own changes (VFIO); `_isolate`, `_irqs`,
    /// `_governor` or `_kvm-<param>` for changes the running VMs share.
    pub owner: String,
    /// The running VMs that need it.
    pub vms: Vec<String>,
    /// What was done, oldest first; undone newest first.
    pub steps: Vec<HostChangeStep>,
}

/// One low-level change and what undoing it restores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HostChangeStep {
    /// The plan's host change it belongs to, e.g. `vfio:0000:01:00.0`.
    pub change: String,
    /// `write`, `new_irqs`, `bind`, `module` or `allowed_cpus`.
    pub kind: String,
    /// What was changed: a file, a PCI address, a module, a unit.
    pub target: String,
    /// The value before; what undoing puts back. None when there was none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The value set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// How a VM came to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    /// The guest shut down by itself.
    Graceful,
    /// QEMU was told to quit, or killed.
    Forced,
}

/// Answer of `GET /v1/vms/{name}/status` and the power operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmStatus {
    pub vm: String,
    pub state: VmState,
    /// QEMU's process ID while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    /// Where its threads run, while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<kiln_plan::Placement>,
    /// How long QEMU has been running, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
}

/// Changes to a running VM (`POST /v1/vms/{name}/adjust`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdjustRequest {
    /// What to change; what is left out stays.
    #[serde(default)]
    pub changes: kiln_spec::Tune,
    /// Also write the changes into the VM's configuration file, comments
    /// kept. Without it they last until the VM stops.
    #[serde(default)]
    pub save: bool,
}

/// Answer of `adjust`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Adjusted {
    pub vm: String,
    /// Where its threads run now.
    pub placement: kiln_plan::Placement,
    /// What was done on the host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host: Vec<String>,
    /// Warnings of the new plan.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Whether the configuration file was changed.
    pub saved: bool,
}

/// Answer of `shutdown` and `stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StopResult {
    pub vm: String,
    pub how: Stopped,
}

/// A USB device plugged into a VM, from the configuration or later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UsbAttached {
    /// QEMU device ID.
    pub id: String,
    pub bus: Option<u32>,
    pub addr: Option<u32>,
    /// `0x258a` style, when the device was chosen by its IDs.
    pub vendor: Option<String>,
    pub product: Option<String>,
}

/// Body of `POST /v1/vms/{name}/usb`: a host USB device, either by bus and
/// address (as `lsusb` shows them) or by vendor and product ID.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UsbAttachRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addr: Option<u32>,
    /// Hexadecimal, `258a` or `0x258a`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
}

/// One VM configuration file with its parsed form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmDocument {
    pub name: String,
    /// Names this content; pass it back when saving to refuse the save if
    /// the file changed in between.
    #[serde(default)]
    pub revision: String,
    /// The file as stored, comments included.
    pub text: String,
    /// The parsed configuration, when valid.
    pub spec: Option<VmSpec>,
    /// Why it is not valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

/// An earlier version of a VM's configuration, kept when a save replaced
/// it (or the VM was deleted).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ConfigVersion {
    pub id: String,
    /// When it was replaced, in milliseconds since the Unix epoch.
    pub time: u64,
    /// Bytes.
    pub size: u64,
}

/// One earlier version with its text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ConfigVersionText {
    pub id: String,
    pub time: u64,
    pub text: String,
}

/// Edits to apply to a configuration file's text (`POST /v1/edit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EditRequest {
    /// The file to start from.
    pub text: String,
    pub edits: Vec<kiln_spec::TextEdit>,
}

/// The edited file, parsed; not stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EditedText {
    pub text: String,
    /// The parsed configuration, when valid.
    pub spec: Option<VmSpec>,
    /// Why it is not valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

/// `host.toml`, the settings shared by every VM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HostConfigDocument {
    /// Whether the file exists; without it every setting is the default and
    /// `text` is a minimal file to start from.
    pub exists: bool,
    pub text: String,
    /// Pass it back when saving (see `PUT /v1/vms/{name}`).
    pub revision: String,
    /// The parsed settings, when valid.
    pub config: Option<kiln_spec::HostConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
    /// kilnd's `--qemu`: used when neither the VM nor host.toml names one.
    pub kilnd_qemu: String,
}

/// An edited `host.toml`, parsed; not stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HostConfigEdited {
    pub text: String,
    pub config: Option<kiln_spec::HostConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

/// Whether a path runs as QEMU.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct QemuCheck {
    pub binary: String,
    /// First line of `--version`, when it ran.
    pub version: Option<String>,
    /// Why it cannot be used.
    pub problem: Option<String>,
}

/// A new disk image to create (`POST /v1/disks`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NewDisk {
    /// Absolute path ending in `.qcow2`; nothing may exist there yet.
    pub path: String,
    /// Virtual size, such as `128G` or `1T`.
    pub size: String,
}

/// A disk image Kiln created.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CreatedDisk {
    pub path: String,
    /// Virtual size in MiB; the file grows as the guest writes.
    pub size_mib: u64,
}

/// Where new disk images go by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DiskStorage {
    /// `<state_dir>/disks`; created when the first image goes there.
    pub dir: String,
    /// Free space on its file system, when it can be measured.
    pub free_bytes: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_use_snake_case_on_the_wire() {
        let peer = Peer {
            uid: 1000,
            gid: 1000,
            pid: Some(42),
            authorized_by: AuthReason::DaemonUser,
        };
        let json = serde_json::to_value(&peer).unwrap();
        assert_eq!(json["authorized_by"], "daemon_user");
        let health = serde_json::to_value(Health {
            status: HealthStatus::Ok,
        })
        .unwrap();
        assert_eq!(health, serde_json::json!({"status": "ok"}));
    }
}

/// What the sampler measured over one interval (`GET /v1/stats`, and the
/// `stats` events of `GET /v1/events`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StatsSample {
    /// End of the interval, in milliseconds since the Unix epoch.
    pub time: u64,
    /// Length of the interval in milliseconds.
    pub interval_ms: u64,
    pub host: HostSample,
    /// Running VMs.
    pub vms: Vec<VmSample>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HostSample {
    /// How busy each online CPU was, 0–100 (%).
    pub cpus: Vec<CpuBusy>,
    /// The kernel's clock source now, such as `tsc` or `hpet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clocksource: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<StatsHint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CpuBusy {
    pub cpu: u32,
    pub busy: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmSample {
    pub vm: String,
    pub vcpus: Vec<VcpuSample>,
    /// CPU time of QEMU's other threads (IO, emulator), in % of one CPU.
    pub other: f32,
    /// VM exits per second, all vCPUs together; none when QEMU cannot say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exits: Option<ExitRates>,
    /// What looks wrong over the last 30 seconds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<StatsHint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VcpuSample {
    pub index: u32,
    /// Host thread that runs it.
    pub thread: i32,
    /// Host CPU it ran on last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_cpu: Option<u32>,
    /// Time it ran, 0–100 (% of the interval).
    pub busy: f32,
    /// Time it was ready but waited for a host CPU (the host-side steal),
    /// 0–100 (% of the interval).
    pub wait: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exits: Option<ExitRates>,
}

/// VM exits per second, by reason (KVM's counters).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct ExitRates {
    pub total: f64,
    /// The guest went idle (HLT).
    pub halt: f64,
    /// Port IO.
    pub io: f64,
    /// Memory-mapped IO.
    pub mmio: f64,
    /// Host interrupts arriving while the guest ran.
    pub irq: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StatsHint {
    pub level: Level,
    /// Stable identifier, e.g. `vcpu.saturated`.
    pub code: String,
    pub message: String,
}

/// The samples kept in memory (the last 10 minutes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct StatsHistory {
    pub interval_ms: u64,
    pub samples: Vec<StatsSample>,
}

/// Who uses which host CPU now (`GET /v1/host/cpus`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CpuAllocation {
    /// CPUs the host keeps (host.toml's `cpu.reserved`, worked out).
    pub reserved: String,
    /// VMs that are up, by name.
    pub vms: Vec<VmCpus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmCpus {
    pub vm: String,
    /// vCPUs per guest core (`cpu.threads`): a guest core's vCPUs move
    /// together.
    pub threads: u32,
    pub placement: kiln_plan::Placement,
}

/// A snapshot of a stopped VM: every writable qcow2 disk at that moment
/// (qcow2 internal snapshots) and a copy of its firmware state (UEFI
/// variables, TPM).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Snapshot {
    pub id: String,
    /// What the user called it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// When it was taken, in milliseconds since the Unix epoch.
    pub created: u64,
    /// The disk images it covers.
    pub disks: Vec<String>,
    /// Images among `disks` that no longer have it (changed outside Kiln).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// Body of `POST /v1/vms/{name}/snapshots`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct NewSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}
