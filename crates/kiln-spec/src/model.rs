//! The configuration structure: one TOML file per virtual machine.
//!
//! Fields left out take defaults; some defaults depend on `guest.os` and are
//! resolved by the plan engine, which is why they are `Option` here.
//! Unknown keys are rejected, so a typo never silently does nothing.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::cpulist::CpuList;
use crate::size::MemSize;

/// The schema version this build writes and understands.
pub const CURRENT_SCHEMA: u32 = 1;

/// One virtual machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSpec {
    /// Schema version of this file; see [`CURRENT_SCHEMA`].
    pub schema: u32,
    /// Name, also the file name: lower-case letters, digits, `-` and `_`.
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub guest: Guest,
    pub cpu: Cpu,
    pub memory: Memory,
    #[serde(default)]
    pub firmware: Firmware,
    #[serde(default)]
    pub tpm: Tpm,
    #[serde(default)]
    pub hyperv: HyperV,
    #[serde(default, rename = "disk", skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<Disk>,
    #[serde(default, rename = "network", skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<Network>,
    #[serde(default, rename = "pci", skip_serializing_if = "Vec::is_empty")]
    pub pci: Vec<PciPassthrough>,
    #[serde(default, rename = "usb", skip_serializing_if = "Vec::is_empty")]
    pub usb: Vec<UsbPassthrough>,
    #[serde(default)]
    pub display: Display,
    #[serde(default)]
    pub tuning: Tuning,
    #[serde(default)]
    pub identity: Identity,
    #[serde(default, rename = "plugin", skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginRef>,
    #[serde(default)]
    pub qemu: QemuOptions,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Guest {
    /// Picks defaults that suit the guest: clock, Hyper-V, device models.
    #[serde(default)]
    pub os: GuestOs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuestOs {
    Windows,
    Linux,
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Cpu {
    #[serde(default = "one")]
    pub sockets: u32,
    pub cores: u32,
    #[serde(default = "one")]
    pub threads: u32,
    /// `host` passes the host CPU through; anything else is a QEMU CPU model.
    #[serde(default = "host_model")]
    pub model: String,
    /// `auto`, `none`, or a host CPU list such as `0-15` with one CPU per
    /// vCPU: vCPU *i* runs on the *i*-th lowest CPU of the list.
    #[serde(default)]
    #[schema(value_type = String)]
    pub pin: Pinning,
    /// Host CPUs for QEMU's other threads. Defaults to the CPUs not given to
    /// vCPUs when pinning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub emulator_cpus: Option<CpuList>,
    /// Cache description the guest sees.
    #[serde(default)]
    pub cache: CacheMode,
}

fn one() -> u32 {
    1
}

fn host_model() -> String {
    "host".into()
}

impl Cpu {
    pub fn vcpus(&self) -> u32 {
        self.sockets
            .saturating_mul(self.cores)
            .saturating_mul(self.threads)
    }
}

/// How vCPUs are placed on host CPUs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Pinning {
    /// Kiln picks host CPUs from the host's topology.
    #[default]
    Auto,
    /// vCPUs float on any host CPU.
    None,
    /// vCPU *i* runs on the *i*-th lowest CPU of the list.
    Manual(CpuList),
}

impl Serialize for Pinning {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Pinning::Auto => s.serialize_str("auto"),
            Pinning::None => s.serialize_str("none"),
            Pinning::Manual(l) => s.collect_str(l),
        }
    }
}

