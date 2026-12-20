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
    std::fs::read_to_string(host_root.join("proc/sys/kernel/random/boot_id"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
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

/// VM `name`'s storage directory.
fn storage(d: &Daemon, name: &str) -> Option<PathBuf> {
    let id = crate::vms::id_of(d, name).ok()?;
    Some(d.machines.layout().vm_state(&id))
}

/// VM `name`'s `[lifecycle]`; the defaults when its file is not valid.
fn lifecycle(d: &Daemon, name: &str) -> Lifecycle {
    crate::vms::read(d, name)
        .ok()
        .and_then(|doc| doc.spec)
        .map(|s| s.lifecycle)
        .unwrap_or_default()
}

/// Sets what VM `name` should be, as asked by its user; a new start also
/// forgets earlier restarts.
pub async fn want(d: &Arc<Daemon>, name: &str, state: Want) {
    let (d, name) = (d.clone(), name.to_string());
    let _ = tokio::task::spawn_blocking(move || {
        let Some(dir) = storage(&d, &name) else {
            return;
        };
        let desired = Desired {
            state,
            boot_id: boot_id(&d.host_root),
            restarts: Vec::new(),
        };
        if let Err(e) = write(&dir, &desired) {
            tracing::warn!(vm = %name, error = %e, "cannot keep the desired state");
        }
    })
    .await;
}

/// What kilnd found to do when it started.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// To start because the host booted, in this order, each with the
    /// delay after it.
    pub autostart: Vec<(String, std::time::Duration)>,
    /// Should run but do not: they ended while kilnd was away.
    pub ended: Vec<String>,
}

/// Brings every VM's desired state up to date with this boot, after the
/// running VMs were taken over, and says what to do.
pub fn on_start(d: &Daemon, ids: &BTreeMap<VmId, String>) -> Plan {
    let boot = boot_id(&d.host_root);
    let mut autostart: Vec<(i32, String, std::time::Duration)> = Vec::new();
    let mut ended = Vec::new();
    for (id, name) in ids {
        let dir = d.machines.layout().vm_state(id);
        let runs = d.machines.state(id) != VmState::Stopped;
        match read(&dir) {
            Some(desired) if desired.boot_id == boot => {
                if desired.state == Want::Running && !runs {
                    ended.push(name.clone());
                }
            }
            // A new boot, or nothing kept yet.
            _ => {
                let lc = lifecycle(d, name);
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
                    tracing::warn!(vm = %name, error = %e, "cannot keep the desired state");
                }
                if lc.autostart && !runs {
                    autostart.push((lc.autostart_order, name.clone(), lc.autostart_delay.0));
                }
            }
        }
    }
    autostart.sort();
    ended.sort();
    Plan {
        autostart: autostart
            .into_iter()
            .map(|(_, n, delay)| (n, delay))
            .collect(),
        ended,
    }
}

