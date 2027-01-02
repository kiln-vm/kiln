//! Wire types shared by `kilnd`, `kiln-gateway` and the `kiln` CLI.
//!
//! Everything here is plain data: serde for the JSON encoding and utoipa for
//! the OpenAPI schema that the web UI's TypeScript types are generated from.

use serde::{Deserialize, Serialize};

pub use kiln_hostinfo::{HostInfo, HostStatus};
pub use kiln_plan::{GuestIdentity, GuestPart, HostAdvice, Level, Plan};
pub use kiln_spec::{Issue, KeyPart, TextEdit, VmSpec, valid_name as valid_vm_name};
use utoipa::ToSchema;

mod error;
pub use error::{ApiError, ErrorCode};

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
    /// kilnd found a record of it running but cannot manage it (the record
    /// is unreadable, or QEMU does not answer). It may still run: it does
    /// not start, and what it holds stays held.
    Lost,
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
    /// How its last run ended, when it has ended since the VM got its
    /// storage directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit: Option<ExitInfo>,
}

/// How a run of a VM ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExitInfo {
    /// When kilnd saw it end, in milliseconds since the epoch.
    pub time: u64,
    pub reason: ExitReason,
    /// QEMU's exit status, when kilnd started it itself (`exit status: 1`,
    /// `signal: 9 (SIGKILL)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The last lines of QEMU's log.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_tail: Vec<String>,
}

/// Why a run ended, from QEMU's `SHUTDOWN` and `GUEST_PANICKED` events,
/// what was asked of kilnd, and QEMU's exit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason {
    /// The guest powered off by itself.
    GuestShutdown,
    /// Shut down on request (`shutdown`, the power button, host shutdown).
    UserShutdown,
    /// Stopped on request without the guest (`stop`).
    Forced,
    /// The guest reported a panic (needs a `pvpanic` device and its
    /// driver in the guest).
    GuestCrashed,
    /// QEMU exited by itself with an error or a signal.
    QemuFailed,
    /// Something outside Kiln ended QEMU with a signal it handles
    /// (SIGTERM, SIGINT, SIGHUP): QEMU said so (`SHUTDOWN` with
    /// `host-signal`). Meant, so not a crash.
    ExternalStop,
    /// Nothing said why: a QEMU taken over from an earlier kilnd that
    /// exited without an event.
    Unknown,
}

impl ExitReason {
    /// Whether nobody meant it to end: what `on_crash` is for.
    pub fn is_crash(self) -> bool {
        matches!(
            self,
            ExitReason::GuestCrashed | ExitReason::QemuFailed | ExitReason::Unknown
        )
    }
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

/// One run of a VM whose process logs are kept (the newest ten).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogRun {
    /// When the run started, in milliseconds since the Unix epoch; names
    /// the run in `GET /v1/vms/{name}/logs/{run}/{process}`.
    pub run: u64,
    /// The processes that logged: `qemu`, `swtpm`, …
    pub processes: Vec<String>,
}

/// The end of one process log of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogText {
    pub run: u64,
    pub process: String,
    pub text: String,
    /// Whether the log is longer than what is given (its last 256 KiB).
    pub truncated: bool,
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

/// Answer of `GET /v1/fs`: one directory of the host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DirListing {
    /// The directory, with symbolic links and `..` resolved.
    pub path: String,
    /// Its parent; none for `/`.
    pub parent: Option<String>,
    /// Directories first, then by name.
    pub entries: Vec<DirEntry>,
    /// The directory has more entries than were listed.
    pub truncated: bool,
}

/// One entry of a [`DirListing`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DirEntry {
    pub name: String,
    /// What it is; a symbolic link counts as what it points to.
    pub kind: EntryKind,
    /// Bytes: the file's size, or the block device's capacity.
    pub size: Option<u64>,
    /// Where a symbolic link points, as written in the link.
    pub link: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Dir,
    File,
    /// A block device, such as a disk or a partition.
    Block,
    /// A symbolic link whose target does not exist.
    Broken,
    /// A socket, pipe or character device.
    Other,
}

/// Changes for one start only; the configuration stays as it is. `args`
/// are applied after `[[qemu.arg]]` and before plugins.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StartOptions {
    /// Argument sets of the configuration to apply this time: the
    /// `[[qemu.arg]]` entries whose `with` is one of these names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// QEMU argument edits, in the form of `[[qemu.arg]]` (without `with`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<kiln_spec::ArgEdit>,
    /// Plugins of the configuration not to run this time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_plugins: Vec<String>,
}

impl StartOptions {
    pub fn is_empty(&self) -> bool {
        self.with.is_empty() && self.args.is_empty() && self.skip_plugins.is_empty()
    }

    /// What is wrong with the request itself, as `args[0].flag` etc.
    /// Whether the VM has the sets named in `with` is for its configuration
    /// to say.
    pub fn issues(&self) -> Vec<Issue> {
        let mut v = kiln_spec::check_arg_edits(&self.args, "args");
        for (i, e) in self.args.iter().enumerate() {
            if e.with.is_some() {
                v.push(Issue::new(
                    &format!("args[{i}].with"),
                    "只改这一次的参数不用写 with",
                ));
            }
        }
        for (i, p) in self.skip_plugins.iter().enumerate() {
            if !kiln_spec::valid_name(p) {
                v.push(Issue::new(&format!("skip_plugins[{i}]"), "插件名无效"));
            }
        }
        v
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

/// Every identity a VM has had, and what a new one can be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmIdentities {
    /// Oldest first.
    pub identities: Vec<VmIdentity>,
    /// The brands the VM's plugins offer.
    pub brands: Vec<String>,
}

/// One identity of a VM: the computer its guest sees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmIdentity {
    /// Counted from 1 in the order they came; never changes.
    pub number: u32,
    /// When the configuration first had it, in milliseconds since the Unix
    /// epoch. For one from before they were numbered, the earliest time it
    /// is known from.
    pub since: u64,
    /// The configuration has it: the VM starts with it.
    pub current: bool,
    /// The VM is running with it.
    pub running: bool,
    /// The computer the guest sees with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestIdentity>,
    /// Why `guest` is not known: what went wrong with a plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Body of `POST /v1/vms/{name}/identities`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct NewIdentity {
    /// One of the brands the VM's plugins offer; left out, the brand stays
    /// as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
}

