//! Field-level checks that need no knowledge of the host. Checks against
//! the host (does this PCI device exist, are these CPUs online) belong to
//! the plan engine.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::model::*;

/// One problem in a configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Issue {
    /// Where: `cpu.pin`, `disk[1].path`; empty for the file as a whole.
    pub path: String,
    pub message: String,
}

impl Issue {
    pub fn new(path: &str, message: impl Into<String>) -> Self {
        Issue {
            path: path.to_string(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}：{}", self.path, self.message)
        }
    }
}

/// Hyper-V enlightenments Kiln knows, by their QEMU name without `hv-`.
pub const HYPERV_ENLIGHTENMENTS: &[&str] = &[
    "relaxed",
    "vapic",
    "spinlocks",
    "vpindex",
    "runtime",
    "synic",
    "stimer",
    "stimer-direct",
    "reset",
    "frequencies",
    "tlbflush",
    "ipi",
    "time",
    "avic",
];

/// Prefix reserved for the IDs Kiln gives its own devices.
pub const RESERVED_ID_PREFIX: &str = "kiln-";

const MAX_VCPUS: u32 = 255;
const MIN_MEMORY_MIB: u64 = 128;

/// A VM name: what the file is called and what the CLI and API use.
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

/// A tz database name: `Asia/Shanghai`, `UTC`, `Etc/GMT-8`; no `..`, no
/// leading `/`.
pub fn valid_timezone(tz: &str) -> bool {
    !tz.is_empty()
        && tz.len() <= 64
        && tz.split('/').all(|p| {
            !p.is_empty()
                && p != "."
                && p != ".."
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        })
}

fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

/// Printable ASCII without spaces at either end: what SMBIOS and device
/// serial fields can carry.
fn valid_serial(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.trim() == s && s.bytes().all(|b| (0x20..0x7f).contains(&b))
}

fn valid_ifname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 15
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// `0000:01:00.0` or `01:00.0` → `0000:01:00.0`.
pub fn normalize_pci_address(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let full = if s.matches(':').count() == 1 {
        format!("0000:{s}")
    } else {
        s
    };
    let (domain, rest) = full.split_once(':')?;
    let (bus, rest) = rest.split_once(':')?;
    let (slot, func) = rest.split_once('.')?;
    let hex = |v: &str, len: usize, max: u32| {
        v.len() == len && u32::from_str_radix(v, 16).is_ok_and(|n| n <= max)
    };
    (hex(domain, 4, 0xffff)
        && hex(bus, 2, 0xff)
        && hex(slot, 2, 0x1f)
        && func.len() == 1
        && hex(func, 1, 7))
    .then_some(full)
}

/// `258a`, `0x258A` → `0x258a`.
pub fn normalize_usb_id(s: &str) -> Option<String> {
    s.parse::<crate::UsbId>().ok().map(String::from)
}

