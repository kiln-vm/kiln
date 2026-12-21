//! Running VMs: status, starting, power operations, adjusting.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use kiln_api::{
    AdjustRequest, Adjusted, ApiError, ErrorCode, StartOptions, StopResult, VmState, VmStatus,
};

use super::{Answer, Failure, OptionalJson, blocking};
use crate::daemon::Daemon;
use crate::machines::Machine;
use crate::vms;

pub(super) async fn id_of(d: &Arc<Daemon>, name: &str) -> Answer<kiln_spec::VmId> {
    let (d, name) = (d.clone(), name.to_string());
    Ok(blocking(move || vms::id_of(&d, &name)).await?)
}

pub(super) async fn running(d: &Arc<Daemon>, name: &str) -> Answer<Arc<Machine>> {
    let id = id_of(d, name).await?;
    if d.machines.state(&id) == VmState::Lost {
        return Err(Failure::new(
            ErrorCode::VmLost,
            format!("虚拟机 {name} 已失联"),
        ));
    }
    d.machines
        .get(&id)
        .ok_or_else(|| Failure::new(ErrorCode::VmNotRunning, format!("虚拟机 {name} 没有在运行")))
}

fn status_of(m: &Machine) -> VmStatus {
    VmStatus {
        vm: m.name.clone(),
        state: m.state(),
        pid: Some(m.pid),
        placement: Some(m.placement()),
        uptime_secs: crate::machines::running_secs(std::path::Path::new("/"), m.pid),
        last_exit: None,
    }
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
    let (dd, n) = (d.clone(), name.clone());
    let (id, last_exit) = blocking(move || {
        let id = vms::stored_id_of(&dd, &n)?;
        let last = id
            .as_ref()
            .and_then(|id| crate::machines::last_exit(&dd.machines.layout().vm_state(id)));
        Ok::<_, vms::StoreError>((id, last))
    })
    .await?;
    if let Some(m) = id.as_ref().and_then(|id| d.machines.get(id)) {
        return Ok(Json(VmStatus {
            last_exit,
            ..status_of(&m)
        }));
    }
    Ok(Json(VmStatus {
        state: id.map_or(VmState::Stopped, |id| d.machines.state(&id)),
        last_exit,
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
    let m = crate::start::manual(&d, name, once).await?;
    Ok(Json(status_of(&m)))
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
    let how = crate::start::shutdown(&d, &name, params.timeout).await?;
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
    let how = crate::start::stop(&d, &name).await?;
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
    Ok(Json(status_of(&m)))
}

/// Pauses the guest; its memory stays, it does not run.
#[utoipa::path(post, path = "/v1/vms/{name}/pause", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Paused", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
        (status = 504, description = "QEMU did not confirm the new state (state_timeout)", body = ApiError),
    ))]
pub(super) async fn pause_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmStatus>> {
    let m = running(&d, &name).await?;
    m.pause().await?;
    Ok(Json(status_of(&m)))
}

/// Lets a paused guest run again.
#[utoipa::path(post, path = "/v1/vms/{name}/resume", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Running", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
        (status = 504, description = "QEMU did not confirm the new state (state_timeout)", body = ApiError),
    ))]
pub(super) async fn resume_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmStatus>> {
    let m = running(&d, &name).await?;
    m.resume().await?;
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
    Ok(Json(crate::start::adjust(&d, &name, req).await?))
}
