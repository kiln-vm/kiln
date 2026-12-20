//! Power operations on a running VM, and the task that follows it until QEMU exits.

use super::*;

/// Why a power or query operation on a running VM failed.
#[derive(Debug, thiserror::Error)]
pub enum MachineError {
    /// QEMU refused or the QMP connection failed.
    #[error(transparent)]
    Qmp(#[from] kiln_qmp::Error),
    /// QEMU still runs after SIGKILL.
    #[error("QEMU（进程 {0}）在强制结束后仍未退出")]
    Unkillable(i32),
    /// A lost VM whose record does not say which process it is.
    #[error("不知道该结束哪个进程（{0}），请手动确认后处理")]
    Unidentified(String),
    /// Not a lost VM.
    #[error("虚拟机 {0} 没有失联")]
    NotLost(String),
}

impl Machine {
    /// Its VNC socket, when it has a virtual display.
    pub fn vnc_socket(&self) -> Option<&Path> {
        self.sockets.vnc.as_deref()
    }

    pub fn state(&self) -> State {
        *self.state.borrow()
    }

    pub(super) fn set(&self, state: State) {
        let changed = self.state.send_if_modified(|s| {
            let changed = *s != state && *s != State::Stopped;
            if changed {
                *s = state;
            }
            changed
        });
        if changed {
            self.log.state(&self.name, state);
            let _ = self.changes.send(StateChange {
                vm: self.name.clone(),
                state,
            });
        }
    }

    /// Waits until the VM is in `want`; false if it is not after `limit`.
    pub async fn wait_state(&self, want: State, limit: Duration) -> bool {
        let mut rx = self.state.subscribe();
        timeout(limit, rx.wait_for(|s| *s == want)).await.is_ok()
    }

    /// Waits until the VM has stopped; false if it still runs after `limit`.
    pub async fn wait_stopped(&self, limit: Duration) -> bool {
        let mut rx = self.state.subscribe();
        timeout(limit, rx.wait_for(|s| *s == State::Stopped))
            .await
            .is_ok()
    }

    /// Presses the power button and waits up to `grace` for the guest to
    /// shut down; after that, stops QEMU.
    pub async fn shutdown(&self, grace: Duration) -> Result<Stopped, MachineError> {
        self.ending(ExitReason::UserShutdown);
        self.set(State::ShuttingDown);
        if let Err(e) = self.qmp.system_powerdown().await {
            if self.state() == State::Stopped {
                return Ok(Stopped::Graceful);
            }
            return Err(e.into());
        }
        if self.wait_stopped(grace).await {
            return Ok(Stopped::Graceful);
        }
        self.force_stop().await.map(|_| Stopped::Forced)
    }

    /// Stops QEMU at once, without asking the guest: like pulling the plug.
    pub async fn force_stop(&self) -> Result<Stopped, MachineError> {
        self.ending(ExitReason::Forced);
        self.set(State::Stopping);
        let _ = timeout(QUIT_GRACE, self.qmp.quit()).await;
        if self.wait_stopped(QUIT_GRACE).await {
            return Ok(Stopped::Forced);
        }
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        if self.wait_stopped(QUIT_GRACE).await {
            Ok(Stopped::Forced)
        } else {
            Err(MachineError::Unkillable(self.pid))
        }
    }

    /// The run has ended (the guest powered off or panicked) and QEMU
    /// waits paused: tell it to quit.
    pub(super) fn quit_after_end(self: &Arc<Self>) {
        self.set(State::Stopping);
        let machine = self.clone();
        tokio::spawn(async move {
            let _ = timeout(QUIT_GRACE, machine.qmp.quit()).await;
        });
    }

    /// Records what was asked that ends the run; a stop after a shutdown
    /// is a stop.
    fn ending(&self, why: ExitReason) {
        let mut e = self.ending.lock().unwrap();
        if *e != Some(ExitReason::Forced) {
            *e = Some(why);
        }
    }

    /// How the run ended, from what was asked, what QEMU said and its exit
    /// status.
    fn exit_info(&self, status: Option<ExitStatus>) -> ExitInfo {
        let failed = status.filter(|s| !s.success());
        let reason = match (*self.ending.lock().unwrap(), *self.seen.lock().unwrap()) {
            (Some(asked), _) => asked,
            (None, Some(seen)) => seen,
            (None, None) if failed.is_some() => ExitReason::QemuFailed,
            (None, None) => ExitReason::Unknown,
        };
        ExitInfo {
            time: crate::vms::now_ms(),
            reason,
            status: status.map(|s| s.to_string()),
            log_tail: self
                .qemu_log
                .as_deref()
                .map(|p| last_lines(p, EXIT_LOG_LINES))
                .unwrap_or_default(),
        }
    }

    /// The vCPUs and the host threads that run them.
    pub async fn vcpus(&self) -> Result<Vec<Vcpu>, MachineError> {
        Ok(self.qmp.vcpus().await?)
    }

    /// KVM's per-vCPU counters, keyed by the vCPU's QOM path.
    pub async fn vcpu_stats(
        &self,
        names: &[&str],
    ) -> Result<
        std::collections::HashMap<String, std::collections::HashMap<String, u64>>,
        MachineError,
    > {
        Ok(self.qmp.vcpu_stats(names).await?)
    }