/// The configuration has another identity now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct IdentityChange {
    pub identity: VmIdentity,
    /// The number of the one it had before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<u32>,
    /// What plugins warn about now and did not before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Numbers that are the same as before, such as a MAC set in
    /// `[[network]]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<String>,
}

/// Header a caller may set to say what it is, e.g. the web gateway sends
/// `gateway 192.168.1.5:51234` (the browser's address). kilnd copies it into
/// the audit log as told; who the caller is comes from the socket.
pub const CLIENT_HEADER: &str = "kiln-client";

/// One request in kilnd's audit log (`GET /v1/audit`): every request that
/// changes something, every remote-screen connection, and every request
/// from a caller that was not let in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AuditEntry {
    /// When the request arrived, in milliseconds since the Unix epoch.
    pub time: u64,
    /// The caller's uid, from the socket's peer credentials.
    pub uid: u32,
    /// The caller's user name, when the uid has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    /// What the caller says it is ([`CLIENT_HEADER`]); not verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// False when the caller was not let in.
    pub allowed: bool,
    pub method: String,
    /// Path and query, e.g. `/v1/vms/win11/shutdown?timeout=60`.
    pub path: String,
    /// The VM the path names, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm: Option<String>,
    /// The HTTP status kilnd answered with.
    pub status: u16,
    /// How long kilnd took to answer, in milliseconds.
    pub millis: u64,
    /// The error code and message, when the request failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The request body, when it is JSON of at most 4 KiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    /// Size of the request body in bytes.
    #[serde(default)]
    pub body_bytes: u64,
}

/// What edits to the QEMU command line may not touch (`GET /v1/qemu/locks`):
/// the same lists that bind plan plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct QemuLocks {
    /// Arguments Kiln relies on, by the ID the plan shows: they cannot be
    /// changed or removed.
    pub args: Vec<Locked>,
    /// Flags that cannot be added, e.g. `-monitor`.
    pub flags: Vec<Locked>,
}

/// One locked argument or flag, with why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Locked {
    /// The argument ID (`qmp`) or the flag (`-monitor`).
    pub name: String,
    pub why: String,
}

/// Body of `POST /v1/host/bench`: measure how late timers fire on host CPUs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BenchRequest {
    /// CPUs to measure, e.g. `"4-7,20-23"`. Default: every online CPU that
    /// no running VM's vCPUs may use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<String>,
    /// How long to measure, 1–300 seconds. Default 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    /// Timer period in microseconds, 100–100000. Default 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_us: Option<u32>,
    /// SCHED_FIFO priority of the measuring threads, 1–99; 0 measures with
    /// normal scheduling. Default 80.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
}

/// Effective scheduling policy, including fallback when FIFO was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Scheduling {
    Normal,
    Fifo { priority: u8 },
}

impl TryFrom<String> for Scheduling {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        if s == "normal" {
            return Ok(Self::Normal);
        }
        let priority = s
            .strip_prefix("fifo ")
            .and_then(|p| p.parse().ok())
            .filter(|p| (1..=99).contains(p))
            .ok_or("expected normal or fifo 1–99")?;
        Ok(Self::Fifo { priority })
    }
}

impl std::fmt::Display for Scheduling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Normal => f.write_str("normal"),
            Self::Fifo { priority } => write!(f, "fifo {priority}"),
        }
    }
}

impl From<Scheduling> for String {
    fn from(s: Scheduling) -> String {
        s.to_string()
    }
}

/// Answer of `POST /v1/host/bench`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct BenchResult {
    pub seconds: u32,
    pub interval_us: u32,
    /// How the measuring threads were scheduled: `fifo 80` or `normal`.
    #[schema(value_type = String)]
    pub scheduling: Scheduling,
    /// The host's clock source while measuring, e.g. `tsc`.
    pub clocksource: String,
    /// One row per measured CPU.
    pub cpus: Vec<CpuLatency>,
    /// CPUs asked for (or online) that were not measured, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCpu>,
    /// Things to know when reading the numbers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Timer wake-up latency on one CPU: how long after the requested moment
/// the measuring thread ran again, in microseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CpuLatency {
    pub cpu: u32,
    pub samples: u64,
    pub min_us: f64,
    pub avg_us: f64,
    pub p99_us: f64,
    pub p999_us: f64,
    pub max_us: f64,
    /// Wake-ups more than 100 µs late.
    pub over_100us: u64,
    /// Interrupts the CPU took while measuring, per second.
    pub irqs_per_second: f64,
    /// The interrupt sources that fired most on this CPU, busiest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_irqs: Vec<IrqCount>,
}

/// How often one interrupt source fired on one CPU while measuring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IrqCount {
    /// The `/proc/interrupts` row: a number or a name such as `LOC`.
    pub irq: String,
    /// What it is, e.g. `Local timer interrupts` or `nvme0q3`.
    pub name: String,
    pub count: u64,
}

/// A CPU that `POST /v1/host/bench` did not measure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SkippedCpu {
    pub cpu: u32,
    pub reason: String,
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
