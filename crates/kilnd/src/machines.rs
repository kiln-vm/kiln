//! Running virtual machines: starting a plan, watching QEMU, power
//! operations.
//!
//! Starting a VM ([`Machines::start`]):
//! 1. refuse plans with errors; make the plan's host changes
//!    ([`HostChanges`]);
//! 2. deliver the plan's resources: open its images, copy its files, make
//!    its taps and sockets, hand its devices to QEMU's user (`resources`);
//! 3. start the helpers (swtpm) and wait for their sockets;
//! 4. start QEMU paused (`-S`) in its own session, so it outlives kilnd;
//! 5. connect to QMP, pin the vCPU threads and the other QEMU threads as
//!    the plan's placement says, then let the guest run.
//!
//! Any failure on the way kills what was started and undoes the host
//! changes, so nothing is left behind. A supervisor task then follows QMP events, reconnecting if needed.
//! Only process exit releases the resources of the run.
//!
//! Taking over ([`Machines::recover`]): QEMU and the helpers run in their
//! own sessions, so they outlive kilnd. Each running VM keeps a record,
//! `runtime.json` in its instance directory, with the process IDs, their
//! start times, the command line and the plan. A restarted kilnd reads the records, checks each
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
mod resources;
mod uevent;
mod usb;

pub use access::RunAs;
pub use adjust::{AdjustError, Adjusted};
pub use host::{AcquireError, HostChanges};
use launch::*;
pub use log::EventLog;
pub use machine::MachineError;
use machine::*;
use placement::*;
pub(crate) use process::running_secs;
use process::*;
use recover::*;
use resources::*;
pub use resources::{DeliveryError, LOGS_KEPT, log_runs};
pub use usb::{UsbError, UsbTarget};

pub use kiln_api::{ExitInfo, ExitReason, StateChange, Stopped, UsbAttached, VmState as State};
use kiln_plan::{HostChange, Level, PinMode, Placement, Plan};
use kiln_qmp::{Events, Qmp, Vcpu};
use kiln_spec::{CpuList, VmId, VmSpec};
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
    /// VM `name` being started; holds these CPUs already.
    Starting {
        name: String,
        held: Option<CpuList>,
    },
    Up(Arc<Machine>),
    /// Found running, but not managed (see [`State::Lost`]).
    Lost(Lost),
}

/// A VM kilnd found a record of but could not take over. Everything it
/// holds stays held until its process is confirmed dead.
#[derive(Debug, Clone)]
pub(crate) struct Lost {
    pub(crate) name: String,
    /// Under what its host changes are journaled (see
    /// [`Machine::journal`]).
    pub(crate) journal: String,
    /// Why, for the log and the start refusal.
    why: String,
    /// The CPUs its plan holds, when the plan could be read.
    held: Option<CpuList>,
    /// Its runtime record, kept as it is.
    record: PathBuf,
    /// QEMU and the helpers, when the record could be read: what a forced
    /// stop ends.
    procs: Option<(RecordedProc, Vec<RecordedProc>)>,
    /// Device files handed to the QEMU user.
    grants: Vec<Grant>,
    /// Whether trying again may help (QMP did not answer), unlike a record
    /// that cannot be read.
    retry: bool,
}

/// What kilnd knows of the plan a running VM runs with.
#[derive(Debug)]
enum Running {
    Plan(Box<Plan>),
    /// Taken over from a record whose plan this kilnd cannot read (an
    /// older kilnd's): it can be watched, shut down and stopped, not
    /// adjusted.
    Degraded {
        why: String,
        placement: Placement,
    },
}

impl Slot {
    fn name(&self) -> &str {
        match self {
            Slot::Starting { name, .. } => name,
            Slot::Up(m) => &m.name,
            Slot::Lost(l) => &l.name,
        }
    }

