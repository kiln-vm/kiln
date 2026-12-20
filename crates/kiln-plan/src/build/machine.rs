//! The machine, its CPU and memory, and Hyper-V.

use super::*;

impl Builder<'_> {
    pub(super) fn base(&mut self, identity: &ResolvedIdentity) {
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
        // When the guest powers off or panics QEMU only pauses, and kilnd
        // reads why and tells it to quit: the reason stays readable even
        // while no kilnd watches (kilnd restarting).
        self.arg(
            "action",
            "-action",
            Opts::empty().kv("shutdown", "pause").kv("panic", "pause"),
        );
        self.arg("msg", "-msg", Opts::empty().kv("timestamp", "on"));
        self.arg("display", "-display", Opts::head("none"));
        let qmp = self.resource(Resource::Socket {
            id: ResourceId::kiln(QMP),
            uri: true,
        });
        self.arg(
            "qmp",
            "-qmp",
            Opts::head_ref(qmp).kv("server", "on").kv("wait", "off"),
        );
        if self.ctx.host_config.qemu.sandbox.unwrap_or(true) {
            // kilnd pins threads and sets priorities from outside, and
            // opens files and taps for QEMU, so QEMU needs none of these.
            self.arg(
                "sandbox",
                "-sandbox",
                Opts::head("on")
                    .kv("obsolete", "deny")
                    .kv("elevateprivileges", "deny")
                    .kv("spawn", "deny")
                    .kv("resourcecontrol", "deny"),
            );
        } else {
            self.notes.info(
                "qemu.sandbox_off",
                "host.toml 关掉了 QEMU 的 seccomp 沙箱（[qemu] sandbox = false）",
            );
        }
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
        for (i, t) in self.spec.acpi_tables.iter().enumerate() {
            let file = self.resource(Resource::File {
                id: ResourceId::kiln(format!("file:acpitable{i}")),
                path: t.file.clone(),
            });
            self.arg(
                format!("acpitable{i}"),
                "-acpitable",
                Opts::empty().kv_ref("file", file),
            );
        }
        let mut rtc = Opts::empty().kv("base", self.clock.rtc_base);
        if self.clock.driftfix {
            rtc = rtc.kv("driftfix", "slew");
        }
        self.arg("rtc", "-rtc", rtc);
        if let Some(policy) = self.clock.pit {
            self.arg(
                "global:kvm-pit.lost_tick_policy",
                "-global",
                Opts::head(format!("kvm-pit.lost_tick_policy={policy}")),
            );
        }
        if self.windows {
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
        }
    }

    pub(super) fn machine_cpu_memory(
        &mut self,
        placement: &Placement,
        firmware: Option<&ChosenFirmware>,
    ) {
        let spec = self.spec;
        let mut m = Opts::head(self.machine()).kv("accel", "kvm");
        if firmware.is_some_and(|f| f.secure || f.requires_smm) {
            m = m.kv("smm", "on");
        }
        m = m.kv("vmport", "off");
        if let Some(hpet) = self.clock.hpet {
            m = m.kv("hpet", if hpet { "on" } else { "off" });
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

        if spec.cpu.guest_pm {
            if !placement.pinned() {
                self.notes.warn(
                    "tuning.cpu_pm_unpinned",
                    "guest_pm 让客户机自己让 CPU 空闲，没有绑核时会拖慢宿主机上的其他程序",
                );
            }
            self.arg(
                "overcommit",
                "-overcommit",
                Opts::empty().kv("cpu-pm", "on"),
            );
        }
    }

    pub(super) fn cpu_opts(&mut self, placement: &Placement) -> Opts {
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
        }
        if self.clock.invtsc {
            o = o.kv("invtsc", "on");
        }
        if let Some(hz) = self.clock.tsc_hz {
            o = o.kv("tsc-frequency", hz);
        }
        if self.clock.kvmclock == Some(false) {
            o = o.kv("kvmclock", "off");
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
    pub(super) fn hyperv(&mut self) -> Vec<String> {
        let hv = &self.spec.hyperv;
        if !hv.enable.resolve(self.windows) {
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
        if self.clock.source == Source::Tsc && excluded.insert("time") {
            self.notes.info(
                "hyperv.time_for_tsc",
                "clock.source 为 tsc，不启用 hv-time（以及依赖它的 stimer）",
            );
        }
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
}
