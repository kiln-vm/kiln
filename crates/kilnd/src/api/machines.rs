//! Running VMs: status, starting, power operations, adjusting.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use kiln_api::{
    AdjustRequest, Adjusted, ApiError, ErrorCode, StartOptions, StopResult, VmState, VmStatus,
};

use super::plan::{check_start_options, describe_once, invalid_config, make_plan, stored_spec};
use super::{Answer, Failure, OptionalJson, blocking, read_vm};
use crate::daemon::Daemon;
use crate::machines::{AdjustError, Machine, StartError};
use crate::vms;

/// How often a start plans again when another VM took its CPUs meanwhile.
const START_ATTEMPTS: usize = 3;
/// How long pause and resume wait for QEMU to confirm.
const CONFIRM: Duration = Duration::from_secs(5);

/// The ID of VM `name`, as its file has it, if it has one.
pub(super) async fn id_of(d: &Arc<Daemon>, name: &str) -> Option<kiln_spec::VmId> {
    let (d, name) = (d.clone(), name.to_string());
    tokio::task::spawn_blocking(move || vms::stored_id_of(&d, &name))
        .await
        .ok()
        .flatten()
}

/// The running VM `name`, or `vm_not_running`.
pub(super) async fn running(d: &Arc<Daemon>, name: &str) -> Result<Arc<Machine>, Failure> {
    id_of(d, name)
        .await
        .and_then(|id| d.machines.get(&id))
        .ok_or_else(|| Failure::new(ErrorCode::VmNotRunning, format!("虚拟机 {name} 没有在运行")))
}

fn status_of(m: &Machine) -> VmStatus {
    VmStatus {
        vm: m.name.clone(),
        state: m.state(),
        pid: Some(m.pid),
        placement: Some(m.placement()),
        uptime_secs: crate::machines::running_secs(nix::unistd::Pid::from_raw(m.pid)),
        last_exit: None,
    }
}

/// How the last run of VM `name` ended.
async fn last_exit(d: &Arc<Daemon>, name: &str) -> Option<kiln_api::ExitInfo> {
    let (d, name) = (d.clone(), name.to_string());
    blocking(move || -> Result<_, ()> {
        let id = vms::id_of(&d, &name).map_err(|_| ())?;
        Ok(crate::machines::last_exit(
            &d.machines.layout().vm_state(&id),
        ))
    })
    .await
    .ok()
    .flatten()
}

/// Whether a VM runs, with its process and placement while it does.
#[utoipa::path(get, path = "/v1/vms/{name}/status", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Its state", body = VmStatus),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
pub(super) async fn vm_status(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmStatus>> {
    let id = id_of(&d, &name).await;
    if let Some(m) = id.as_ref().and_then(|id| d.machines.get(id)) {
        return Ok(Json(VmStatus {
            last_exit: last_exit(&d, &name).await,
            ..status_of(&m)
        }));
    }
    read_vm(&d, &name).await?;
    Ok(Json(VmStatus {
        state: id.map_or(VmState::Stopped, |id| d.machines.state(&id)),
        last_exit: last_exit(&d, &name).await,
        vm: name,
        pid: None,
        placement: None,
        uptime_secs: None,
    }))
}

/// Plans the stored VM and starts it; returns once the guest runs. CPUs are
/// allocated at this moment, from what other VMs hold now.
#[utoipa::path(post, path = "/v1/vms/{name}/start", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    request_body(content = Option<StartOptions>, description = "Changes for this start only; may be left out"),
    responses(
        (status = 200, description = "Running", body = VmStatus),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 409, description = "It runs already, its CPUs stayed taken, or another running VM wants a different value for a host-wide setting (`host_change_clash`)", body = ApiError),
        (status = 422, description = "The configuration, the one-time changes or the plan have errors", body = ApiError),
        (status = 500, description = "QEMU or a helper failed to start", body = ApiError),
    ))]
pub(super) async fn start_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    OptionalJson(once): OptionalJson<StartOptions>,
) -> Answer<Json<VmStatus>> {
    if let Some(o) = &once {
        check_start_options(o)?;
    }
    let once = once.filter(|o| !o.is_empty());
    let m = start(&d, &name, once).await?;
    crate::lifecycle::want(&d, &name, crate::lifecycle::Want::Running).await;
    Ok(Json(status_of(&m)))
}

