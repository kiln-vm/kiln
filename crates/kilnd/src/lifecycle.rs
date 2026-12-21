//! What kilnd does with VMs over time. Each VM has a desired state,
//! running or stopped, kept in `desired.json` in its storage directory
//! with the boot it belongs to. kilnd acts on it: when the host has booted
//! anew only VMs with `lifecycle.autostart` should run; when kilnd starts
//! within the same boot, a VM that should run but does not has ended while
//! kilnd was away; and when a run ends, how it ended says what happens
//! next (`lifecycle.on_crash`, within `lifecycle.restart_limit`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_api::{ExitReason, VmState};
use kiln_spec::{Lifecycle, OnCrash, VmId};
use serde::{Deserialize, Serialize};

use crate::daemon::Daemon;
use crate::start::{Origin, off_thread, start};

type Locks = BTreeMap<VmId, std::sync::Weak<tokio::sync::Mutex<()>>>;

#[derive(Debug, Clone, Default)]
pub struct Transitions(Arc<std::sync::Mutex<Locks>>);

impl Transitions {
    pub(crate) async fn lock(&self, id: &VmId) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.0.lock().unwrap();
            locks.retain(|_, v| v.strong_count() != 0);
            let slot = locks.entry(id.clone()).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let m = Arc::new(tokio::sync::Mutex::new(()));
                *slot = Arc::downgrade(&m);
                m
            })
        };
        lock.lock_owned().await
    }
}

/// A VM's desired state in its storage directory.
pub const DESIRED: &str = "desired.json";

/// Whether a VM should run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Want {
    Running,
    #[default]
    Stopped,
}

/// What `desired.json` holds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Desired {
    pub state: Want,
    /// The host boot this was set in (`/proc/sys/kernel/random/boot_id`).
    pub boot_id: String,
    /// When kilnd restarted it after a crash, in milliseconds since the
    /// epoch, within the restart window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restarts: Vec<u64>,
}

/// This boot of the host.
pub fn boot_id(host_root: &Path) -> String {
    kiln_hostinfo::runtime::boot_id(host_root).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "cannot read boot_id, host reboots may go undetected");
        String::new()
    })
}

fn read(dir: &Path) -> Option<Desired> {
    serde_json::from_slice(&std::fs::read(dir.join(DESIRED)).ok()?).ok()
}

fn write(dir: &Path, desired: &Desired) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(".desired.json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(desired).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, dir.join(DESIRED))
}

fn storage(d: &Daemon, id: &VmId) -> PathBuf {
    d.machines.layout().vm_state(id)
}

fn lifecycle(d: &Daemon, id: &VmId) -> Option<(String, Lifecycle)> {
    let name = crate::vms::name_of(d, id).ok()?;
    let spec = crate::vms::read(d, &name).ok()?.spec?;
    (spec.id.as_ref() == Some(id)).then_some((name, spec.lifecycle))
}

/// A manual request clears the previous restart window.
pub async fn want(d: &Arc<Daemon>, id: &VmId, state: Want) {
    let (d, id) = (d.clone(), id.clone());
    off_thread(move || {
        let desired = Desired {
            state,
            boot_id: boot_id(&d.host_root),
            restarts: Vec::new(),
        };
        if let Err(e) = write(&storage(&d, &id), &desired) {
            tracing::warn!(%id, error = %e, "cannot keep the desired state");
        }
    })
    .await
}

/// What kilnd found to do when it started.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// To start because the host booted, in this order, each with the
    /// delay after it.
    pub autostart: Vec<(VmId, std::time::Duration)>,
    /// Should run but do not: they ended while kilnd was away.
    pub ended: Vec<VmId>,
}

/// Brings every VM's desired state up to date with this boot, after the
/// running VMs were taken over, and says what to do.
pub fn on_start(d: &Daemon, ids: &BTreeMap<VmId, String>) -> Plan {
    let boot = boot_id(&d.host_root);
    let mut autostart: Vec<(i32, String, VmId, std::time::Duration)> = Vec::new();
    let mut ended = Vec::new();
    for (id, name) in ids {
        let dir = d.machines.layout().vm_state(id);
        let runs = d.machines.state(id) != VmState::Stopped;
        match read(&dir) {
            Some(desired) if desired.boot_id == boot => {
                if desired.state == Want::Running && !runs {
                    ended.push(id.clone());
                }
            }
            // A new boot, or nothing kept yet.
            _ => {
                let Some((_, lc)) = lifecycle(d, id) else {
                    continue;
                };
                let state = if lc.autostart || runs {
                    Want::Running
                } else {
                    Want::Stopped
                };
                let desired = Desired {
                    state,
                    boot_id: boot.clone(),
                    restarts: Vec::new(),
                };
                if let Err(e) = write(&dir, &desired) {
                    tracing::warn!(%id, error = %e, "cannot keep the desired state");
                }
                if lc.autostart && !runs {
                    autostart.push((
                        lc.autostart_order,
                        name.clone(),
                        id.clone(),
                        lc.autostart_delay.0,
                    ));
                }
            }
        }
    }
    autostart.sort();
    ended.sort();
    Plan {
        autostart: autostart
            .into_iter()
            .map(|(_, _, id, delay)| (id, delay))
            .collect(),
        ended,
    }
}

