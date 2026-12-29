//! Runtime records of running VMs, taking them over after a kilnd restart, and letting go of them when kilnd exits.

use super::*;

/// The record of a running VM, in its instance directory.
pub(super) const RECORD: &str = "runtime.json";

/// Version of the record's format.
pub(super) const RECORD_VERSION: u32 = 2;

/// How often kilnd tries again to reach a lost VM.
pub(super) const LOST_RETRY: Duration = Duration::from_secs(10);

/// What a running VM leaves in its instance directory for a restarted
/// kilnd. Its own fields only grow: a kilnd keeps the fields it does not
/// know when it rewrites the record. The plan and configuration are kept
/// as they were written, so a plan this kilnd cannot read still leaves the
/// process facts readable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub(super) version: u32,
    pub(super) vm: String,
    pub(super) vm_id: VmId,
    pub(super) qemu: RecordedProc,
    pub(super) helpers: Vec<RecordedProc>,
    /// QEMU's command line as started, resources delivered.
    pub(super) argv: Vec<String>,
    pub(super) sockets: Sockets,
    pub(super) plan: serde_json::Value,
    /// The configuration the plan was made from, for adjusting the VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) spec: Option<serde_json::Value>,
    /// Device files handed to the QEMU user, to give back when it stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) grants: Vec<Grant>,
    /// QEMU's log of this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) qemu_log: Option<PathBuf>,
    /// Fields of a newer kilnd, kept as they are.
    #[serde(flatten)]
    pub(super) rest: serde_json::Map<String, serde_json::Value>,
}

/// The record kilnd 0.7 left in `<run>/vms/<name>/`, read as it was
/// written, to take over the VMs it started.
#[derive(Debug, Deserialize)]
struct RecordV1 {
    qemu: RecordedProc,
    helpers: Vec<RecordedProc>,
    plan: serde_json::Value,
    #[serde(default)]
    grants: Vec<Grant>,
}

/// A run found after a restart, from either kind of record.
struct Found {
    vm: String,
    /// Its storage directory, when the record names the VM's ID.
    storage: Option<PathBuf>,
    qemu_log: Option<PathBuf>,
    qemu: RecordedProc,
    helpers: Vec<RecordedProc>,
    sockets: Sockets,
    /// The plan, or why this kilnd cannot use it.
    plan: Result<Plan, String>,
    /// Where its CPUs are, read on its own from a plan that is not usable.
    placement: Option<Placement>,
    spec: Option<VmSpec>,
    grants: Vec<Grant>,
    /// The record as read, to write again; `None` for kilnd 0.7's.
    kept: Option<Record>,
}

/// What became of a record found after a restart.
pub(super) enum Adopted {
    /// Taken over; it runs in this state, with this plan when it is not
    /// degraded.
    Up(State, Option<Box<Plan>>),
    /// QEMU has exited; the record and what was left are cleaned up.
    Gone,
    /// It may still run, but kilnd cannot manage it.
    Lost(Box<Lost>, Option<Box<Plan>>),
}

/// A process, identified beyond its PID by when it started.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RecordedProc {
    pub(super) name: String,
    pub(super) pid: i32,
    /// Field 22 of `/proc/<pid>/stat`: clock ticks after boot.
    pub(super) start_time: u64,
}

impl RecordedProc {
    pub(super) fn of(name: &str, pid: Pid) -> Option<RecordedProc> {
        Some(RecordedProc {
            name: name.to_owned(),
            pid: pid.as_raw(),
            start_time: start_time(pid).ok()??,
        })
    }

    /// Whether the process still runs and is the same one.
    pub(super) fn alive(&self) -> io::Result<bool> {
        Ok(start_time(Pid::from_raw(self.pid))? == Some(self.start_time))
    }
}

