//! Running virtual machines: starting a plan, watching QEMU, power
//! operations.
//!
//! Starting a VM ([`Machines::start`]):
//! 1. refuse plans with errors; make the plan's host changes
//!    ([`HostChanges`]);
//! 2. create the plan's directories and copy its files (`prepare`);
//! 3. start the helpers (swtpm) and wait for their sockets;
//! 4. start QEMU paused (`-S`) in its own session, so it outlives kilnd;
//! 5. connect to QMP, pin the vCPU threads and the other QEMU threads as
//!    the plan's placement says, then let the guest run.
//!
//! Any failure on the way kills what was started and undoes the host
//! changes, so nothing is left behind. A supervisor task then follows QMP events until the connection
//! ends, which means QEMU exited; it reaps QEMU and the helpers and marks
//! the VM stopped.
//!
//! Taking over ([`Machines::recover`]): QEMU and the helpers run in their
//! own sessions, so they outlive kilnd. Each running VM keeps a record,
//! `runtime.json` in its run directory, with the process IDs, their start
//! times and the plan. A restarted kilnd reads the records, checks each
//! process is still the same one (a reused PID has another start time),
//! reconnects to QMP and watches the processes through pidfds, since they
//! are no longer its children.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod access;
mod adjust;
mod host;
mod launch;
mod log;
mod machine;
mod placement;
mod process;
mod recover;
mod usb;

pub use access::RunAs;
use access::*;
pub use adjust::{AdjustError, Adjusted};
pub use host::{AcquireError, HostChanges};
use launch::*;
pub use log::EventLog;
use machine::*;
use placement::*;
pub(crate) use process::running_secs;
use process::*;
use recover::*;
pub use usb::UsbTarget;

pub use kiln_api::{StateChange, Stopped, UsbAttached, VmState as State};
use kiln_plan::{Helper, HostChange, Level, PinMode, Placement, Plan, Prepare};
use kiln_qmp::{Events, Qmp, Vcpu};
use kiln_spec::{CpuList, VmSpec};
use nix::sched::{CpuSet, sched_setaffinity};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use tokio::io::unix::AsyncFd;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

/// How long QEMU and the helpers get to bring up their sockets.
const STARTUP: Duration = Duration::from_secs(30);
/// How long QEMU gets to exit after `quit` before it is killed.
const QUIT_GRACE: Duration = Duration::from_secs(5);
/// Bytes of a process log shown when it fails.
const LOG_TAIL: u64 = 4096;

#[derive(Debug)]
enum Slot {
    /// Being started; holds these CPUs already.
    Starting(Option<CpuList>),
    Up(Arc<Machine>),
}

impl Slot {
    fn held(&self) -> Option<CpuList> {
        match self {
            Slot::Starting(held) => held.clone(),
            Slot::Up(m) => m.placement().held,
        }
    }
}

/// Why a VM did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// It runs already.
    Running(String),
    /// Its plan wants CPUs another VM took since the plan was made; plan
    /// again.
    CpuClash(String),
    /// The plan cannot be started: it has errors.
    NotStartable(String),
    /// Another running VM wants a different value for a host-wide setting.
    HostClash(String),
    /// Starting failed: QEMU or a helper refused or crashed.
    Failed(String),
    /// Its disks are being worked on (a snapshot).
    Busy(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Running(m)
            | StartError::CpuClash(m)
            | StartError::NotStartable(m)
            | StartError::HostClash(m)
            | StartError::Failed(m)
            | StartError::Busy(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for StartError {}

/// All VMs kilnd runs.
#[derive(Debug)]
pub struct Machines {
    slots: Mutex<HashMap<String, Slot>>,
    changes: broadcast::Sender<StateChange>,
    /// Set when kilnd exits, so long-lived event streams end.
    closing: watch::Sender<bool>,
    /// Host changes of the running VMs.
    host_changes: Arc<HostChanges>,
    /// What happened since kilnd started.
    log: Arc<EventLog>,
    /// Stopped VMs whose files are being worked on (snapshots); they do not
    /// start meanwhile.
    held_off: Mutex<std::collections::HashSet<String>>,
    /// Who QEMU and its helpers run as.
    run_as: RunAs,
}

/// Keeps a stopped VM from starting until it is dropped.
#[derive(Debug)]
pub struct HeldOff<'a> {
    machines: &'a Machines,
    vm: String,
}

impl Drop for HeldOff<'_> {
    fn drop(&mut self) {
        self.machines.held_off.lock().unwrap().remove(&self.vm);
    }
}

