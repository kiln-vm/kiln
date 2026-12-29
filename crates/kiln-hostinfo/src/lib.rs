//! Read-only host probing. Everything comes from `/proc`, `/sys`, `/dev`
//! and QEMU's firmware descriptors, read under a configurable root so tests
//! can point it at a fake tree. Nothing here needs root or changes the host.
//!
//! A missing or unreadable piece never fails the probe: the field is left
//! empty and the reason is added to [`HostInfo::problems`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

mod firmware;
mod image;
mod pci_ids;
pub mod runtime;
mod status;

pub use firmware::{FirmwareDescriptor, FirmwareInterface};
pub use image::{Backing, DiskImage, ImageProblem, MAX_LAYERS, probe_images, read_image};
pub use status::{HostStatus, probe_status};

/// What Kiln knows about the host.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct HostInfo {
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub kvm: KvmInfo,
    pub iommu: IommuInfo,
    pub pci: Vec<PciDevice>,
    pub usb: Vec<UsbDevice>,
    /// UEFI and BIOS images described by QEMU firmware descriptors, in
    /// priority order.
    pub firmware: Vec<FirmwareDescriptor>,
    pub kernel: KernelInfo,
    /// The host's own clock source.
    #[serde(default)]
    pub clock: ClockInfo,
    /// Bridges `qemu-bridge-helper` may attach to, from
    /// `/etc/qemu/bridge.conf` and the files it includes; `*` stands for
    /// `allow all`.
    pub bridge_allow: Vec<String>,
    /// Bridges it must not attach to (`deny`), which win over `allow`;
    /// `*` stands for `deny all`.
    #[serde(default)]
    pub bridge_deny: Vec<String>,
    /// The host's bridge interfaces, by name.
    #[serde(default)]
    pub bridges: Vec<HostBridge>,
    /// The disk images a plan is about, with the layers below them; only
    /// filled in when planning ([`probe_images`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<DiskImage>,
    /// Pieces that could not be read, for diagnostics.
    pub problems: Vec<String>,
}

/// A bridge interface on the host (`/sys/class/net/<name>/bridge`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HostBridge {
    pub name: String,
    /// The interface is up (`operstate` is `up`, or `unknown` with carrier).
    pub up: bool,
    /// Interfaces attached to it (`brif/`): the uplink and VMs' taps.
    pub ports: Vec<String>,
    /// Whether `qemu-bridge-helper` lets VMs attach (see
    /// [`HostInfo::bridge_allowed`]).
    pub allowed: bool,
}

impl HostInfo {
    /// The probed image at `path`.
    pub fn image(&self, path: &str) -> Option<&DiskImage> {
        self.images.iter().find(|i| i.path == path)
    }

    /// Whether `/etc/qemu/bridge.conf` lets `qemu-bridge-helper` attach to
    /// `bridge`: some `allow` matches and no `deny` does, as the helper
    /// decides.
    pub fn bridge_allowed(&self, bridge: &str) -> bool {
        acl_allows(&self.bridge_allow, &self.bridge_deny, bridge)
    }
}

/// Whether `bridge` is allowed and not denied, as qemu-bridge-helper decides.
pub fn acl_allows(allow: &[String], deny: &[String], bridge: &str) -> bool {
    let hit = |list: &[String]| list.iter().any(|a| a == "*" || a == bridge);
    hit(allow) && !hit(deny)
}

/// The bridges `/etc/qemu/bridge.conf` under `root` allows and denies, and
/// what could not be read.
pub fn bridge_acl(root: &Path) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut p = Prober {
        root: root.to_path_buf(),
        problems: Vec::new(),
    };
    let (allow, deny) = p.bridge_acl();
    (allow, deny, p.problems)
}

