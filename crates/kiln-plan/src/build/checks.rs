//! Checks of the host and of the IDs in the configuration.

use super::*;

impl Builder<'_> {
    pub(super) fn check_host(&mut self) {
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
    pub(super) fn check_ids(&mut self) {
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
}