/// Carries out what [`on_start`] found, then follows every run that ends.
/// Runs until kilnd exits.
pub async fn run(d: Arc<Daemon>, plan: Plan) {
    let mut exits = d.machines.exits();
    for name in plan.ended {
        d.machines
            .log()
            .warn(Some(&name), "kilnd 不在时它停止了，原因不明");
        after_crash(&d, &name).await;
    }
    let follow = {
        let d = d.clone();
        tokio::spawn(async move {
            loop {
                match exits.recv().await {
                    Ok(e) => after_exit(&d, &e.vm, e.info.reason).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        })
    };
    for (name, delay) in plan.autostart {
        let (dd, n) = (d.clone(), name.clone());
        let state = tokio::task::spawn_blocking(move || crate::vms::state(&dd, &n))
            .await
            .unwrap_or(VmState::Stopped);
        if state != VmState::Stopped {
            continue;
        }
        d.machines.log().info(Some(&name), "开机自启");
        match crate::api::start(&d, &name, None).await {
            Ok(_) => tokio::time::sleep(delay).await,
            Err(e) => d
                .machines
                .log()
                .error(Some(&name), format!("开机自启失败：{}", e.message())),
        }
    }
    let _ = follow.await;
}

/// A run of VM `name` ended for `reason`.
pub async fn after_exit(d: &Arc<Daemon>, name: &str, reason: ExitReason) {
    if reason.is_crash() {
        after_crash(d, name).await;
    } else if matches!(reason, ExitReason::GuestShutdown | ExitReason::ExternalStop) {
        // What the person in the guest, or whoever sent the signal, meant.
        want(d, name, Want::Stopped).await;
    }
}

/// VM `name` ended without being asked: restarts it when it should run,
/// `on_crash` says so and the restart limit allows.
async fn after_crash(d: &Arc<Daemon>, name: &str) {
    let (dd, n) = (d.clone(), name.to_string());
    let decided = tokio::task::spawn_blocking(move || decide(&dd, &n))
        .await
        .unwrap_or(Decision::Keep);
    let log = d.machines.log();
    match decided {
        Decision::Keep => {}
        Decision::Stop(why) => log.warn(Some(name), why),
        Decision::Restart => {
            log.warn(Some(name), "按 on_crash = \"restart\" 重新启动");
            if let Err(e) = crate::api::start(d, name, None).await {
                log.error(Some(name), format!("重新启动失败：{}", e.message()));
                want(d, name, Want::Stopped).await;
            }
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

fn decide(d: &Daemon, name: &str) -> Decision {
    let Some(dir) = storage(d, name) else {
        return Decision::Keep;
    };
    let Some(mut desired) = read(&dir) else {
        return Decision::Keep;
    };
    if desired.state != Want::Running {
        return Decision::Keep;
    }
    let lc = lifecycle(d, name);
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
        tracing::warn!(vm = %name, error = %e, "cannot keep the desired state");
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
        let plan = on_start(&d, &ids);
        assert_eq!(
            plan.autostart,
            vec![
                ("early".to_string(), std::time::Duration::from_secs(30)),
                ("late".to_string(), std::time::Duration::ZERO),
            ]
        );
        assert!(plan.ended.is_empty());
        let manual = read(&storage(&d, "manual").unwrap()).unwrap();
        assert_eq!(manual.state, Want::Stopped);
        assert_eq!(manual.boot_id, "boot-1");

        // kilnd restarts in the same boot: nothing new to autostart, and
        // the VMs that should run but do not ended while it was away.
        let plan = on_start(&d, &ids);
        assert!(plan.autostart.is_empty());
        assert_eq!(plan.ended, vec!["early".to_string(), "late".to_string()]);

        // The manual VM was started by hand, then the host rebooted: it
        // stays stopped.
        tokio::runtime::Runtime::new().unwrap().block_on(want(
            &Arc::new(daemon(dir.path())),
            "manual",
            Want::Running,
        ));
        boot(&d, "boot-2");
        let plan = on_start(&d, &ids);
        assert_eq!(plan.autostart.len(), 2);
        assert_eq!(
            read(&storage(&d, "manual").unwrap()).unwrap().state,
            Want::Stopped
        );
    }

    #[test]
    fn crashes_restart_within_the_limit_then_stop() {
        let dir = tempfile::tempdir().unwrap();
        let d = daemon(dir.path());
        boot(&d, "b");
        vm(&d, "r", "on_crash = \"restart\"\nrestart_limit = \"2/10m\"");
        vm(&d, "s", "");
        let set = |name: &str| {
            write(
                &storage(&d, name).unwrap(),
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
        assert_eq!(decide(&d, "r"), Decision::Restart);
        assert_eq!(decide(&d, "r"), Decision::Restart);
        assert!(
            matches!(decide(&d, "r"), Decision::Stop(m) if m.contains("10 分钟内已经重启了 2 次"))
        );
        assert_eq!(
            read(&storage(&d, "r").unwrap()).unwrap().state,
            Want::Stopped
        );
        // Stopped now: a later exit changes nothing.
        assert_eq!(decide(&d, "r"), Decision::Keep);
        // on_crash = "stop" (the default).
        assert!(matches!(decide(&d, "s"), Decision::Stop(_)));
    }
}
