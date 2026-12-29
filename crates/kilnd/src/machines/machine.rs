//! Power operations on a running VM, and the task that follows it until QEMU exits.

use super::*;

/// Why a power or query operation on a running VM failed.
#[derive(Debug, thiserror::Error)]
pub enum MachineError {
    /// QEMU refused or the QMP connection failed.
    #[error(transparent)]
    Qmp(#[from] kiln_qmp::Error),
    #[error("QEMU 在 {secs} 秒内没有确认状态 {want:?}")]
    StateTimeout { want: State, secs: u64 },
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
    pub(super) fn qmp(&self) -> Arc<Qmp> {
        self.qmp.lock().unwrap().clone()
    }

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
            self.log.state((&self.id, &self.name), state);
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

    /// Waits until the VM has stopped; false if QEMU still runs after
    /// `limit`. Giving back what the VM held on the host comes after that
    /// and takes as long as it takes: a service may need a while to stop.
    pub async fn wait_stopped(&self, limit: Duration) -> bool {
        let mut exited = self.exited.subscribe();
        if timeout(limit, exited.wait_for(|e| *e)).await.is_err() {
            return false;
        }
        let mut rx = self.state.subscribe();
        rx.wait_for(|s| *s == State::Stopped).await.is_ok()
    }

    /// Presses the power button and waits up to `grace` for the guest to
    /// shut down; after that, stops QEMU.
    pub async fn shutdown(&self, grace: Duration) -> Result<Stopped, MachineError> {
        self.ending(ExitReason::UserShutdown);
        self.set(State::ShuttingDown);
        self.log
            .info(Some((&self.id, &self.name)), "关机：按下电源键");
        if let Err(e) = self.qmp().system_powerdown().await {
            if self.state() == State::Stopped {
                return Ok(Stopped::Graceful);
            }
            return Err(e.into());
        }
        if self.wait_stopped(grace).await {
            return Ok(Stopped::Graceful);
        }
        let how = self.force_stop().await.map(|_| Stopped::Forced)?;
        self.log.warn(
            Some((&self.id, &self.name)),
            "客户机在限定时间内没有关机，已强制停止。常见原因：还没开机完成或卡住了；或者客户机里电源按钮设成了「睡眠」或「不执行任何操作」（Windows 在 电源选项 → 选择电源按钮的功能 里改成「关机」）",
        );
        Ok(how)
    }

    /// Stops QEMU at once, without asking the guest: like pulling the plug.
    pub async fn force_stop(&self) -> Result<Stopped, MachineError> {
        self.ending(ExitReason::Forced);
        self.log.warn(Some((&self.id, &self.name)), "强制停止");
        if self.state() != State::Lost {
            self.set(State::Stopping);
            let _ = timeout(QUIT_GRACE, self.qmp().quit()).await;
            if self.wait_stopped(QUIT_GRACE).await {
                return Ok(Stopped::Forced);
            }
        }
        self.kill.notify_one();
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
            let _ = timeout(QUIT_GRACE, machine.qmp().quit()).await;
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
        Ok(self.qmp().vcpus().await?)
    }

    /// KVM's per-vCPU counters, keyed by the vCPU's QOM path.
    pub async fn vcpu_stats(
        &self,
        names: &[&str],
    ) -> Result<
        std::collections::HashMap<String, std::collections::HashMap<String, u64>>,
        MachineError,
    > {
        Ok(self.qmp().vcpu_stats(names).await?)
    }

    /// The IO threads and their host threads.
    pub async fn iothreads(&self) -> Result<Vec<kiln_qmp::IoThread>, MachineError> {
        Ok(self.qmp().iothreads().await?)
    }

    /// Resets the guest, like the reset button.
    pub async fn reset(&self) -> Result<(), MachineError> {
        self.qmp().system_reset().await?;
        self.log.warn(Some((&self.id, &self.name)), "重启（复位）");
        Ok(())
    }

    pub async fn pause(&self) -> Result<(), MachineError> {
        confirm(&self.state, State::Paused, self.qmp().stop(), CONFIRM).await
    }

    pub async fn resume(&self) -> Result<(), MachineError> {
        confirm(&self.state, State::Running, self.qmp().cont(), CONFIRM).await
    }

    /// Works on the runtime record, off the async threads: it writes the
    /// file.
    pub(super) async fn edit_record<R: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut RunRecord) -> R + Send + 'static,
    ) -> R {
        let m = self.clone();
        tokio::task::spawn_blocking(move || f(&mut m.record.lock().unwrap()))
            .await
            .expect("working on the runtime record does not panic")
    }
}

const CONFIRM: Duration = Duration::from_secs(5);