impl Default for Machines {
    /// Host changes go to the real host, journaled in the default place,
    /// without systemd (see [`Machines::with_host_changes`]).
    fn default() -> Self {
        Machines::with_host_changes(HostChanges::new(
            kiln_exec::Host::system(),
            "/var/lib/kiln/journal",
        ))
    }
}

impl Machines {
    pub fn with_host_changes(host_changes: HostChanges) -> Machines {
        Machines {
            slots: Mutex::new(HashMap::new()),
            changes: broadcast::channel(256).0,
            closing: watch::channel(false).0,
            host_changes: Arc::new(host_changes),
            log: Arc::default(),
            held_off: Mutex::default(),
            run_as: RunAs::default(),
        }
    }

    /// Runs QEMU and its helpers as `run_as` from now on.
    pub fn with_run_as(mut self, run_as: RunAs) -> Machines {
        self.run_as = run_as;
        self
    }

    pub fn run_as(&self) -> &RunAs {
        &self.run_as
    }

    /// Keeps `vm` stopped while its files are worked on. `None` when it is
    /// not stopped, or something else holds it already.
    pub fn hold_stopped(&self, vm: &str) -> Option<HeldOff<'_>> {
        let slots = self.slots.lock().unwrap();
        let mut held = self.held_off.lock().unwrap();
        if slots.contains_key(vm) || !held.insert(vm.to_string()) {
            return None;
        }
        Some(HeldOff {
            machines: self,
            vm: vm.to_string(),
        })
    }

    /// The event log.
    pub fn log(&self) -> &EventLog {
        &self.log
    }

    /// The host changes in effect, by owner.
    pub fn host_changes(&self) -> Vec<kiln_api::HostChangeGroup> {
        self.host_changes.snapshot()
    }

    /// Undoes the host changes `vm` needed, in the background of the caller.
    async fn release_host(&self, vm: &str) {
        let hc = self.host_changes.clone();
        let name = vm.to_string();
        let warnings = tokio::task::spawn_blocking(move || hc.release(&name))
            .await
            .unwrap_or_else(|e| vec![e.to_string()]);
        for w in warnings {
            tracing::warn!(vm = %vm, warning = %w, "undoing host changes");
            self.log.warn(Some(vm), format!("还原宿主机改动：{w}"));
        }
    }
}

/// One running VM.
#[derive(Debug)]
pub struct Machine {
    pub name: String,
    /// QEMU's process ID; also its process group, as QEMU leads its own
    /// session.
    pub pid: i32,
    /// The plan it runs with: the one it started with, or the last
    /// adjustment.
    plan: Mutex<Plan>,
    /// The configuration of that plan, when known.
    spec: Mutex<Option<VmSpec>>,
    /// Process IDs of the helpers.
    helpers: Vec<i32>,
    /// Its runtime record.
    record: PathBuf,
    /// Held while it is being adjusted.
    adjusting: tokio::sync::Mutex<()>,
    qmp: Qmp,
    state: watch::Sender<State>,
    changes: broadcast::Sender<StateChange>,
    log: Arc<EventLog>,
    /// The task following its events; aborted when kilnd lets go of it.
    supervisor: Mutex<Option<JoinHandle<()>>>,
    /// IDs of devices QEMU reports deleted (`DEVICE_DELETED`).
    deleted: broadcast::Sender<String>,
    /// Device files handed to the QEMU user while it runs.
    grants: Mutex<Vec<Grant>>,
    /// Who its QEMU runs as.
    run_as: RunAs,
}

impl Machines {
    /// The state of `vm`: `Stopped` when kilnd does not run it.
    pub fn state(&self, vm: &str) -> State {
        match self.slots.lock().unwrap().get(vm) {
            None => State::Stopped,
            Some(Slot::Starting(_)) => State::Starting,
            Some(Slot::Up(m)) => m.state(),
        }
    }

    /// The running VM `vm`, if any.
    pub fn get(&self, vm: &str) -> Option<Arc<Machine>> {
        match self.slots.lock().unwrap().get(vm) {
            Some(Slot::Up(m)) => Some(m.clone()),
            _ => None,
        }
    }