    fn held(&self) -> Option<CpuList> {
        match self {
            Slot::Starting { held, .. } => held.clone(),
            Slot::Up(m) => m.placement().held,
            Slot::Lost(l) => l.held.clone(),
        }
    }

    fn state(&self) -> State {
        match self {
            Slot::Starting { .. } => State::Starting,
            Slot::Up(m) => m.state(),
            Slot::Lost(_) => State::Lost,
        }
    }
}

/// Why a VM did not start. Nothing it started is left behind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    /// The plan has errors (their messages).
    #[error("计划有错误，不能启动：{}", .0.join("；"))]
    PlanErrors(Vec<String>),
    #[error("计划里没有 QMP 控制通道（参数 qmp）")]
    NoQmp,
    /// QEMU is to run as a user the host does not have.
    #[error(
        "QEMU 要以专用用户 {0} 运行，但宿主机上没有这个用户。重新安装 Kiln 会建好它（sysusers.d），或运行 sudo systemd-sysusers；确实要让 QEMU 以 root 运行，用 kilnd --qemu-user root 启动"
    )]
    NoQemuUser(String),
    /// The plan changes the host and kilnd does not run as root.
    #[error("这台虚拟机启动时要改宿主机（{}），只有以 root 运行的 kilnd 能做；现在的 kilnd 以 uid {uid} 运行。请用 systemd 的 kilnd.service 启动 kilnd，或者去掉这些设置。宿主机没有被改动", .changes.join("、"))]
    NeedsRoot {
        changes: Vec<&'static str>,
        uid: u32,
    },
    #[error("虚拟机 {0} 已经在运行")]
    AlreadyRunning(String),
    /// kilnd found it running but cannot manage it.
    #[error("虚拟机 {vm} 失联：{why}。它可能还在运行，查明之前不能启动")]
    Lost { vm: String, why: String },
    /// Its disks are being worked on (a snapshot).
    #[error("虚拟机 {0} 正在拍快照或回滚，完成后再启动")]
    HeldOff(String),
    /// The plan wants CPUs another VM took since it was made; plan again.
    #[error(
        "计划分到的 CPU {want} 和正在运行的虚拟机 {other}（占用 {theirs}）冲突，请重新生成计划后再启动"
    )]
    CpuClash {
        want: CpuList,
        other: String,
        theirs: CpuList,
    },
    /// Another running VM wants a different value for a host-wide setting.
    #[error("{0}")]
    HostClash(String),
    /// Making the host changes failed; they were undone.
    #[error("宿主机改动没有做成，已还原：{0}")]
    HostChangeFailed(String),
    /// A resource of the plan could not be delivered.
    #[error("{0}")]
    Delivery(#[from] DeliveryError),
    /// QEMU or a helper refused or crashed.
    #[error("{0}")]
    LaunchFailed(String),
    /// A bug in Kiln: the plan check passed what the executor cannot run.
    #[error("Kiln 内部错误：{0}")]
    Internal(String),
}

/// Where kilnd keeps the files of VMs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Kept across reboots: each VM's state, history, identities, snapshots.
    pub state: PathBuf,
    /// Gone after a reboot: each running VM's instance directory.
    pub run: PathBuf,
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            state: "/var/lib/kiln".into(),
            run: "/run/kiln".into(),
        }
    }
}

impl Layout {
    /// What VM `id` keeps: UEFI variables, TPM state, history, identities,
    /// snapshots, logs.
    pub fn vm_state(&self, id: &VmId) -> PathBuf {
        self.state.join("vms").join(id.as_str())
    }

    /// Where running VMs keep their instance directories.
    pub fn instances(&self) -> PathBuf {
        self.run.join("instances")
    }

    /// Where kilnd 0.7 kept the runs, by VM name.
    pub fn legacy_runs(&self) -> PathBuf {
        self.run.join("vms")
    }

    /// A new run of VM `id`.
    fn instance(&self, id: &VmId) -> Instance {
        Instance {
            state: self.vm_state(id),
            run: self.instances().join(id.as_str()),
            started: crate::vms::now_ms(),
        }
    }
}

