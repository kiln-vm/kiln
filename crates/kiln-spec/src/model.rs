//! The configuration structure: one TOML file per virtual machine.
//!
//! Fields left out take defaults; some defaults depend on `guest.os` and are
//! resolved by the plan engine, which is why they are `Option` here.
//! Unknown keys are rejected, so a typo never silently does nothing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::cpulist::CpuList;
use crate::size::MemSize;

/// The schema version this build writes and understands.
pub const CURRENT_SCHEMA: u32 = 2;

/// One virtual machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSpec {
    /// Schema version of this file; see [`CURRENT_SCHEMA`].
    pub schema: u32,
    /// Name, also the file name: lower-case letters, digits, `-` and `_`.
    #[schema(value_type = String)]
    pub name: crate::VmName,
    /// Kiln's own ID of the VM, written in when the file is first saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<crate::VmId>,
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
    #[serde(default)]
    pub clock: Clock,
    #[serde(default, rename = "disk", skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<Disk>,
    #[serde(default, rename = "network", skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<Network>,
    #[serde(default, rename = "pci", skip_serializing_if = "Vec::is_empty")]
    pub pci: Vec<PciPassthrough>,
    #[serde(default, rename = "usb", skip_serializing_if = "Vec::is_empty")]
    pub usb: Vec<UsbPassthrough>,
    #[serde(default, rename = "acpi_table", skip_serializing_if = "Vec::is_empty")]
    pub acpi_tables: Vec<AcpiTable>,
    #[serde(default)]
    pub display: Display,
    #[serde(default)]
    pub controllers: Controllers,
    #[serde(default)]
    pub kvm: Kvm,
    #[serde(default)]
    pub identity: Identity,
    #[serde(default)]
    pub lifecycle: crate::Lifecycle,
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
    /// `exclusive` (default), `shared`, `none`, or a host CPU list such as
    /// `0-15` with one CPU per vCPU: vCPU *i* runs on the *i*-th lowest CPU
    /// of the list.
    #[serde(default)]
    #[schema(value_type = String)]
    pub pin: Pinning,
    /// Host CPUs for QEMU's other threads. Defaults to the host's reserved
    /// CPUs for `exclusive` and CPU lists, and to the shared pool for
    /// `shared`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub emulator_cpus: Option<CpuList>,
    /// Host CPUs for the disks' IO threads. Defaults to wherever QEMU's
    /// other threads run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub iothread_cpus: Option<CpuList>,
    /// Keep host processes (the init, system and user units) off the
    /// vCPUs' CPUs while the VM runs.
    #[serde(default)]
    pub isolate_host: bool,
    /// Move host interrupts off the vCPUs' CPUs while the VM runs.
    #[serde(default)]
    pub migrate_irqs: bool,
    /// Switch the vCPUs' CPUs to the `performance` cpufreq governor while
    /// the VM runs.
    #[serde(default)]
    pub performance: bool,
    /// Nice value of the vCPU threads, −20 to 19.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcpu_nice: Option<i32>,
    /// Let the guest idle its CPUs itself (`-overcommit cpu-pm=on`). Only
    /// sensible when its CPUs are its own.
    #[serde(default)]
    pub guest_pm: bool,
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
    /// When the VM starts, kilnd gives it whole free cores that no other
    /// VM uses, and pins each vCPU to one of them.
    #[default]
    Exclusive,
    /// vCPUs float on the shared pool: cores neither reserved for the host
    /// nor held by an exclusive VM.
    Shared,
    /// vCPUs float on any host CPU.
    None,
    /// vCPU *i* runs on the *i*-th lowest CPU of the list; the VM holds
    /// these CPUs while it runs.
    Manual(CpuList),
}

impl Pinning {
    /// Each vCPU runs on a CPU of its own.
    pub fn dedicated(&self) -> bool {
        matches!(self, Pinning::Exclusive | Pinning::Manual(_))
    }
}

impl Serialize for Pinning {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Pinning::Exclusive => s.serialize_str("exclusive"),
            Pinning::Shared => s.serialize_str("shared"),
            Pinning::None => s.serialize_str("none"),
            Pinning::Manual(l) => s.collect_str(l),
        }
    }
}

