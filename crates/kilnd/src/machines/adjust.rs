//! Changing a running VM: where its threads run, their priority, and host
//! tuning. The caller plans the VM again from its changed configuration;
//! anything else that differs from the running plan takes a restart.

use super::*;

/// Why a running VM was not adjusted. It keeps running as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdjustError {
    NotRunning(String),
    /// The changes need a restart of the VM.
    NeedsRestart(String),
    /// The new plan has errors.
    NotStartable(String),
    /// The new plan wants CPUs another VM took since it was made; plan
    /// again.
    CpuClash(String),
    /// Another running VM wants a different value for a host-wide setting.
    HostClash(String),
    Failed(String),
}

impl std::fmt::Display for AdjustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdjustError::NotRunning(m)
            | AdjustError::NeedsRestart(m)
            | AdjustError::NotStartable(m)
            | AdjustError::CpuClash(m)
            | AdjustError::HostClash(m)
            | AdjustError::Failed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for AdjustError {}

/// What an adjustment did.
#[derive(Debug, Clone)]
pub struct Adjusted {
    pub placement: Placement,
    /// What was done on the host.
    pub notes: Vec<String>,
}

/// What differs between two plans of a VM that only a restart applies:
/// QEMU arguments by ID, helpers, prepared files.
pub(super) fn restart_needed(old: &Plan, new: &Plan) -> Vec<String> {
    let mut out = Vec::new();
    if old.qemu.binary != new.qemu.binary {
        out.push("QEMU 程序".to_string());
    }
    if old.qemu.timezone != new.qemu.timezone {
        out.push("RTC 时区".to_string());
    }
    for a in &new.qemu.args {
        if old.arg(&a.id) != Some(a) {
            out.push(format!("参数 {}", a.id));
        }
    }
    for a in &old.qemu.args {
        if new.arg(&a.id).is_none() {
            out.push(format!("参数 {}", a.id));
        }
    }
    if out.is_empty() && old.qemu.argv != new.qemu.argv {
        out.push("参数顺序".into());
    }
    if old.helpers != new.helpers {
        out.push("辅助进程".into());
    }
    if old.prepare != new.prepare {
        out.push("准备的文件".into());
    }
    // Passthrough devices need no check of their own: each is a QEMU
    // argument. Their host changes are not compared either: while the VM
    // runs its devices are on vfio-pci already, so a new plan has nothing
    // to bind.
    out.dedup();
    out
}

impl Machine {
    /// The plan it runs with now.
    pub fn plan(&self) -> Plan {
        self.plan.lock().unwrap().clone()
    }

    /// Where its threads run now.
    pub fn placement(&self) -> Placement {
        self.plan.lock().unwrap().placement.clone()
    }

    /// The configuration it runs with now, when known (a VM started by an
    /// older kilnd has none).
    pub fn spec(&self) -> Option<VmSpec> {
        self.spec.lock().unwrap().clone()
    }

    /// Moves its threads as `placement` says, starting from scratch: every
    /// thread may first run anywhere, and a priority no longer asked for
    /// goes back to normal.
    async fn replace(&self, placement: &Placement) -> Result<(), String> {
        let pid = Pid::from_raw(self.pid);
        if let Some(online) = online_cpus() {
            float_all(pid, &online)?;
        }
        if placement.nice.is_none() {
            for v in self.qmp.vcpus().await.map_err(|e| e.to_string())? {
                set_nice(v.thread_id, 0)
                    .map_err(|e| format!("无法恢复 vCPU {} 的优先级：{e}", v.cpu_index))?;
            }
        }
        place_threads(&self.qmp, pid, placement).await
    }
}