/// A run that ended.
#[derive(Debug, Clone)]
pub struct Exited {
    pub id: VmId,
    pub vm: String,
    pub info: ExitInfo,
}

/// Where a VM's storage directory keeps how its last run ended.
pub const LAST_EXIT: &str = "last-exit.json";

/// How the last run of the VM with storage directory `dir` ended.
pub fn last_exit(dir: &Path) -> Option<ExitInfo> {
    serde_json::from_slice(&fs::read(dir.join(LAST_EXIT)).ok()?).ok()
}

/// All VMs kilnd runs.
#[derive(Debug)]
pub struct Machines {
    /// By VM ID: two VMs may share a name for a while (one deleted while
    /// lost, a new one made under its name).
    slots: Mutex<HashMap<VmId, Slot>>,
    // Serialize takeover retries and forced removal of the same record.
    recovery: crate::lifecycle::Transitions,
    changes: broadcast::Sender<StateChange>,
    /// Set when kilnd exits, so long-lived event streams end.
    closing: watch::Sender<bool>,
    /// Runs that ended, and how.
    exits: broadcast::Sender<Exited>,
    /// Host changes of the running VMs.
    host_changes: Arc<HostChanges>,
    /// What happened since kilnd started.
    log: Arc<EventLog>,
    /// Stopped VMs whose files are being worked on (snapshots); they do not
    /// start meanwhile.
    held_off: Mutex<std::collections::HashSet<VmId>>,
    /// Who QEMU and its helpers run as.
    run_as: RunAs,
    /// Where VMs keep their files.
    layout: Layout,
    /// Where the host's `/dev`, `/sys` and `/run` are read: `/` but in
    /// tests.
    host_root: PathBuf,
}

/// Keeps a stopped VM from starting until it is dropped.
#[derive(Debug)]
pub struct HeldOff<'a> {
    machines: &'a Machines,
    vm: VmId,
}

impl Drop for HeldOff<'_> {
    fn drop(&mut self) {
        self.machines.held_off.lock().unwrap().remove(&self.vm);
    }
}

impl Default for Machines {
    /// Host changes go to the real host, journaled in the default place,
    /// without systemd (see [`Machines::with_host_changes`]); files in the
    /// default [`Layout`].
    fn default() -> Self {
        let layout = Layout::default();
        Machines::with_host_changes(HostChanges::new(
            kiln_exec::Host::system(),
            layout.state.join("journal"),
        ))
    }
}

impl Machines {
    pub fn with_host_changes(host_changes: HostChanges) -> Machines {
        Machines {
            slots: Mutex::new(HashMap::new()),
            recovery: Default::default(),
            changes: broadcast::channel(256).0,
            exits: broadcast::channel(64).0,
            closing: watch::channel(false).0,
            host_changes: Arc::new(host_changes),
            log: Arc::default(),
            held_off: Mutex::default(),
            run_as: RunAs::default(),
            layout: Layout::default(),
            host_root: PathBuf::from("/"),
        }
    }

    /// Reads the host's files below `root` from now on.
    pub fn with_host_root(mut self, root: &Path) -> Machines {
        self.host_root = root.to_owned();
        self
    }

