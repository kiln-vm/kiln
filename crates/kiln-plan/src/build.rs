//! Turns a configuration into a plan. The order of `-device` arguments is
//! deterministic: root ports first, then devices in configuration order.

use std::collections::{BTreeMap, BTreeSet};

use kiln_hostinfo::{CpuVendor, FirmwareDescriptor, FirmwareInterface, HostInfo, PciDevice};
use kiln_spec::*;

use crate::identity::Deriver;
use crate::placement::{Placement, place};
use crate::qemu::{Arg, Opts};
use crate::*;

/// Free PCIe root ports left for hot-plugging devices later.
const SPARE_ROOT_PORTS: usize = 2;
/// SATA ports on the q35 built-in AHCI controller.
const SATA_PORTS: usize = 6;
/// Units kept off the vCPUs' CPUs by `tuning.isolate_host`.
const HOST_UNITS: &[&str] = &["init.scope", "system.slice", "user.slice"];

struct Builder<'a> {
    spec: &'a VmSpec,
    host: &'a HostInfo,
    ctx: &'a PlanContext,
    windows: bool,
    state: String,
    run: String,
    notes: Notes,
    head: Vec<Arg>,
    ports: Vec<Arg>,
    devices: Vec<Arg>,
    tail: Vec<Arg>,
    prepare: Vec<Prepare>,
    helpers: Vec<Helper>,
    host_changes: Vec<HostChangeEntry>,
}

pub(crate) fn build(spec: &VmSpec, host: &HostInfo, ctx: &PlanContext) -> Plan {
    let mut b = Builder {
        spec,
        host,
        ctx,
        windows: spec.guest.os == GuestOs::Windows,
        state: format!("{}/vms/{}", ctx.state_dir.trim_end_matches('/'), spec.name),
        run: format!("{}/vms/{}", ctx.run_dir.trim_end_matches('/'), spec.name),
        notes: Notes::default(),
        head: Vec::new(),
        ports: Vec::new(),
        devices: Vec::new(),
        tail: Vec::new(),
        prepare: Vec::new(),
        helpers: Vec::new(),
        host_changes: Vec::new(),
    };
    b.prepare.push(Prepare::Dir {
        path: b.state.clone(),
        mode: "0700".into(),
    });
    b.prepare.push(Prepare::Dir {
        path: b.run.clone(),
        mode: "0700".into(),
    });

    b.check_host();
    b.check_ids();
    let placement = place(spec, host, &mut b.notes);
    let identity = b.identity();

    b.base(&identity);
    let firmware = b.firmware();
    b.machine_cpu_memory(&placement, firmware.as_ref());
    b.usb_controller();
    b.disks(&identity);
    b.networks(&identity);
    b.passthrough();
    for _ in 0..SPARE_ROOT_PORTS {
        b.root_port();
    }
    b.tpm();
    b.display();
    b.usb_devices();
    b.tuning(&placement);
    b.extra_args();

    let mut args = b.head;
    args.extend(b.ports);
    args.extend(b.devices);
    args.extend(b.tail);
    let binary = spec
        .qemu
        .binary
        .clone()
        .unwrap_or_else(|| ctx.qemu_binary.clone());
    let mut plan = Plan {
        plan_version: PLAN_VERSION,
        vm: spec.name.clone(),
        ok: true,
        qemu: QemuCommand {
            binary,
            args,
            argv: Vec::new(),
        },
        helpers: b.helpers,
        prepare: b.prepare,
        host_changes: b.host_changes,
        placement,
        identity,
        plugins: spec.plugins.iter().map(|p| p.name.clone()).collect(),
        notes: b.notes.0,
    };
    plan.refresh();
    plan
}

/// A host PCI function to pass through and its optional ROM file.
type Function = (String, Option<String>);

/// The firmware chosen for a UEFI guest.
struct ChosenFirmware {
    code: String,
    vars: String,
    secure: bool,
    requires_smm: bool,
}