/// The Unix socket path a kilnd 0.7 plan gave argument `id`
/// (`unix:<path>,…`).
fn v1_socket(plan: &serde_json::Value, id: &str) -> Option<PathBuf> {
    let value = plan
        .get("qemu")?
        .get("args")?
        .as_array()?
        .iter()
        .find(|a| a.get("id").and_then(|i| i.as_str()) == Some(id))?
        .get("value")?
        .as_str()?;
    let head = value.split(',').next()?;
    head.strip_prefix("unix:").map(PathBuf::from)
}

/// Reads the record at `path`; `fallback` names the VM when the record
/// cannot. Fails with why it cannot be used at all.
fn read_record(layout: &Layout, path: &Path, fallback: &str) -> Result<Found, String> {
    trusted(path)?;
    let text = fs::read_to_string(path).map_err(|e| format!("记录读不了：{e}"))?;
    let raw: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("记录无法解析：{e}"))?;
    let placement_of = |plan: &serde_json::Value| {
        plan.get("placement")
            .and_then(|p| serde_json::from_value::<Placement>(p.clone()).ok())
    };
    match raw.get("version").and_then(|v| v.as_u64()) {
        Some(2) => {
            let r: Record =
                serde_json::from_value(raw).map_err(|e| format!("记录无法解析：{e}"))?;
            let kept = Some(r.clone());
            let plan = serde_json::from_value::<Plan>(r.plan.clone())
                .map_err(|e| format!("记录里的计划这个 kilnd 读不懂：{e}"));
            Ok(Found {
                vm: r.vm,
                storage: Some(layout.vm_state(&r.vm_id)),
                qemu_log: r.qemu_log,
                placement: placement_of(&r.plan),
                plan,
                spec: r.spec.and_then(|s| serde_json::from_value(s).ok()),
                qemu: r.qemu,
                helpers: r.helpers,
                sockets: r.sockets,
                grants: r.grants,
                kept,
            })
        }
        Some(1) => {
            let r: RecordV1 =
                serde_json::from_value(raw).map_err(|e| format!("0.7 版的记录无法解析：{e}"))?;
            let qmp = v1_socket(&r.plan, "qmp").ok_or("0.7 版的记录里找不到 QMP 控制通道")?;
            let vm = r
                .plan
                .get("vm")
                .and_then(|v| v.as_str())
                .filter(|n| kiln_spec::valid_name(n))
                .unwrap_or(fallback)
                .to_string();
            Ok(Found {
                vm,
                storage: None,
                qemu_log: None,
                qemu: r.qemu,
                helpers: r.helpers,
                sockets: Sockets {
                    qmp,
                    vnc: v1_socket(&r.plan, "vnc"),
                },
                plan: Err("这台虚拟机由 kilnd 0.7 启动，计划格式已经不同".into()),
                placement: placement_of(&r.plan),
                spec: None,
                grants: r.grants,
                kept: None,
            })
        }
        Some(v) => Err(format!(
            "记录的格式版本是 {v}，这个 kilnd 只认 1 和 {RECORD_VERSION}"
        )),
        None => Err("记录里没有格式版本".into()),
    }
}

/// Whom a runtime record belongs to.
#[derive(Debug, Clone)]
pub(super) struct Who {
    /// Its slot: the VM's ID, or a made-up one for a record of kilnd 0.7
    /// whose configuration is gone.
    pub(super) id: VmId,
    /// Its name, until the record says.
    pub(super) name: String,
    /// Under what its host changes are journaled: the ID, or the name for
    /// a VM kilnd 0.7 started.
    pub(super) journal: String,
}