/// Starts VM `name` from its stored configuration, with `once` applied:
/// what `start` does, also for autostart and restarts after a crash.
pub(crate) async fn start(
    d: &Arc<Daemon>,
    name: &str,
    once: Option<StartOptions>,
) -> Result<Arc<Machine>, Failure> {
    let name = name.to_string();
    // Its ID (written in when the file has none) and its storage, moved
    // from the 0.7 layout if it is still there.
    let (dd, n) = (d.clone(), name.clone());
    blocking(move || -> Result<(), Failure> {
        let id = vms::id_of(&dd, &n)?;
        crate::migrate::vm(&dd, &n, &id)?;
        Ok(())
    })
    .await?;
    let spec = stored_spec(d, &name).await?;
    let mut clash = None;
    for _ in 0..START_ATTEMPTS {
        let plan = make_plan(d, &spec, None, once.clone()).await;
        match d.machines.start_with(&plan, Some(&spec)).await {
            Ok(m) => {
                if let Some(o) = &once {
                    d.machines.log().info(Some(&name), describe_once(o));
                }
                return Ok(m);
            }
            // Another VM took the planned CPUs between planning and
            // starting: plan again with what is held now.
            Err(e @ StartError::CpuClash { .. }) => clash = Some(e),
            Err(e) => return Err(e.into()),
        }
    }
    Err(clash.expect("every attempt clashed").into())
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct ShutdownParams {
    /// Seconds to wait for the guest before stopping it; defaults to
    /// `[shutdown] timeout` in host.toml.
    timeout: Option<u64>,
}

/// Presses the power button and waits for the guest to shut down; stops
/// QEMU when it has not after the timeout.
#[utoipa::path(post, path = "/v1/vms/{name}/shutdown", tag = "machines",
    params(("name" = String, Path, description = "VM name"), ShutdownParams),
    responses(
        (status = 200, description = "Stopped", body = StopResult),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn shutdown_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(params): Query<ShutdownParams>,
) -> Answer<Json<StopResult>> {
    let m = running(&d, &name).await?;
    let grace = match params.timeout {
        Some(secs) => Duration::from_secs(secs),
        None => super::host_config(&d)
            .await
            .map(|c| c.shutdown.timeout.0)
            .unwrap_or_else(|_| kiln_spec::ShutdownTimeout::default().0),
    };
    crate::lifecycle::want(&d, &name, crate::lifecycle::Want::Stopped).await;
    d.machines.log().info(Some(&name), "关机：按下电源键");
    let how = m.shutdown(grace).await?;
    if how == kiln_api::Stopped::Forced {
        d.machines
            .log()
            .warn(Some(&name), "客户机在限定时间内没有关机，已强制停止。常见原因：还没开机完成或卡住了；或者客户机里电源按钮设成了「睡眠」或「不执行任何操作」（Windows 在 电源选项 → 选择电源按钮的功能 里改成「关机」）");
    }
    Ok(Json(StopResult { vm: name, how }))
}

/// Stops QEMU at once, without asking the guest: like pulling the plug.
#[utoipa::path(post, path = "/v1/vms/{name}/stop", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Stopped", body = StopResult),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn stop_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<StopResult>> {
    crate::lifecycle::want(&d, &name, crate::lifecycle::Want::Stopped).await;
    // A lost VM is ended by its process identity.
    if let Some(id) = id_of(&d, &name).await
        && d.machines.state(&id) == VmState::Lost
    {
        let how = d.machines.force_stop_lost(&id).await?;
        return Ok(Json(StopResult { vm: name, how }));
    }
    let m = running(&d, &name).await?;
    d.machines.log().warn(Some(&name), "强制停止");
    let how = m.force_stop().await?;
    Ok(Json(StopResult { vm: name, how }))
}

/// Resets the guest, like the reset button.
#[utoipa::path(post, path = "/v1/vms/{name}/reset", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Reset", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn reset_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmStatus>> {
    let m = running(&d, &name).await?;
    m.reset().await?;
    d.machines.log().warn(Some(&name), "重启（复位）");
    Ok(Json(status_of(&m)))
}