    /// Every VM that is up (started, running or paused).
    pub fn up(&self) -> Vec<Arc<Machine>> {
        let slots = self.slots.lock().unwrap();
        let mut all: Vec<_> = slots
            .values()
            .filter_map(|s| match s {
                Slot::Up(m) => Some(m.clone()),
                Slot::Starting(_) => None,
            })
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    /// Names and states of every VM that is not stopped.
    pub fn list(&self) -> Vec<StateChange> {
        let slots = self.slots.lock().unwrap();
        let mut all: Vec<_> = slots
            .iter()
            .map(|(vm, slot)| StateChange {
                vm: vm.clone(),
                state: match slot {
                    Slot::Starting(_) => State::Starting,
                    Slot::Up(m) => m.state(),
                },
            })
            .collect();
        all.sort_by(|a, b| a.vm.cmp(&b.vm));
        all
    }

    /// CPUs held by each running (or starting) VM.
    pub fn held(&self) -> BTreeMap<String, CpuList> {
        self.slots
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(vm, slot)| Some((vm.clone(), slot.held()?)))
            .collect()
    }

    /// Moves every running shared VM onto the current shared pool: online
    /// CPUs that are neither reserved nor held by a VM. Called whenever a
    /// VM starts or stops, so shared VMs never run on exclusive cores.
    pub fn rebalance(&self) {
        let shared: Vec<Arc<Machine>> = self
            .slots
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| match s {
                Slot::Up(m) if m.placement().mode == PinMode::Shared => Some(m.clone()),
                _ => None,
            })
            .collect();
        if shared.is_empty() {
            return;
        }
        let Some(online) = online_cpus() else {
            tracing::warn!("cannot read online CPUs; shared VMs keep their CPUs");
            return;
        };
        let held = self.held();
        for m in shared {
            let busy = CpuList::new(
                held.values()
                    .flat_map(|l| l.cpus().iter().copied())
                    .chain(m.placement().reserved.cpus().iter().copied()),
            );
            let pool = online.difference(&busy);
            if pool.is_empty() {
                tracing::warn!(vm = %m.name, "shared pool is empty; leaving the VM where it is");
                continue;
            }
            if let Err(e) = float_all(Pid::from_raw(m.pid), &pool) {
                tracing::warn!(vm = %m.name, error = %e, "cannot move shared VM");
            }
        }
    }

    /// Ends every event stream from [`Machines::closing`]; called when
    /// kilnd exits.
    pub fn close_streams(&self) {
        self.closing.send_replace(true);
    }

    /// Becomes true when kilnd exits.
    pub fn closing(&self) -> watch::Receiver<bool> {
        self.closing.subscribe()
    }

    /// Every state change from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<StateChange> {
        self.changes.subscribe()
    }

    fn announce(&self, vm: &str, state: State) {
        self.log.state(vm, state);
        let _ = self.changes.send(StateChange {
            vm: vm.to_owned(),
            state,
        });
    }

    /// Starts `plan` and returns once the guest runs.
    pub async fn start(self: &Arc<Self>, plan: &Plan) -> Result<Arc<Machine>, StartError> {
        self.start_with(plan, None).await
    }

    /// Starts `plan`, made from `spec`, and returns once the guest runs.
    /// The configuration is kept for adjusting the VM while it runs.
    pub async fn start_with(
        self: &Arc<Self>,
        plan: &Plan,
        spec: Option<&VmSpec>,
    ) -> Result<Arc<Machine>, StartError> {
        startable(plan).map_err(StartError::NotStartable)?;
        self.run_as.check().map_err(StartError::NotStartable)?;
        if !plan.host_changes.is_empty() && !self.host_changes.privileged() {
            let mut kinds: Vec<&str> = plan
                .host_changes
                .iter()
                .map(|c| match c.change {
                    HostChange::VfioBind { .. } => "把直通设备换到 vfio-pci",
                    HostChange::KvmParam { .. } => "改 KVM 参数",
                    HostChange::CpuGovernor { .. } => "调频",
                    HostChange::IsolateHost { .. } => "让宿主机进程避开 vCPU 的核",
                    HostChange::IrqAffinity { .. } => "迁移中断",
                })
                .collect();
            kinds.dedup();
            return Err(StartError::NotStartable(format!(
                "这台虚拟机启动时要改宿主机（{}），只有以 root 运行的 kilnd 能做；现在的 kilnd 以 uid {} 运行。请用 systemd 的 kilnd.service 启动 kilnd，或者去掉这些设置。宿主机没有被改动",
                kinds.join("、"),
                nix::unistd::geteuid()
            )));
        }
        {
            let mut slots = self.slots.lock().unwrap();
            if slots.contains_key(&plan.vm) {
                return Err(StartError::Running(format!(
                    "虚拟机 {} 已经在运行",
                    plan.vm
                )));
            }
            if self.held_off.lock().unwrap().contains(&plan.vm) {
                return Err(StartError::Busy(format!(
                    "虚拟机 {} 正在拍快照或回滚，完成后再启动",
                    plan.vm
                )));
            }
            // The plan was made with the CPUs held at that time; another VM
            // may have started since.
            if let Some(want) = &plan.placement.held {
                for (vm, slot) in slots.iter() {
                    if let Some(theirs) = slot.held()
                        && want.intersects(&theirs)
                    {
                        return Err(StartError::CpuClash(format!(
                            "计划分到的 CPU {want} 和正在运行的虚拟机 {vm}（占用 {theirs}）冲突，请重新生成计划后再启动"
                        )));
                    }
                }
            }
            slots.insert(plan.vm.clone(), Slot::Starting(plan.placement.held.clone()));
        }
        self.announce(&plan.vm, State::Starting);

        let hc = self.host_changes.clone();
        let p = plan.clone();
        let acquired = tokio::task::spawn_blocking(move || hc.acquire(&p))
            .await
            .unwrap_or_else(|e| Err(AcquireError::Failed(e.to_string())));
        match acquired {
            Ok(notes) => {
                if !plan.host_changes.is_empty() {
                    self.log.info(
                        Some(&plan.vm),
                        format!("宿主机改动已完成：{} 项", plan.host_changes.len()),
                    );
                }
                for n in notes {
                    tracing::info!(vm = %plan.vm, "{n}");
                    self.log.info(Some(&plan.vm), n);
                }
            }
            Err(e) => {
                self.slots.lock().unwrap().remove(&plan.vm);
                self.announce(&plan.vm, State::Stopped);
                let msg = match &e {
                    AcquireError::Clash(m) | AcquireError::Failed(m) => m.clone(),
                };
                self.log.error(Some(&plan.vm), format!("启动失败：{msg}"));
                return Err(match e {
                    AcquireError::Clash(m) => StartError::HostClash(m),
                    AcquireError::Failed(m) => {
                        StartError::Failed(format!("宿主机改动没有做成，已还原：{m}"))
                    }
                });
            }
        }

        match launch(plan, &self.host_changes, &self.run_as).await {
            Ok(Launched {
                qmp,
                events,
                qemu,
                helpers,
                grants,
                notes,
            }) => {
                for n in notes {
                    self.log.info(Some(&plan.vm), n);
                }
                let record = record_path(plan);
                if let Err(e) = write_record(&record, plan, spec, &qemu, &helpers, &grants) {
                    // Only a later takeover suffers; the VM itself is fine.
                    tracing::warn!(vm = %plan.vm, error = %e, "cannot write the runtime record");
                }
                let machine = Arc::new(Machine {
                    name: plan.vm.clone(),
                    plan: Mutex::new(plan.clone()),
                    spec: Mutex::new(spec.cloned()),
                    helpers: helpers
                        .iter()
                        .filter_map(|h| h.pid().map(Pid::as_raw))
                        .collect(),
                    record: record.clone(),
                    adjusting: tokio::sync::Mutex::new(()),
                    pid: qemu.pid().map_or(0, Pid::as_raw),
                    qmp,
                    state: watch::channel(State::Running).0,
                    changes: self.changes.clone(),
                    log: self.log.clone(),
                    supervisor: Mutex::new(None),
                    deleted: broadcast::channel(16).0,
                    grants: Mutex::new(grants),
                    run_as: self.run_as.clone(),
                });
                self.slots
                    .lock()
                    .unwrap()
                    .insert(plan.vm.clone(), Slot::Up(machine.clone()));
                self.announce(&plan.vm, State::Running);
                self.rebalance();
                let task = tokio::spawn(supervise(
                    self.clone(),
                    machine.clone(),
                    events,
                    Process::Own(Box::new(qemu)),
                    helpers
                        .into_iter()
                        .map(|h| Process::Own(Box::new(h)))
                        .collect(),
                    record,
                ));
                *machine.supervisor.lock().unwrap() = Some(task);
                Ok(machine)
            }
            Err(e) => {
                self.log.error(Some(&plan.vm), format!("启动失败：{e}"));
                self.release_host(&plan.vm).await;
                self.slots.lock().unwrap().remove(&plan.vm);
                self.announce(&plan.vm, State::Stopped);
                Err(StartError::Failed(e))
            }
        }
    }
}