/// A MAC address in `aa:bb:cc:dd:ee:ff` form that a NIC may use.
pub fn valid_mac(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 6
        || !parts
            .iter()
            .all(|p| p.len() == 2 && u8::from_str_radix(p, 16).is_ok())
    {
        return false;
    }
    let bytes: Vec<u8> = parts
        .iter()
        .map(|p| u8::from_str_radix(p, 16).expect("checked"))
        .collect();
    bytes[0] & 1 == 0 && bytes.iter().any(|b| *b != 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

/// A parsed `user`-mode port forward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
pub struct PortForward {
    pub protocol: Protocol,
    /// Host address to listen on; `127.0.0.1` unless given, so a forward
    /// is not opened to the network by accident.
    pub host_addr: String,
    pub host_port: u16,
    pub guest_port: u16,
}

impl TryFrom<String> for PortForward {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        parse_forward(&value)
    }
}

impl From<PortForward> for String {
    fn from(f: PortForward) -> String {
        let proto = match f.protocol {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        };
        format!("{proto}:{}:{}-{}", f.host_addr, f.host_port, f.guest_port)
    }
}

/// `[tcp|udp:][addr:]host_port-guest_port`, e.g. `tcp:0.0.0.0:2222-22`.
pub fn parse_forward(s: &str) -> Result<PortForward, String> {
    let bad = || format!("「{s}」应写成 [tcp|udp:][地址:]宿主机端口-客户机端口");
    let mut rest = s.trim();
    let mut protocol = Protocol::Tcp;
    if let Some(r) = rest.strip_prefix("tcp:") {
        rest = r;
    } else if let Some(r) = rest.strip_prefix("udp:") {
        protocol = Protocol::Udp;
        rest = r;
    }
    let (addr, ports) = match rest.rsplit_once(':') {
        Some((a, p)) => (a, p),
        None => ("", rest),
    };
    let (hp, gp) = ports.split_once('-').ok_or_else(bad)?;
    let host_port: u16 = hp.trim().parse().map_err(|_| bad())?;
    let guest_port: u16 = gp.trim().parse().map_err(|_| bad())?;
    if host_port == 0 || guest_port == 0 {
        return Err(bad());
    }
    let host_addr = if addr.is_empty() {
        "127.0.0.1".to_string()
    } else {
        addr.to_string()
    };
    if host_addr.parse::<std::net::Ipv4Addr>().is_err() {
        return Err(format!("「{host_addr}」不是 IPv4 地址"));
    }
    Ok(PortForward {
        protocol,
        host_addr,
        host_port,
        guest_port,
    })
}

pub(crate) fn validate(spec: &VmSpec) -> Vec<Issue> {
    let mut v = Vec::new();
    let mut err = |path: &str, msg: String| v.push(Issue::new(path, msg));

    // CPU
    let cpu = &spec.cpu;
    for (field, n) in [
        ("cpu.sockets", cpu.sockets),
        ("cpu.cores", cpu.cores),
        ("cpu.threads", cpu.threads),
    ] {
        if n == 0 {
            err(field, "不能为 0".into());
        }
    }
    if cpu.threads > 8 {
        err("cpu.threads", "每核线程数最多 8".into());
    }
    let vcpus = cpu.vcpus();
    if vcpus > MAX_VCPUS {
        err("cpu", format!("vCPU 总数 {vcpus} 超过上限 {MAX_VCPUS}"));
    }
    if let Some(tz) = &spec.clock.rtc_timezone
        && !valid_timezone(tz)
    {
        err(
            "clock.rtc_timezone",
            "时区要写 tz 数据库的名称，例如 \"Asia/Shanghai\"".into(),
        );
    }
    if cpu.model.trim().is_empty() || cpu.model.contains(',') {
        err("cpu.model", "CPU 型号不能为空或含逗号".into());
    }
    if let Pinning::Manual(list) = &cpu.pin {
        if list.len() != vcpus as usize {
            err(
                "cpu.pin",
                format!(
                    "列出了 {} 个 CPU，但 vCPU 有 {vcpus} 个；每个 vCPU 对应一个宿主机 CPU，且不能重复",
                    list.len()
                ),
            );
        }
        if let Some(emu) = &cpu.emulator_cpus
            && emu.intersects(list)
        {
            err("cpu.emulator_cpus", "不能和 cpu.pin 重叠".into());
        }
    }
    if cpu.emulator_cpus.as_ref().is_some_and(|l| l.is_empty()) {
        err("cpu.emulator_cpus", "不能为空".into());
    }

    // Memory
    if spec.memory.size.mib() < MIN_MEMORY_MIB {
        err("memory.size", format!("至少 {MIN_MEMORY_MIB}M"));
    }
    if spec.memory.hugepages && !spec.memory.size.mib().is_multiple_of(2) {
        err("memory.size", "使用大页时应为 2M 的整数倍".into());
    }

    // Controllers
    if !spec.controllers.usb {
        if !spec.usb.is_empty() {
            err(
                "controllers.usb",
                "配置了 USB 设备（[[usb]]），不能关掉 USB 控制器".into(),
            );
        }
        if spec.display.kind == DisplayKind::Vnc && spec.display.tablet {
            err(
                "controllers.usb",
                "VNC 触控板（display.tablet）是 USB 设备，不能关掉 USB 控制器".into(),
            );
        }
    }

    // Firmware
    let fw = &spec.firmware;
    if fw.kind == FirmwareKind::Bios {
        if fw.secure_boot == Switch::On {
            err("firmware.secure_boot", "安全启动需要 UEFI 固件".into());
        }
        if fw.code.is_some() || fw.vars_template.is_some() {
            err("firmware", "code 和 vars_template 只用于 UEFI".into());
        }
    }
    for (field, p) in [
        ("firmware.code", &fw.code),
        ("firmware.vars_template", &fw.vars_template),
    ] {
        if p.as_ref().is_some_and(|p| !p.starts_with('/')) {
            err(field, "应为绝对路径".into());
        }
    }

    // Hyper-V
    for (i, name) in spec.hyperv.exclude.iter().enumerate() {
        if !HYPERV_ENLIGHTENMENTS.contains(&name.as_str()) {
            err(
                &format!("hyperv.exclude[{i}]"),
                format!(
                    "未知的优化项「{name}」，可选：{}",
                    HYPERV_ENLIGHTENMENTS.join("、")
                ),
            );
        }
    }

    // Device IDs share one namespace: they become QEMU device IDs.
    let mut ids = HashSet::new();
    let mut check_id = |path: String, id: &str, v: &mut Vec<Issue>| {
        if !valid_id(id) {
            v.push(Issue::new(
                &path,
                "ID 只能用小写字母、数字、- 和 _，以字母开头，最长 32 个字符",
            ));
        } else if id.starts_with(RESERVED_ID_PREFIX) {
            v.push(Issue::new(
                &path,
                format!("以「{RESERVED_ID_PREFIX}」开头的 ID 留给 Kiln 自己用"),
            ));
        } else if !ids.insert(id.to_string()) {
            v.push(Issue::new(&path, format!("ID「{id}」重复")));
        }
    };

    // Disks
    for (i, d) in spec.disks.iter().enumerate() {
        let p = format!("disk[{i}]");
        if let Some(id) = &d.id {
            check_id(format!("{p}.id"), id, &mut v);
        }
        if !d.path.starts_with('/') {
            v.push(Issue::new(&format!("{p}.path"), "应为绝对路径"));
        }
        if d.effective_format().is_none() {
            v.push(Issue::new(
                &format!("{p}.format"),
                "无法从扩展名判断格式，请写 format = \"qcow2\" 或 \"raw\"",
            ));
        }
        if d.media == DiskMedia::Cdrom && d.bus.is_some_and(|b| b != DiskBus::Sata) {
            v.push(Issue::new(&format!("{p}.bus"), "光驱只能接在 SATA 上"));
        }
        if d.aio == DiskAio::Native && d.cache != DiskCache::None {
            v.push(Issue::new(
                &format!("{p}.aio"),
                "aio = \"native\" 需要 cache = \"none\"",
            ));
        }
        if let Some(s) = &d.serial
            && !valid_serial(s, 20)
        {
            v.push(Issue::new(
                &format!("{p}.serial"),
                "序列号应为 1–20 个可打印 ASCII 字符，首尾不能有空格",
            ));
        }
    }

    // Networks
    for (i, n) in spec.networks.iter().enumerate() {
        let p = format!("network[{i}]");
        if let Some(id) = &n.id {
            check_id(format!("{p}.id"), id, &mut v);
        }
        if let Some(mac) = &n.mac
            && !valid_mac(mac)
        {
            v.push(Issue::new(
                &format!("{p}.mac"),
                "MAC 应写成 aa:bb:cc:dd:ee:ff，且是单播地址",
            ));
        }
        match n.mode {
            NetMode::Bridge => match &n.bridge {
                None => v.push(Issue::new(&format!("{p}.bridge"), "网桥模式需要写网桥名")),
                Some(b) if !valid_ifname(b) => {
                    v.push(Issue::new(&format!("{p}.bridge"), "不是有效的网卡名"))
                }
                _ => {}
            },
            NetMode::Tap => match &n.tap {
                None => v.push(Issue::new(&format!("{p}.tap"), "tap 模式需要写 tap 网卡名")),
                Some(t) if !valid_ifname(t) => {
                    v.push(Issue::new(&format!("{p}.tap"), "不是有效的网卡名"))
                }
                _ => {}
            },
            NetMode::User => {}
        }
        if n.mode != NetMode::User && !n.forward.is_empty() {
            v.push(Issue::new(
                &format!("{p}.forward"),
                "端口转发只用于 user 模式",
            ));
        }
        if n.mode != NetMode::Bridge && n.bridge.is_some() {
            v.push(Issue::new(&format!("{p}.bridge"), "只用于 bridge 模式"));
        }
        if n.mode != NetMode::Tap && n.tap.is_some() {
            v.push(Issue::new(&format!("{p}.tap"), "只用于 tap 模式"));
        }
    }

    // PCI
    let mut addrs = HashSet::new();
    for (i, d) in spec.pci.iter().enumerate() {
        let p = format!("pci[{i}]");
        match normalize_pci_address(&d.address) {
            None => v.push(Issue::new(
                &format!("{p}.address"),
                "PCI 地址应写成 0000:01:00.0 或 01:00.0",
            )),
            Some(a) if !addrs.insert(a.clone()) => {
                v.push(Issue::new(&format!("{p}.address"), format!("{a} 重复")))
            }
            _ => {}
        }
        if d.rom.as_ref().is_some_and(|r| !r.starts_with('/')) {
            v.push(Issue::new(&format!("{p}.rom"), "应为绝对路径"));
        }
    }

    // ACPI tables
    let mut tables = HashSet::new();
    for (i, t) in spec.acpi_tables.iter().enumerate() {
        let p = format!("acpi_table[{i}].file");
        if !t.file.starts_with('/') {
            v.push(Issue::new(&p, "应为绝对路径"));
        } else if !tables.insert(t.file.as_str()) {
            v.push(Issue::new(&p, format!("{} 重复", t.file)));
        }
    }

    // USB
    for (i, u) in spec.usb.iter().enumerate() {
        let p = format!("usb[{i}]");
        if let Some(id) = &u.id {
            check_id(format!("{p}.id"), id, &mut v);
        }
        if normalize_usb_id(&u.vendor).is_none() {
            v.push(Issue::new(
                &format!("{p}.vendor"),
                "应为 1–4 位十六进制数，如 0x258a",
            ));
        }
        if normalize_usb_id(&u.product).is_none() {
            v.push(Issue::new(
                &format!("{p}.product"),
                "应为 1–4 位十六进制数，如 0x01b6",
            ));
        }
        if let Some(port) = &u.port {
            let ok = port
                .split('.')
                .all(|n| n.parse::<u8>().is_ok_and(|n| (1..=15).contains(&n)))
                && port.split('.').count() <= 5;
            if !ok {
                v.push(Issue::new(
                    &format!("{p}.port"),
                    "端口应写成 1–15 的数字，经过集线器时写成 1.2",
                ));
            }
        }
    }

    // Display
    if let Some(r) = &spec.display.resolution
        && parse_resolution(r).is_none()
    {
        v.push(Issue::new(
            "display.resolution",
            "应写成 1920x1080，宽高在 320 到 16384 之间",
        ));
    }

    // Host tuning for the vCPUs' CPUs
    if let Some(n) = spec.cpu.vcpu_nice
        && !(-20..=19).contains(&n)
    {
        v.push(Issue::new("cpu.vcpu_nice", "应在 -20 到 19 之间"));
    }
    if !spec.cpu.pin.dedicated()
        && (spec.cpu.isolate_host || spec.cpu.migrate_irqs || spec.cpu.performance)
    {
        v.push(Issue::new(
            "cpu.pin",
            "isolate_host、migrate_irqs、performance 需要独占的核（cpu.pin 为 exclusive 或 CPU 列表）",
        ));
    }

    // Identity
    let id = &spec.identity;
    if let Some(seed) = &id.seed
        && let Err(e) = seed.parse::<crate::Seed>()
    {
        v.push(Issue::new("identity.seed", e));
    }
    if let Some(u) = &id.uuid
        && !valid_uuid(u)
    {
        v.push(Issue::new(
            "identity.uuid",
            "应写成 xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx",
        ));
    }
    for (field, s) in [
        ("identity.serial", &id.serial),
        ("identity.board_serial", &id.board_serial),
    ] {
        if let Some(s) = s
            && !valid_serial(s, 64)
        {
            v.push(Issue::new(
                field,
                "应为 1–64 个可打印 ASCII 字符，首尾不能有空格",
            ));
        }
    }
    if let Some(brand) = &id.brand
        && !valid_name(brand)
    {
        v.push(Issue::new(
            "identity.brand",
            "品牌只能用小写字母、数字、- 和 _",
        ));
    }

    // Plugins
    let mut plugins = HashSet::new();
    for (i, pl) in spec.plugins.iter().enumerate() {
        if !valid_name(&pl.name) {
            v.push(Issue::new(
                &format!("plugin[{i}].name"),
                "插件名只能用小写字母、数字、- 和 _",
            ));
        } else if !plugins.insert(&pl.name) {
            v.push(Issue::new(
                &format!("plugin[{i}].name"),
                format!("插件「{}」重复", pl.name),
            ));
        }
    }

    // QEMU
    if spec
        .qemu
        .binary
        .as_ref()
        .is_some_and(|b| !b.starts_with('/'))
    {
        v.push(Issue::new("qemu.binary", "应为绝对路径"));
    }
    if let Some(m) = &spec.qemu.machine
        && m != "q35"
        && !(m.starts_with("pc-q35-") && m.len() > 7 && !m.contains(','))
    {
        v.push(Issue::new(
            "qemu.machine",
            "目前只支持 q35 或 pc-q35-<版本>",
        ));
    }
    v.extend(check_arg_edits(&spec.qemu.arg, "qemu.arg"));

    let mut services = HashSet::new();
    for (i, unit) in spec.lifecycle.services.iter().enumerate() {
        let p = format!("lifecycle.services[{i}]");
        if !crate::valid_service(unit) {
            v.push(Issue::new(
                &p,
                "应写成 kiln-<名称>.service，名称只能用小写字母、数字、- 和 _，最长 48 个字符",
            ));
        } else if !services.insert(unit) {
            v.push(Issue::new(&p, format!("{unit} 重复")));
        }
    }

    v
}

/// Checks the shape of QEMU argument edits; `at` names the list in issue
/// paths (`qemu.arg` in a configuration). Whether an edit fits the plan
/// is the plan's to say.
pub fn check_arg_edits(edits: &[ArgEdit], at: &str) -> Vec<Issue> {
    let token = |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control());
    let mut v = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        let p = format!("{at}[{i}]");
        if e.with.as_deref().is_some_and(|w| !valid_id(w)) {
            v.push(Issue::new(
                &format!("{p}.with"),
                "参数组的名称只能用小写字母、数字、- 和 _，以字母开头，最长 32 个字符",
            ));
        }
        if let Some(id) = &e.id
            && !token(id)
        {
            v.push(Issue::new(&format!("{p}.id"), "不能为空或含空白"));
        }
        if e.value
            .as_ref()
            .is_some_and(|s| s.chars().any(char::is_control))
        {
            v.push(Issue::new(&format!("{p}.value"), "不能含控制字符"));
        }
        for k in e.set.keys().chain(e.unset.iter()) {
            if !token(k) || k.contains(['=', ',']) {
                v.push(Issue::new(&p, format!("选项名「{k}」无效")));
            }
        }
        if e.set.values().any(|s| s.chars().any(char::is_control)) {
            v.push(Issue::new(&format!("{p}.set"), "不能含控制字符"));
        }
        if let Err(msg) = e.checked() {
            v.push(Issue::new(&p, msg));
        }
    }
    v
}