/// Carries out what [`on_start`] found, then follows every run that ends.
/// Runs until kilnd exits.
pub async fn run(d: Arc<Daemon>, plan: Plan) {
    let mut exits = d.machines.exits();
    for id in plan.ended {
        after_crash(&d, &id).await;
    }
    let follow = {
        let d = d.clone();
        tokio::spawn(async move {
            loop {
                match exits.recv().await {
                    Ok(e) => after_exit(&d, &e.id, e.info.reason).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        })
    };
    for (id, delay) in plan.autostart {
        if d.machines.state(&id) != VmState::Stopped {
            continue;
        }
        if automatic(&d, &id, "开机自启").await {
            tokio::time::sleep(delay).await;
        }
    }
    let _ = follow.await;
}

async fn automatic(d: &Arc<Daemon>, id: &VmId, action: &str) -> bool {
    let (dd, key) = (d.clone(), id.clone());
    let guard = d.transitions.lock(id).await;
    if d.machines.state(id) != VmState::Stopped {
        return false;
    }
    // A stop while waiting for an earlier VM's autostart delay wins.
    let Some(name) = off_thread(move || {
        let desired = read(&storage(&dd, &key))?;
        (desired.state == Want::Running)
            .then(|| crate::vms::name_of(&dd, &key).unwrap_or_else(|_| key.to_string()))
    })
    .await
    else {
        return false;
    };
    let log = d.machines.log();
    log.info(Some((id, &name)), action);
    match start(d, id, Origin::Automatic, guard).await {
        Ok(_) => true,
        Err(e) => {
            log.error(Some((id, &name)), format!("{action}失败：{e}"));
            false
        }
    }
}

pub async fn after_exit(d: &Arc<Daemon>, id: &VmId, reason: ExitReason) {
    if reason.is_crash() {
        after_crash(d, id).await;
    } else if matches!(reason, ExitReason::GuestShutdown | ExitReason::ExternalStop) {
        let _guard = d.transitions.lock(id).await;
        if d.machines.state(id) == VmState::Stopped {
            want(d, id, Want::Stopped).await;
        }
    }
}

async fn after_crash(d: &Arc<Daemon>, id: &VmId) {
    let guard = d.transitions.lock(id).await;
    if d.machines.state(id) != VmState::Stopped {
        return;
    }
    let (dd, key) = (d.clone(), id.clone());
    let (decision, name) = off_thread(move || {
        (
            decide(&dd, &key),
            crate::vms::name_of(&dd, &key).unwrap_or_else(|_| key.to_string()),
        )
    })
    .await;
    drop(guard);
    match decision {
        Decision::Keep => {}
        Decision::Stop(why) => d.machines.log().warn(Some((id, &name)), why),
        Decision::Restart => {
            automatic(d, id, "崩溃后重新启动").await;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    /// Nothing to do: it should not run anyway.
    Keep,
    /// It stays stopped, for this reason.
    Stop(String),
    Restart,
}

fn decide(d: &Daemon, id: &VmId) -> Decision {
    let dir = storage(d, id);
    let Some(mut desired) = read(&dir) else {
        return Decision::Keep;
    };
    if desired.state != Want::Running {
        return Decision::Keep;
    }
    let Some((_, lc)) = lifecycle(d, id) else {
        return Decision::Keep;
    };
    let decision = match lc.on_crash {
        OnCrash::Stop => Decision::Stop("按 on_crash = \"stop\" 保持停止".into()),
        OnCrash::Restart => {
            let now = crate::vms::now_ms();
            let window = lc.restart_limit.window.as_millis() as u64;
            desired.restarts.retain(|t| now.saturating_sub(*t) < window);
            if desired.restarts.len() >= lc.restart_limit.count as usize {
                Decision::Stop(format!(
                    "{}内已经重启了 {} 次，不再重启（restart_limit = \"{}\"）",
                    restart_window(&lc),
                    desired.restarts.len(),
                    lc.restart_limit
                ))
            } else {
                desired.restarts.push(now);
                Decision::Restart
            }
        }
    };
    if let Decision::Stop(_) = decision {
        desired.state = Want::Stopped;
        desired.restarts.clear();
    }
    if let Err(e) = write(&dir, &desired) {
        tracing::warn!(%id, error = %e, "cannot keep the desired state");
    }
    decision
}

fn restart_window(lc: &Lifecycle) -> String {
    let secs = lc.restart_limit.window.as_secs();
    if secs.is_multiple_of(3600) {
        format!("{} 小时", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{} 分钟", secs / 60)
    } else {
        format!("{secs} 秒")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(dir: &Path) -> Daemon {
        let d = Daemon::with_config_dir(dir.join("etc")).with_layout(crate::machines::Layout {
            state: dir.join("state"),
            run: dir.join("run"),
        });
        let root = dir.join("root");
        std::fs::create_dir_all(root.join("proc/sys/kernel/random")).unwrap();
        Daemon {
            host_root: root,
            ..d
        }
    }

    fn boot(d: &Daemon, id: &str) {
        std::fs::write(d.host_root.join("proc/sys/kernel/random/boot_id"), id).unwrap();
    }

    fn vm(d: &Daemon, name: &str, lifecycle: &str) -> VmId {
        let text = format!(
            "schema = 2\nname = \"{name}\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n[lifecycle]\n{lifecycle}\n"
        );
        crate::vms::write(d, name, &text).unwrap();
        crate::vms::id_of(d, name).unwrap()
    }

    #[test]
    fn a_new_boot_starts_only_autostart_vms_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let d = daemon(dir.path());
        boot(&d, "boot-1");
        let ids: BTreeMap<VmId, String> = [
            (
                vm(&d, "late", "autostart = true\nautostart_order = 2"),
                "late".into(),
            ),
            (
                vm(
                    &d,
                    "early",
                    "autostart = true\nautostart_order = 1\nautostart_delay = \"30s\"",
                ),
                "early".into(),
            ),
            (vm(&d, "manual", ""), "manual".into()),
        ]
        .into();
        let early = crate::vms::id_of(&d, "early").unwrap();
        let late = crate::vms::id_of(&d, "late").unwrap();
        let manual_id = crate::vms::id_of(&d, "manual").unwrap();
        let plan = on_start(&d, &ids);
        assert_eq!(
            plan.autostart,
            vec![
                (early.clone(), std::time::Duration::from_secs(30)),
                (late.clone(), std::time::Duration::ZERO),
            ]
        );
        assert!(plan.ended.is_empty());
        let manual = read(&storage(&d, &manual_id)).unwrap();
        assert_eq!(manual.state, Want::Stopped);
        assert_eq!(manual.boot_id, "boot-1");

        // kilnd restarts in the same boot: nothing new to autostart, and
        // the VMs that should run but do not ended while it was away.
        let plan = on_start(&d, &ids);
        assert!(plan.autostart.is_empty());
        assert!(plan.ended.contains(&early) && plan.ended.contains(&late));

        // The manual VM was started by hand, then the host rebooted: it
        // stays stopped.
        tokio::runtime::Runtime::new().unwrap().block_on(want(
            &Arc::new(daemon(dir.path())),
            &manual_id,
            Want::Running,
        ));
        boot(&d, "boot-2");
        let plan = on_start(&d, &ids);
        assert_eq!(plan.autostart.len(), 2);
        assert_eq!(read(&storage(&d, &manual_id)).unwrap().state, Want::Stopped);
    }

    #[test]
    fn crashes_restart_within_the_limit_then_stop() {
        let dir = tempfile::tempdir().unwrap();
        let d = daemon(dir.path());
        boot(&d, "b");
        let r = vm(&d, "r", "on_crash = \"restart\"\nrestart_limit = \"2/10m\"");
        let s = vm(&d, "s", "");
        let set = |name: &str| {
            write(
                &storage(&d, &crate::vms::id_of(&d, name).unwrap()),
                &Desired {
                    state: Want::Running,
                    boot_id: "b".into(),
                    restarts: Vec::new(),
                },
            )
            .unwrap()
        };
        set("r");
        set("s");
        assert_eq!(decide(&d, &r), Decision::Restart);
        assert_eq!(decide(&d, &r), Decision::Restart);
        assert!(
            matches!(decide(&d,&r), Decision::Stop(m) if m.contains("10 分钟内已经重启了 2 次"))
        );
        assert_eq!(read(&storage(&d, &r)).unwrap().state, Want::Stopped);
        // Stopped now: a later exit changes nothing.
        assert_eq!(decide(&d, &r), Decision::Keep);
        // on_crash = "stop" (the default).
        assert!(matches!(decide(&d, &s), Decision::Stop(_)));
    }

    #[tokio::test]
    async fn failed_autostart_is_not_a_crash_on_the_next_daemon_start() {
        let dir = tempfile::tempdir().unwrap();
        let d = Arc::new(daemon(dir.path()));
        boot(&d, "boot");
        let id = vm(&d, "bad", "autostart = true\non_crash = 'restart'");
        let ids = [(id.clone(), "bad".to_owned())].into();
        assert_eq!(on_start(&d, &ids).autostart.len(), 1);
        assert!(!automatic(&d, &id, "开机自启").await);
        assert_eq!(read(&storage(&d, &id)).unwrap().state, Want::Stopped);
        assert_eq!(on_start(&d, &ids), Plan::default());
    }

    #[tokio::test]
    async fn stale_exit_cannot_stop_the_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let d = Arc::new(daemon(dir.path()));
        boot(&d, "boot");
        let old = vm(&d, "a", "");
        crate::vms::delete(&d, "a").unwrap();
        let new = vm(&d, "a", "");
        want(&d, &new, Want::Running).await;
        after_exit(&d, &old, ExitReason::GuestShutdown).await;
        assert_eq!(read(&storage(&d, &new)).unwrap().state, Want::Running);
    }
}
