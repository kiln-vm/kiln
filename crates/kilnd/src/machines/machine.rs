//! Power operations on a running VM, and the task that follows it until QEMU exits.

use super::*;

impl Machine {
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
    pub async fn shutdown(&self, grace: Duration) -> Result<Stopped, String> {
        self.set(State::ShuttingDown);
        if let Err(e) = self.qmp.system_powerdown().await {
            if self.state() == State::Stopped {
                return Ok(Stopped::Graceful);
            }
            return Err(e.to_string());
        }
        if self.wait_stopped(grace).await {
            return Ok(Stopped::Graceful);
        }
        self.force_stop().await.map(|_| Stopped::Forced)
    }

    /// Stops QEMU at once, without asking the guest: like pulling the plug.
    pub async fn force_stop(&self) -> Result<Stopped, String> {
        self.set(State::Stopping);
        let _ = timeout(QUIT_GRACE, self.qmp.quit()).await;
        if self.wait_stopped(QUIT_GRACE).await {
            return Ok(Stopped::Forced);
        }
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        if self.wait_stopped(QUIT_GRACE).await {
            Ok(Stopped::Forced)
        } else {
            Err(format!("QEMU（进程 {}）在强制结束后仍未退出", self.pid))
        }
    }

    /// The vCPUs and the host threads that run them.
    pub async fn vcpus(&self) -> Result<Vec<Vcpu>, String> {
        self.qmp.vcpus().await.map_err(|e| e.to_string())
    }

    /// KVM's per-vCPU counters, keyed by the vCPU's QOM path.
    pub async fn vcpu_stats(
        &self,
        names: &[&str],
    ) -> Result<std::collections::HashMap<String, std::collections::HashMap<String, u64>>, String>
    {
        self.qmp.vcpu_stats(names).await.map_err(|e| e.to_string())
    }

    /// The IO threads and their host threads.
    pub async fn iothreads(&self) -> Result<Vec<kiln_qmp::IoThread>, String> {
        self.qmp.iothreads().await.map_err(|e| e.to_string())
    }

    /// Resets the guest, like the reset button.
    pub async fn reset(&self) -> Result<(), String> {
        self.qmp.system_reset().await.map_err(|e| e.to_string())
    }

    pub async fn pause(&self) -> Result<(), String> {
        self.qmp.stop().await.map_err(|e| e.to_string())
    }

    pub async fn resume(&self) -> Result<(), String> {
        self.qmp.cont().await.map_err(|e| e.to_string())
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
            "STOP" if !busy => machine.set(State::Paused),
            "RESUME" if !busy => machine.set(State::Running),
            "POWERDOWN" => machine.set(State::ShuttingDown),
            "DEVICE_DELETED" => {
                if let Some(id) = event.data.get("device").and_then(|d| d.as_str()) {
                    let _ = machine.deleted.send(id.to_owned());
                }
            }
            // The guest powered off (or QEMU is quitting). QEMU normally
            // exits by itself, but with `-no-shutdown` (from `extra_args`
            // or a plugin) it would only pause; tell it to quit, so a
            // powered-off guest always ends the VM.
            "SHUTDOWN" => {
                machine.set(State::Stopping);
                let machine = machine.clone();
                tokio::spawn(async move {
                    let _ = timeout(QUIT_GRACE, machine.qmp.quit()).await;
                });
            }
            _ => {}
        }
    }

    // The connection ends when QEMU exits.
    if timeout(QUIT_GRACE * 2, qemu.wait()).await.is_err() {
        tracing::warn!(vm = %machine.name, "QMP closed but QEMU still runs; killing it");
        qemu.kill().await;
    }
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
    machines.release_host(&machine.name).await;

    machines.slots.lock().unwrap().remove(&machine.name);
    machine.state.send_replace(State::Stopped);
    machines.announce(&machine.name, State::Stopped);
    machines.rebalance();
}