/// One deadline for the QMP reply and the resulting state change, which
/// may arrive in either order.
async fn confirm(
    state: &watch::Sender<State>,
    want: State,
    command: impl Future<Output = Result<(), kiln_qmp::Error>>,
    limit: Duration,
) -> Result<(), MachineError> {
    let mut rx = state.subscribe();
    let expired = || MachineError::StateTimeout {
        want,
        secs: limit.as_secs(),
    };
    timeout(limit, async {
        command.await?;
        rx.wait_for(|s| *s == want).await.map_err(|_| expired())?;
        Ok(())
    })
    .await
    .map_err(|_| expired())?
}

/// Drains the events on one connection before interpreting an exit.
async fn follow(machine: &Arc<Machine>, mut events: Events) {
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
}
/// Keep the original child/pidfd, helpers, grants and record across QMP
/// outages. Only the owner of this run may reap it or act on a forced stop.
async fn watch_run(
    machine: &Arc<Machine>,
    mut events: Events,
    qemu: &mut Process,
) -> Option<ExitStatus> {
    loop {
        let drain = follow(machine, events);
        tokio::pin!(drain);
        tokio::select! {
            _ = &mut drain => {}
            status = qemu.wait() => {
                // Let already queued SHUTDOWN events supply the exit reason.
                let _ = timeout(Duration::from_millis(250), drain).await;
                return status;
            }
            _ = machine.kill.notified() => return qemu.kill().await,
        }
        // A normal exit closes QMP just before the process disappears.
        if let Ok(status) = timeout(Duration::from_millis(250), qemu.wait()).await {
            return status;
        }
        let mut ticks = lost_ticks();
        machine.set(State::Lost);
        // A protocol error can end the reader while the write half still
        // holds QEMU's only client connection.
        let _ = timeout(Duration::from_millis(250), machine.qmp().close()).await;
        machine.log.warn(
            Some((&machine.id, &machine.name)),
            "QMP 连接断开，保留资源并重试连接",
        );
        let retry = async {
            loop {
                ticks.tick().await;
                if let Ok(c) = reconnect(&machine.sockets.qmp).await {
                    break c;
                }
            }
        };
        let (qmp, next, state, ended) = tokio::select! {
            biased;
            status = qemu.wait() => return status,
            _ = machine.kill.notified() => return qemu.kill().await,
            c = retry => c,
        };
        *machine.qmp.lock().unwrap() = Arc::new(qmp);
        events = next;
        machine.set(state);
        machine.log.info(
            Some((&machine.id, &machine.name)),
            "重新连上了 QMP，恢复正常管理",
        );
        if let Some(reason) = ended {
            machine.seen.lock().unwrap().get_or_insert(reason);
            machine.quit_after_end();
        } else {
            machine.check_usb_after_reconnect();
        }
    }
}

pub(super) async fn supervise(
    machines: Arc<Machines>,
    machine: Arc<Machine>,
    events: Events,
    mut qemu: Process,
    mut helpers: Vec<Process>,
) {
    let status = watch_run(&machine, events, &mut qemu).await;
    machine.exited.send_replace(true);
    let info = machine.exit_info(status);
    // swtpm exits by itself once QEMU is gone (--terminate).
    for h in helpers.iter_mut() {
        if timeout(QUIT_GRACE, h.wait()).await.is_err() {
            h.kill().await;
        }
    }
    // Before the host changes: undoing a VFIO binding removes its node.
    let grants = machine.edit_record(RunRecord::end).await;
    for w in restore_all(&grants) {
        machines.log.warn(Some((&machine.id, &machine.name)), w);
    }
    machines
        .release_host(&machine.id, &machine.name, &machine.journal)
        .await;

    machines.slots.lock().unwrap().remove(&machine.id);
    machines.rebalance();
    machine.state.send_replace(State::Stopped);
    machines.announce(&machine.id, &machine.name, State::Stopped);

    let level_crash = info.reason.is_crash();
    let text = describe_exit(&info);
    if level_crash {
        machines.log.error(Some((&machine.id, &machine.name)), text);
    } else {
        machines.log.info(Some((&machine.id, &machine.name)), text);
    }
    if let Some(dir) = &machine.storage
        && let Err(e) = write_atomic(&dir.join(LAST_EXIT), &info)
    {
        tracing::warn!(vm = %machine.name, error = %e, "cannot keep how the run ended");
    }
    let _ = machine.exits.send(Exited {
        id: machine.id.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pause_and_resume_require_both_reply_and_state() {
        let (state, _) = watch::channel(State::Running);
        let limit = Duration::from_millis(10);
        assert!(matches!(
            confirm(&state, State::Paused, async { Ok(()) }, limit).await,
            Err(MachineError::StateTimeout {
                want: State::Paused,
                ..
            })
        ));
        assert!(matches!(
            confirm(&state, State::Running, std::future::pending(), limit).await,
            Err(MachineError::StateTimeout {
                want: State::Running,
                ..
            })
        ));
    }
}