impl Disk {
    pub fn effective_format(&self) -> Option<DiskFormat> {
        self.format.or_else(|| guess_format(&self.path))
    }
    pub fn is_block_device(&self) -> bool {
        is_device(&self.path)
    }
}

fn is_device(path: &str) -> bool {
    path.starts_with("/dev/")
}

/// The format implied by a path's extension.
pub fn guess_format(path: &str) -> Option<DiskFormat> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".qcow2") {
        Some(DiskFormat::Qcow2)
    } else if lower.ends_with(".raw")
        || lower.ends_with(".img")
        || lower.ends_with(".iso")
        || is_device(path)
    {
        Some(DiskFormat::Raw)
    } else {
        None
    }
}

/// `1920x1080` → (1920, 1080).
pub fn parse_resolution(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once(['x', 'X'])?;
    let (w, h): (u32, u32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    let ok = |n: u32| (320..=16384).contains(&n);
    (ok(w) && ok(h)).then_some((w, h))
}

fn valid_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU: &str = "[cpu]\ncores = 4\nthreads = 2\n";

    fn issues_with(cpu: &str, extra: &str) -> Vec<Issue> {
        let text = format!("schema = 1\nname = \"t\"\n{cpu}[memory]\nsize = \"4G\"\n{extra}");
        match crate::parse(&text) {
            Ok(_) => vec![],
            Err(e) => e.issues,
        }
    }

    fn issues(extra: &str) -> Vec<Issue> {
        issues_with(CPU, extra)
    }

    fn paths(extra: &str) -> Vec<String> {
        issues(extra).into_iter().map(|i| i.path).collect()
    }

    #[test]
    fn valid_file_has_no_issues() {
        assert_eq!(
            issues(
                "[[disk]]\npath = \"/vm/a.qcow2\"\n[[network]]\nmode = \"user\"\nforward = [\"2222-22\"]"
            ),
            vec![]
        );
    }

    #[test]
    fn acpi_tables_are_absolute_and_listed_once() {
        assert_eq!(issues("[[acpi_table]]\nfile = \"/vm/battery.aml\""), vec![]);
        assert_eq!(
            paths(
                "[[acpi_table]]\nfile = \"battery.aml\"\n\
                 [[acpi_table]]\nfile = \"/vm/b.aml\"\n[[acpi_table]]\nfile = \"/vm/b.aml\""
            ),
            ["acpi_table[0].file", "acpi_table[2].file"]
        );
    }

    #[test]
    fn reports_every_problem_with_its_path() {
        let p = paths(
            "[[disk]]\npath = \"rel.qcow2\"\n[[disk]]\npath = \"/x/noext\"\n\
             [[network]]\nmode = \"bridge\"\n[[pci]]\naddress = \"1:0.0\"\n\
             [[usb]]\nvendor = \"xyz\"\nproduct = \"1\"\nport = \"16\"",
        );
        assert_eq!(
            p,
            [
                "disk[0].path",
                "disk[1].format",
                "network[0].bridge",
                "pci[0].address",
                "usb[0].vendor",
                "usb[0].port"
            ]
        );
    }

    #[test]
    fn time_zones_are_tz_database_names() {
        for good in [
            "Asia/Shanghai",
            "UTC",
            "Etc/GMT-8",
            "America/Argentina/Buenos_Aires",
        ] {
            assert!(valid_timezone(good), "{good}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "Asia//Shanghai",
            "Asia/Shang hai",
            "A/./b",
        ] {
            assert!(!valid_timezone(bad), "{bad}");
        }
        assert_eq!(
            paths("[clock]\nrtc_timezone = \"../../etc/shadow\"\n"),
            ["clock.rtc_timezone"]
        );
    }

    #[test]
    fn manual_pin_must_cover_every_vcpu() {
        let short = issues_with(
            "[cpu]\ncores = 4\nthreads = 2\npin = \"0-3\"\nemulator_cpus = \"3-5\"\n",
            "",
        );
        let p: Vec<_> = short.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(p, ["cpu.pin", "cpu.emulator_cpus"]);
        assert!(issues_with("[cpu]\ncores = 4\nthreads = 2\npin = \"0-7\"\n", "").is_empty());
    }

    #[test]
    fn ids_are_unique_and_not_reserved() {
        let p = paths(
            "[[disk]]\nid = \"a\"\npath = \"/a.raw\"\n[[network]]\nid = \"a\"\nmode = \"user\"\n[[usb]]\nid = \"kiln-x\"\nvendor = \"1\"\nproduct = \"2\"",
        );
        assert_eq!(p, ["network[0].id", "usb[0].id"]);
    }

    #[test]
    fn host_tuning_needs_pinning() {
        // Schema 1 files had it under [tuning]; they are migrated.
        assert!(paths("[tuning]\nisolate_host = true").is_empty());
        let p = issues_with(
            "[cpu]\ncores = 2\npin = \"none\"\nisolate_host = true\n",
            "",
        );
        assert_eq!(p[0].path, "cpu.pin");
        let p = issues_with(
            "[cpu]\ncores = 2\npin = \"none\"\n",
            "[tuning]\nisolate_host = true",
        );
        assert_eq!(p[0].path, "cpu.pin");
    }

    #[test]
    fn services_are_named_for_kiln_and_listed_once() {
        assert_eq!(
            issues("[lifecycle]\nservices = [\"kiln-gpu.service\"]\n"),
            vec![]
        );
        assert_eq!(
            paths(
                "[lifecycle]\nservices = [\"kiln-gpu.service\", \"sshd.service\", \"kiln-gpu.service\"]\n"
            ),
            ["lifecycle.services[1]", "lifecycle.services[2]"]
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(
            normalize_pci_address("01:00.1").as_deref(),
            Some("0000:01:00.1")
        );
        assert_eq!(normalize_pci_address("0000:01:20.0"), None);
        assert_eq!(normalize_usb_id("258A").as_deref(), Some("0x258a"));
        assert_eq!(normalize_usb_id("0x1").as_deref(), Some("0x0001"));
        assert!(valid_mac("c8:5b:76:42:48:5b"));
        assert!(!valid_mac("01:00:5e:00:00:01"));
        assert_eq!(parse_forward("2222-22").unwrap().host_addr, "127.0.0.1");
        assert_eq!(
            parse_forward("udp:0.0.0.0:53-53").unwrap().protocol,
            Protocol::Udp
        );
        assert!(parse_forward("tcp:host:1-2").is_err());
        assert_eq!(parse_resolution("1920x1080"), Some((1920, 1080)));
    }
}