/// Pauses the guest; its memory stays, it does not run.
#[utoipa::path(post, path = "/v1/vms/{name}/pause", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Paused", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn pause_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmStatus>> {
    let m = running(&d, &name).await?;
    m.pause().await?;
    m.wait_state(VmState::Paused, CONFIRM).await;
    Ok(Json(status_of(&m)))
}

/// Lets a paused guest run again.
#[utoipa::path(post, path = "/v1/vms/{name}/resume", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Running", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn resume_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmStatus>> {
    let m = running(&d, &name).await?;
    m.resume().await?;
    m.wait_state(VmState::Running, CONFIRM).await;
    Ok(Json(status_of(&m)))
}

/// Changes a running VM: where its threads run (`cpu.pin`,
/// `emulator_cpus`, `iothread_cpus`), the vCPUs' priority and host tuning
/// (`isolate_host`, `migrate_irqs`, `performance`, `kvm.halt_poll_ns`).
/// The VM is planned again from the configuration it runs with plus the
/// changes; if anything else would differ, nothing changes and the answer
/// is 409 `restart_needed`. With `save` the changes are also written into
/// its configuration file.
#[utoipa::path(post, path = "/v1/vms/{name}/adjust", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    request_body = AdjustRequest,
    responses(
        (status = 200, description = "Adjusted", body = Adjusted),
        (status = 409, description = "Not running, the changes need a restart (`restart_needed`), its CPUs are taken, or another running VM wants a different value for a host-wide setting", body = ApiError),
        (status = 422, description = "The changed configuration is not valid, or cannot run", body = ApiError),
        (status = 500, description = "Applying failed; the VM keeps its earlier settings", body = ApiError),
    ))]
pub(super) async fn adjust_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(req): Json<AdjustRequest>,
) -> Answer<Json<Adjusted>> {
    let m = running(&d, &name).await?;
    // The configuration it runs with; a VM started by an older kilnd only
    // has the stored one.
    let base = match m.spec() {
        Some(s) => s,
        None => stored_spec(&d, &name).await?,
    };
    let spec = req
        .changes
        .apply(&base)
        .map_err(|e| invalid_config(e.issues))?;
    // Check the file can take the changes before changing anything.
    let text = if req.save {
        let doc = read_vm(&d, &name).await?;
        Some(
            req.changes
                .write_into(&doc.text)
                .map_err(|e| invalid_config(e.issues))?,
        )
    } else {
        None
    };

    let mut attempt = 0;
    let (adjusted, plan) = loop {
        attempt += 1;
        let plan = make_plan(&d, &spec, Some(m.placement()), None).await;
        match d.machines.adjust(&plan, Some(&spec)).await {
            Ok(a) => break (a, plan),
            // Another VM took the planned CPUs meanwhile: plan again.
            Err(AdjustError::CpuClash { .. }) if attempt < START_ATTEMPTS => {}
            Err(e) => {
                d.machines
                    .log()
                    .warn(Some(&name), format!("运行中调整没有生效：{e}"));
                return Err(e.into());
            }
        }
    };
    let saved = match text {
        Some(t) => {
            let (d2, n) = (d.clone(), name.clone());
            blocking(move || vms::write(&d2, &n, &t))
                .await
                .map_err(|e| {
                    Failure::new(
                        ErrorCode::SaveFailed,
                        format!("改动已经生效，但没能写进配置文件：{}", store_message(&e)),
                    )
                })?;
            true
        }
        None => false,
    };
    d.machines.log().info(
        Some(&name),
        if saved {
            "运行中调整已生效，并写回了配置文件"
        } else {
            "运行中调整已生效（只对这次运行）"
        },
    );
    Ok(Json(Adjusted {
        vm: name,
        placement: adjusted.placement,
        host: adjusted.notes,
        warnings: plan
            .notes
            .iter()
            .filter(|n| n.level == kiln_plan::Level::Warn)
            .map(|n| n.message.clone())
            .collect(),
        saved,
    }))
}

fn store_message(e: &vms::StoreError) -> String {
    match e {
        vms::StoreError::NotFound => "配置文件不见了".into(),
        vms::StoreError::Invalid(issues) => issues
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；"),
        vms::StoreError::Io(e) => e.to_string(),
        other @ (vms::StoreError::Exists | vms::StoreError::Changed | vms::StoreError::Running) => {
            other.to_string()
        }
    }
}