    /// Keeps VMs' files in `layout` from now on.
    pub fn with_layout(mut self, layout: Layout) -> Machines {
        self.log = Arc::new(EventLog::at(layout.state.join("vms")));
        self.layout = layout;
        self
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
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
    pub fn hold_stopped(&self, vm: &VmId) -> Option<HeldOff<'_>> {
        let slots = self.slots.lock().unwrap();
        let mut held = self.held_off.lock().unwrap();
        if slots.contains_key(vm) || !held.insert(vm.clone()) {
            return None;
        }
        Some(HeldOff {
            machines: self,
            vm: vm.clone(),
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

    /// Undoes the host changes VM `vm` needed, journaled under `journal`,
    /// in the background of the caller.
    async fn release_host(&self, id: &VmId, vm: &str, journal: &str) {
        let hc = self.host_changes.clone();
        let key = journal.to_string();
        let warnings = tokio::task::spawn_blocking(move || hc.release(&key))
            .await
            .unwrap_or_else(|e| vec![e.to_string()]);
        for w in warnings {
            tracing::warn!(vm = %vm, warning = %w, "undoing host changes");
            self.log
                .warn(Some((id, vm)), format!("还原宿主机改动：{w}"));
        }
    }
}

/// One running VM.
#[derive(Debug)]
pub struct Machine {
    pub name: String,
    pub id: VmId,
    /// Under what its host changes are journaled: its ID, or its name for
    /// a VM kilnd 0.7 started.
    journal: String,
    /// QEMU's process ID; also its process group, as QEMU leads its own
    /// session.
    pub pid: i32,
    /// The plan it runs with: the one it started with, or the last
    /// adjustment.
    plan: Mutex<Running>,
    /// The configuration of that plan, when known.
    spec: Mutex<Option<VmSpec>>,
    /// Process IDs of the helpers.
    helpers: Vec<i32>,
    /// Its control and screen sockets.
    sockets: Sockets,
    /// Its runtime record, with the device files handed to the QEMU user
    /// while it runs.
    record: Mutex<RunRecord>,
    /// Its storage directory, where how the run ended is kept; unknown for
    /// a VM kilnd 0.7 started.
    storage: Option<PathBuf>,
    /// QEMU's log of this run, when known.
    qemu_log: Option<PathBuf>,
    /// What was asked of it that ends the run: a shutdown or a stop.
    ending: Mutex<Option<ExitReason>>,
    /// Why QEMU said the run ends (`SHUTDOWN`, `GUEST_PANICKED`).
    seen: Mutex<Option<ExitReason>>,
    exits: broadcast::Sender<Exited>,
    /// Held while it is being adjusted.
    adjusting: tokio::sync::Mutex<()>,
    qmp: Mutex<Arc<Qmp>>,
    /// An explicit stop request, handled by the task owning the process.
    kill: tokio::sync::Notify,
    state: watch::Sender<State>,
    /// QEMU is gone. `Stopped` comes later, once the host is as it was.
    exited: watch::Sender<bool>,
    changes: broadcast::Sender<StateChange>,
    log: Arc<EventLog>,
    /// The task following its events; aborted when kilnd lets go of it.
    supervisor: Mutex<Option<JoinHandle<()>>>,
    /// IDs of devices QEMU reports deleted (`DEVICE_DELETED`).
    deleted: broadcast::Sender<String>,
    /// Who its QEMU runs as.
    run_as: RunAs,
    /// Where the host's files are read (see [`Machines::with_host_root`]).
    host_root: PathBuf,
}

impl Machines {
    pub(crate) fn run_name(&self, id: &VmId) -> Option<String> {
        self.slots
            .lock()
            .unwrap()
            .get(id)
            .map(|s| s.name().to_owned())
    }

    /// The state of `vm`: `Stopped` when kilnd does not run it.
    pub fn state(&self, vm: &VmId) -> State {
        self.slots
            .lock()
            .unwrap()
            .get(vm)
            .map_or(State::Stopped, Slot::state)
    }

    /// The running VM `vm`, if any.
    pub fn get(&self, vm: &VmId) -> Option<Arc<Machine>> {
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
                Slot::Starting { .. } | Slot::Lost(_) => None,
            })
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    /// Names and states of every VM that is not stopped.
    pub fn list(&self) -> Vec<StateChange> {
        let slots = self.slots.lock().unwrap();
        let mut all: Vec<_> = slots
            .values()
            .map(|slot| StateChange {
                vm: slot.name().to_string(),
                state: slot.state(),
            })
            .collect();
        all.sort_by(|a, b| a.vm.cmp(&b.vm));
        all
    }

    /// Only the ID identifies an owner; the name is for diagnostics.
    pub fn held(&self) -> BTreeMap<VmId, (String, CpuList)> {
        self.slots
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, s)| Some((id.clone(), (s.name().to_owned(), s.held()?))))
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
                    .flat_map(|(_, l)| l.cpus().iter().copied())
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

    /// Every run that ends from now on.
    pub fn exits(&self) -> broadcast::Receiver<Exited> {
        self.exits.subscribe()
    }

    /// Every state change from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<StateChange> {
        self.changes.subscribe()
    }

