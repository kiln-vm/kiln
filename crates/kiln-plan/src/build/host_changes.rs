//! The services the VM needs, and host tuning for the vCPUs' CPUs and KVM:
//! host changes, undone when the VM stops.

use super::*;

impl Builder<'_> {
    /// `[lifecycle] services`: the first changes made, the last undone.
    pub(super) fn services(&mut self) {
        let spec = self.spec;
        for unit in &spec.lifecycle.services {
            self.host_change(
                format!("service:{unit}"),
                HostChange::Service { unit: unit.clone() },
            );
        }
    }

    pub(super) fn tuning(&mut self, placement: &Placement) {
        let t = &self.spec.cpu;
        let vm_cpus = placement.vcpu_set();
        let online = CpuList::new(self.host.cpu.cpus.iter().filter(|c| c.online).map(|c| c.id));
        // Everything this VM holds stays free of host work, SMT siblings of
        // its vCPUs included.
        let host_cpus = online.difference(placement.held.as_ref().unwrap_or(&vm_cpus));
        let wants_cpu_tuning = t.isolate_host || t.migrate_irqs || t.performance;
        if wants_cpu_tuning && !placement.pinned() {
            self.notes.warn(
                "tuning.unpinned",
                "没有绑核，isolate_host、migrate_irqs、performance 不生效",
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
            if t.performance {
                // Listed even when the CPUs already run `performance`:
                // VMs running together share the change (see halt_poll_ns).
                let govs: BTreeSet<Option<&str>> = vm_cpus
                    .cpus()
                    .iter()
                    .map(|id| self.host.cpu.cpu(*id).and_then(|c| c.governor.as_deref()))
                    .collect();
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
        if let Some(ns) = self.spec.kvm.halt_poll_ns {
            // Always a change, even when the host has the value already:
            // VMs running together share it, and it is restored only when
            // the last one that wants it stops.
            let current = self.host.kvm.halt_poll_ns;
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
