//! Changing a running VM: where its threads run, their priority, and host
//! tuning. The caller plans the VM again from its changed configuration;
//! anything else that differs from the running plan takes a restart.

use super::*;

/// Why a running VM was not adjusted. It keeps running as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdjustError {
    #[error("虚拟机 {0} 没有在运行")]
    NotRunning(String),
    /// Taken over in degraded mode: its plan is not known.
    #[error("这台虚拟机处于降级管理（{0}），运行中不能调整；关机后重新启动即可")]
    Degraded(String),
    /// What differs that only a restart applies.
    #[error("这些改动要重启虚拟机才能生效：{}", .0.join("、"))]
    NeedsRestart(Vec<String>),
    /// The new plan cannot run.
    #[error(transparent)]
    NotStartable(StartError),
    /// The new plan wants CPUs another VM took since it was made; plan
    /// again.
    #[error(
        "计划分到的 CPU {want} 和正在运行的虚拟机 {other}（占用 {theirs}）冲突，请重新生成计划"
    )]
    CpuClash {
        want: CpuList,
        other: String,
        theirs: CpuList,
    },
    /// Another running VM wants a different value for a host-wide setting.
    #[error("{0}")]
    HostClash(String),
    /// Changing the host failed; the earlier settings are back.
    #[error("宿主机改动没有做成，已恢复原来的设置：{0}")]
    HostChangeFailed(String),
    /// Moving the threads failed; the earlier settings are back.
    #[error("没能移动线程，已恢复原来的设置：{0}")]
    MoveFailed(String),
}

/// What an adjustment did.
#[derive(Debug, Clone)]
pub struct Adjusted {
    pub placement: Placement,
    /// What was done on the host.
    pub notes: Vec<String>,
}

/// What differs between two plans of a VM that only a restart applies:
/// QEMU arguments by ID, resources, helpers.
pub(super) fn restart_needed(old: &Plan, new: &Plan) -> Vec<String> {
    let mut out = Vec::new();
    if old.qemu.binary != new.qemu.binary {
        out.push("QEMU 程序".to_string());
    }
    if old.qemu.env != new.qemu.env {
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
    if out.is_empty() && old.command_line() != new.command_line() {
        out.push("参数顺序".into());
    }
    for r in &new.resources {
        if old.resource(r.id()) != Some(r) {
            out.push(format!("资源 {}", r.id()));
        }
    }
    for r in &old.resources {
        if new.resource(r.id()).is_none() {
            out.push(format!("资源 {}", r.id()));
        }
    }
    if old.helpers != new.helpers {
        out.push("辅助进程".into());
    }
    if (&old.qemu.qmp, &old.qemu.vnc) != (&new.qemu.qmp, &new.qemu.vnc) {
        out.push("控制通道".into());
    }
    // Passthrough devices need no check of their own: each is a QEMU
    // argument. Their host changes are not compared either: while the VM
    // runs its devices are on vfio-pci already, so a new plan has nothing
    // to bind.
    out.dedup();
    out
}

impl Machine {
    /// The plan it runs with now; `Err` with why it is not known when it
    /// was taken over in degraded mode.
    pub fn plan(&self) -> Result<Plan, String> {
        match &*self.plan.lock().unwrap() {
            Running::Plan(p) => Ok((**p).clone()),
            Running::Degraded { why, .. } => Err(why.clone()),
        }
    }

    /// Where its threads run now.
    pub fn placement(&self) -> Placement {
        match &*self.plan.lock().unwrap() {
            Running::Plan(p) => p.placement.clone(),
            Running::Degraded { placement, .. } => placement.clone(),
        }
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
            for v in self.qmp().vcpus().await.map_err(|e| e.to_string())? {
                set_nice(v.thread_id, 0)
                    .map_err(|e| format!("无法恢复 vCPU {} 的优先级：{e}", v.cpu_index))?;
            }
        }
        place_threads(&self.qmp(), pid, placement).await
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
        let m = plan
            .vm_id
            .as_ref()
            .and_then(|id| self.get(id))
            .ok_or_else(|| AdjustError::NotRunning(plan.vm.clone()))?;
        let _one_at_a_time = m.adjusting.lock().await;
        startable(plan).map_err(AdjustError::NotStartable)?;
        let old = m.plan().map_err(AdjustError::Degraded)?;
        let differs = restart_needed(&old, plan);
        if !differs.is_empty() {
            return Err(AdjustError::NeedsRestart(differs));
        }

        // Claim the new CPUs.
        {
            let slots = self.slots.lock().unwrap();
            if !matches!(slots.get(&m.id), Some(Slot::Up(current)) if Arc::ptr_eq(current,&m) && matches!(current.state(), State::Running | State::Paused))
            {
                return Err(AdjustError::NotRunning(m.name.clone()));
            }
            if let Some((want, other, theirs)) = cpu_clash(&slots, plan) {
                return Err(AdjustError::CpuClash {
                    want,
                    other,
                    theirs,
                });
            }
            *m.plan.lock().unwrap() = Running::Plan(Box::new(plan.clone()));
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
            *m.plan.lock().unwrap() = Running::Plan(Box::new(old));
            return Err(AdjustError::HostChangeFailed(e));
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
                *m.plan.lock().unwrap() = Running::Plan(Box::new(old));
                return Err(match e {
                    AcquireError::Clash(m) => AdjustError::HostClash(m),
                    AcquireError::Failed(m) => AdjustError::HostChangeFailed(m),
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
            *m.plan.lock().unwrap() = Running::Plan(Box::new(old));
            self.rebalance();
            return Err(AdjustError::MoveFailed(e.to_string()));
        }

        *m.spec.lock().unwrap() = spec.cloned();
        let (p, s) = (plan.clone(), spec.cloned());
        let recorded = m.edit_record(move |r| r.set_plan(&p, s.as_ref())).await;
        self.rebalance();
        if recorded.is_err() {
            return Err(AdjustError::NotRunning(plan.vm.clone()));
        }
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
            source: kiln_plan::ArgSource::Kiln.into(),
            change: HostChange::VfioBind {
                address: "0000:01:00.0".into(),
                from_driver: None,
                force: false,
            },
        });
        assert!(restart_needed(&running, &again).is_empty());
    }
}