impl<'de> Deserialize<'de> for Pinning {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.trim() {
            "auto" => Ok(Pinning::Auto),
            "none" => Ok(Pinning::None),
            other => other.parse().map(Pinning::Manual).map_err(|e| {
                serde::de::Error::custom(format!("pin 应为 auto、none 或 CPU 列表：{e}"))
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    /// The host's cache layout when all vCPUs are pinned inside one L3
    /// domain, otherwise QEMU's.
    #[default]
    Auto,
    Host,
    Emulated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    /// Size with a binary unit: `8G`, `512M`.
    #[schema(value_type = String)]
    pub size: MemSize,
    /// Allocate all guest memory before the guest starts.
    #[serde(default)]
    pub prealloc: bool,
    /// Back guest memory with 2 MiB huge pages reserved on the host.
    #[serde(default)]
    pub hugepages: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Firmware {
    #[serde(default, rename = "type")]
    pub kind: FirmwareKind,
    /// Defaults to on for Windows guests with UEFI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secure_boot: Option<bool>,
    /// UEFI code image; normally chosen from the host's firmware descriptors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// UEFI variable store template; normally from the same descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vars_template: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FirmwareKind {
    #[default]
    Uefi,
    Bios,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Tpm {
    /// A software TPM 2.0 (swtpm). Defaults to on for Windows guests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HyperV {
    /// Hyper-V enlightenments. Defaults to on for Windows guests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable: Option<bool>,
    /// Enlightenments to leave out of the recommended set, e.g. `stimer-direct`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    /// Defaults to `disk0`, `disk1`, … in file order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Absolute path to an image file or a block device.
    pub path: String,
    /// Guessed from the extension when left out (`.qcow2`, `.raw`, `.img`, `.iso`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<DiskFormat>,
    #[serde(default)]
    pub media: DiskMedia,
    /// Defaults to NVMe for Windows guests and virtio otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<DiskBus>,
    #[serde(default)]
    pub cache: DiskCache,
    #[serde(default)]
    pub aio: DiskAio,
    /// Pass discard (TRIM) requests to the image.
    #[serde(default = "yes")]
    pub discard: bool,
    #[serde(default)]
    pub readonly: bool,
    /// Boot order, lowest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<u32>,
    /// Serial number the guest sees; generated from the identity seed when
    /// left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiskFormat {
    Qcow2,
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiskMedia {
    #[default]
    Disk,
    Cdrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiskBus {
    Nvme,
    Virtio,
    Sata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiskCache {
    /// Bypass the host page cache (O_DIRECT).
    #[default]
    None,
    Writeback,
    /// Ignore flushes: fast, loses data on a host crash.
    Unsafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiskAio {
    #[default]
    IoUring,
    Native,
    Threads,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Network {
    /// Defaults to `net0`, `net1`, … in file order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub mode: NetMode,
    /// Defaults to e1000e for Windows guests and virtio otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<NicModel>,
    /// Generated from the identity seed when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    /// Host bridge, for `mode = "bridge"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge: Option<String>,
    /// Existing tap interface, for `mode = "tap"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Port forwards for `mode = "user"`: `tcp:127.0.0.1:2222-22`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forward: Vec<String>,
    /// Leave the adapter out without deleting its settings.
    #[serde(default = "yes")]
    pub enable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetMode {
    /// QEMU's built-in NAT, no host setup needed.
    User,
    /// A port on a host bridge, through qemu-bridge-helper.
    Bridge,
    Tap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NicModel {
    Virtio,
    E1000e,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PciPassthrough {
    /// Host PCI address: `0000:01:00.0` or `01:00.0`.
    pub address: String,
    /// Option ROM file to present instead of the device's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rom: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UsbPassthrough {
    /// Defaults to `usb0`, `usb1`, … in file order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// USB vendor ID, hexadecimal: `0x258a` or `258a`.
    pub vendor: String,
    pub product: String,
    /// Guest port on the USB controller: `1`–`8`, or `1.2` behind a hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// Start without the device when it is not plugged in.
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Display {
    #[serde(default = "vnc", rename = "type")]
    pub kind: DisplayKind,
    /// Virtual graphics card; defaults to `std` for Windows guests and
    /// `virtio` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vga: Option<VgaModel>,
    /// Initial resolution: `1920x1080`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    /// A USB tablet, so the remote pointer lines up with the guest's.
    #[serde(default = "yes")]
    pub tablet: bool,
}

fn vnc() -> DisplayKind {
    DisplayKind::Vnc
}

impl Default for Display {
    fn default() -> Self {
        Display {
            kind: DisplayKind::Vnc,
            vga: None,
            resolution: None,
            tablet: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DisplayKind {
    /// No virtual display, e.g. with a passed-through GPU.
    None,
    /// A virtual display served over VNC on a Unix socket.
    Vnc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VgaModel {
    Std,
    Virtio,
    Bochs,
}

/// Host-side tuning. Every change here is recorded and undone when the VM
/// stops.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Tuning {
    /// Keep host processes (init, system, user slices) off the vCPUs' CPUs.
    #[serde(default)]
    pub isolate_host: bool,
    /// Move host interrupts off the vCPUs' CPUs.
    #[serde(default)]
    pub migrate_irqs: bool,
    /// Switch the vCPUs' CPUs to the `performance` cpufreq governor.
    #[serde(default)]
    pub cpu_performance: bool,
    /// KVM `halt_poll_ns` while the VM runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halt_poll_ns: Option<u32>,
    /// Nice value for vCPU threads, −20 to 19.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcpu_nice: Option<i32>,
    /// Let the guest idle its CPUs itself (`-overcommit cpu-pm=on`). Only
    /// sensible when its CPUs are dedicated.
    #[serde(default)]
    pub cpu_pm: bool,
}

/// Hardware identity. Unique identifiers are derived from `seed`, so each
/// VM gets its own and keeps it; any of them can be set explicitly.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    /// 64 hexadecimal digits. Kiln fills it in when the file is saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    /// System and chassis serial number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_serial: Option<String>,
}

/// A plan plugin to run after Kiln builds the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginRef {
    /// Executable name under the plugin directory.
    pub name: String,
    /// Passed to the plugin unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub config: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QemuOptions {
    /// QEMU executable; defaults to the daemon's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Machine type: `q35` (latest) or a versioned one such as `pc-q35-11.1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Appended to the command line as given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
}