impl Machines {
    /// Takes over the VMs a previous kilnd left running: every record in
    /// the layout's instance directories, and those kilnd 0.7 left by
    /// name. `names` gives the VM of each ID, for records that cannot say.
    /// Records of VMs that have exited are removed, with any helper left
    /// behind. Returns each VM found and its state.
    pub async fn recover(
        self: &Arc<Self>,
        names: &BTreeMap<VmId, String>,
    ) -> Vec<(String, Result<State, String>)> {
        let mut found: Vec<(Who, PathBuf)> = Vec::new();
        for (dir, by_id) in [
            (self.layout.instances(), true),
            (self.layout.legacy_runs(), false),
        ] {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let path = e.path().join(RECORD);
                if fs::symlink_metadata(&path).is_err() {
                    continue;
                }
                let key = e.file_name().to_string_lossy().into_owned();
                let made_up = || crate::vms::new_id().expect("the kernel gives random bytes");
                let who = if by_id {
                    let id = key.parse::<VmId>().unwrap_or_else(|_| made_up());
                    Who {
                        name: names.get(&id).cloned().unwrap_or(key),
                        journal: id.to_string(),
                        id,
                    }
                } else {
                    Who {
                        id: names
                            .iter()
                            .find(|(_, n)| **n == key)
                            .map(|(id, _)| id.clone())
                            .unwrap_or_else(made_up),
                        journal: key.clone(),
                        name: key,
                    }
                };
                found.push((who, path));
            }
        }
        found.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        // Plans whose host changes stay; VMs whose changes are unknown and
        // must stay as they are.
        let (mut plans, mut unknown) = (Vec::new(), Vec::new());
        let mut out = Vec::new();
        for (who, path) in found {
            let (who, adopted) = self.adopt(&who, &path).await;
            let vm = who.name.clone();
            let result = match adopted {
                Adopted::Up(state, plan) => {
                    tracing::info!(vm = %vm, ?state, "took over running VM");
                    match plan {
                        Some(p) => {
                            self.log
                                .info(Some((&who.id, &vm)), "kilnd 重启后接管了这台虚拟机");
                            plans.push(*p);
                        }
                        None => unknown.push((who.journal.clone(), vm.clone())),
                    }
                    Ok(state)
                }
                Adopted::Gone => {
                    tracing::info!(vm = %vm, "VM exited while kilnd was away");
                    self.log.info(
                        Some((&who.id, &vm)),
                        "kilnd 不在时 QEMU 已经退出，记录已清理",
                    );
                    Err("QEMU 已经退出，记录已清理".to_string())
                }
                Adopted::Lost(lost, plan) => {
                    match plan {
                        Some(p) => plans.push(*p),
                        None => unknown.push((who.journal.clone(), vm.clone())),
                    }
                    if lost.retry {
                        tokio::spawn(self.clone().retry_lost(who.clone(), path.clone()));
                    }
                    Ok(State::Lost)
                }
            };
            out.push((vm, result));
        }
        // Host changes: keep those of running and lost VMs, undo the rest.
        let hc = self.host_changes.clone();
        let warnings = tokio::task::spawn_blocking(move || hc.take_over(&plans, &unknown))
            .await
            .unwrap_or_else(|e| vec![e.to_string()]);
        for w in warnings {
            tracing::warn!(warning = %w, "host changes after a restart");
            self.log
                .warn(None, format!("kilnd 重启后核对宿主机改动：{w}"));
        }
        self.rebalance();
        out
    }

    /// Takes over the VM whose record is at `path`; `who` names it when
    /// the record cannot. Returns whom it belongs to and what became of it.
    pub(super) async fn adopt(self: &Arc<Self>, who: &Who, path: &Path) -> (Who, Adopted) {
        let found = match read_record(&self.layout, path, &who.name).and_then(|f| {
            if let Some(record) = &f.kept
                && (record.vm_id != who.id
                    || f.plan
                        .as_ref()
                        .ok()
                        .and_then(|p| p.vm_id.as_ref())
                        .is_some_and(|id| id != &who.id))
            {
                return Err("运行记录的虚拟机 ID 与目录或计划不一致".to_owned());
            }
            Ok(f)
        }) {
            Ok(f) => f,
            Err(why) => {
                let lost = Lost {
                    name: who.name.clone(),
                    journal: who.journal.clone(),
                    why,
                    held: None,
                    record: path.to_owned(),
                    procs: None,
                    grants: Vec::new(),
                    retry: false,
                };
                self.mark_lost(&who.id, lost.clone());
                return (who.clone(), Adopted::Lost(Box::new(lost), None));
            }
        };
        let who = Who {
            name: found.vm.clone(),
            ..who.clone()
        };
        let adopted = self.adopt_found(&who, found, path).await;
        if let Adopted::Lost(lost, _) = &adopted {
            self.mark_lost(&who.id, (**lost).clone());
        }
        (who, adopted)
    }

    fn mark_lost(&self, id: &VmId, lost: Lost) {
        let vm = lost.name.clone();
        let vm = vm.as_str();
        tracing::warn!(vm = %vm, why = %lost.why, "VM is lost");
        self.log.warn(
            Some((id, vm)),
            format!("失联：{}。它可能还在运行，查明之前不能启动", lost.why),
        );
        let was_lost = matches!(
            self.slots
                .lock()
                .unwrap()
                .insert(id.clone(), Slot::Lost(lost)),
            Some(Slot::Lost(_))
        );
        if !was_lost {
            self.announce(id, vm, State::Lost);
        }
    }

    async fn adopt_found(self: &Arc<Self>, who: &Who, f: Found, path: &Path) -> Adopted {
        let vm = f.vm.clone();
        let placement = match &f.plan {
            Ok(p) => Some(p.placement.clone()),
            Err(_) => f.placement.clone(),
        };
        let usable = f.plan.as_ref().ok().cloned().map(Box::new);
        let lost = |why: String| {
            Adopted::Lost(
                Box::new(Lost {
                    name: vm.clone(),
                    journal: who.journal.clone(),
                    why,
                    held: placement.as_ref().and_then(|p| p.held.clone()),
                    record: path.to_owned(),
                    procs: Some((f.qemu.clone(), f.helpers.clone())),
                    grants: f.grants.clone(),
                    retry: true,
                }),
                usable.clone(),
            )
        };
        let alive = match f.qemu.alive() {
            Ok(alive) => alive,
            Err(e) => return lost(format!("无法确认 QEMU 进程身份：{e}")),
        };
        if !alive {
            // QEMU is gone; end what is left of the VM.
            for h in f.helpers.iter().filter(|h| h.alive().unwrap_or(false)) {
                let _ = killpg(Pid::from_raw(h.pid), Signal::SIGKILL);
            }
            for w in restore_all(&f.grants) {
                self.log.warn(Some((&who.id, &vm)), w);
            }
            let _ = fs::remove_file(path);
            return Adopted::Gone;
        }
        let (qmp, events, state, ended) = match reconnect(&f.sockets.qmp).await {
            Ok(c) => c,
            Err(e) => return lost(e),
        };
        let qemu = match Process::adopt(&f.qemu) {
            Ok(q) => q,
            Err(e) => return lost(format!("无法接管 QEMU：{e}")),
        };
        let helpers: Vec<Process> = f
            .helpers
            .iter()
            .filter(|h| h.alive().unwrap_or(false))
            .filter_map(|h| Process::adopt(h).ok())
            .collect();
        let running = match f.plan {
            Ok(plan) => Running::Plan(Box::new(plan)),
            Err(why) => {
                self.log.warn(
                    Some((&who.id,&vm)),
                    format!(
                        "降级管理：{why}。能看状态、关机、强制停止，停止后正常释放资源；运行中不能调整"
                    ),
                );
                Running::Degraded {
                    why,
                    placement: f.placement.unwrap_or_default(),
                }
            }
        };
        let machine = Arc::new(Machine {
            name: vm.clone(),
            id: who.id.clone(),
            journal: who.journal.clone(),
            plan: Mutex::new(running),
            spec: Mutex::new(f.spec),
            helpers: helpers
                .iter()
                .filter_map(|h| h.pid().map(Pid::as_raw))
                .collect(),
            sockets: f.sockets,
            record: Mutex::new(RunRecord::new(path.to_owned(), f.kept, f.grants)),
            storage: f.storage,
            qemu_log: f.qemu_log,
            ending: Mutex::new(None),
            seen: Mutex::new(ended),
            exits: self.exits.clone(),
            adjusting: tokio::sync::Mutex::new(()),
            pid: f.qemu.pid,
            qmp: Mutex::new(Arc::new(qmp)),
            kill: Default::default(),
            state: watch::channel(state).0,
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
            .insert(who.id.clone(), Slot::Up(machine.clone()));
        self.announce(&who.id, &vm, state);
        let task = tokio::spawn(supervise(
            self.clone(),
            machine.clone(),
            events,
            qemu,
            helpers,
        ));
        *machine.supervisor.lock().unwrap() = Some(task);
        if ended.is_some() {
            machine.quit_after_end();
        }
        Adopted::Up(state, usable)
    }

    /// Tries again to take over lost VM `vm`, until it is taken over, has
    /// exited, or is no longer lost.
    async fn retry_lost(self: Arc<Self>, who: Who, path: PathBuf) {
        let mut ticks = lost_ticks();
        let vm = who.name.clone();
        loop {
            ticks.tick().await;
            if *self.closing.borrow() {
                return;
            }
            let _guard = self.recovery.lock(&who.id).await;
            let still_lost = matches!(self.slots.lock().unwrap().get(&who.id), Some(Slot::Lost(_)));
            if !still_lost {
                return;
            }
            let (_, adopted) = self.adopt(&who, &path).await;
            match adopted {
                Adopted::Up(state, _) => {
                    self.log.info(
                        Some((&who.id, &vm)),
                        format!("重新连上了，恢复正常管理（{state:?}）"),
                    );
                    self.rebalance();
                    if let Some(machine) = self.get(&who.id) {
                        machine.check_usb_after_reconnect();
                    }
                    return;
                }
                Adopted::Gone => {
                    self.forget_lost(&who.id).await;
                    return;
                }
                Adopted::Lost(lost, _) if !lost.retry => return,
                Adopted::Lost(..) => {}
            }
        }
    }

    /// Ends lost VM `vm` by its process identity, as a forced stop: only
    /// when the record says which process it is, and only that process.
    /// What it held is given back once it is confirmed dead.
    pub async fn force_stop_lost(&self, id: &VmId) -> Result<Stopped, MachineError> {
        let _guard = self.recovery.lock(id).await;
        if let Some(m) = self.get(id) {
            if m.state() == State::Lost {
                return m.force_stop().await;
            }
            return Err(MachineError::NotLost(id.to_string()));
        }
        let lost = match self.slots.lock().unwrap().get(id) {
            Some(Slot::Lost(l)) => l.clone(),
            _ => return Err(MachineError::NotLost(id.to_string())),
        };
        let vm = lost.name.as_str();
        let Some((qemu, helpers)) = &lost.procs else {
            return Err(MachineError::Unidentified(lost.why.clone()));
        };
        self.log.warn(Some((id, vm)), "强制结束失联的虚拟机");
        for p in std::iter::once(qemu).chain(helpers) {
            if p.alive()
                .map_err(|e| MachineError::Unidentified(e.to_string()))?
            {
                let _ = killpg(Pid::from_raw(p.pid), Signal::SIGKILL);
            }
        }
        let deadline = Instant::now() + QUIT_GRACE * 2;
        while std::iter::once(qemu)
            .chain(helpers)
            .any(|p| p.alive().unwrap_or(true))
        {
            if Instant::now() > deadline {
                return Err(MachineError::Unkillable(qemu.pid));
            }
            sleep(Duration::from_millis(50)).await;
        }
        for w in restore_all(&lost.grants) {
            self.log.warn(Some((id, vm)), w);
        }
        let _ = fs::remove_file(&lost.record);
        self.forget_lost(id).await;
        Ok(Stopped::Forced)
    }

    /// A lost VM has exited: gives back its host changes and marks it
    /// stopped.
    async fn forget_lost(&self, id: &VmId) {
        let lost = match self.slots.lock().unwrap().get(id) {
            Some(Slot::Lost(l)) => l.clone(),
            _ => return,
        };
        self.release_host(id, &lost.name, &lost.journal).await;
        self.slots.lock().unwrap().remove(id);
        self.announce(id, &lost.name, State::Stopped);
        self.rebalance();
    }

    /// Lets go of every VM without stopping it, as when kilnd exits: their
    /// records stay, so the next kilnd takes them over.
    pub async fn release(&self) {
        let machines: Vec<Arc<Machine>> = self
            .slots
            .lock()
            .unwrap()
            .drain()
            .filter_map(|(_, s)| match s {
                Slot::Up(m) => Some(m),
                Slot::Starting { .. } | Slot::Lost(_) => None,
            })
            .collect();
        for m in machines {
            if let Some(task) = m.supervisor.lock().unwrap().take() {
                task.abort();
            }
            m.qmp().close().await;
        }
    }

    /// Shuts every VM down at once, as when the host shuts down: presses
    /// each power button and stops what is still running after `grace`.
    pub async fn shutdown_all(
        &self,
        grace: Duration,
    ) -> Vec<(String, Result<Stopped, MachineError>)> {
        let machines: Vec<Arc<Machine>> = self
            .slots
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| match s {
                Slot::Up(m) => Some(m.clone()),
                Slot::Starting { .. } | Slot::Lost(_) => None,
            })
            .collect();
        let mut tasks = tokio::task::JoinSet::new();
        for m in machines {
            tasks.spawn(async move { (m.name.clone(), m.shutdown(grace).await) });
        }
        let mut out = Vec::new();
        while let Some(done) = tasks.join_next().await {
            if let Ok(r) = done {
                out.push(r);
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// A record is only trusted when kilnd's own user owns it and its
/// directory, and nobody else can write there: QEMU's user writes in its
/// socket directory and must not plant one.
fn trusted(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let me = nix::unistd::geteuid().as_raw();
    let dir = path.parent().unwrap_or(Path::new("/"));
    for (p, m) in [(path, fs::symlink_metadata(path)), (dir, fs::metadata(dir))] {
        let m = m.map_err(|e| format!("{}：{e}", p.display()))?;
        if m.uid() != me || m.mode() & 0o022 != 0 || m.file_type().is_symlink() {
            return Err(format!(
                "{} 不属于 kilnd 自己或别人能改，不接管",
                p.display()
            ));
        }
    }
    Ok(())
}

/// What a start leaves to record.
pub(super) struct Started<'a> {
    pub(super) plan: &'a Plan,
    pub(super) vm_id: &'a VmId,
    pub(super) spec: Option<&'a VmSpec>,
    pub(super) qemu: &'a Proc,
    pub(super) helpers: &'a [Proc],
    pub(super) argv: Vec<String>,
    pub(super) sockets: Sockets,
    pub(super) qemu_log: &'a Path,
}

/// The record of a run that has just started.
pub(super) fn new_record(s: Started<'_>) -> Result<Record, String> {
    let proc_of = |p: &Proc| {
        p.pid()
            .and_then(|pid| RecordedProc::of(&p.name, pid))
            .ok_or_else(|| format!("{} 已经退出", p.name))
    };
    Ok(Record {
        version: RECORD_VERSION,
        vm: s.plan.vm.clone(),
        vm_id: s.vm_id.clone(),
        qemu: proc_of(s.qemu)?,
        helpers: s.helpers.iter().map(proc_of).collect::<Result<_, _>>()?,
        argv: s.argv,
        sockets: s.sockets,
        plan: serde_json::to_value(s.plan).map_err(|e| e.to_string())?,
        spec: s
            .spec
            .map(serde_json::to_value)
            .transpose()
            .map_err(|e| e.to_string())?,
        grants: Vec::new(),
        qemu_log: Some(s.qemu_log.to_owned()),
        rest: serde_json::Map::new(),
    })
}

/// A running VM's runtime record, held in memory and written whole: the
/// only writer of its file. The device files handed to QEMU's user are
/// kept here, so the file always lists every one of them.
#[derive(Debug)]
pub(super) struct RunRecord {
    path: PathBuf,
    /// What the file holds; `None` for a record kilnd 0.7 wrote, which is
    /// left as it is.
    kept: Option<Record>,
    grants: Vec<Grant>,
    /// Set once the run has ended: the file is gone and nothing more is
    /// written or granted.
    ended: bool,
}

/// The run has ended: its record takes no more changes.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("虚拟机已经停止")]
pub(super) struct Ended;

impl RunRecord {
    pub(super) fn new(path: PathBuf, kept: Option<Record>, grants: Vec<Grant>) -> RunRecord {
        RunRecord {
            path,
            kept,
            grants,
            ended: false,
        }
    }

    /// Writes the record. Only a later takeover suffers when this fails;
    /// the VM itself is fine.
    pub(super) fn write(&mut self) {
        let Some(record) = &mut self.kept else {
            return;
        };
        record.grants = self.grants.clone();
        if let Err(e) = store_record(&self.path, record) {
            tracing::warn!(vm = %record.vm, error = %e, "cannot write the runtime record");
        }
    }

    /// Changes the device files handed to QEMU's user and writes the
    /// record.
    pub(super) fn edit_grants<R>(
        &mut self,
        f: impl FnOnce(&mut Vec<Grant>) -> R,
    ) -> Result<R, Ended> {
        if self.ended {
            return Err(Ended);
        }
        let r = f(&mut self.grants);
        self.write();
        Ok(r)
    }

    /// Records the plan the VM runs with after an adjustment.
    pub(super) fn set_plan(&mut self, plan: &Plan, spec: Option<&VmSpec>) -> Result<(), Ended> {
        if self.ended {
            return Err(Ended);
        }
        if let Some(record) = &mut self.kept {
            match (
                serde_json::to_value(plan),
                spec.map(serde_json::to_value).transpose(),
            ) {
                (Ok(p), Ok(s)) => {
                    record.plan = p;
                    record.spec = s;
                }
                (Err(e), _) | (_, Err(e)) => {
                    tracing::warn!(vm = %record.vm, error = %e, "cannot record the adjusted plan");
                    return Ok(());
                }
            }
        }
        self.write();
        Ok(())
    }

    /// Ends the run: removes the file and hands back what was granted, to
    /// be given back. Nothing is written or granted after.
    pub(super) fn end(&mut self) -> Vec<Grant> {
        self.ended = true;
        let _ = fs::remove_file(&self.path);
        std::mem::take(&mut self.grants)
    }
}

fn store_record(path: &Path, record: &Record) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
    fs::write(&tmp, text)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)))
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| format!("{}：{e}", path.display()))
}

