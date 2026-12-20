//! Runtime records of running VMs, taking them over after a kilnd restart, and letting go of them when kilnd exits.

use super::*;

/// The record of a running VM, in its run directory.
pub(super) const RECORD: &str = "runtime.json";

/// Version of the record's format.
pub(super) const RECORD_VERSION: u32 = 1;

/// What a running VM leaves in its run directory for a restarted kilnd.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Record {
    pub(super) version: u32,
    pub(super) qemu: RecordedProc,
    pub(super) helpers: Vec<RecordedProc>,
    pub(super) plan: Plan,
    /// The configuration the plan was made from, for adjusting the VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) spec: Option<VmSpec>,
    /// Device files handed to the QEMU user, to give back when it stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) grants: Vec<Grant>,
}

/// A process, identified beyond its PID by when it started.
#[derive(Debug, Serialize, Deserialize)]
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
            start_time: start_time(pid)?,
        })
    }

    /// Whether the process still runs and is the same one.
    pub(super) fn alive(&self) -> bool {
        start_time(Pid::from_raw(self.pid)) == Some(self.start_time)
    }
}

impl Machines {
    /// Takes over the VMs a previous kilnd left running: every record
    /// under `<run_root>/vms/`. Records of VMs that have exited are
    /// removed, with any helper left behind. Returns each VM found and
    /// whether it was taken over.
    pub async fn recover(
        self: &Arc<Self>,
        run_root: &Path,
    ) -> Vec<(String, Result<State, String>)> {
        let mut out = Vec::new();
        let Ok(dirs) = fs::read_dir(run_root.join("vms")) else {
            return out;
        };
        let mut records: Vec<PathBuf> = dirs
            .flatten()
            .map(|d| d.path().join(RECORD))
            .filter(|p| p.exists())
            .collect();
        records.sort();
        let mut plans = Vec::new();
        for path in records {
            let vm = path
                .parent()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let result = self.adopt(&path).await;
            let result = match result {
                Ok((state, plan)) => {
                    tracing::info!(vm = %vm, ?state, "took over running VM");
                    self.log.info(Some(&vm), "kilnd 重启后接管了这台虚拟机");
                    plans.push(plan);
                    Ok(state)
                }
                Err(e) => {
                    tracing::warn!(vm = %vm, error = %e, "did not take over VM");
                    self.log.warn(Some(&vm), format!("没有接管：{e}"));
                    Err(e)
                }
            };
            out.push((vm, result));
        }
        // Host changes: keep those of running VMs, undo the rest.
        let hc = self.host_changes.clone();
        let warnings = tokio::task::spawn_blocking(move || hc.take_over(&plans))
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

    pub(super) async fn adopt(self: &Arc<Self>, path: &Path) -> Result<(State, Plan), String> {
        trusted(path)?;
        let text =
            fs::read_to_string(path).map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
        let record: Record = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(e) => {
                let _ = fs::remove_file(path);
                return Err(format!("记录无法解析，已删除：{e}"));
            }
        };
        if record.version != RECORD_VERSION {
            return Err(format!(
                "记录的格式版本是 {}，这个 kilnd 只认 {RECORD_VERSION}",
                record.version
            ));
        }
        if !record.qemu.alive() {
            // QEMU is gone; end what is left of the VM.
            for h in record.helpers.iter().filter(|h| h.alive()) {
                let _ = killpg(Pid::from_raw(h.pid), Signal::SIGKILL);
            }
            let _ = fs::remove_file(path);
            return Err("QEMU 已经退出，记录已清理".into());
        }
        let vm = record.plan.vm.clone();
        if self.slots.lock().unwrap().contains_key(&vm) {
            return Err(format!("虚拟机 {vm} 已经由这个 kilnd 管理"));
        }
        let qmp_path = qmp_socket(&record.plan).ok_or("记录里的计划没有 QMP 控制通道")?;
        let (qmp, events) = match timeout(Duration::from_secs(5), Qmp::connect(&qmp_path)).await {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => return Err(format!("无法连上 QMP：{e}")),
            Err(_) => {
                return Err("QMP 没有响应：可能还有别的程序连着它".into());
            }
        };
        let qemu = Process::adopt(&record.qemu).map_err(|e| format!("无法接管 QEMU：{e}"))?;
        let helpers: Vec<Process> = record
            .helpers
            .iter()
            .filter(|h| h.alive())
            .filter_map(|h| Process::adopt(h).ok())
            .collect();
        let state = match qmp.query_status().await {
            Ok(s) if s.running => State::Running,
            Ok(_) => State::Paused,
            Err(e) => return Err(format!("无法查询运行状态：{e}")),
        };
        let machine = Arc::new(Machine {
            name: vm.clone(),
            plan: Mutex::new(record.plan.clone()),
            spec: Mutex::new(record.spec.clone()),
            helpers: helpers
                .iter()
                .filter_map(|h| h.pid().map(Pid::as_raw))
                .collect(),
            record: path.to_owned(),
            adjusting: tokio::sync::Mutex::new(()),
            pid: record.qemu.pid,
            qmp,
            state: watch::channel(state).0,
            changes: self.changes.clone(),
            log: self.log.clone(),
            supervisor: Mutex::new(None),
            deleted: broadcast::channel(16).0,
            grants: Mutex::new(record.grants.clone()),
            run_as: self.run_as.clone(),
        });
        self.slots
            .lock()
            .unwrap()
            .insert(vm.clone(), Slot::Up(machine.clone()));
        self.announce(&vm, state);
        let task = tokio::spawn(supervise(
            self.clone(),
            machine.clone(),
            events,
            qemu,
            helpers,
            path.to_owned(),
        ));
        *machine.supervisor.lock().unwrap() = Some(task);
        Ok((state, record.plan))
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
                Slot::Starting(_) => None,
            })
            .collect();
        for m in machines {
            if let Some(task) = m.supervisor.lock().unwrap().take() {
                task.abort();
            }
            m.qmp.close().await;
        }
    }

    /// Shuts every VM down at once, as when the host shuts down: presses
    /// each power button and stops what is still running after `grace`.
    pub async fn shutdown_all(&self, grace: Duration) -> Vec<(String, Result<Stopped, String>)> {
        let machines: Vec<Arc<Machine>> = self
            .slots
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| match s {
                Slot::Up(m) => Some(m.clone()),
                Slot::Starting(_) => None,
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

/// Where a VM's record goes: next to its QMP socket.
pub(super) fn record_path(plan: &Plan) -> PathBuf {
    run_dir_of(&qmp_socket(plan).expect("checked by startable")).join(RECORD)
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

pub(super) fn write_record(
    path: &Path,
    plan: &Plan,
    spec: Option<&VmSpec>,
    qemu: &Proc,
    helpers: &[Proc],
    grants: &[Grant],
) -> Result<(), String> {
    let proc_of = |p: &Proc| {
        p.pid()
            .and_then(|pid| RecordedProc::of(&p.name, pid))
            .ok_or_else(|| format!("{} 已经退出", p.name))
    };
    let record = Record {
        version: RECORD_VERSION,
        qemu: proc_of(qemu)?,
        helpers: helpers.iter().map(proc_of).collect::<Result<_, _>>()?,
        plan: plan.clone(),
        spec: spec.cloned(),
        grants: grants.to_vec(),
    };
    store_record(path, &record)
}

/// Replaces the plan in a VM's record, after the VM was adjusted.
pub(super) fn update_record(path: &Path, plan: &Plan, spec: Option<&VmSpec>) -> Result<(), String> {
    let text = fs::read(path).map_err(|e| format!("{}：{e}", path.display()))?;
    let mut record: Record =
        serde_json::from_slice(&text).map_err(|e| format!("{}：{e}", path.display()))?;
    record.plan = plan.clone();
    record.spec = spec.cloned();
    store_record(path, &record)
}

fn store_record(path: &Path, record: &Record) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
    fs::write(&tmp, text)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)))
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| format!("{}：{e}", path.display()))
}