impl Machines {
    /// Changes the running VM of `plan` to it: moves its threads and
    /// updates host changes. `plan` should come from the VM's configuration
    /// with only the settings of [`kiln_spec::Tune`] changed, planned with
    /// its current placement as `PlanContext::current`.
    pub async fn adjust(
        self: &Arc<Self>,
        plan: &Plan,
        spec: Option<&VmSpec>,
    ) -> Result<Adjusted, AdjustError> {
        let m = self
            .get(&plan.vm)
            .ok_or_else(|| AdjustError::NotRunning(format!("虚拟机 {} 没有在运行", plan.vm)))?;
        let _one_at_a_time = m.adjusting.lock().await;
        startable(plan).map_err(AdjustError::NotStartable)?;
        let old = m.plan();
        let differs = restart_needed(&old, plan);
        if !differs.is_empty() {
            return Err(AdjustError::NeedsRestart(format!(
                "这些改动要重启虚拟机才能生效：{}",
                differs.join("、")
            )));
        }

        // Claim the new CPUs.
        {
            let slots = self.slots.lock().unwrap();
            if let Some(want) = &plan.placement.held {
                for (vm, slot) in slots.iter().filter(|(vm, _)| **vm != plan.vm) {
                    if let Some(theirs) = slot.held()
                        && want.intersects(&theirs)
                    {
                        return Err(AdjustError::CpuClash(format!(
                            "计划分到的 CPU {want} 和正在运行的虚拟机 {vm}（占用 {theirs}）冲突，请重新生成计划"
                        )));
                    }
                }
            }
            *m.plan.lock().unwrap() = plan.clone();
        }

        // Host units are about to be kept off the VM's CPUs: the VM has to
        // be out of their way first.
        let hc = self.host_changes.clone();
        let (p, pids): (Plan, Vec<u32>) = (
            plan.clone(),
            std::iter::once(m.pid)
                .chain(m.helpers.iter().copied())
                .map(|p| p as u32)
                .collect(),
        );
        let scoped = tokio::task::spawn_blocking(move || hc.into_scope(&p, &pids))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = scoped {
            *m.plan.lock().unwrap() = old;
            return Err(AdjustError::Failed(e));
        }

        let host = |from: Plan, to: Plan| {
            let hc = self.host_changes.clone();
            async move {
                tokio::task::spawn_blocking(move || hc.update(&from, &to))
                    .await
                    .unwrap_or_else(|e| Err(AcquireError::Failed(e.to_string())))
            }
        };
        let notes = match host(old.clone(), plan.clone()).await {
            Ok(n) => n,
            Err(e) => {
                *m.plan.lock().unwrap() = old;
                return Err(match e {
                    AcquireError::Clash(m) => AdjustError::HostClash(m),
                    AcquireError::Failed(m) => {
                        AdjustError::Failed(format!("宿主机改动没有做成，已恢复原来的设置：{m}"))
                    }
                });
            }
        };

        let moved = m.replace(&plan.placement).await;
        if let Err(e) = moved {
            if let Err(e) = host(plan.clone(), old.clone()).await {
                tracing::warn!(vm = %plan.vm, error = ?e, "restoring host changes");
            }
            if let Err(e) = m.replace(&old.placement).await {
                tracing::warn!(vm = %plan.vm, error = %e, "moving threads back");
            }
            *m.plan.lock().unwrap() = old;
            self.rebalance();
            return Err(AdjustError::Failed(format!(
                "没能移动线程，已恢复原来的设置：{e}"
            )));
        }

        *m.spec.lock().unwrap() = spec.cloned();
        if let Err(e) = update_record(&m.record, plan, spec) {
            tracing::warn!(vm = %plan.vm, error = %e, "cannot update the runtime record");
        }
        self.rebalance();
        Ok(Adjusted {
            placement: plan.placement.clone(),
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_plan::{HostChange, HostChangeEntry};

    #[test]
    fn devices_already_bound_are_no_restart() {
        let spec = kiln_spec::parse(
            "schema = 2\nname = \"t\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n",
        )
        .unwrap();
        let again = kiln_plan::plan(
            &spec,
            &kiln_hostinfo::HostInfo::default(),
            &kiln_plan::PlanContext::default(),
        );
        // Started with the device bound; planned again while it runs, the
        // device is on vfio-pci already and there is nothing to bind.
        let mut running = again.clone();
        running.host_changes.push(HostChangeEntry {
            id: "vfio:0000:01:00.0".into(),
            source: "kiln".into(),
            change: HostChange::VfioBind {
                address: "0000:01:00.0".into(),
                from_driver: None,
            },
        });
        assert!(restart_needed(&running, &again).is_empty());
    }
}