    fn announce(&self, id: &VmId, vm: &str, state: State) {
        self.log.state((id, vm), state);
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
        startable(plan)?;
        let id = plan.vm_id.clone().expect("checked by startable");
        self.run_as.check()?;
        if !plan.host_changes.is_empty() && !self.host_changes.privileged() {
            let mut kinds: Vec<&'static str> = plan
                .host_changes
                .iter()
                .map(|c| match c.change {
                    HostChange::Service { .. } => "启动服务",
                    HostChange::VfioBind { .. } => "把直通设备换到 vfio-pci",
                    HostChange::KvmParam { .. } => "改 KVM 参数",
                    HostChange::CpuGovernor { .. } => "调频",
                    HostChange::IsolateHost { .. } => "让宿主机进程避开 vCPU 的核",
                    HostChange::IrqAffinity { .. } => "迁移中断",
                })
                .collect();
            kinds.dedup();
            return Err(StartError::NeedsRoot {
                changes: kinds,
                uid: nix::unistd::geteuid().as_raw(),
            });
        }
        {
            let mut slots = self.slots.lock().unwrap();
            match slots.get(&id) {
                Some(Slot::Lost(l)) => {
                    return Err(StartError::Lost {
                        vm: plan.vm.clone(),
                        why: l.why.clone(),
                    });
                }
                Some(Slot::Up(m)) if m.state() == State::Lost => {
                    return Err(StartError::Lost {
                        vm: m.name.clone(),
                        why: "QMP 连接已断开".into(),
                    });
                }
                Some(_) => return Err(StartError::AlreadyRunning(plan.vm.clone())),
                None => {}
            }
            if self.held_off.lock().unwrap().contains(&id) {
                return Err(StartError::HeldOff(plan.vm.clone()));
            }
            // The plan was made with the CPUs held at that time; another VM
            // may have started since.
            if let Some((want, other, theirs)) = cpu_clash(&slots, plan) {
                return Err(StartError::CpuClash {
                    want,
                    other,
                    theirs,
                });
            }
            slots.insert(
                id.clone(),
                Slot::Starting {
                    name: plan.vm.clone(),
                    held: plan.placement.held.clone(),
                },
            );
        }
        self.announce(&id, &plan.vm, State::Starting);

        let hc = self.host_changes.clone();
        let p = plan.clone();
        let acquired = tokio::task::spawn_blocking(move || hc.acquire(&p))
            .await
            .unwrap_or_else(|e| Err(AcquireError::Failed(e.to_string())));
        match acquired {
            Ok(done) => {
                for w in done.warnings {
                    tracing::warn!(vm = %plan.vm, "{w}");
                    self.log.warn(Some((&id, &plan.vm)), w);
                }
                let made = plan.host_changes.len() - done.missed;
                if made > 0 {
                    self.log.info(
                        Some((&id, &plan.vm)),
                        format!("宿主机改动已完成：{made} 项"),
                    );
                }
                for n in done.notes {
                    tracing::info!(vm = %plan.vm, "{n}");
                    self.log.info(Some((&id, &plan.vm)), n);
                }
            }
            Err(e) => {
                self.slots.lock().unwrap().remove(&id);
                self.announce(&id, &plan.vm, State::Stopped);
                let msg = match &e {
                    AcquireError::Clash(m) | AcquireError::Failed(m) => m.clone(),
                };
                self.log
                    .error(Some((&id, &plan.vm)), format!("启动失败：{msg}"));
                return Err(match e {
                    AcquireError::Clash(m) => StartError::HostClash(m),
                    AcquireError::Failed(m) => StartError::HostChangeFailed(m),
                });
            }
        }

        let instance = self.layout.instance(&id);
        match launch(
            plan,
            &instance,
            &self.host_changes,
            &self.run_as,
            &self.host_root,
        )
        .await
        {
            Ok(Launched {
                qmp,
                events,
                qemu,
                helpers,
                argv,
                sockets,
                grants,
                notes,
            }) => {
                for n in notes {
                    self.log.info(Some((&id, &plan.vm)), n);
                }
                let started = new_record(Started {
                    plan,
                    vm_id: &id,
                    spec,
                    qemu: &qemu,
                    helpers: &helpers,
                    argv,
                    sockets: sockets.clone(),
                    qemu_log: &qemu.log,
                });
                let kept = started
                    .inspect_err(|e| {
                        // Only a later takeover suffers; the VM itself is fine.
                        tracing::warn!(vm = %plan.vm, error = %e, "cannot make the runtime record");
                    })
                    .ok();
                let mut record = RunRecord::new(instance.record(), kept, grants);
                record.write();
                let machine = Arc::new(Machine {
                    name: plan.vm.clone(),
                    id: id.clone(),
                    journal: id.to_string(),
                    plan: Mutex::new(Running::Plan(Box::new(plan.clone()))),
                    spec: Mutex::new(spec.cloned()),
                    helpers: helpers
                        .iter()
                        .filter_map(|h| h.pid().map(Pid::as_raw))
                        .collect(),
                    sockets,
                    record: Mutex::new(record),
                    storage: Some(instance.state.clone()),
                    qemu_log: Some(qemu.log.clone()),
                    ending: Mutex::new(None),
                    seen: Mutex::new(None),
                    exits: self.exits.clone(),
                    adjusting: tokio::sync::Mutex::new(()),
                    pid: qemu
                        .pid()
                        .expect("launched child has not been reaped")
                        .as_raw(),
                    qmp: Mutex::new(Arc::new(qmp)),
                    kill: Default::default(),
                    state: watch::channel(State::Running).0,
                    exited: watch::channel(false).0,
                    changes: self.changes.clone(),
                    log: self.log.clone(),
                    supervisor: Mutex::new(None),
                    deleted: broadcast::channel(16).0,
                    run_as: self.run_as.clone(),
                    host_root: self.host_root.clone(),
                });
                self.slots
                    .lock()
                    .unwrap()
                    .insert(id.clone(), Slot::Up(machine.clone()));
                self.announce(&id, &plan.vm, State::Running);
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
                ));
                *machine.supervisor.lock().unwrap() = Some(task);
                Ok(machine)
            }
            Err(e) => {
                self.log
                    .error(Some((&id, &plan.vm)), format!("启动失败：{e}"));
                self.release_host(&id, &plan.vm, id.as_str()).await;
                self.slots.lock().unwrap().remove(&id);
                self.announce(&id, &plan.vm, State::Stopped);
                Err(e)
            }
        }
    }
}

/// Called under the same slot lock as the reservation itself.
fn cpu_clash(slots: &HashMap<VmId, Slot>, plan: &Plan) -> Option<(CpuList, String, CpuList)> {
    let want = plan.placement.held.as_ref()?;
    slots
        .iter()
        .filter(|(id, _)| Some(*id) != plan.vm_id.as_ref())
        .find_map(|(_, slot)| {
            let theirs = slot.held()?;
            want.intersects(&theirs)
                .then(|| (want.clone(), slot.name().to_owned(), theirs))
        })
}
