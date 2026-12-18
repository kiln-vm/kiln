//! What the host's kernel and firmware settings mean for VMs, with
//! suggested values. Advice only: Kiln changes neither the kernel command
//! line nor the BIOS.

use kiln_hostinfo::{CpuVendor, HostInfo};
use kiln_spec::{CpuList, HostConfig, Reserved};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::placement::{cores, reserved};
use crate::{Note, Notes};

/// Kernel and BIOS settings checked against what VMs need.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HostAdvice {
    /// What was found, and what to change in the BIOS or on the kernel
    /// command line.
    pub notes: Vec<Note>,
    /// Kernel command-line options to add or change, such as
    /// `nohz_full=2-15`; empty when nothing should change. They take effect
    /// after a reboot.
    pub cmdline: Vec<String>,
    /// CPUs VMs get: the online CPUs outside the host's reservation.
    #[schema(value_type = String)]
    pub vm_cpus: CpuList,
}

/// Checks `host` against what VMs need; `config` is host.toml.
pub fn advise(host: &HostInfo, config: &HostConfig) -> HostAdvice {
    let mut notes = Notes::default();
    let mut cmdline = Vec::new();
    let amd = host.cpu.vendor == CpuVendor::Amd;
    let intel = host.cpu.vendor == CpuVendor::Intel;
    let arg = |k: &str| host.kernel.cmdline.get(k).map(String::as_str);

    // Hardware virtualization.
    if !host.cpu.has_flag("svm") && !host.cpu.has_flag("vmx") {
        notes.error(
            "bios.virtualization_off",
            format!(
                "CPU 没有报告硬件虚拟化：在 BIOS 里打开 {}",
                if amd {
                    "SVM（AMD-V）"
                } else if intel {
                    "VT-x"
                } else {
                    "硬件虚拟化"
                }
            ),
        );
    } else if !host.kvm.available {
        notes.error(
            "kernel.no_kvm",
            format!(
                "/dev/kvm 不可用：加载内核模块 {}",
                if amd { "kvm_amd" } else { "kvm_intel" }
            ),
        );
    }

    // IOMMU, for PCI passthrough.
    if host.iommu.enabled {
        notes.info(
            "iommu.on",
            format!(
                "IOMMU 已开启（{} 个分组），可以直通 PCI 设备",
                host.iommu.groups
            ),
        );
        if arg("iommu").is_none() {
            cmdline.push("iommu=pt".to_string());
            notes.info(
                "kernel.iommu_pt",
                "建议加 iommu=pt：宿主机自己的设备不经过 IOMMU 地址转换，开销更小；直通给虚拟机的设备不受影响",
            );
        }
    } else {
        let off = [("amd_iommu", "off"), ("intel_iommu", "off")]
            .into_iter()
            .find(|(k, v)| arg(k) == Some(v));
        let mut msg = "IOMMU 没有开启，不能直通 PCI 设备：".to_string();
        if let Some((k, v)) = off {
            msg += &format!("内核参数里有 {k}={v}，去掉它；");
        }
        if intel {
            msg += "在 BIOS 里打开 VT-d，并加内核参数 intel_iommu=on";
            if arg("intel_iommu") != Some("on") {
                cmdline.push("intel_iommu=on".to_string());
            }
        } else {
            msg += "在 BIOS 里打开 IOMMU（AMD 的选项常叫 IOMMU 或 AMD-Vi）";
        }
        notes.warn("iommu.off", msg);
    }

    // CPUs for VMs: the tick and RCU callbacks off them.
    let online = CpuList::new(host.cpu.cpus.iter().filter(|c| c.online).map(|c| c.id));
    let mut scratch = Notes::default();
    let reserved = reserved(&config.cpu.reserved, &cores(host), &online, &mut scratch);
    let vm_cpus = online.difference(&reserved);
    if !vm_cpus.is_empty() && !reserved.is_empty() {
        let from = match config.cpu.reserved {
            Reserved::Auto => format!(
                "按自动保留的 CPU {reserved} 计算；在 host.toml 里写 cpu.reserved 后，建议值随之改变"
            ),
            Reserved::Cpus(_) => format!("按 host.toml 保留的 CPU {reserved} 计算"),
        };
        let same = |k: &str| {
            arg(k)
                .and_then(|v| v.parse::<CpuList>().ok())
                .is_some_and(|l| l == vm_cpus)
        };
        let now = |k: &str| match arg(k) {
            Some(v) => format!("（现在是 {k}={v}）"),
            None => String::new(),
        };
        match &host.kernel.nohz_full {
            None => notes.info(
                "kernel.no_nohz_full",
                "这个内核不支持 nohz_full（编译时没有 CONFIG_NO_HZ_FULL），只建议 rcu_nocbs",
            ),
            Some(_) if same("nohz_full") => notes.info(
                "kernel.nohz_full",
                format!("nohz_full 已经是 CPU {vm_cpus}"),
            ),
            Some(_) => {
                cmdline.push(format!("nohz_full={vm_cpus}"));
                notes.info(
                    "kernel.nohz_full",
                    format!(
                        "建议 nohz_full={vm_cpus}{}：只有一个任务在运行的核上不再有周期性的时钟中断，vCPU 被打断得更少。{from}",
                        now("nohz_full")
                    ),
                );
            }
        }
        if same("rcu_nocbs") {
            notes.info(
                "kernel.rcu_nocbs",
                format!("rcu_nocbs 已经是 CPU {vm_cpus}"),
            );
        } else {
            cmdline.push(format!("rcu_nocbs={vm_cpus}"));
            notes.info(
                "kernel.rcu_nocbs",
                format!(
                    "建议 rcu_nocbs={vm_cpus}{}：内核的 RCU 回调改到宿主机保留的核上处理",
                    now("rcu_nocbs")
                ),
            );
        }
        match arg("isolcpus") {
            Some(v) => notes.warn(
                "kernel.isolcpus",
                format!(
                    "内核参数里有 isolcpus={v}：这些核不再自动均衡负载，shared 虚拟机在上面会挤在一个核上；独占虚拟机不需要它"
                ),
            ),
            None => notes.info(
                "kernel.isolcpus",
                "不建议 isolcpus：它让这些核不再自动均衡负载，shared 虚拟机在上面会挤在一个核上；独占虚拟机的核已经由 Kiln 隔开（cpu.isolate_host、cpu.migrate_irqs）",
            ),
        }
    }

    // SMT.
    match host.cpu.smt.as_deref() {
        Some("on") => notes.info(
            "cpu.smt",
            "SMT（超线程）开着：独占的虚拟机按整核分配，兄弟线程一并归它，不和别的程序共用一个物理核",
        ),
        Some("off" | "forceoff") => notes.info(
            "cpu.smt",
            "SMT（超线程）关着：每个物理核只有一个线程",
        ),
        _ => {}
    }

    // The clock.
    if host.clock.tsc_stable() == Some(false) {
        notes.warn(
            "bios.tsc_unstable",
            format!(
                "各核的 TSC 开机时没有对齐（多为 BIOS 缺陷），内核停用了 TSC，时钟源是 {}：客户机用不了快速时钟，读时间要退出到宿主机。先更新 BIOS；没修好可以在开机时对齐 TSC，见 docs/HOST_TSC.md。不建议用 tsc=reliable 强行信任 TSC",
                host.clock.current.as_deref().unwrap_or("其他")
            ),
        );
    }

    HostAdvice {
        notes: notes.0,
        cmdline,
        vm_cpus,
    }
}