impl<'de> Deserialize<'de> for Pinning {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.trim() {
            "exclusive" => Ok(Pinning::Exclusive),
            "shared" => Ok(Pinning::Shared),
            "none" => Ok(Pinning::None),
            // An explicit "auto" means the default, as for every key.
            "auto" => Ok(Pinning::Exclusive),
            other => other.parse().map(Pinning::Manual).map_err(|e| {
                serde::de::Error::custom(format!(
                    "pin 应为 exclusive、shared、none 或 CPU 列表：{e}"
                ))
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
    /// Secure Boot; `auto` turns it on for Windows guests.
    #[serde(default)]
    pub secure_boot: Switch,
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
    /// A software TPM 2.0 (swtpm); `auto` turns it on for Windows guests.
    #[serde(default)]
    pub enable: Switch,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HyperV {
    /// Hyper-V enlightenments; `auto` turns them on for Windows guests.
    #[serde(default)]
    pub enable: Switch,
    /// Enlightenments to leave out of the recommended set, e.g. `stimer-direct`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

/// Controllers the VM gets even with nothing attached, so devices can be
/// plugged in while it runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Controllers {
    /// An xHCI USB controller, for USB devices from the configuration, the
    /// VNC tablet and USB devices plugged in while the VM runs.
    #[serde(default = "yes_controller")]
    pub usb: bool,
}

impl Default for Controllers {
    fn default() -> Self {
        Controllers { usb: true }
    }
}

fn yes_controller() -> bool {
    true
}

/// A switch with an automatic setting: `"auto"`, `"on"` or `"off"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Switch {
    #[default]
    Auto,
    On,
    Off,
}

impl Switch {
    /// On or off, with `auto` decided by `auto`.
    pub fn resolve(self, auto: bool) -> bool {
        match self {
            Switch::Auto => auto,
            Switch::On => true,
            Switch::Off => false,
        }
    }
}

/// The guest's clocks. Every key defaults to `auto`, which picks what suits
/// the guest system and the host.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    /// The clock the guest keeps time with.
    #[serde(default)]
    pub source: ClockSource,
    /// Tell the guest the TSC runs at a constant rate (`invtsc`).
    #[serde(default)]
    pub invtsc: Switch,
    /// The guest's TSC frequency, e.g. `"2.5GHz"` or `"2495286kHz"`.
    #[serde(default)]
    #[schema(value_type = String)]
    pub tsc_frequency: TscFrequency,
    /// The emulated HPET.
    #[serde(default)]
    pub hpet: Switch,
    /// What the guest's real-time clock starts from.
    #[serde(default)]
    pub rtc_base: RtcBase,
    /// The time zone the real-time clock keeps when it starts from local
    /// time, as a tz database name such as `"Asia/Shanghai"`; without it,
    /// the host's. Lets a guest live in another zone than the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtc_timezone: Option<String>,
    /// Catch up on RTC interrupts the guest missed.
    #[serde(default)]
    pub rtc_driftfix: RtcDriftfix,
    /// What to do with PIT ticks the guest missed.
    #[serde(default)]
    pub pit_lost_ticks: PitLostTicks,
    /// The paravirtual kvmclock.
    #[serde(default)]
    pub kvmclock: Switch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClockSource {
    /// Windows with Hyper-V: `hyperv`; Windows without: `tsc`; other
    /// guests: `kvmclock`.
    #[default]
    Auto,
    /// The Hyper-V reference clock (`hv-time`).
    Hyperv,
    Kvmclock,
    /// The TSC itself, with the guest told it is invariant.
    Tsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RtcBase {
    /// Windows: `localtime`; other guests: `utc`.
    #[default]
    Auto,
    Utc,
    Localtime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RtcDriftfix {
    /// `slew` for Windows and for guests that keep time with the TSC.
    #[default]
    Auto,
    Slew,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PitLostTicks {
    /// `discard` for Windows and for guests that keep time with the TSC,
    /// otherwise QEMU's default.
    #[default]
    Auto,
    Discard,
    Delay,
}

/// `auto`, or a frequency in Hz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TscFrequency {
    /// The host's TSC frequency, as KVM reports it; fixed while the VM runs.
    #[default]
    Auto,
    Hz(u64),
}

impl TscFrequency {
    /// Lowest and highest accepted value: 100 MHz to 10 GHz.
    pub const RANGE: std::ops::RangeInclusive<u64> = 100_000_000..=10_000_000_000;
}

impl std::str::FromStr for TscFrequency {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let t = s.trim();
        if t == "auto" {
            return Ok(TscFrequency::Auto);
        }
        let lower = t.to_ascii_lowercase();
        let (num, mul) = [("ghz", 1e9), ("mhz", 1e6), ("khz", 1e3), ("hz", 1.0)]
            .into_iter()
            .find_map(|(u, m)| lower.strip_suffix(u).map(|n| (n.trim().to_string(), m)))
            .unwrap_or((lower.clone(), 1.0));
        let value: f64 = num
            .parse()
            .map_err(|_| format!("「{t}」不是频率，应写成 auto 或带单位的数，如 \"2.5GHz\""))?;
        let hz = (value * mul).round();
        if !hz.is_finite() || hz < 0.0 || !TscFrequency::RANGE.contains(&(hz as u64)) {
            return Err(format!("TSC 频率「{t}」超出范围（100MHz 到 10GHz）"));
        }
        Ok(TscFrequency::Hz(hz as u64))
    }
}

impl std::fmt::Display for TscFrequency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TscFrequency::Auto => f.write_str("auto"),
            TscFrequency::Hz(n) if n % 1000 == 0 => write!(f, "{}kHz", n / 1000),
            TscFrequency::Hz(n) => write!(f, "{n}Hz"),
        }
    }
}

impl Serialize for TscFrequency {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TscFrequency {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Number(u64),
        }
        match Raw::deserialize(d)? {
            Raw::Text(t) => t.parse().map_err(serde::de::Error::custom),
            Raw::Number(n) => format!("{n}Hz").parse().map_err(serde::de::Error::custom),
        }
    }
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
    /// An IO thread of its own, so its reads and writes do not wait on
    /// QEMU's main thread. Only virtio disks have one; `auto` is on for
    /// them.
    #[serde(default)]
    pub iothread: Switch,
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
    #[schema(value_type = Vec<String>)]
    pub forward: Vec<crate::PortForward>,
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
    Igb,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PciPassthrough {
    /// Host PCI address: `0000:01:00.0` or `01:00.0`.
    pub address: String,
    /// Option ROM file to present instead of the device's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rom: Option<String>,
    /// Pass it through even though the host is using it (a screen that is
    /// on, mounted storage, the default route): an error becomes a warning.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
}

/// An extra ACPI table for the guest, from a compiled table file (`.aml`
/// or `.dat`, header included), such as the battery a laptop GPU's driver
/// wants to see. QEMU checks the file when the VM starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpiTable {
    /// Absolute path of the table file.
    pub file: String,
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
    /// Whether the web console may take over keyboard and mouse. Off: the
    /// remote screen only shows the picture, and kilnd drops any input a
    /// viewer sends. Read when a viewer connects, so it applies without a
    /// restart.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input: bool,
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
            input: false,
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

/// KVM module parameters, set while the VM runs and restored when it
/// stops. They apply to the whole host: VMs that run together must agree.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Kvm {
    /// `halt_poll_ns`: how long a halted vCPU polls before sleeping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halt_poll_ns: Option<u32>,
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
    /// Brand of the computer the guest sees, one of those the VM's plugins
    /// offer, e.g. `dell`. Left out, the plugins' own settings decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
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
    /// Edits to the arguments Kiln builds (`[[qemu.arg]]`), applied after
    /// the plan is built and before plugins run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arg: Vec<ArgEdit>,
}

/// One edit to the QEMU command line, by argument ID as the plan shows it.
///
/// - Change: `id`, then any of `value` (the whole value), `set` (options
///   to set, added when missing) and `unset` (options to drop).
/// - Remove: `id` and `remove = true`.
/// - Add: `flag`, optionally `value` and `id` (default `user:<n>`).
///
/// With `with`, the entry belongs to that argument set and applies only to
/// starts that ask for it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArgEdit {
    /// The argument set this entry belongs to: it applies only when the VM
    /// is started with it (`kiln vm start <name> --with <set>`). Several
    /// entries may share a set. Without it the entry always applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Adds a new argument with this flag, e.g. `-device`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag: Option<crate::Flag>,
    /// The whole value in QEMU syntax, e.g. `virtio-rng-pci,id=rng0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remove: bool,
}