/// The USB devices plugged in now (under `root`).
pub fn usb_devices(root: &Path) -> Vec<UsbDevice> {
    Prober {
        root: root.to_path_buf(),
        problems: Vec::new(),
    }
    .usb()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CpuVendor {
    Amd,
    Intel,
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct CpuInfo {
    pub vendor: CpuVendor,
    pub model_name: String,
    /// The CPU flags Kiln's decisions depend on (see [`INTERESTING_FLAGS`]).
    pub flags: Vec<String>,
    /// cpufreq scaling driver, e.g. `amd-pstate-epp`.
    pub scaling_driver: Option<String>,
    /// SMT (hyper-threading) state from `/sys/devices/system/cpu/smt/control`:
    /// `on`, `off`, `forceoff`, `notsupported` or `notimplemented`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smt: Option<String>,
    pub cpus: Vec<LogicalCpu>,
}

impl CpuInfo {
    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }

    pub fn cpu(&self, id: u32) -> Option<&LogicalCpu> {
        self.cpus.iter().find(|c| c.id == id)
    }
}

/// CPU flags recorded in [`CpuInfo::flags`].
pub const INTERESTING_FLAGS: &[&str] = &[
    "svm",
    "vmx",
    "topoext",
    "constant_tsc",
    "nonstop_tsc",
    "x2apic",
    "hypervisor",
    "avx512f",
    "pdpe1gb",
];

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct LogicalCpu {
    pub id: u32,
    pub online: bool,
    pub package: u32,
    pub die: u32,
    pub core: u32,
    /// SMT siblings, this CPU included, in ascending order.
    pub siblings: Vec<u32>,
    /// CPUs sharing this CPU's last-level (L3) cache.
    pub l3: Vec<u32>,
    /// Preferred-core ranking from the firmware (higher is faster), if any.
    pub rank: Option<u32>,
    pub governor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct MemoryInfo {
    pub total_mib: u64,
    pub hugepages_2m_total: u64,
    pub hugepages_2m_free: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct KvmInfo {
    /// `/dev/kvm` exists.
    pub available: bool,
    /// `kvm_amd` or `kvm_intel`, when loaded.
    pub module: Option<String>,
    pub halt_poll_ns: Option<u64>,
    /// AMD AVIC / Intel APICv enabled in the KVM module.
    pub apicv: Option<bool>,
    pub nested: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct IommuInfo {
    /// The kernel has IOMMU groups, so VFIO passthrough is possible.
    pub enabled: bool,
    pub groups: u32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct PciDevice {
    /// `0000:01:00.0`
    pub address: String,
    /// `0x10de`
    pub vendor: String,
    pub device: String,
    pub subsystem_vendor: Option<String>,
    pub subsystem_device: Option<String>,
    /// Vendor name from the pci.ids database, when it is installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    /// Device name from the pci.ids database, when it is installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// `0x030000`
    pub class: String,
    pub driver: Option<String>,
    pub iommu_group: Option<u32>,
    /// The firmware used this device as the boot display.
    pub boot_vga: bool,
    /// Why the host itself needs it; passing it through takes that away.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_use: Vec<HostUse>,
}

/// A way the host is using a PCI device right now. A device in the path to
/// it counts too: the USB controller of a USB disk, for example.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostUse {
    /// Drives a screen that is on, through this DRM connector.
    Display { connector: String },
    /// Holds mounted filesystems or swap.
    Storage { device: String, mounts: Vec<String> },
    /// Carries the default route.
    Network { interface: String },
}

impl std::fmt::Display for HostUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostUse::Display { connector } => write!(f, "正在显示画面（{connector}）"),
            HostUse::Storage { device, mounts } => {
                let shown: Vec<&str> = mounts.iter().take(3).map(String::as_str).collect();
                let more = if mounts.len() > 3 { " 等" } else { "" };
                write!(f, "{device} 挂载在 {}{more}", shown.join("、"))
            }
            HostUse::Network { interface } => write!(f, "默认路由走网卡 {interface}"),
        }
    }
}

/// `0000:01:00.0`
fn is_pci_address(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[4] == b':'
        && b[7] == b':'
        && b[10] == b'.'
        && b.iter()
            .enumerate()
            .filter(|(i, _)| ![4, 7, 10].contains(i))
            .all(|(_, c)| c.is_ascii_hexdigit())
}

impl PciDevice {
    /// The base class byte: 0x03 display, 0x06 bridge, …
    pub fn base_class(&self) -> Option<u8> {
        let hex = self.class.trim_start_matches("0x");
        (hex.len() == 6)
            .then(|| u8::from_str_radix(&hex[..2], 16).ok())
            .flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct UsbDevice {
    pub bus: u32,
    pub device: u32,
    /// Physical port path, e.g. `3-2.1`.
    pub port_path: String,
    /// `0x258a`
    pub vendor: String,
    pub product: String,
    pub manufacturer_name: Option<String>,
    pub product_name: Option<String>,
    /// Link speed in Mbit/s.
    pub speed: Option<String>,
}

/// The kernel's clock sources, from `/sys/devices/system/clocksource`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct ClockInfo {
    /// The clock source in use, e.g. `tsc` or `hpet`.
    pub current: Option<String>,
    /// The clock sources the kernel can use. The TSC drops out of this list
    /// when the kernel finds it unstable.
    pub available: Vec<String>,
}

impl ClockInfo {
    /// Whether the kernel trusts the TSC; `None` when not known.
    pub fn tsc_stable(&self) -> Option<bool> {
        self.current.as_ref()?;
        Some(self.available.iter().any(|s| s == "tsc"))
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct KernelInfo {
    pub release: String,
    /// Command-line options that matter for VMs (isolcpus, nohz_full,
    /// IOMMU, huge pages). The rest, such as the root device, is not kept.
    pub cmdline: BTreeMap<String, String>,
    /// CPUs running without the periodic tick (`nohz_full`), from sysfs;
    /// empty when none, `None` when the kernel cannot do it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nohz_full: Option<String>,
    /// CPUs isolated from the scheduler (`isolcpus`), from sysfs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated: Option<String>,
}

/// Kernel command-line options recorded in [`KernelInfo::cmdline`].
pub const INTERESTING_CMDLINE: &[&str] = &[
    "isolcpus",
    "nohz_full",
    "rcu_nocbs",
    "irqaffinity",
    "iommu",
    "amd_iommu",
    "intel_iommu",
    "vfio-pci.ids",
    "hugepages",
    "hugepagesz",
    "default_hugepagesz",
];

/// Probes the host rooted at `root` (normally `/`).
pub fn probe(root: &Path) -> HostInfo {
    let mut p = Prober {
        root: root.to_path_buf(),
        problems: Vec::new(),
    };
    let info = HostInfo {
        cpu: p.cpu(),
        memory: p.memory(),
        kvm: p.kvm(),
        iommu: p.iommu(),
        pci: p.pci(),
        usb: p.usb(),
        firmware: firmware::probe(root, &mut p.problems),
        kernel: p.kernel(),
        clock: p.clock(),
        bridge_allow: Vec::new(),
        bridge_deny: Vec::new(),
        bridges: p.bridges(),
        images: Vec::new(),
        problems: Vec::new(),
    };
    let (allow, deny) = p.bridge_acl();
    let mut info = HostInfo {
        bridge_allow: allow,
        bridge_deny: deny,
        ..info
    };
    let allowed: Vec<bool> = info
        .bridges
        .iter()
        .map(|b| info.bridge_allowed(&b.name))
        .collect();
    for (b, ok) in info.bridges.iter_mut().zip(allowed) {
        b.allowed = ok;
    }
    HostInfo {
        problems: p.problems,
        ..info
    }
}

/// What the host uses the PCI function `address` for now: the same as
/// [`PciDevice::host_use`], without probing everything else.
pub fn host_use(root: &Path, address: &str) -> Vec<HostUse> {
    let p = Prober {
        root: root.to_path_buf(),
        problems: Vec::new(),
    };
    p.host_uses().remove(address).unwrap_or_default()
}

/// Whether the systemd unit `unit` is installed on the host.
pub fn has_unit(root: &Path, unit: &str) -> bool {
    let safe = !unit.is_empty() && !unit.contains('/') && unit != "." && unit != "..";
    safe && [
        "etc/systemd/system",
        "run/systemd/system",
        "usr/local/lib/systemd/system",
        "usr/lib/systemd/system",
        "lib/systemd/system",
    ]
    .iter()
    .any(|dir| root.join(dir).join(unit).symlink_metadata().is_ok())
}

/// Whether the host knows time zone `tz` (a tz database name such as
/// `Asia/Shanghai`): `<root>/usr/share/zoneinfo/<tz>` is a file. Names that
/// could leave the directory are never found.
pub fn has_timezone(root: &Path, tz: &str) -> bool {
    let safe = !tz.is_empty()
        && Path::new(tz)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    safe && root.join("usr/share/zoneinfo").join(tz).is_file()
}

/// Parses the kernel's CPU list notation, `0-3,8`.
pub fn parse_cpulist(s: &str) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for part in s.trim().split(',').filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        if a > b || b > 65535 {
            return None;
        }
        out.extend(a..=b);
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

struct Prober {
    root: PathBuf,
    problems: Vec<String>,
}

impl Prober {
    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel.trim_start_matches('/'))
    }

    /// Reads a file that may legitimately be missing.
    fn read_opt(&self, rel: impl AsRef<Path>) -> Option<String> {
        let path = self
            .root
            .join(rel.as_ref().strip_prefix("/").unwrap_or(rel.as_ref()));
        fs::read_to_string(path).ok().map(|s| s.trim().to_string())
    }

    /// Reads a file that should exist; notes a problem when it does not.
    fn read_req(&mut self, rel: &str) -> Option<String> {
        match fs::read_to_string(self.path(rel)) {
            Ok(s) => Some(s.trim().to_string()),
            Err(e) => {
                self.problems.push(format!("{rel}: {e}"));
                None
            }
        }
    }

    fn link_name(&self, rel: impl AsRef<Path>) -> Option<String> {
        let path = self
            .root
            .join(rel.as_ref().strip_prefix("/").unwrap_or(rel.as_ref()));
        fs::read_link(path)
            .ok()?
            .file_name()?
            .to_str()
            .map(str::to_string)
    }

    fn list_dir(&self, rel: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(rel))
            .map(|rd| {
                rd.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn cpu(&mut self) -> CpuInfo {
        let mut info = CpuInfo::default();
        if let Some(cpuinfo) = self.read_req("/proc/cpuinfo") {
            // The first processor block describes the CPU model.
            for line in cpuinfo.lines().take_while(|l| !l.trim().is_empty()) {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                match k.trim() {
                    "vendor_id" => {
                        info.vendor = match v.trim() {
                            "AuthenticAMD" => CpuVendor::Amd,
                            "GenuineIntel" => CpuVendor::Intel,
                            _ => CpuVendor::Other,
                        }
                    }
                    "model name" => info.model_name = v.trim().to_string(),
                    "flags" => {
                        info.flags = v
                            .split_whitespace()
                            .filter(|f| INTERESTING_FLAGS.contains(f))
                            .map(str::to_string)
                            .collect()
                    }
                    _ => {}
                }
            }
        }
        let base = "/sys/devices/system/cpu";
        info.scaling_driver = self.read_opt(format!("{base}/cpu0/cpufreq/scaling_driver"));
        let online = self
            .read_opt(format!("{base}/online"))
            .and_then(|s| parse_cpulist(&s))
            .unwrap_or_default();
        let mut ids: Vec<u32> = self
            .list_dir(base)
            .iter()
            .filter_map(|n| n.strip_prefix("cpu")?.parse().ok())
            .collect();
        ids.sort_unstable();
        for id in ids {
            let dir = format!("{base}/cpu{id}");
            let num = |p: &Prober, f: &str| {
                p.read_opt(format!("{dir}/topology/{f}"))
                    .and_then(|s| s.parse().ok())
            };
            let siblings = self
                .read_opt(format!("{dir}/topology/thread_siblings_list"))
                .and_then(|s| parse_cpulist(&s))
                .unwrap_or_else(|| vec![id]);
            let l3 = self.l3_of(&dir).unwrap_or_default();
            let rank = self
                .read_opt(format!("{dir}/cpufreq/amd_pstate_prefcore_ranking"))
                .or_else(|| self.read_opt(format!("{dir}/acpi_cppc/highest_perf")))
                .and_then(|s| s.parse().ok());
            info.cpus.push(LogicalCpu {
                id,
                online: online.contains(&id),
                package: num(self, "physical_package_id").unwrap_or(0),
                die: num(self, "die_id").unwrap_or(0),
                core: num(self, "core_id").unwrap_or(id),
                siblings,
                l3,
                rank,
                governor: self.read_opt(format!("{dir}/cpufreq/scaling_governor")),
            });
        }
        if info.cpus.is_empty() {
            self.problems.push(format!("{base}: no CPUs found"));
        }
        info.smt = self
            .read_opt("/sys/devices/system/cpu/smt/control")
            .map(|v| v.trim().to_string());
        info
    }

    fn l3_of(&self, cpu_dir: &str) -> Option<Vec<u32>> {
        for idx in self.list_dir(&format!("{cpu_dir}/cache")) {
            if !idx.starts_with("index") {
                continue;
            }
            let d = format!("{cpu_dir}/cache/{idx}");
            if self.read_opt(format!("{d}/level")).as_deref() == Some("3") {
                return self
                    .read_opt(format!("{d}/shared_cpu_list"))
                    .and_then(|s| parse_cpulist(&s));
            }
        }
        None
    }

    fn memory(&mut self) -> MemoryInfo {
        let total_kib = self
            .read_req("/proc/meminfo")
            .and_then(|m| {
                m.lines()
                    .find_map(|l| l.strip_prefix("MemTotal:"))
                    .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            })
            .unwrap_or(0);
        let hp = "/sys/kernel/mm/hugepages/hugepages-2048kB";
        let n = |p: &Prober, f: &str| {
            p.read_opt(format!("{hp}/{f}"))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
        };
        MemoryInfo {
            total_mib: total_kib / 1024,
            hugepages_2m_total: n(self, "nr_hugepages"),
            hugepages_2m_free: n(self, "free_hugepages"),
        }
    }

    fn kvm(&mut self) -> KvmInfo {
        let module = ["kvm_amd", "kvm_intel"]
            .into_iter()
            .find(|m| self.path(&format!("/sys/module/{m}")).is_dir())
            .map(str::to_string);
        let flag = |s: String| matches!(s.as_str(), "Y" | "y" | "1");
        let (apicv, nested) = match module.as_deref() {
            Some(m) => {
                let apicv_param = if m == "kvm_amd" {
                    "avic"
                } else {
                    "enable_apicv"
                };
                (
                    self.read_opt(format!("/sys/module/{m}/parameters/{apicv_param}"))
                        .map(flag),
                    self.read_opt(format!("/sys/module/{m}/parameters/nested"))
                        .map(flag),
                )
            }
            None => (None, None),
        };
        KvmInfo {
            available: self.path("/dev/kvm").exists(),
            module,
            halt_poll_ns: self
                .read_opt("/sys/module/kvm/parameters/halt_poll_ns")
                .and_then(|s| s.parse().ok()),
            apicv,
            nested,
        }
    }

    fn iommu(&mut self) -> IommuInfo {
        let groups = self.list_dir("/sys/kernel/iommu_groups").len() as u32;
        IommuInfo {
            enabled: groups > 0,
            groups,
        }
    }

    fn pci(&mut self) -> Vec<PciDevice> {
        let base = "/sys/bus/pci/devices";
        let mut uses = self.host_uses();
        let mut devices = self
            .list_dir(base)
            .into_iter()
            .map(|addr| {
                let d = format!("{base}/{addr}");
                let f = |p: &Prober, n: &str| p.read_opt(format!("{d}/{n}"));
                PciDevice {
                    vendor: f(self, "vendor").unwrap_or_default(),
                    device: f(self, "device").unwrap_or_default(),
                    subsystem_vendor: f(self, "subsystem_vendor"),
                    subsystem_device: f(self, "subsystem_device"),
                    class: f(self, "class").unwrap_or_default(),
                    driver: self.link_name(format!("{d}/driver")),
                    iommu_group: self
                        .link_name(format!("{d}/iommu_group"))
                        .and_then(|g| g.parse().ok()),
                    boot_vga: f(self, "boot_vga").as_deref() == Some("1"),
                    host_use: uses.remove(&addr).unwrap_or_default(),
                    vendor_name: None,
                    device_name: None,
                    address: addr,
                }
            })
            .collect::<Vec<_>>();
        pci_ids::fill(&self.root, &mut devices);
        devices
    }

    /// PCI devices the host needs: those on the sysfs path of an active
    /// display, of storage holding mounts or swap, and of the network
    /// interface with the default route.
    fn host_uses(&self) -> BTreeMap<String, Vec<HostUse>> {
        let mut out: BTreeMap<String, Vec<HostUse>> = BTreeMap::new();
        let mut add = |link: Option<PathBuf>, u: HostUse| {
            let Some(link) = link else { return };
            for c in link.components() {
                let c = c.as_os_str().to_string_lossy();
                if is_pci_address(&c) {
                    let list = out.entry(c.into_owned()).or_default();
                    if !list.contains(&u) {
                        list.push(u.clone());
                    }
                }
            }
        };
        let link = |rel: String| fs::read_link(self.path(&rel)).ok();

        // Screens that are on.
        for name in self.list_dir("/sys/class/drm") {
            let Some((card, connector)) = name.split_once('-') else {
                continue;
            };
            let d = format!("/sys/class/drm/{name}");
            if self.read_opt(format!("{d}/status")).as_deref() == Some("connected")
                && self.read_opt(format!("{d}/enabled")).as_deref() == Some("enabled")
            {
                add(
                    link(format!("/sys/class/drm/{card}")),
                    HostUse::Display {
                        connector: connector.to_string(),
                    },
                );
            }
        }

        // Block devices with mounted filesystems or swap.
        let mut mounts: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let block_of = |source: &str, majmin: &str| -> Option<String> {
            if source.starts_with("/dev/") {
                // `/dev/mapper/root` links to `../dm-0`.
                return self.link_name(source).or_else(|| {
                    Path::new(source)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                });
            }
            (!majmin.starts_with("0:"))
                .then(|| self.link_name(format!("/sys/dev/block/{majmin}")))
                .flatten()
        };
        for line in self
            .read_opt("/proc/self/mountinfo")
            .unwrap_or_default()
            .lines()
        {
            let (left, right) = line.split_once(" - ").unwrap_or((line, ""));
            let left: Vec<&str> = left.split_whitespace().collect();
            let source = right.split_whitespace().nth(1).unwrap_or("");
            if let (Some(majmin), Some(at)) = (left.get(2), left.get(4))
                && let Some(block) = block_of(source, majmin)
            {
                mounts
                    .entry(block)
                    .or_default()
                    .push(at.replace("\\040", " "));
            }
        }
        for line in self
            .read_opt("/proc/swaps")
            .unwrap_or_default()
            .lines()
            .skip(1)
        {
            if let Some(file) = line.split_whitespace().next()
                && let Some(block) = block_of(file, "0:0")
            {
                mounts.entry(block).or_default().push("[swap]".into());
            }
        }
        for (device, at) in mounts {
            // Device-mapper and RAID devices sit on their `slaves`.
            let mut stack = vec![device.clone()];
            let mut seen = BTreeSet::new();
            while let Some(b) = stack.pop() {
                if !seen.insert(b.clone()) {
                    continue;
                }
                stack.extend(self.list_dir(&format!("/sys/class/block/{b}/slaves")));
                add(
                    link(format!("/sys/class/block/{b}")),
                    HostUse::Storage {
                        device: device.clone(),
                        mounts: at.clone(),
                    },
                );
            }
        }

        // The default route, IPv4 and IPv6.
        let mut ifaces = BTreeSet::new();
        for line in self
            .read_opt("/proc/net/route")
            .unwrap_or_default()
            .lines()
            .skip(1)
        {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() > 7 && f[1] == "00000000" && f[7] == "00000000" {
                ifaces.insert(f[0].to_string());
            }
        }
        for line in self
            .read_opt("/proc/net/ipv6_route")
            .unwrap_or_default()
            .lines()
        {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() == 10 && f[0].bytes().all(|b| b == b'0') && f[1] == "00" && f[9] != "lo" {
                ifaces.insert(f[9].to_string());
            }
        }
        for interface in ifaces {
            add(
                link(format!("/sys/class/net/{interface}")),
                HostUse::Network { interface },
            );
        }
        out
    }

    fn usb(&mut self) -> Vec<UsbDevice> {
        let base = "/sys/bus/usb/devices";
        let mut out: Vec<UsbDevice> = self
            .list_dir(base)
            .into_iter()
            // Interfaces (`3-1:1.0`) and root hubs (`usb3`) are not devices
            // one would pass through.
            .filter(|n| !n.contains(':') && !n.starts_with("usb"))
            .filter_map(|port| {
                let d = format!("{base}/{port}");
                let f = |p: &Prober, n: &str| p.read_opt(format!("{d}/{n}"));
                Some(UsbDevice {
                    bus: f(self, "busnum")?.parse().ok()?,
                    device: f(self, "devnum")?.parse().ok()?,
                    vendor: format!("0x{}", f(self, "idVendor")?),
                    product: format!("0x{}", f(self, "idProduct")?),
                    manufacturer_name: f(self, "manufacturer"),
                    product_name: f(self, "product"),
                    speed: f(self, "speed"),
                    port_path: port,
                })
            })
            .collect();
        out.sort_by_key(|u| (u.bus, u.device));
        out
    }

    fn kernel(&mut self) -> KernelInfo {
        let release = self
            .read_req("/proc/sys/kernel/osrelease")
            .unwrap_or_default();
        let cmdline = self
            .read_opt("/proc/cmdline")
            .map(|c| {
                c.split_whitespace()
                    .filter_map(|opt| {
                        let (k, v) = opt.split_once('=').unwrap_or((opt, ""));
                        INTERESTING_CMDLINE
                            .contains(&k)
                            .then(|| (k.to_string(), v.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sysfs = |p: &mut Prober, name: &str| {
            p.read_opt(format!("/sys/devices/system/cpu/{name}"))
                .map(|v| v.trim().replace("(null)", ""))
        };
        KernelInfo {
            release,
            cmdline,
            nohz_full: sysfs(self, "nohz_full"),
            isolated: sysfs(self, "isolated"),
        }
    }

    fn clock(&mut self) -> ClockInfo {
        const DIR: &str = "/sys/devices/system/clocksource/clocksource0";
        ClockInfo {
            current: self.read_opt(format!("{DIR}/current_clocksource")),
            available: self
                .read_opt(format!("{DIR}/available_clocksource"))
                .map(|s| s.split_whitespace().map(str::to_string).collect())
                .unwrap_or_default(),
        }
    }

    /// `allow` and `deny` lines of `/etc/qemu/bridge.conf`, following
    /// `include` like `qemu-bridge-helper` does (each file once).
    fn bridge_acl(&mut self) -> (Vec<String>, Vec<String>) {
        let mut allow = Vec::new();
        let mut deny = Vec::new();
        let mut todo = vec!["/etc/qemu/bridge.conf".to_string()];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(file) = todo.pop() {
            if !seen.insert(file.clone()) {
                continue;
            }
            let Some(conf) = self.read_opt(&file) else {
                if seen.len() > 1 {
                    self.problems
                        .push(format!("{file}: bridge.conf 里 include 的文件读不到"));
                }
                continue;
            };
            for line in conf.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                let Some((word, arg)) = line.split_once(char::is_whitespace) else {
                    continue;
                };
                let arg = arg.trim();
                let name = if arg == "all" {
                    "*".to_string()
                } else {
                    arg.to_string()
                };
                match word {
                    "allow" => allow.push(name),
                    "deny" => deny.push(name),
                    "include" => todo.push(arg.to_string()),
                    _ => {}
                }
            }
        }
        (allow, deny)
    }

    /// Bridge interfaces: every `/sys/class/net/<name>` with a `bridge/`.
    fn bridges(&mut self) -> Vec<HostBridge> {
        let base = "/sys/class/net";
        let mut out: Vec<HostBridge> = self
            .list_dir(base)
            .into_iter()
            .filter(|n| self.path(&format!("{base}/{n}/bridge")).is_dir())
            .map(|name| {
                let d = format!("{base}/{name}");
                let state = self.read_opt(format!("{d}/operstate")).unwrap_or_default();
                let carrier = self.read_opt(format!("{d}/carrier")).as_deref() == Some("1");
                let mut ports = self.list_dir(&format!("{d}/brif"));
                ports.sort();
                HostBridge {
                    up: state == "up" || (state == "unknown" && carrier),
                    ports,
                    allowed: false,
                    name,
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

#[cfg(test)]
mod tests;