impl Builder<'_> {
    fn host_change(&mut self, id: impl Into<String>, change: HostChange) {
        self.host_changes.push(HostChangeEntry {
            id: id.into(),
            source: "kiln".into(),
            change,
        });
    }

    fn arg(&mut self, id: impl Into<String>, flag: &str, value: Opts) -> &mut Arg {
        self.head.push(Arg::new(id, flag, Some(value)));
        self.head.last_mut().expect("just pushed")
    }

    fn flag(&mut self, flag: &str) {
        self.head
            .push(Arg::new(flag.trim_start_matches('-'), flag, None));
    }

    fn device(&mut self, id: &str, opts: Opts) {
        self.devices.push(Arg::new(id, "-device", Some(opts)));
    }

    fn device_kind(&mut self, kind: &str, id: &str, opts: Opts) {
        self.devices.push(Arg::new(
            format!("{kind}:{id}"),
            &format!("-{kind}"),
            Some(opts),
        ));
    }

    /// Allocates a PCIe root port and returns its ID. Ports sit on pcie.0
    /// from slot 0x02, eight functions per slot.
    fn root_port(&mut self) -> String {
        let n = self.ports.len();
        let id = format!("kiln-rp{n}");
        let mut o = Opts::head("pcie-root-port")
            .kv("id", &id)
            .kv("bus", "pcie.0")
            .kv("chassis", n + 1)
            .kv("port", format!("0x{:x}", 0x10 + n))
            .kv("addr", format!("0x{:x}.{}", 2 + n / 8, n % 8));
        if n.is_multiple_of(8) {
            o = o.kv("multifunction", "on");
        }
        self.ports.push(Arg::new(id.clone(), "-device", Some(o)));
        id
    }

    fn machine(&self) -> &str {
        self.spec.qemu.machine.as_deref().unwrap_or("q35")
    }

    fn check_host(&mut self) {
        let h = self.host;
        if !h.kvm.available {
            self.notes.error(
                "host.no_kvm",
                "宿主机没有 /dev/kvm：KVM 模块未加载，或 CPU 虚拟化在 BIOS 里被关闭",
            );
        }
        if !h.cpu.cpus.is_empty() && !h.cpu.has_flag("svm") && !h.cpu.has_flag("vmx") {
            self.notes
                .error("host.no_virt", "宿主机 CPU 没有报告硬件虚拟化（svm/vmx）");
        }
        if h.cpu.has_flag("hypervisor") {
            self.notes.info(
                "host.nested",
                "宿主机本身是虚拟机，这台虚拟机会以嵌套方式运行",
            );
        }
        let mib = self.spec.memory.size.mib();
        if h.memory.total_mib > 0 {
            if mib > h.memory.total_mib {
                self.notes.error(
                    "memory.exceeds_host",
                    format!("内存 {mib}M 超过宿主机总内存 {}M", h.memory.total_mib),
                );
            } else if mib * 10 > h.memory.total_mib * 9 {
                self.notes.warn(
                    "memory.near_host",
                    format!(
                        "内存 {mib}M 接近宿主机总内存 {}M，宿主机可能内存不足",
                        h.memory.total_mib
                    ),
                );
            }
        }
    }

    /// Default IDs (`disk0`, `net1`, …) must not collide with chosen ones.
    fn check_ids(&mut self) {
        let s = self.spec;
        let ids = s
            .disks
            .iter()
            .enumerate()
            .map(|(i, d)| disk_id(d, i))
            .chain(s.networks.iter().enumerate().map(|(i, n)| net_id(n, i)))
            .chain(s.usb.iter().enumerate().map(|(i, u)| usb_id(u, i)));
        let mut seen = BTreeSet::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                self.notes.error(
                    "config.duplicate_id",
                    format!("设备 ID {id} 重复（可能和自动编号冲突），请给设备写明 id"),
                );
            }
        }
    }

    fn identity(&mut self) -> ResolvedIdentity {
        let id = &self.spec.identity;
        let (seed, temporary) = match id.seed.as_deref().map(str::parse::<Seed>) {
            Some(Ok(s)) => (s, false),
            _ => {
                self.notes.warn("identity.no_seed", "配置里没有身份种子，序列号、UUID、MAC 是临时值；保存配置时 Kiln 会自动生成种子");
                (Seed::from_bytes([0; 32]), true)
            }
        };
        let d = Deriver::new(seed);
        let mut macs = BTreeMap::new();
        for (i, n) in self.spec.networks.iter().enumerate() {
            let nid = net_id(n, i);
            let mac = n
                .mac
                .clone()
                .unwrap_or_else(|| d.mac(&format!("mac:{nid}")));
            macs.insert(nid, mac);
        }
        let mut disk_serials = BTreeMap::new();
        for (i, disk) in self.spec.disks.iter().enumerate() {
            if disk.media == DiskMedia::Disk {
                let did = disk_id(disk, i);
                let serial = disk
                    .serial
                    .clone()
                    .unwrap_or_else(|| d.serial(&format!("disk:{did}"), 16));
                disk_serials.insert(did, serial);
            }
        }
        ResolvedIdentity {
            uuid: id.uuid.clone().unwrap_or_else(|| d.uuid()),
            serial: id.serial.clone().unwrap_or_else(|| d.serial("serial", 12)),
            board_serial: id
                .board_serial
                .clone()
                .unwrap_or_else(|| d.serial("board-serial", 12)),
            macs,
            disk_serials,
            temporary,
        }
    }

    fn base(&mut self, identity: &ResolvedIdentity) {
        let name = self.spec.name.clone();
        self.arg(
            "name",
            "-name",
            Opts::empty().kv("guest", name).kv("debug-threads", "on"),
        );
        // Start paused: kilnd pins vCPU threads before letting the guest run.
        self.flag("-S");
        self.flag("-nodefaults");
        self.flag("-no-user-config");
        self.arg("msg", "-msg", Opts::empty().kv("timestamp", "on"));
        self.arg("display", "-display", Opts::head("none"));
        let qmp = format!("unix:{}/qmp.sock", self.run);
        self.arg(
            "qmp",
            "-qmp",
            Opts::head(qmp).kv("server", "on").kv("wait", "off"),
        );
        self.arg("uuid", "-uuid", Opts::head(&identity.uuid));
        let serial = identity.serial.clone();
        self.arg(
            "smbios-type1",
            "-smbios",
            Opts::empty().kv("type", 1).kv("serial", &serial),
        );
        self.arg(
            "smbios-type2",
            "-smbios",
            Opts::empty()
                .kv("type", 2)
                .kv("serial", &identity.board_serial),
        );
        self.arg(
            "smbios-type3",
            "-smbios",
            Opts::empty().kv("type", 3).kv("serial", &serial),
        );
        if self.windows {
            self.arg(
                "rtc",
                "-rtc",
                Opts::empty().kv("base", "localtime").kv("driftfix", "slew"),
            );
            self.arg(
                "global:kvm-pit.lost_tick_policy",
                "-global",
                Opts::head("kvm-pit.lost_tick_policy=discard"),
            );
            // Sleep states misbehave with passed-through devices and gain
            // nothing on a VM; Windows otherwise offers them.
            self.arg(
                "global:ICH9-LPC.disable_s3",
                "-global",
                Opts::head("ICH9-LPC.disable_s3=1"),
            );
            self.arg(
                "global:ICH9-LPC.disable_s4",
                "-global",
                Opts::head("ICH9-LPC.disable_s4=1"),
            );
        } else {
            self.arg("rtc", "-rtc", Opts::empty().kv("base", "utc"));
        }
    }

    fn firmware(&mut self) -> Option<ChosenFirmware> {
        let fw = &self.spec.firmware;
        if fw.kind == FirmwareKind::Bios {
            return None;
        }
        let secure = fw.secure_boot.unwrap_or(self.windows);
        let chosen = if let Some(code) = &fw.code {
            let Some(vars) = fw.vars_template.clone() else {
                self.notes.error(
                    "firmware.no_template",
                    "指定了 firmware.code，也需要指定 firmware.vars_template",
                );
                return None;
            };
            ChosenFirmware {
                code: code.clone(),
                vars,
                secure,
                requires_smm: secure,
            }
        } else {
            let machine = match self.machine() {
                "q35" => "pc-q35-latest".to_string(),
                m => m.to_string(),
            };
            let usable: Vec<&FirmwareDescriptor> = self
                .host
                .firmware
                .iter()
                .filter(|d| {
                    d.interface == FirmwareInterface::Uefi
                        && d.device == "flash"
                        && d.executable.is_some()
                        && d.nvram_template.is_some()
                        && d.supports_machine(&machine)
                        && !["amd-sev-es", "amd-sev-snp", "intel-tdx"]
                            .iter()
                            .any(|f| d.has_feature(f))
                })
                .collect();
            let pick = if secure {
                usable
                    .iter()
                    .find(|d| d.has_feature("secure-boot") && d.has_feature("enrolled-keys"))
                    .or_else(|| usable.iter().find(|d| d.has_feature("secure-boot")))
            } else {
                usable
                    .iter()
                    .find(|d| !d.has_feature("secure-boot"))
                    .or_else(|| usable.first())
            };
            let Some(d) = pick else {
                let what = if secure { "支持安全启动的 " } else { "" };
                self.notes.error(
                    "firmware.not_found",
                    format!("宿主机上没有适用于 {machine} 的{what}UEFI 固件（查找 /usr/share/qemu/firmware 与 /etc/qemu/firmware）；请安装 edk2-ovmf，或在配置里指定 firmware.code"),
                );
                return None;
            };
            if secure && !d.has_feature("enrolled-keys") {
                self.notes.warn(
                    "firmware.no_enrolled_keys",
                    "所选固件支持安全启动，但变量模板没有预置密钥：安全启动处于设置模式，不校验签名。需要真正校验时，请用 firmware.vars_template 指定预置了密钥的模板",
                );
            }
            self.notes.info(
                "firmware.chosen",
                format!("固件：{}（{}）", d.description, d.descriptor),
            );
            ChosenFirmware {
                code: d.executable.clone().expect("filtered"),
                vars: d.nvram_template.clone().expect("filtered"),
                secure: secure && d.has_feature("secure-boot"),
                requires_smm: d.has_feature("requires-smm"),
            }
        };
        let vars = format!("{}/OVMF_VARS.fd", self.state);
        self.prepare.push(Prepare::CopyIfMissing {
            from: chosen.vars.clone(),
            to: vars.clone(),
        });
        self.arg(
            "blockdev:kiln-fw-code",
            "-blockdev",
            Opts::empty()
                .kv("driver", "file")
                .kv("node-name", "kiln-fw-code")
                .kv("filename", &chosen.code)
                .kv("read-only", "on"),
        );
        self.arg(
            "blockdev:kiln-fw-vars",
            "-blockdev",
            Opts::empty()
                .kv("driver", "file")
                .kv("node-name", "kiln-fw-vars")
                .kv("filename", vars),
        );
        if chosen.secure {
            self.arg(
                "global:cfi.pflash01.secure",
                "-global",
                Opts::empty()
                    .kv("driver", "cfi.pflash01")
                    .kv("property", "secure")
                    .kv("value", "on"),
            );
        }
        Some(chosen)
    }

    fn machine_cpu_memory(&mut self, placement: &Placement, firmware: Option<&ChosenFirmware>) {
        let spec = self.spec;
        let mut m = Opts::head(self.machine()).kv("accel", "kvm");
        if firmware.is_some_and(|f| f.secure || f.requires_smm) {
            m = m.kv("smm", "on");
        }
        m = m.kv("vmport", "off");
        if self.windows {
            m = m.kv("hpet", "off");
        }
        m = m.kv("memory-backend", "kiln-ram");
        if firmware.is_some() {
            m = m
                .kv("pflash0", "kiln-fw-code")
                .kv("pflash1", "kiln-fw-vars");
        }
        self.arg("machine", "-machine", m);

        let cpu = self.cpu_opts(placement);
        self.arg("cpu", "-cpu", cpu);
        let c = &spec.cpu;
        self.arg(
            "smp",
            "-smp",
            Opts::head(c.vcpus().to_string())
                .kv("sockets", c.sockets)
                .kv("cores", c.cores)
                .kv("threads", c.threads),
        );

        let mib = spec.memory.size.mib();
        self.arg("m", "-m", Opts::head(format!("{mib}M")));
        let mut ram = if spec.memory.hugepages {
            let need = mib / 2;
            if self.host.memory.hugepages_2m_free < need {
                self.notes.error(
                    "memory.hugepages_short",
                    format!(
                        "需要 {need} 个 2M 大页，宿主机空闲 {} 个；请先预留（vm.nr_hugepages）",
                        self.host.memory.hugepages_2m_free
                    ),
                );
            }
            Opts::head("memory-backend-memfd")
                .kv("id", "kiln-ram")
                .kv("size", format!("{mib}M"))
                .kv("hugetlb", "on")
                .kv("hugetlbsize", "2M")
        } else {
            Opts::head("memory-backend-ram")
                .kv("id", "kiln-ram")
                .kv("size", format!("{mib}M"))
        };
        if spec.memory.prealloc {
            ram = ram.kv("prealloc", "on");
        }
        self.arg("object:kiln-ram", "-object", ram);

        if spec.tuning.cpu_pm {
            if !placement.pinned() {
                self.notes.warn(
                    "tuning.cpu_pm_unpinned",
                    "cpu_pm 让客户机自己让 CPU 空闲，没有绑核时会拖慢宿主机上的其他程序",
                );
            }
            self.arg(
                "overcommit",
                "-overcommit",
                Opts::empty().kv("cpu-pm", "on"),
            );
        }
    }

    fn cpu_opts(&mut self, placement: &Placement) -> Opts {
        let c = &self.spec.cpu;
        let host_model = c.model == "host";
        let mut o = Opts::head(&c.model);
        if host_model {
            o = o.kv("migratable", "off");
            if self.host.cpu.vendor == CpuVendor::Amd
                && c.threads > 1
                && self.host.cpu.has_flag("topoext")
            {
                o = o.kv("topoext", "on");
            }
            if self.host.cpu.has_flag("constant_tsc") && self.host.cpu.has_flag("nonstop_tsc") {
                o = o.kv("invtsc", "on");
            }
        }
        let single_l3 = placement.pinned() && placement.l3_domains == 1;
        let host_cache = match c.cache {
            CacheMode::Auto => host_model && single_l3,
            CacheMode::Host => {
                if !host_model {
                    self.notes.warn(
                        "cpu.cache_needs_host",
                        "cache = \"host\" 只适用于 model = \"host\"，已忽略",
                    );
                    false
                } else {
                    if !single_l3 {
                        self.notes.warn(
                            "cpu.cache_mismatch",
                            "vCPU 没有全部绑在同一个 L3 域内，客户机看到的缓存拓扑会和实际不符",
                        );
                    }
                    true
                }
            }
            CacheMode::Emulated => false,
        };
        if host_cache {
            o = o.kv("host-cache-info", "on").kv("l3-cache", "off");
        }
        for hv in self.hyperv() {
            o = match hv.split_once('=') {
                Some((k, v)) => o.kv(&format!("hv-{k}"), v),
                None => o.kv(&format!("hv-{hv}"), "on"),
            };
        }
        o
    }

    /// The Hyper-V enlightenments to enable, without the `hv-` prefix.
    fn hyperv(&mut self) -> Vec<String> {
        let hv = &self.spec.hyperv;
        if !hv.enable.unwrap_or(self.windows) {
            return Vec::new();
        }
        // QEMU's recommended set for Windows guests, with dependencies.
        const DEPS: &[(&str, &[&str])] = &[
            ("synic", &["vpindex"]),
            ("stimer", &["synic", "time"]),
            ("stimer-direct", &["stimer"]),
            ("tlbflush", &["vpindex"]),
            ("ipi", &["vpindex"]),
            ("avic", &["vapic"]),
        ];
        let mut on: Vec<&str> = HYPERV_ENLIGHTENMENTS.to_vec();
        if self.host.kvm.apicv != Some(true) {
            on.retain(|e| *e != "avic");
        }
        let mut excluded: BTreeSet<&str> = hv.exclude.iter().map(String::as_str).collect();
        loop {
            let before = excluded.len();
            for (e, deps) in DEPS {
                if deps.iter().any(|d| excluded.contains(d)) && excluded.insert(e) && on.contains(e)
                {
                    self.notes.info(
                        "hyperv.dependency",
                        format!("hv-{e} 依赖已排除的优化项，一并排除"),
                    );
                }
            }
            if excluded.len() == before {
                break;
            }
        }
        on.retain(|e| !excluded.contains(e));
        on.into_iter()
            .map(|e| {
                if e == "spinlocks" {
                    "spinlocks=0x1fff".to_string()
                } else {
                    e.to_string()
                }
            })
            .collect()
    }

    fn usb_controller(&mut self) {
        let tablet = self.spec.display.kind == DisplayKind::Vnc && self.spec.display.tablet;
        if self.spec.usb.is_empty() && !tablet {
            return;
        }
        let rp = self.root_port();
        self.device(
            "kiln-xhci",
            Opts::head("qemu-xhci")
                .kv("id", "kiln-xhci")
                .kv("p2", 8)
                .kv("p3", 8)
                .kv("bus", rp),
        );
    }

    fn disks(&mut self, identity: &ResolvedIdentity) {
        let mut sata = 0usize;
        for (i, d) in self.spec.disks.iter().enumerate() {
            let id = disk_id(d, i);
            let cdrom = d.media == DiskMedia::Cdrom;
            let format = d
                .format
                .or_else(|| guess_format(&d.path))
                .unwrap_or(DiskFormat::Raw);
            let readonly = d.readonly || cdrom;
            let bus = if cdrom {
                DiskBus::Sata
            } else {
                d.bus.unwrap_or(if self.windows {
                    DiskBus::Nvme
                } else {
                    DiskBus::Virtio
                })
            };
            let (direct, no_flush) = match d.cache {
                DiskCache::None => ("on", "off"),
                DiskCache::Writeback => ("off", "off"),
                DiskCache::Unsafe => ("off", "on"),
            };
            let aio = match d.aio {
                DiskAio::IoUring => "io_uring",
                DiskAio::Native => "native",
                DiskAio::Threads => "threads",
            };
            let file_node = format!("{id}-file");
            let fmt_node = format!("{id}-fmt");
            let protocol = if d.path.starts_with("/dev/") {
                "host_device"
            } else {
                "file"
            };
            let ro = if readonly { "on" } else { "off" };
            let discard = if d.discard && !readonly {
                "unmap"
            } else {
                "ignore"
            };
            self.device_kind(
                "blockdev",
                &file_node,
                Opts::empty()
                    .kv("driver", protocol)
                    .kv("node-name", &file_node)
                    .kv("filename", &d.path)
                    .kv("cache.direct", direct)
                    .kv("cache.no-flush", no_flush)
                    .kv("aio", aio)
                    .kv("discard", discard)
                    .kv("read-only", ro),
            );
            let fmt_driver = match format {
                DiskFormat::Qcow2 => "qcow2",
                DiskFormat::Raw => "raw",
            };
            self.device_kind(
                "blockdev",
                &fmt_node,
                Opts::empty()
                    .kv("driver", fmt_driver)
                    .kv("node-name", &fmt_node)
                    .kv("file", &file_node)
                    .kv("cache.direct", direct)
                    .kv("cache.no-flush", no_flush)
                    .kv("discard", discard)
                    .kv("read-only", ro),
            );
            let serial = identity.disk_serials.get(&id).cloned();
            let opts = match bus {
                DiskBus::Nvme => {
                    let rp = self.root_port();
                    Opts::head("nvme")
                        .kv("id", &id)
                        .kv("drive", &fmt_node)
                        .kv_opt("serial", serial)
                        .kv("bus", rp)
                }
                DiskBus::Virtio => {
                    let rp = self.root_port();
                    Opts::head("virtio-blk-pci")
                        .kv("id", &id)
                        .kv("drive", &fmt_node)
                        .kv_opt("serial", serial)
                        .kv("bus", rp)
                }
                DiskBus::Sata => {
                    if sata >= SATA_PORTS {
                        self.notes
                            .error("disk.sata_full", format!("SATA 设备超过 {SATA_PORTS} 个"));
                    }
                    let port = format!("ide.{sata}");
                    sata += 1;
                    let driver = if cdrom { "ide-cd" } else { "ide-hd" };
                    Opts::head(driver)
                        .kv("id", &id)
                        .kv("drive", &fmt_node)
                        .kv_opt("serial", serial)
                        .kv("bus", port)
                }
            };
            self.device(&id, opts.kv_opt("bootindex", d.boot));
        }
    }

    fn networks(&mut self, identity: &ResolvedIdentity) {
        let mut seen_macs = BTreeSet::new();
        for (i, n) in self.spec.networks.iter().enumerate() {
            let id = net_id(n, i);
            if !n.enable {
                self.notes
                    .info("network.disabled", format!("网卡 {id} 已停用，不加入"));
                continue;
            }
            let mac = identity.macs.get(&id).cloned().unwrap_or_default();
            if !seen_macs.insert(mac.clone()) {
                self.notes
                    .error("network.duplicate_mac", format!("MAC {mac} 重复"));
            }
            let backend = match n.mode {
                NetMode::User => {
                    let mut o = Opts::head("user").kv("id", &id);
                    for f in n.forward.iter().filter_map(|f| parse_forward(f).ok()) {
                        let proto = match f.protocol {
                            Protocol::Tcp => "tcp",
                            Protocol::Udp => "udp",
                        };
                        o = o.kv(
                            "hostfwd",
                            format!("{proto}:{}:{}-:{}", f.host_addr, f.host_port, f.guest_port),
                        );
                    }
                    o
                }
                NetMode::Bridge => {
                    let br = n.bridge.clone().unwrap_or_default();
                    let allowed = self.host.bridge_allow.iter().any(|a| a == "*" || *a == br);
                    if !allowed {
                        self.notes.warn(
                            "network.bridge_not_allowed",
                            format!("/etc/qemu/bridge.conf 没有允许网桥 {br}（需要一行 allow {br}），qemu-bridge-helper 会拒绝"),
                        );
                    }
                    Opts::head("bridge").kv("id", &id).kv("br", br)
                }
                NetMode::Tap => Opts::head("tap")
                    .kv("id", &id)
                    .kv("ifname", n.tap.clone().unwrap_or_default())
                    .kv("script", "no")
                    .kv("downscript", "no"),
            };
            self.device_kind("netdev", &id, backend);
            let model = match n.model.unwrap_or(if self.windows {
                NicModel::E1000e
            } else {
                NicModel::Virtio
            }) {
                NicModel::Virtio => "virtio-net-pci",
                NicModel::E1000e => "e1000e",
            };
            let rp = self.root_port();
            self.device(
                &id,
                Opts::head(model)
                    .kv("id", &id)
                    .kv("netdev", &id)
                    .kv("mac", mac)
                    .kv("bus", rp),
            );
        }
    }

    fn passthrough(&mut self) {
        if self.spec.pci.is_empty() {
            return;
        }
        if !self.host.iommu.enabled {
            self.notes.error(
                "pci.no_iommu",
                "宿主机没有启用 IOMMU，无法直通 PCI 设备；请在 BIOS 打开 IOMMU（AMD-Vi / VT-d）",
            );
        }
        let wanted: Vec<(String, Option<String>)> = self
            .spec
            .pci
            .iter()
            .filter_map(|p| Some((normalize_pci_address(&p.address)?, p.rom.clone())))
            .collect();
        let wanted_set: BTreeSet<&str> = wanted.iter().map(|w| w.0.as_str()).collect();

        // Group functions of one physical slot so they stay one
        // multi-function device in the guest.
        let mut slots: Vec<(String, Vec<Function>)> = Vec::new();
        for (addr, rom) in &wanted {
            let slot = addr
                .rsplit_once('.')
                .map(|(s, _)| s.to_string())
                .unwrap_or_default();
            match slots.iter_mut().find(|s| s.0 == slot) {
                Some(s) => s.1.push((addr.clone(), rom.clone())),
                None => slots.push((slot, vec![(addr.clone(), rom.clone())])),
            }
        }

        let mut checked_groups = BTreeSet::new();
        for (_, mut funcs) in slots {
            funcs.sort();
            let rp = self.root_port();
            let multi = funcs.len() > 1;
            for (guest_fn, (addr, rom)) in funcs.iter().enumerate() {
                let dev: Option<&PciDevice> = self.host.pci.iter().find(|d| d.address == *addr);
                match dev {
                    None => self
                        .notes
                        .error("pci.not_found", format!("宿主机上没有 PCI 设备 {addr}")),
                    Some(dev) => {
                        if dev.base_class() == Some(0x06) {
                            self.notes
                                .error("pci.bridge", format!("{addr} 是桥设备，不能直通"));
                        }
                        if dev.boot_vga {
                            self.notes.warn(
                                "pci.boot_vga",
                                format!(
                                    "{addr} 是宿主机的启动显卡，直通后宿主机会失去这块屏幕的显示"
                                ),
                            );
                        }
                        if let Some(g) = dev.iommu_group
                            && checked_groups.insert(g)
                        {
                            let missing: Vec<&str> = self
                                .host
                                .pci
                                .iter()
                                .filter(|o| {
                                    o.iommu_group == Some(g) && o.base_class() != Some(0x06)
                                })
                                .map(|o| o.address.as_str())
                                .filter(|a| !wanted_set.contains(a))
                                .collect();
                            if !missing.is_empty() {
                                self.notes.error(
                                    "pci.group_incomplete",
                                    format!("{addr} 所在的 IOMMU 组 {g} 里还有 {}，同组设备必须一起直通", missing.join("、")),
                                );
                            }
                        } else if dev.iommu_group.is_none() && self.host.iommu.enabled {
                            self.notes
                                .error("pci.no_group", format!("{addr} 不在任何 IOMMU 组里"));
                        }
                        if dev.driver.as_deref() != Some("vfio-pci") {
                            self.host_change(
                                format!("vfio:{addr}"),
                                HostChange::VfioBind {
                                    address: addr.clone(),
                                    from_driver: dev.driver.clone(),
                                },
                            );
                        }
                    }
                }
                let id = format!("kiln-hostdev-{}", addr.replace([':', '.'], "-"));
                let mut o = Opts::head("vfio-pci")
                    .kv("host", addr)
                    .kv("id", &id)
                    .kv("bus", &rp)
                    .kv("addr", format!("0x0.{guest_fn}"));
                if multi && guest_fn == 0 {
                    o = o.kv("multifunction", "on");
                }
                self.device(&id, o.kv_opt("romfile", rom.clone()));
            }
        }
    }

    fn tpm(&mut self) {
        if !self.spec.tpm.enable.unwrap_or(self.windows) {
            return;
        }
        let dir = format!("{}/tpm", self.state);
        let sock = format!("{}/swtpm.sock", self.run);
        self.prepare.push(Prepare::Dir {
            path: dir.clone(),
            mode: "0700".into(),
        });
        self.helpers.push(Helper {
            name: "swtpm".into(),
            argv: vec![
                self.ctx.swtpm_binary.clone(),
                "socket".into(),
                "--tpm2".into(),
                "--tpmstate".into(),
                format!("dir={dir},mode=0600"),
                "--ctrl".into(),
                format!("type=unixio,path={sock},mode=0600"),
                "--terminate".into(),
            ],
        });
        self.device_kind(
            "chardev",
            "kiln-tpm",
            Opts::head("socket").kv("id", "kiln-tpm").kv("path", sock),
        );
        self.device_kind(
            "tpmdev",
            "kiln-tpm0",
            Opts::head("emulator")
                .kv("id", "kiln-tpm0")
                .kv("chardev", "kiln-tpm"),
        );
        self.device(
            "kiln-tpm-crb",
            Opts::head("tpm-crb")
                .kv("id", "kiln-tpm-crb")
                .kv("tpmdev", "kiln-tpm0"),
        );
    }

    fn display(&mut self) {
        let d = &self.spec.display;
        if d.kind == DisplayKind::None {
            let gpu = self.spec.pci.iter().any(|p| {
                normalize_pci_address(&p.address)
                    .and_then(|a| self.host.pci.iter().find(|h| h.address == a))
                    .is_some_and(|h| h.base_class() == Some(0x03))
            });
            if !gpu {
                self.notes
                    .warn("display.none", "没有虚拟显示，也没有直通显卡，将看不到画面");
            }
            return;
        }
        let res = d.resolution.as_deref().and_then(parse_resolution);
        let vga = d.vga.unwrap_or(if self.windows {
            VgaModel::Std
        } else {
            VgaModel::Virtio
        });
        let mut o = match vga {
            VgaModel::Std => Opts::head("VGA").kv("id", "kiln-vga").kv("vgamem_mb", 32),
            VgaModel::Virtio => Opts::head("virtio-vga").kv("id", "kiln-vga"),
            VgaModel::Bochs => Opts::head("bochs-display")
                .kv("id", "kiln-vga")
                .kv("vgamem", "32M"),
        };
        if let Some((w, h)) = res {
            o = o.kv("xres", w).kv("yres", h);
        }
        self.device("kiln-vga", o.kv("bus", "pcie.0").kv("addr", "0x1"));
        let sock = format!("unix:{}/vnc.sock", self.run);
        self.tail
            .push(Arg::new("vnc", "-vnc", Some(Opts::head(sock))));
    }

    fn usb_devices(&mut self) {
        let mut ports = BTreeMap::new();
        for (i, u) in self.spec.usb.iter().enumerate() {
            let id = usb_id(u, i);
            let (Some(vendor), Some(product)) =
                (normalize_usb_id(&u.vendor), normalize_usb_id(&u.product))
            else {
                continue;
            };
            let present = self
                .host
                .usb
                .iter()
                .filter(|h| h.vendor == vendor && h.product == product)
                .count();
            if present == 0 {
                if u.optional {
                    self.notes.info(
                        "usb.absent_optional",
                        format!("USB 设备 {vendor}:{product}（{id}）未插入，按可选设备跳过"),
                    );
                    continue;
                }
                self.notes.warn(
                    "usb.absent",
                    format!("USB 设备 {vendor}:{product}（{id}）未插入，插入后 QEMU 会自动连接"),
                );
            } else if present > 1 {
                self.notes.warn(
                    "usb.ambiguous",
                    format!(
                        "宿主机上有 {present} 个 {vendor}:{product} 设备，QEMU 只会连接其中一个"
                    ),
                );
            }
            if let Some(port) = &u.port
                && let Some(other) = ports.insert(port.clone(), id.clone())
            {
                self.notes.error(
                    "usb.port_conflict",
                    format!("{id} 和 {other} 都指定了端口 {port}"),
                );
            }
            let o = Opts::head("usb-host")
                .kv("id", &id)
                .kv("bus", "kiln-xhci.0")
                .kv("vendorid", vendor)
                .kv("productid", product)
                .kv_opt("port", u.port.clone());
            self.device(&id, o);
        }
        if self.spec.display.kind == DisplayKind::Vnc && self.spec.display.tablet {
            self.device(
                "kiln-tablet",
                Opts::head("usb-tablet")
                    .kv("id", "kiln-tablet")
                    .kv("bus", "kiln-xhci.0"),
            );
        }
    }

    fn tuning(&mut self, placement: &Placement) {
        let t = &self.spec.tuning;
        let vm_cpus = placement.vcpu_set();
        let online = CpuList::new(self.host.cpu.cpus.iter().filter(|c| c.online).map(|c| c.id));
        let host_cpus = online.difference(&vm_cpus);
        let wants_cpu_tuning = t.isolate_host || t.migrate_irqs || t.cpu_performance;
        if wants_cpu_tuning && !placement.pinned() {
            self.notes.warn(
                "tuning.unpinned",
                "没有绑核，isolate_host、migrate_irqs、cpu_performance 不生效",
            );
        } else if wants_cpu_tuning {
            if t.isolate_host {
                self.host_change(
                    "isolate-host",
                    HostChange::IsolateHost {
                        allowed_cpus: host_cpus.clone(),
                        units: HOST_UNITS.iter().map(|u| u.to_string()).collect(),
                    },
                );
            }
            if t.migrate_irqs {
                self.host_change(
                    "irq-affinity",
                    HostChange::IrqAffinity {
                        cpus: host_cpus.clone(),
                    },
                );
            }
            if t.cpu_performance {
                let govs: BTreeSet<Option<&str>> = vm_cpus
                    .cpus()
                    .iter()
                    .map(|id| self.host.cpu.cpu(*id).and_then(|c| c.governor.as_deref()))
                    .collect();
                if govs.len() == 1 && govs.contains(&Some("performance")) {
                    self.notes.info(
                        "tuning.governor_already",
                        "vCPU 所在 CPU 的调频策略已经是 performance",
                    );
                } else {
                    let from = (govs.len() == 1)
                        .then(|| govs.into_iter().next().flatten().map(str::to_string))
                        .flatten();
                    self.host_change(
                        "cpu-governor",
                        HostChange::CpuGovernor {
                            cpus: vm_cpus.clone(),
                            from,
                            to: "performance".into(),
                        },
                    );
                }
            }
        }
        if let Some(ns) = t.halt_poll_ns {
            let current = self.host.kvm.halt_poll_ns;
            if current == Some(u64::from(ns)) {
                self.notes.info(
                    "tuning.halt_poll_already",
                    format!("halt_poll_ns 已经是 {ns}"),
                );
            } else {
                self.host_change(
                    "kvm:halt_poll_ns",
                    HostChange::KvmParam {
                        name: "halt_poll_ns".into(),
                        from: current.map(|v| v.to_string()),
                        to: ns.to_string(),
                    },
                );
            }
        }
    }

    fn extra_args(&mut self) {
        let mut it = self.spec.qemu.extra_args.iter().peekable();
        let mut n = 0;
        while let Some(tok) = it.next() {
            if !tok.starts_with('-') {
                self.notes.error(
                    "qemu.extra_args",
                    format!("qemu.extra_args 里的「{tok}」前面缺少选项名"),
                );
                continue;
            }
            let value = it.next_if(|v| !v.starts_with('-')).map(|v| Opts::parse(v));
            let mut a = Arg::new(format!("extra:{n}"), tok, value);
            a.source = "config".into();
            self.tail.push(a);
            n += 1;
        }
        if n > 0 {
            self.notes
                .info("qemu.extra_args", format!("附加了 {n} 个自定义 QEMU 参数"));
        }
    }
}

fn disk_id(d: &Disk, i: usize) -> String {
    d.id.clone().unwrap_or_else(|| format!("disk{i}"))
}

fn net_id(n: &Network, i: usize) -> String {
    n.id.clone().unwrap_or_else(|| format!("net{i}"))
}

fn usb_id(u: &UsbPassthrough, i: usize) -> String {
    u.id.clone().unwrap_or_else(|| format!("usb{i}"))
}