/// Both takeover and live reconnect need a negotiated connection and a
/// fresh status. Bound the entire exchange, including query-status.
pub(super) async fn reconnect(
    path: &Path,
) -> Result<(Qmp, Events, State, Option<ExitReason>), String> {
    timeout(Duration::from_secs(5), async {
        let (qmp, events) = Qmp::connect(path)
            .await
            .map_err(|e| format!("连不上 QMP：{e}"))?;
        let status = qmp
            .query_status()
            .await
            .map_err(|e| format!("无法查询运行状态：{e}"))?;
        let ended = match status.status.as_str() {
            "shutdown" => Some(ExitReason::GuestShutdown),
            "guest-panicked" => Some(ExitReason::GuestCrashed),
            _ => None,
        };
        let state = if ended.is_some() {
            State::Stopping
        } else if status.running {
            State::Running
        } else {
            State::Paused
        };
        Ok((qmp, events, state, ended))
    })
    .await
    .map_err(|_| "QMP 没有响应：可能还有别的程序连着它".to_string())?
}

/// The first attempt is one period after losing QMP. Missed ticks never
/// cause a burst of connections.
pub(super) fn lost_ticks() -> tokio::time::Interval {
    let mut ticks = tokio::time::interval_at(Instant::now() + LOST_RETRY, LOST_RETRY);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(vm: &str) -> Plan {
        Plan {
            plan_version: kiln_plan::PLAN_VERSION,
            vm: vm.into(),
            vm_id: Some(VmId::from_random([1; 16])),
            ok: true,
            resources: Vec::new(),
            qemu: kiln_plan::QemuCommand {
                binary: "/q".into(),
                args: Vec::new(),
                env: kiln_plan::QemuEnv::default(),
                qmp: kiln_plan::ResourceId::new("socket:qmp").unwrap(),
                vnc: None,
            },
            helpers: Vec::new(),
            host_changes: Vec::new(),
            placement: Placement::default(),
            identity: kiln_plan::ResolvedIdentity::default(),
            plugins: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn grant(path: &str) -> Grant {
        Grant {
            path: path.into(),
            uid: 0,
            gid: 0,
            mode: 0o664,
            to: 960,
            device: Some("kiln-usb-1a86-7523".into()),
        }
    }

    fn read(path: &Path) -> Record {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    /// Adjusting the plan and handing over a device both end up in the
    /// file, whichever comes first; once the run has ended, neither writes
    /// it again.
    #[test]
    fn the_record_keeps_every_change_until_the_run_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(RECORD);
        let started = Record {
            version: RECORD_VERSION,
            vm: "t".into(),
            vm_id: VmId::from_random([1; 16]),
            qemu: RecordedProc {
                name: "qemu".into(),
                pid: 1,
                start_time: 1,
            },
            helpers: Vec::new(),
            argv: Vec::new(),
            sockets: Sockets {
                qmp: "/q.sock".into(),
                vnc: None,
            },
            plan: serde_json::to_value(plan("t")).unwrap(),
            spec: None,
            grants: Vec::new(),
            qemu_log: None,
            rest: serde_json::Map::new(),
        };
        let mut record = RunRecord::new(path.clone(), Some(started), vec![grant("/dev/a")]);
        record.write();
        assert_eq!(read(&path).grants, vec![grant("/dev/a")]);

        record.set_plan(&plan("adjusted"), None).unwrap();
        record.edit_grants(|all| all.push(grant("/dev/b"))).unwrap();
        let on_disk = read(&path);
        assert_eq!(on_disk.plan["vm"], "adjusted");
        assert_eq!(on_disk.grants, vec![grant("/dev/a"), grant("/dev/b")]);

        record.edit_grants(|all| all.remove(0)).unwrap();
        record.set_plan(&plan("again"), None).unwrap();
        let on_disk = read(&path);
        assert_eq!(on_disk.plan["vm"], "again");
        assert_eq!(on_disk.grants, vec![grant("/dev/b")]);

        assert_eq!(record.end(), vec![grant("/dev/b")]);
        assert!(!path.exists());
        assert!(record.edit_grants(|all| all.push(grant("/dev/c"))).is_err());
        assert!(record.set_plan(&plan("late"), None).is_err());
        assert!(!path.exists(), "an ended run's record stays gone");
    }

    /// A record kilnd 0.7 wrote is left as it is.
    #[test]
    fn an_old_record_is_not_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(RECORD);
        fs::write(&path, r#"{"version":1}"#).unwrap();
        let mut record = RunRecord::new(path.clone(), None, Vec::new());
        record.edit_grants(|all| all.push(grant("/dev/a"))).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"version":1}"#);
    }
}