    /// The IO threads and their host threads.
    pub async fn iothreads(&self) -> Result<Vec<kiln_qmp::IoThread>, MachineError> {
        Ok(self.qmp.iothreads().await?)
    }

    /// Resets the guest, like the reset button.
    pub async fn reset(&self) -> Result<(), MachineError> {
        Ok(self.qmp.system_reset().await?)
    }

    pub async fn pause(&self) -> Result<(), MachineError> {
        Ok(self.qmp.stop().await?)
    }

    pub async fn resume(&self) -> Result<(), MachineError> {
        Ok(self.qmp.cont().await?)
    }
}

/// Follows QMP events until the connection ends, then reaps QEMU and the
/// helpers and marks the VM stopped.
pub(super) async fn supervise(
    machines: Arc<Machines>,
    machine: Arc<Machine>,
    mut events: Events,
    mut qemu: Process,
    mut helpers: Vec<Process>,
    record: PathBuf,
) {
    while let Some(event) = events.recv().await {
        let current = machine.state();
        let busy = matches!(current, State::Stopping | State::ShuttingDown);
        match event.name.as_str() {
            // QEMU pauses (`-action panic=pause`); the run ends here.
            "GUEST_PANICKED" => {
                *machine.seen.lock().unwrap() = Some(ExitReason::GuestCrashed);
                machine.quit_after_end();
            }
            "STOP" if !busy => machine.set(State::Paused),
            "RESUME" if !busy => machine.set(State::Running),
            "POWERDOWN" => machine.set(State::ShuttingDown),
            "DEVICE_DELETED" => {
                if let Some(id) = event.data.get("device").and_then(|d| d.as_str()) {
                    let _ = machine.deleted.send(id.to_owned());
                }
            }
            // The guest powered off, or QEMU is quitting. On a guest's
            // own shutdown QEMU only pauses (`-action shutdown=pause`, so
            // the reason survives a kilnd that is away); tell it to quit.
            // A signal from outside ends QEMU by itself.
            "SHUTDOWN" => {
                let reason = event.data.get("reason").and_then(|r| r.as_str());
                let seen = match reason {
                    Some("guest-shutdown") => Some(ExitReason::GuestShutdown),
                    Some("guest-panic") => Some(ExitReason::GuestCrashed),
                    Some("host-signal") => Some(ExitReason::ExternalStop),
                    _ => None,
                };
                if let Some(seen) = seen {
                    machine.seen.lock().unwrap().get_or_insert(seen);
                }
                machine.quit_after_end();
            }
            _ => {}
        }
    }

    // The connection ends when QEMU exits.
    let status = match timeout(QUIT_GRACE * 2, qemu.wait()).await {
        Ok(status) => status,
        Err(_) => {
            tracing::warn!(vm = %machine.name, "QMP closed but QEMU still runs; killing it");
            qemu.kill().await;
            None
        }
    };
    let info = machine.exit_info(status);
    // swtpm exits by itself once QEMU is gone (--terminate).
    for h in helpers.iter_mut() {
        if timeout(QUIT_GRACE, h.wait()).await.is_err() {
            h.kill().await;
        }
    }
    let _ = fs::remove_file(&record);
    // Before the host changes: undoing a VFIO binding removes its node.
    let grants = std::mem::take(&mut *machine.grants.lock().unwrap());
    for w in restore_all(&grants) {
        machines.log.warn(Some(&machine.name), w);
    }
    machines.release_host(&machine.name, &machine.journal).await;

    machines.slots.lock().unwrap().remove(&machine.id);
    machine.state.send_replace(State::Stopped);
    machines.announce(&machine.name, State::Stopped);
    machines.rebalance();

    let level_crash = info.reason.is_crash();
    let text = describe_exit(&info);
    if level_crash {
        machines.log.error(Some(&machine.name), text);
    } else {
        machines.log.info(Some(&machine.name), text);
    }
    if let Some(dir) = &machine.storage
        && let Err(e) = write_atomic(&dir.join(LAST_EXIT), &info)
    {
        tracing::warn!(vm = %machine.name, error = %e, "cannot keep how the run ended");
    }
    let _ = machine.exits.send(Exited {
        vm: machine.name.clone(),
        info,
    });
}

/// Lines of QEMU's log kept with how a run ended.
const EXIT_LOG_LINES: usize = 10;

/// The last `n` lines of a file (from its last 16 KiB).
fn last_lines(path: &Path, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(path) else {
        return Vec::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .map(|l| l.to_string())
        .collect()
}

/// How a run ended, for the event log.
pub(super) fn describe_exit(info: &ExitInfo) -> String {
    let why = match info.reason {
        ExitReason::GuestShutdown => "客户机自己关机了",
        ExitReason::UserShutdown => "已按请求关机",
        ExitReason::Forced => "已强制停止",
        ExitReason::GuestCrashed => "客户机崩溃了",
        ExitReason::ExternalStop => "QEMU 被外部信号结束",
        ExitReason::QemuFailed => "QEMU 异常退出",
        ExitReason::Unknown => "运行结束，原因不明",
    };
    match &info.status {
        Some(s) if info.reason == ExitReason::QemuFailed => format!("{why}（{s}）"),
        _ => why.to_string(),
    }
}

/// Writes `value` as JSON to `path` through a temporary file.
pub(super) fn write_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(value).map_err(io::Error::other)?,
    )?;
    fs::rename(&tmp, path)
}
