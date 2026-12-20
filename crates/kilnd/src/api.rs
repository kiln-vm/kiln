//! HTTP routes served on the daemon socket, and their OpenAPI description.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::Stream;
use kiln_api::{
    API_VERSION, AdjustRequest, Adjusted, ApiError, ConfigVersion, ConfigVersionText,
    CpuAllocation, CreatedDisk, DirListing, DiskStorage, EditRequest, EditedText, Health,
    HealthStatus, HostChangeGroup, HostConfigDocument, HostConfigEdited, HostInfo, HostStatus,
    Locked, LogEntry, NewDisk, NewSnapshot, Peer, Plan, QemuCheck, QemuLocks, Snapshot,
    StartOptions, StateChange, StatsHistory, StopResult, UsbAttachRequest, UsbAttached,
    VersionInfo, VmCpus, VmDocument, VmState, VmStatus, VmSummary,
};
use utoipa::OpenApi;

use crate::daemon::Daemon;
use crate::listener::PeerInfo;
use crate::machines::{AdjustError, Machine, StartError, UsbTarget};
use crate::vms::{self, StoreError};

/// The daemon's OpenAPI document. `api/openapi.json` is generated from it.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Kiln daemon API",
        description = "Served by kilnd on its Unix socket; the web gateway exposes it under /api."
    ),
    paths(
        health, version, whoami, host, host_advice, host_status, host_changes, event_log, audit_log, host_bench, list_vms, get_vm, put_vm, delete_vm, vm_history, vm_history_version, edit_text, disk_storage, create_disk, get_host_config, put_host_config, edit_host_config, check_qemu, qemu_locks, list_dir, stats_history, vm_vnc, host_cpus, list_snapshots, take_snapshot, revert_snapshot, delete_snapshot, vm_plan, preview_start, plan_text,
        vm_status, start_vm, shutdown_vm, stop_vm, reset_vm, pause_vm, resume_vm, adjust_vm,
        list_usb, attach_usb, detach_usb, events
    ),
    components(schemas(ApiError)),
    modifiers(&NoLicense, &CommonResponses)
)]
pub struct ApiDoc;

/// The project's licence is not chosen yet; leave the field out rather than
/// publish an empty one.
struct NoLicense;

impl utoipa::Modify for NoLicense {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi.info.license = None;
    }
}

/// Documents what every route can answer besides its own responses, and
/// how callers authenticate.
struct CommonResponses;

impl utoipa::Modify for CommonResponses {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityRequirement, SecurityScheme};
        use utoipa::openapi::{ContentBuilder, Ref, ResponseBuilder};

        let api_error = |description: &str| {
            ResponseBuilder::new()
                .description(description)
                .content(
                    "application/json",
                    ContentBuilder::new()
                        .schema(Some(Ref::from_schema_name("ApiError")))
                        .build(),
                )
                .build()
        };
        for item in openapi.paths.paths.values_mut() {
            let shared = item.parameters.as_ref().is_some_and(|p| !p.is_empty());
            for op in [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.patch,
            ]
            .into_iter()
            .flatten()
            {
                let has_body = op.request_body.is_some();
                let has_input =
                    shared || has_body || op.parameters.as_ref().is_some_and(|p| !p.is_empty());
                let responses = &mut op.responses.responses;
                let mut add = |code: &str, description: &str| {
                    responses
                        .entry(code.to_string())
                        .or_insert_with(|| api_error(description).into());
                };
                add("403", "The caller is not allowed (`forbidden`)");
                if has_input {
                    add(
                        "400",
                        "A path segment, query parameter or body that cannot be read (`bad_request`)",
                    );
                }
                if has_body {
                    add(
                        "415",
                        "The body has the wrong Content-Type (`unsupported_media_type`)",
                    );
                }
            }
        }
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "gateway_session",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                "kiln_session",
                "Through the web gateway (`/api/...`): the session cookie set by `POST /auth/login`. \
                 On kilnd's Unix socket there is no token: the caller is identified by the socket's \
                 peer credentials (uid), and only allowed users get through.",
            ))),
        );
        openapi.security = Some(vec![SecurityRequirement::new(
            "gateway_session",
            Vec::<String>::new(),
        )]);
    }
}

/// The OpenAPI document as committed in `api/openapi.json`: pretty JSON
/// with a trailing newline. `cargo xtask codegen` writes it.
pub fn openapi_json() -> String {
    ApiDoc::openapi()
        .to_pretty_json()
        .expect("the OpenAPI document always serializes")
        + "\n"
}

/// Builds the router. Every request first passes the peer check.
pub fn router(daemon: Arc<Daemon>) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/version", get(version))
        .route("/v1/whoami", get(whoami))
        .route("/v1/host", get(host))
        .route("/v1/host/advice", get(host_advice))
        .route("/v1/host/status", get(host_status))
        .route("/v1/host/changes", get(host_changes))
        .route("/v1/log", get(event_log))
        .route("/v1/audit", get(audit_log))
        .route("/v1/host/bench", post(host_bench))
        .route("/v1/vms", get(list_vms))
        .route("/v1/vms/{name}", get(get_vm).put(put_vm).delete(delete_vm))
        .route("/v1/vms/{name}/history", get(vm_history))
        .route(
            "/v1/vms/{name}/snapshots",
            get(list_snapshots).post(take_snapshot),
        )
        .route(
            "/v1/vms/{name}/snapshots/{id}",
            axum::routing::delete(delete_snapshot),
        )
        .route(
            "/v1/vms/{name}/snapshots/{id}/revert",
            post(revert_snapshot),
        )
        .route("/v1/vms/{name}/history/{id}", get(vm_history_version))
        .route("/v1/edit", post(edit_text))
        .route("/v1/disks", get(disk_storage).post(create_disk))
        .route("/v1/host/config", get(get_host_config).put(put_host_config))
        .route("/v1/host/config/edit", post(edit_host_config))
        .route("/v1/qemu", get(check_qemu))
        .route("/v1/qemu/locks", get(qemu_locks))
        .route("/v1/fs", get(list_dir))
        .route("/v1/stats", get(stats_history))
        .route("/v1/host/cpus", get(host_cpus))
        .route("/v1/vms/{name}/vnc", get(vm_vnc))
        .route("/v1/vms/{name}/plan", get(vm_plan).post(preview_start))
        .route("/v1/plan", post(plan_text))
        .route("/v1/vms/{name}/status", get(vm_status))
        .route("/v1/vms/{name}/start", post(start_vm))
        .route("/v1/vms/{name}/shutdown", post(shutdown_vm))
        .route("/v1/vms/{name}/stop", post(stop_vm))
        .route("/v1/vms/{name}/reset", post(reset_vm))
        .route("/v1/vms/{name}/pause", post(pause_vm))
        .route("/v1/vms/{name}/resume", post(resume_vm))
        .route("/v1/vms/{name}/adjust", post(adjust_vm))
        .route("/v1/vms/{name}/usb", get(list_usb).post(attach_usb))
        .route("/v1/vms/{name}/usb/{id}", delete(detach_usb))
        .route("/v1/events", get(events))
        .fallback(not_found)
        .layer(middleware::from_fn(require_authorized_peer))
        .layer(middleware::from_fn(uniform_errors))
        .layer(middleware::from_fn_with_state(
            daemon.clone(),
            crate::audit::layer,
        ))
        .with_state(daemon)
}

async fn require_authorized_peer(
    ConnectInfo(peer): ConnectInfo<PeerInfo>,
    req: Request,
    next: Next,
) -> Response {
    if peer.auth.is_none() {
        return error(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!(
                "uid {} is not allowed to use kilnd; add the user to the socket's group (usually `kiln`)",
                peer.cred.uid
            ),
        );
    }
    next.run(req).await
}

/// Liveness check.
#[utoipa::path(get, path = "/v1/health", tag = "daemon",
    responses((status = 200, description = "The daemon is up", body = Health)))]
async fn health() -> Json<Health> {
    Json(Health {
        status: HealthStatus::Ok,
    })
}

/// Daemon and API version.
#[utoipa::path(get, path = "/v1/version", tag = "daemon",
    responses((status = 200, description = "Version information", body = VersionInfo)))]
async fn version() -> Json<VersionInfo> {
    Json(VersionInfo {
        name: "kilnd".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: API_VERSION.into(),
    })
}

/// The caller, as identified by the socket's peer credentials.
#[utoipa::path(get, path = "/v1/whoami", tag = "daemon",
    responses(
        (status = 200, description = "The calling peer", body = Peer),
        (status = 403, description = "The peer is not allowed", body = ApiError),
    ))]
async fn whoami(ConnectInfo(peer): ConnectInfo<PeerInfo>) -> Response {
    match peer.auth {
        Some(reason) => Json(Peer {
            uid: peer.cred.uid,
            gid: peer.cred.gid,
            pid: peer.cred.pid,
            authorized_by: reason,
        })
        .into_response(),
        None => error(StatusCode::FORBIDDEN, "forbidden", "peer is not allowed"),
    }
}

/// What kilnd knows about the host: CPU topology, memory, KVM, IOMMU,
/// PCI and USB devices, firmware.
#[utoipa::path(get, path = "/v1/host", tag = "host",
    responses((status = 200, description = "Host facts", body = HostInfo)))]
async fn host(State(d): State<Arc<Daemon>>) -> Response {
    Json(probe(&d).await).into_response()
}

/// The host's kernel and BIOS settings checked against what VMs need,
/// with suggested kernel command-line options. Changes nothing.
#[utoipa::path(get, path = "/v1/host/advice", tag = "host",
    responses(
        (status = 200, description = "Findings and suggestions", body = kiln_plan::HostAdvice),
        (status = 422, description = "host.toml is not valid", body = ApiError),
    ))]
async fn host_advice(State(d): State<Arc<Daemon>>) -> Response {
    let config = match d.host_config() {
        Ok(c) => c,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "host_config_invalid",
                format!("host.toml 有错误：{e}"),
            );
        }
    };
    let host = probe(&d).await;
    Json(kiln_plan::advise(&host, &config)).into_response()
}

/// Who uses which host CPU now: the host's reserved CPUs and, for every VM
/// that is up, where its vCPUs and other threads run.
#[utoipa::path(get, path = "/v1/host/cpus", tag = "host",
    responses(
        (status = 200, description = "The allocation", body = CpuAllocation),
        (status = 422, description = "host.toml is not valid", body = ApiError),
    ))]
async fn host_cpus(State(d): State<Arc<Daemon>>) -> Response {
    let config = match d.host_config() {
        Ok(c) => c,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "host_config_invalid",
                format!("host.toml 有错误：{e}"),
            );
        }
    };
    let host = probe(&d).await;
    let vms = d
        .machines
        .up()
        .into_iter()
        .map(|m| VmCpus {
            vm: m.name.clone(),
            threads: m.spec().map(|s| s.cpu.threads).unwrap_or(1),
            placement: m.placement(),
        })
        .collect();
    Json(CpuAllocation {
        reserved: kiln_plan::host_reserved(&host, &config).to_string(),
        vms,
    })
    .into_response()
}

/// VM configurations.
#[utoipa::path(get, path = "/v1/vms", tag = "vms",
    responses((status = 200, description = "All configuration files", body = Vec<VmSummary>)))]
async fn list_vms(State(d): State<Arc<Daemon>>) -> Response {
    blocking(move || vms::list(&d))
        .await
        .map(Json)
        .into_response_or_error()
}

/// One VM configuration: the file and its parsed form.
#[utoipa::path(get, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "The configuration", body = VmDocument),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
async fn get_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    blocking(move || vms::read(&d, &name))
        .await
        .map(Json)
        .into_response_or_error()
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct PutParams {
    /// Only create: refuse with 409 `vm_exists` when the VM exists.
    #[serde(default)]
    create: bool,
    /// Only replace this revision (from `GET /v1/vms/{name}`): refuse with
    /// 409 `config_changed` when the file changed since.
    revision: Option<String>,
}

/// Creates or replaces a VM configuration. The body is the TOML file; an
/// identity seed is added when missing, comments are kept. The version it
/// replaces is kept in the history.
#[utoipa::path(put, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name"), PutParams),
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "Stored", body = VmDocument),
        (status = 409, description = "Exists (`create`) or changed since `revision`; nothing stored", body = ApiError),
        (status = 422, description = "Not valid; nothing stored", body = ApiError),
    ))]
async fn put_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(p): Query<PutParams>,
    body: String,
) -> Response {
    let d2 = d.clone();
    let n = name.clone();
    let check = vms::WriteCheck {
        create: p.create,
        revision: p.revision,
    };
    let existed = d.vm_path(&name).exists();
    match blocking(move || vms::write_checked(&d2, &n, &body, &check)).await {
        Ok(doc) => {
            let running = d.machines.state(&name) != VmState::Stopped;
            d.machines.log().info(
                Some(&name),
                if !existed {
                    "配置：新建".to_string()
                } else if running {
                    "配置：已保存，下次启动时生效".to_string()
                } else {
                    "配置：已保存".to_string()
                },
            );
            Json(doc).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Deletes a stopped VM's configuration. The file is kept in the history;
/// disks and UEFI / TPM state are not touched.
#[utoipa::path(delete, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 409, description = "Not stopped", body = ApiError),
    ))]
async fn delete_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let d2 = d.clone();
    let n = name.clone();
    match blocking(move || vms::delete(&d2, &n)).await {
        Ok(()) => {
            d.machines
                .log()
                .warn(Some(&name), "配置：已删除（旧配置留在历史里）");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => e.into_response(),
    }
}

impl IntoResponse for crate::snapshots::SnapshotError {
    fn into_response(self) -> Response {
        use crate::snapshots::SnapshotError as E;
        let (status, code) = match &self {
            E::NotFound => (StatusCode::NOT_FOUND, "snapshot_not_found"),
            E::Busy(_) => (StatusCode::CONFLICT, "vm_busy"),
            E::Unsupported(_) => (StatusCode::UNPROCESSABLE_ENTITY, "snapshot_unsupported"),
            E::Failed(_) => (StatusCode::INTERNAL_SERVER_ERROR, "snapshot_failed"),
        };
        error(status, code, self.to_string())
    }
}

/// Snapshot ids are the creation time in milliseconds.
fn snapshot_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}

/// A stopped VM's snapshots, newest first.
#[utoipa::path(get, path = "/v1/vms/{name}/snapshots", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Its snapshots; empty when there are none", body = Vec<Snapshot>),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
async fn list_snapshots(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let d2 = d.clone();
    let n = name.clone();
    if let Err(e) = blocking(move || vms::read(&d2, &n)).await {
        return e.into_response();
    }
    match crate::snapshots::list(&d, &name).await {
        Ok(all) => Json(all).into_response(),
        Err(e) => e.into_response(),
    }
}

/// Takes a snapshot of a stopped VM: an internal snapshot on every writable
/// qcow2 disk, and a copy of its UEFI variables and TPM state. The VM does
/// not start meanwhile.
#[utoipa::path(post, path = "/v1/vms/{name}/snapshots", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    request_body = NewSnapshot,
    responses(
        (status = 201, description = "Taken", body = Snapshot),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 409, description = "The VM is not stopped, or another snapshot operation runs (`vm_busy`)", body = ApiError),
        (status = 422, description = "The configuration is not valid, or a disk is not qcow2 (`snapshot_unsupported`)", body = ApiError),
    ))]
async fn take_snapshot(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(req): Json<NewSnapshot>,
) -> Response {
    let d2 = d.clone();
    let n = name.clone();
    let doc = match blocking(move || vms::read(&d2, &n)).await {
        Ok(doc) => doc,
        Err(e) => return e.into_response(),
    };
    let Some(spec) = doc.spec else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_config",
            "配置有错误，改好后再拍快照",
        );
    };
    match crate::snapshots::take(&d, &name, &spec, req.label).await {
        Ok(s) => {
            d.machines.log().info(
                Some(&name),
                format!(
                    "快照：已拍{}（{} 块磁盘）",
                    s.label
                        .as_deref()
                        .map(|l| format!("「{l}」"))
                        .unwrap_or_default(),
                    s.disks.len()
                ),
            );
            (StatusCode::CREATED, Json(s)).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Rolls a stopped VM back to a snapshot: its disks and firmware state.
/// What was written since is lost; the snapshot stays.
#[utoipa::path(post, path = "/v1/vms/{name}/snapshots/{id}/revert", tag = "vms",
    params(("name" = String, Path, description = "VM name"), ("id" = String, Path, description = "Snapshot id")),
    responses(
        (status = 200, description = "Rolled back", body = Snapshot),
        (status = 404, description = "No such snapshot", body = ApiError),
        (status = 409, description = "The VM is not stopped (`vm_busy`)", body = ApiError),
    ))]
async fn revert_snapshot(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Response {
    if !kiln_spec::valid_name(&name) || !snapshot_id(&id) {
        return crate::snapshots::SnapshotError::NotFound.into_response();
    }
    match crate::snapshots::revert(&d, &name, &id).await {
        Ok(s) => {
            d.machines.log().warn(
                Some(&name),
                format!(
                    "快照：已回滚到{}",
                    s.label
                        .as_deref()
                        .map(|l| format!("「{l}」"))
                        .unwrap_or_else(|| "快照".into())
                ),
            );
            Json(s).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Deletes a snapshot from the disks and its record.
#[utoipa::path(delete, path = "/v1/vms/{name}/snapshots/{id}", tag = "vms",
    params(("name" = String, Path, description = "VM name"), ("id" = String, Path, description = "Snapshot id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such snapshot", body = ApiError),
        (status = 409, description = "The VM is not stopped (`vm_busy`)", body = ApiError),
    ))]
async fn delete_snapshot(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Response {
    if !kiln_spec::valid_name(&name) || !snapshot_id(&id) {
        return crate::snapshots::SnapshotError::NotFound.into_response();
    }
    match crate::snapshots::delete(&d, &name, &id).await {
        Ok(()) => {
            d.machines.log().info(Some(&name), "快照：已删除一个");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Earlier versions of a VM's configuration, newest first, at most 50.
#[utoipa::path(get, path = "/v1/vms/{name}/history", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses((status = 200, description = "Saved versions; empty when there are none", body = Vec<ConfigVersion>)))]
async fn vm_history(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    blocking(move || vms::history(&d, &name))
        .await
        .map(Json)
        .into_response_or_error()
}

/// One earlier version with its text.
#[utoipa::path(get, path = "/v1/vms/{name}/history/{id}", tag = "vms",
    params(("name" = String, Path, description = "VM name"), ("id" = String, Path, description = "Version id")),
    responses(
        (status = 200, description = "The version", body = ConfigVersionText),
        (status = 404, description = "No such version", body = ApiError),
    ))]
async fn vm_history_version(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Response {
    blocking(move || vms::history_version(&d, &name, &id))
        .await
        .map(Json)
        .into_response_or_error()
}

/// Applies field edits to a configuration's text, keeping comments and
/// layout, and parses the result; for form editing. With no edits it only
/// parses. Nothing is stored.
#[utoipa::path(post, path = "/v1/edit", tag = "vms",
    request_body = EditRequest,
    responses(
        (status = 200, description = "The edited text; `issues` when it is not a valid configuration", body = EditedText),
        (status = 422, description = "The starting text is not TOML, or a path does not fit it", body = ApiError),
    ))]
async fn edit_text(Json(req): Json<EditRequest>) -> Response {
    match kiln_spec::edit_text(&req.text, &req.edits) {
        Ok(text) => {
            let (spec, issues) = match kiln_spec::parse(&text) {
                Ok(s) => (Some(s), Vec::new()),
                Err(e) => (None, e.issues),
            };
            Json(EditedText { text, spec, issues }).into_response()
        }
        Err(e) => StoreError::Invalid(e.issues).into_response(),
    }
}

/// `host.toml`: its text, the parsed settings and kilnd's own `--qemu`.
#[utoipa::path(get, path = "/v1/host/config", tag = "host",
    responses((status = 200, description = "The file, or a minimal one when it does not exist", body = HostConfigDocument)))]
async fn get_host_config(State(d): State<Arc<Daemon>>) -> Response {
    blocking(move || crate::hostconf::read(&d))
        .await
        .map(Json)
        .into_response_or_error()
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct HostConfigParams {
    /// Only replace this revision: refuse with 409 `config_changed` when
    /// the file changed since.
    revision: Option<String>,
}

/// Saves `host.toml` as written, after checking it. Running VMs keep their
/// plans; the settings apply to plans made from now on.
#[utoipa::path(put, path = "/v1/host/config", tag = "host",
    params(HostConfigParams),
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "Stored", body = HostConfigDocument),
        (status = 409, description = "Changed since `revision`; nothing stored", body = ApiError),
        (status = 422, description = "Not valid; nothing stored", body = ApiError),
    ))]
async fn put_host_config(
    State(d): State<Arc<Daemon>>,
    Query(p): Query<HostConfigParams>,
    body: String,
) -> Response {
    let d2 = d.clone();
    match blocking(move || crate::hostconf::write(&d2, &body, p.revision.as_deref())).await {
        Ok(doc) => {
            d.machines.log().info(None, "设置：已保存 host.toml");
            Json(doc).into_response()
        }
        Err(e) => e.into_response(),
    }
}

/// Applies field edits to a `host.toml` text, keeping comments, and parses
/// the result; for the settings form. Nothing is stored.
#[utoipa::path(post, path = "/v1/host/config/edit", tag = "host",
    request_body = EditRequest,
    responses(
        (status = 200, description = "The edited text; `issues` when it is not valid", body = HostConfigEdited),
        (status = 422, description = "The starting text is not TOML, or a path does not fit it", body = ApiError),
    ))]
async fn edit_host_config(Json(req): Json<EditRequest>) -> Response {
    match kiln_spec::edit_raw(&req.text, &req.edits) {
        Ok(text) => {
            let (config, issues) = crate::hostconf::parse(&text);
            Json(HostConfigEdited {
                text,
                config,
                issues,
            })
            .into_response()
        }
        Err(e) => StoreError::Invalid(e.issues).into_response(),
    }
}

/// The QEMU arguments edits may not change and the flags they may not
/// add, with why: the same lists that bind plan plugins.
#[utoipa::path(get, path = "/v1/qemu/locks", tag = "plan",
    responses((status = 200, description = "The locked arguments and flags", body = QemuLocks)))]
async fn qemu_locks() -> Json<QemuLocks> {
    let list = |l: &[(&str, &str)]| {
        l.iter()
            .map(|(name, why)| Locked {
                name: (*name).into(),
                why: (*why).into(),
            })
            .collect()
    };
    Json(QemuLocks {
        args: list(kiln_plan::PROTECTED_ARGS),
        flags: list(kiln_plan::FORBIDDEN_FLAGS),
    })
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct QemuParams {
    /// The path to check; without it, the QEMU VMs use by default
    /// (host.toml's, else kilnd's `--qemu`).
    binary: Option<String>,
}

/// Whether a path is a QEMU that can be used: an absolute path to an
/// executable file whose `--version` says QEMU. Runs it with `--version`
/// only.
#[utoipa::path(get, path = "/v1/qemu", tag = "host",
    params(QemuParams),
    responses((status = 200, description = "The version, or why it cannot be used", body = QemuCheck)))]
async fn check_qemu(State(d): State<Arc<Daemon>>, Query(p): Query<QemuParams>) -> Response {
    use std::os::unix::fs::PermissionsExt;
    let binary = match p
        .binary
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty())
    {
        Some(b) => b,
        None => {
            let d2 = d.clone();
            tokio::task::spawn_blocking(move || d2.default_qemu())
                .await
                .expect("reading host.toml panicked")
        }
    };
    let answer = |version: Option<String>, problem: Option<String>| {
        Json(QemuCheck {
            binary: binary.clone(),
            version,
            problem,
        })
        .into_response()
    };
    if !binary.starts_with('/') {
        return answer(None, Some("要写完整路径，从 / 开始".into()));
    }
    match std::fs::metadata(&binary) {
        Err(_) => return answer(None, Some("这个路径上没有文件".into())),
        Ok(m) if !m.is_file() => return answer(None, Some("这不是一个文件".into())),
        Ok(m) if m.permissions().mode() & 0o111 == 0 => {
            return answer(None, Some("文件不能执行（没有 x 权限）".into()));
        }
        Ok(_) => {}
    }
    let out = tokio::process::Command::new(&binary)
        .arg("--version")
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(5), out).await {
        Ok(Ok(o)) if o.status.success() => {
            let first = String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if first.contains("QEMU emulator version") {
                answer(Some(first), None)
            } else {
                answer(None, Some(format!("--version 的输出不像 QEMU：{first}")))
            }
        }
        Ok(Ok(o)) => answer(
            None,
            Some(format!(
                "--version 失败：{}",
                String::from_utf8_lossy(&o.stderr).trim()
            )),
        ),
        Ok(Err(e)) => answer(None, Some(format!("运行不了：{e}"))),
        Err(_) => answer(None, Some("--version 5 秒内没有结束".into())),
    }
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DirParams {
    /// An absolute path; without it, the default directory for new disk
    /// images when it exists, else `/`.
    path: Option<String>,
}

/// One directory of the host: names, kinds and sizes, for picking disk
/// images and ISOs. Any directory may be listed. Symbolic links count as
/// what they point to; at most 5000 entries.
#[utoipa::path(get, path = "/v1/fs", tag = "host",
    params(DirParams),
    responses(
        (status = 200, description = "The directory", body = DirListing),
        (status = 404, description = "Nothing at that path", body = ApiError),
        (status = 422, description = "Not an absolute path, or not a directory", body = ApiError),
        (status = 500, description = "The directory could not be read", body = ApiError),
    ))]
async fn list_dir(State(d): State<Arc<Daemon>>, Query(p): Query<DirParams>) -> Response {
    use crate::browse::BrowseError;
    let path = p.path.unwrap_or_else(|| {
        let dir = crate::disks::default_dir(&d);
        if dir.is_dir() {
            dir.display().to_string()
        } else {
            "/".into()
        }
    });
    let root = d.host_root.clone();
    let listed = tokio::task::spawn_blocking(move || crate::browse::list(&path, &root))
        .await
        .expect("listing a directory panicked");
    match listed {
        Ok(l) => Json(l).into_response(),
        Err(e @ BrowseError::NotFound(_)) => {
            error(StatusCode::NOT_FOUND, "not_found", e.to_string())
        }
        Err(e @ (BrowseError::NotAbsolute(_) | BrowseError::NotDir(_))) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_a_directory",
            e.to_string(),
        ),
        Err(e @ BrowseError::Unreadable(..)) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unreadable",
            e.to_string(),
        ),
    }
}

/// Where new disk images go by default, and the free space there.
#[utoipa::path(get, path = "/v1/disks", tag = "vms",
    responses((status = 200, description = "The default directory", body = DiskStorage)))]
async fn disk_storage(State(d): State<Arc<Daemon>>) -> Response {
    let d2 = d.clone();
    Json(
        tokio::task::spawn_blocking(move || crate::disks::storage(&d2))
            .await
            .expect("storage probe panicked"),
    )
    .into_response()
}

/// Creates an empty qcow2 disk image with qemu-img. Never overwrites: the
/// path must be free. The default directory (`<state_dir>/disks`) is made
/// when missing; any other directory must exist.
#[utoipa::path(post, path = "/v1/disks", tag = "vms",
    request_body = NewDisk,
    responses(
        (status = 200, description = "Created", body = CreatedDisk),
        (status = 409, description = "Something is at that path already", body = ApiError),
        (status = 422, description = "Not an image Kiln makes: path or size", body = ApiError),
        (status = 500, description = "qemu-img failed", body = ApiError),
    ))]
async fn create_disk(State(d): State<Arc<Daemon>>, Json(req): Json<NewDisk>) -> Response {
    use crate::disks::DiskError;
    match crate::disks::create(&d, &req).await {
        Ok(made) => {
            d.machines.log().info(
                None,
                format!(
                    "建了磁盘镜像 {}（{}）",
                    made.path,
                    kiln_spec::MemSize::from_mib(made.size_mib)
                ),
            );
            Json(made).into_response()
        }
        Err(e @ DiskError::Bad(_)) => {
            error(StatusCode::UNPROCESSABLE_ENTITY, "bad_disk", e.to_string())
        }
        Err(e @ DiskError::Exists(_)) => error(StatusCode::CONFLICT, "disk_exists", e.to_string()),
        Err(e @ DiskError::Failed(_)) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "disk_create_failed",
            e.to_string(),
        ),
    }
}

/// The start plan for a stored VM, with its plugins applied.
#[utoipa::path(get, path = "/v1/vms/{name}/plan", tag = "plan",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "The plan; `ok` is false when it has errors", body = Plan),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 422, description = "The configuration is not valid", body = ApiError),
    ))]
async fn vm_plan(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let d2 = d.clone();
    let doc = match blocking(move || vms::read(&d2, &name)).await {
        Ok(doc) => doc,
        Err(e) => return e.into_response(),
    };
    match doc.spec {
        Some(spec) => Json(make_plan(&d, &spec, None, None).await).into_response(),
        None => StoreError::Invalid(doc.issues).into_response(),
    }
}

/// The plan a start with these one-time changes would use, to check them
/// before starting.
#[utoipa::path(post, path = "/v1/vms/{name}/plan", tag = "plan",
    params(("name" = String, Path, description = "VM name")),
    request_body = StartOptions,
    responses(
        (status = 200, description = "The plan; `ok` is false when it has errors", body = Plan),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 422, description = "The configuration or the changes are not valid", body = ApiError),
    ))]
async fn preview_start(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(once): Json<StartOptions>,
) -> Response {
    if let Some(r) = bad_start_options(&once) {
        return r;
    }
    let d2 = d.clone();
    let doc = match blocking(move || vms::read(&d2, &name)).await {
        Ok(doc) => doc,
        Err(e) => return e.into_response(),
    };
    match doc.spec {
        Some(spec) => Json(make_plan(&d, &spec, None, Some(once)).await).into_response(),
        None => StoreError::Invalid(doc.issues).into_response(),
    }
}

fn bad_start_options(once: &StartOptions) -> Option<Response> {
    let issues = once.issues();
    (!issues.is_empty()).then(|| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(
                ApiError::new(
                    "invalid_start_options",
                    "the one-time changes are not valid",
                )
                .with_issues(issues),
            ),
        )
            .into_response()
    })
}

/// The plan for a configuration that is not stored, e.g. to preview an edit.
#[utoipa::path(post, path = "/v1/plan", tag = "plan",
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "The plan; `ok` is false when it has errors", body = Plan),
        (status = 422, description = "The configuration is not valid", body = ApiError),
    ))]
async fn plan_text(State(d): State<Arc<Daemon>>, body: String) -> Response {
    match kiln_spec::parse(&body) {
        Ok(spec) => Json(make_plan(&d, &spec, None, None).await).into_response(),
        Err(e) => StoreError::Invalid(e.issues).into_response(),
    }
}

/// Whether a VM runs, with its process and placement while it does.
#[utoipa::path(get, path = "/v1/vms/{name}/status", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Its state", body = VmStatus),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
async fn vm_status(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    if let Some(m) = d.machines.get(&name) {
        return Json(status_of(&m)).into_response();
    }
    let d2 = d.clone();
    let name2 = name.clone();
    match blocking(move || vms::read(&d2, &name2)).await {
        Ok(_) => Json(VmStatus {
            state: d.machines.state(&name),
            vm: name,
            pid: None,
            placement: None,
            uptime_secs: None,
        })
        .into_response(),
        Err(e) => e.into_response(),
    }
}

fn status_of(m: &Machine) -> VmStatus {
    VmStatus {
        vm: m.name.clone(),
        state: m.state(),
        pid: Some(m.pid),
        placement: Some(m.placement()),
        uptime_secs: crate::machines::running_secs(nix::unistd::Pid::from_raw(m.pid)),
    }
}

/// How often a start plans again when another VM took its CPUs meanwhile.
const START_ATTEMPTS: usize = 3;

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
async fn start_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let once: Option<StartOptions> = if body.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        match serde_json::from_slice(&body) {
            Ok(o) => Some(o),
            Err(e) => return error(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        }
    };
    if let Some(r) = once.as_ref().and_then(bad_start_options) {
        return r;
    }
    let once = once.filter(|o| !o.is_empty());
    let vm = name.clone();
    let d2 = d.clone();
    let doc = match blocking(move || vms::read(&d2, &name)).await {
        Ok(doc) => doc,
        Err(e) => return e.into_response(),
    };
    let Some(spec) = doc.spec else {
        return StoreError::Invalid(doc.issues).into_response();
    };
    let mut last = None;
    for _ in 0..START_ATTEMPTS {
        let plan = make_plan(&d, &spec, None, once.clone()).await;
        match d.machines.start_with(&plan, Some(&spec)).await {
            Ok(m) => {
                if let Some(o) = &once {
                    d.machines.log().info(Some(&vm), describe_once(o));
                }
                return Json(status_of(&m)).into_response();
            }
            // Another VM took the planned CPUs between planning and
            // starting: plan again with what is held now.
            Err(StartError::CpuClash(e)) => last = Some(e),
            Err(e) => return start_error(e),
        }
    }
    start_error(StartError::CpuClash(last.unwrap_or_default()))
}

fn start_error(e: StartError) -> Response {
    let (status, code) = match &e {
        StartError::Running(_) => (StatusCode::CONFLICT, "already_running"),
        StartError::CpuClash(_) => (StatusCode::CONFLICT, "cpu_clash"),
        StartError::NotStartable(_) => (StatusCode::UNPROCESSABLE_ENTITY, "not_startable"),
        StartError::HostClash(_) => (StatusCode::CONFLICT, "host_change_clash"),
        StartError::Failed(_) => (StatusCode::INTERNAL_SERVER_ERROR, "start_failed"),
        StartError::Busy(_) => (StatusCode::CONFLICT, "vm_busy"),
    };
    error(status, code, e.to_string())
}

/// The running VM `name`, or a 409 answer.
fn running(d: &Daemon, name: &str) -> Result<Arc<Machine>, Response> {
    d.machines.get(name).ok_or_else(|| {
        error(
            StatusCode::CONFLICT,
            "vm_not_running",
            format!("虚拟机 {name} 没有在运行"),
        )
    })
}

fn failed(e: String) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, "qmp_error", e)
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ShutdownParams {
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
async fn shutdown_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(params): Query<ShutdownParams>,
) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let grace = match params.timeout {
        Some(secs) => Duration::from_secs(secs),
        None => d
            .host_config()
            .map(|c| c.shutdown.timeout.0)
            .unwrap_or_else(|_| kiln_spec::ShutdownTimeout::default().0),
    };
    d.machines.log().info(Some(&name), "关机：按下电源键");
    match m.shutdown(grace).await {
        Ok(how) => {
            if how == kiln_api::Stopped::Forced {
                d.machines
                    .log()
                    .warn(Some(&name), "客户机在限定时间内没有关机，已强制停止");
            }
            Json(StopResult { vm: name, how }).into_response()
        }
        Err(e) => failed(e),
    }
}

/// Stops QEMU at once, without asking the guest: like pulling the plug.
#[utoipa::path(post, path = "/v1/vms/{name}/stop", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Stopped", body = StopResult),
        (status = 409, description = "Not running", body = ApiError),
    ))]
async fn stop_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    d.machines.log().warn(Some(&name), "强制停止");
    match m.force_stop().await {
        Ok(how) => Json(StopResult { vm: name, how }).into_response(),
        Err(e) => failed(e),
    }
}

/// Resets the guest, like the reset button.
#[utoipa::path(post, path = "/v1/vms/{name}/reset", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Reset", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
    ))]
async fn reset_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match m.reset().await {
        Ok(()) => {
            d.machines.log().warn(Some(&name), "重启（复位）");
            Json(status_of(&m)).into_response()
        }
        Err(e) => failed(e),
    }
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
async fn adjust_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(req): Json<AdjustRequest>,
) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let stored = {
        let (d2, n) = (d.clone(), name.clone());
        blocking(move || vms::read(&d2, &n)).await
    };
    // The configuration it runs with; a VM started by an older kilnd only
    // has the stored one.
    let base = match (m.spec(), &stored) {
        (Some(s), _) => s,
        (None, Ok(doc)) if doc.spec.is_some() => doc.spec.clone().unwrap(),
        (None, Ok(doc)) => return StoreError::Invalid(doc.issues.clone()).into_response(),
        (None, Err(_)) => return stored.err().unwrap().into_response(),
    };
    let spec = match req.changes.apply(&base) {
        Ok(s) => s,
        Err(e) => return StoreError::Invalid(e.issues).into_response(),
    };
    // Check the file can take the changes before changing anything.
    let text = if req.save {
        let doc = match stored {
            Ok(doc) => doc,
            Err(e) => return e.into_response(),
        };
        match req.changes.write_into(&doc.text) {
            Ok(t) => Some(t),
            Err(e) => return StoreError::Invalid(e.issues).into_response(),
        }
    } else {
        None
    };

    let mut result = None;
    for _ in 0..START_ATTEMPTS {
        let plan = make_plan(&d, &spec, Some(m.placement()), None).await;
        match d.machines.adjust(&plan, Some(&spec)).await {
            // Another VM took the planned CPUs meanwhile: plan again.
            Err(AdjustError::CpuClash(e)) => result = Some(Err(AdjustError::CpuClash(e))),
            r => {
                result = Some(r.map(|a| (a, plan)));
                break;
            }
        }
    }
    let (adjusted, plan) = match result.expect("at least one attempt") {
        Ok(r) => r,
        Err(e) => {
            let (status, code) = match &e {
                AdjustError::NotRunning(_) => (StatusCode::CONFLICT, "vm_not_running"),
                AdjustError::NeedsRestart(_) => (StatusCode::CONFLICT, "restart_needed"),
                AdjustError::NotStartable(_) => (StatusCode::UNPROCESSABLE_ENTITY, "not_startable"),
                AdjustError::CpuClash(_) => (StatusCode::CONFLICT, "cpu_clash"),
                AdjustError::HostClash(_) => (StatusCode::CONFLICT, "host_change_clash"),
                AdjustError::Failed(_) => (StatusCode::INTERNAL_SERVER_ERROR, "adjust_failed"),
            };
            d.machines
                .log()
                .warn(Some(&name), format!("运行中调整没有生效：{e}"));
            return error(status, code, e.to_string());
        }
    };
    let saved = match text {
        Some(t) => {
            let n = name.clone();
            let d2 = d.clone();
            match blocking(move || vms::write(&d2, &n, &t)).await {
                Ok(_) => true,
                Err(e) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "save_failed",
                        format!("改动已经生效，但没能写进配置文件：{}", store_message(&e)),
                    );
                }
            }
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
    Json(Adjusted {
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
    })
    .into_response()
}

fn store_message(e: &StoreError) -> String {
    match e {
        StoreError::NotFound => "配置文件不见了".into(),
        StoreError::Invalid(issues) => issues
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；"),
        StoreError::Io(e) => e.to_string(),
        other => other.to_string(),
    }
}

/// How long pause and resume wait for QEMU to confirm.
const CONFIRM: Duration = Duration::from_secs(5);

/// Pauses the guest; its memory stays, it does not run.
#[utoipa::path(post, path = "/v1/vms/{name}/pause", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Paused", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
    ))]
async fn pause_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match m.pause().await {
        Ok(()) => {
            m.wait_state(VmState::Paused, CONFIRM).await;
            Json(status_of(&m)).into_response()
        }
        Err(e) => failed(e),
    }
}

/// Lets a paused guest run again.
#[utoipa::path(post, path = "/v1/vms/{name}/resume", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Running", body = VmStatus),
        (status = 409, description = "Not running", body = ApiError),
    ))]
async fn resume_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match m.resume().await {
        Ok(()) => {
            m.wait_state(VmState::Running, CONFIRM).await;
            Json(status_of(&m)).into_response()
        }
        Err(e) => failed(e),
    }
}

/// USB devices plugged into a running VM, from its configuration or later.
#[utoipa::path(get, path = "/v1/vms/{name}/usb", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "The devices", body = Vec<UsbAttached>),
        (status = 409, description = "Not running", body = ApiError),
    ))]
async fn list_usb(State(d): State<Arc<Daemon>>, Path(name): Path<String>) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match m.usb_list().await {
        Ok(list) => Json(list).into_response(),
        Err(e) => failed(e),
    }
}

/// Plugs a host USB device into a running VM, for this run only.
#[utoipa::path(post, path = "/v1/vms/{name}/usb", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    request_body = UsbAttachRequest,
    responses(
        (status = 200, description = "Plugged in", body = UsbAttached),
        (status = 400, description = "Neither bus and address nor vendor and product", body = ApiError),
        (status = 404, description = "No such device on the host", body = ApiError),
        (status = 409, description = "Not running, already plugged in, or the IDs match several devices", body = ApiError),
    ))]
async fn attach_usb(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(req): Json<UsbAttachRequest>,
) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let host = probe(&d).await;
    let target = match usb_target(&req, &host) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let id = match m.usb_attach(target).await {
        Ok(id) => id,
        Err(e) if e.contains("已经接入") => {
            return error(StatusCode::CONFLICT, "usb_attached", e);
        }
        Err(e) => return failed(e),
    };
    match m.usb_list().await {
        Ok(list) => match list.into_iter().find(|u| u.id == id) {
            Some(u) => {
                d.machines.log().info(
                    Some(&name),
                    match (&u.vendor, &u.product) {
                        (Some(v), Some(p)) => format!("接入 USB 设备 {v}:{p}（{}）", u.id),
                        _ => format!("接入 USB 设备 {}", u.id),
                    },
                );
                Json(u).into_response()
            }
            None => failed(format!("USB 设备 {id} 接入后没有出现")),
        },
        Err(e) => failed(e),
    }
}

/// Which host device a request means.
fn usb_target(req: &UsbAttachRequest, host: &HostInfo) -> Result<UsbTarget, Response> {
    let bad = || {
        error(
            StatusCode::BAD_REQUEST,
            "bad_usb_request",
            "写总线和地址（bus、addr），或者厂商和产品 ID（vendor、product），二选一",
        )
    };
    match (req.bus, req.addr, &req.vendor, &req.product) {
        (Some(bus), Some(addr), None, None) => {
            if !host.usb.iter().any(|u| u.bus == bus && u.device == addr) {
                return Err(error(
                    StatusCode::NOT_FOUND,
                    "usb_not_found",
                    format!("宿主机上没有总线 {bus} 地址 {addr} 的 USB 设备"),
                ));
            }
            Ok(UsbTarget::Address { bus, addr })
        }
        (None, None, Some(v), Some(p)) => {
            let (Some(vendor), Some(product)) = (
                kiln_spec::normalize_usb_id(v),
                kiln_spec::normalize_usb_id(p),
            ) else {
                return Err(bad());
            };
            let matches: Vec<_> = host
                .usb
                .iter()
                .filter(|u| u.vendor == vendor && u.product == product)
                .collect();
            match matches.as_slice() {
                [] => Err(error(
                    StatusCode::NOT_FOUND,
                    "usb_not_found",
                    format!("宿主机上没有插着 {vendor}:{product} 的 USB 设备"),
                )),
                [_] => Ok(UsbTarget::Ids {
                    vendor: u16::from_str_radix(&vendor[2..], 16).map_err(|_| bad())?,
                    product: u16::from_str_radix(&product[2..], 16).map_err(|_| bad())?,
                }),
                several => {
                    let at: Vec<_> = several
                        .iter()
                        .map(|u| format!("总线 {} 地址 {}", u.bus, u.device))
                        .collect();
                    Err(error(
                        StatusCode::CONFLICT,
                        "usb_ambiguous",
                        format!(
                            "宿主机上有 {} 个 {vendor}:{product}（{}），请按总线和地址指定",
                            several.len(),
                            at.join("、")
                        ),
                    ))
                }
            }
        }
        _ => Err(bad()),
    }
}

/// Unplugs a USB device from a running VM and waits until it is gone;
/// returns the devices left.
#[utoipa::path(delete, path = "/v1/vms/{name}/usb/{id}", tag = "machines",
    params(
        ("name" = String, Path, description = "VM name"),
        ("id" = String, Path, description = "Device ID, from the list"),
    ),
    responses(
        (status = 200, description = "Removed; the devices left", body = Vec<UsbAttached>),
        (status = 404, description = "No USB device with that ID", body = ApiError),
        (status = 409, description = "Not running", body = ApiError),
    ))]
async fn detach_usb(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Response {
    let m = match running(&d, &name) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match m.usb_detach(&id).await {
        Ok(()) => {
            d.machines
                .log()
                .info(Some(&name), format!("拔出 USB 设备 {id}"));
            match m.usb_list().await {
                Ok(list) => Json(list).into_response(),
                Err(e) => failed(e),
            }
        }
        Err(e) if e.starts_with("没有 ID") => error(StatusCode::NOT_FOUND, "usb_not_found", e),
        Err(e) => failed(e),
    }
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct VncParams {
    /// Take over keyboard and mouse; only when the VM's configuration has
    /// `display.input = true`.
    #[serde(default)]
    control: bool,
}

/// The VM's remote screen as a raw RFB stream: send `Connection: upgrade`
/// and `Upgrade: kiln-vnc`; after `101` the connection carries VNC. The
/// picture always passes; keyboard, pointer, clipboard and resolution
/// changes from the viewer are dropped unless `control` is asked and
/// allowed. The gateway offers it to browsers as a WebSocket.
#[utoipa::path(get, path = "/v1/vms/{name}/vnc", tag = "machines",
    params(("name" = String, Path, description = "VM name"), VncParams),
    responses(
        (status = 101, description = "Switched to RFB"),
        (status = 400, description = "Not an upgrade request", body = ApiError),
        (status = 403, description = "`input_disabled`: control asked, but the configuration does not allow it", body = ApiError),
        (status = 409, description = "`vm_not_running` or `no_display`", body = ApiError),
        (status = 502, description = "`vnc_unavailable`: QEMU's VNC socket did not answer", body = ApiError),
    ))]
async fn vm_vnc(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(p): Query<VncParams>,
    mut req: axum::extract::Request,
) -> Response {
    use axum::http::header;
    let wants = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case(crate::vnc::UPGRADE));
    if !wants {
        return error(
            StatusCode::BAD_REQUEST,
            "upgrade_required",
            "要用 Upgrade: kiln-vnc 连接",
        );
    }
    let Some(m) = d.machines.get(&name) else {
        return error(
            StatusCode::CONFLICT,
            "vm_not_running",
            format!("{name} 没在运行"),
        );
    };
    let Some(socket) = crate::vnc::socket(&m.plan()) else {
        return error(
            StatusCode::CONFLICT,
            "no_display",
            "这台虚拟机没有虚拟显示（display.type = \"none\"），画面在直通的显卡上",
        );
    };
    if p.control {
        let d2 = d.clone();
        let n2 = name.clone();
        let allowed = blocking(move || crate::vms::read(&d2, &n2))
            .await
            .ok()
            .and_then(|doc| doc.spec)
            .is_some_and(|s| s.display.input);
        if !allowed {
            return error(
                StatusCode::FORBIDDEN,
                "input_disabled",
                "这台虚拟机的配置没有允许键鼠输入（display.input），只能看画面",
            );
        }
    }
    let qemu = match tokio::net::UnixStream::connect(&socket).await {
        Ok(s) => s,
        Err(e) => {
            return error(
                StatusCode::BAD_GATEWAY,
                "vnc_unavailable",
                format!("连不上 VNC：{e}"),
            );
        }
    };
    let upgrade = hyper::upgrade::on(&mut req);
    let log = d.clone();
    tokio::spawn(async move {
        let viewer = match upgrade.await {
            Ok(u) => hyper_util::rt::TokioIo::new(u),
            Err(e) => {
                tracing::warn!(error = %e, "VNC upgrade failed");
                return;
            }
        };
        if p.control {
            log.machines
                .log()
                .warn(Some(&name), "远程画面：有人接管了键鼠");
        }
        match crate::vnc::pipe(viewer, qemu, p.control).await {
            Ok(f) if f.dropped > 0 => {
                tracing::debug!(vm = %name, dropped = f.dropped, "VNC viewer input dropped")
            }
            Ok(_) => {}
            Err(e) => tracing::info!(vm = %name, error = %e, "VNC connection ended"),
        }
        if p.control {
            log.machines
                .log()
                .info(Some(&name), "远程画面：键鼠接管结束");
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, crate::vnc::UPGRADE)
        .body(axum::body::Body::empty())
        .expect("a valid response")
}

/// The monitoring samples kept in memory: every 2 seconds, how busy each
/// host CPU was and, per running VM, each vCPU's run time, its wait for a
/// host CPU (host-side steal) and its VM exits, with hints about what looks
/// wrong over the last 30 seconds. New samples come as `stats` events on
/// `GET /v1/events`.
#[utoipa::path(get, path = "/v1/stats", tag = "machines",
    responses((status = 200, description = "The last 10 minutes, oldest first", body = StatsHistory)))]
async fn stats_history(State(d): State<Arc<Daemon>>) -> Json<StatsHistory> {
    Json(d.stats.history())
}

/// State changes as Server-Sent Events: first one `state` event for every
/// VM that is not stopped, then each change as it happens. New entries of
/// the event log come as `log` events with a `LogEntry`, and monitoring
/// samples as `stats` events with a `StatsSample`; clients that only want
/// states skip them.
#[utoipa::path(get, path = "/v1/events", tag = "machines",
    responses((status = 200, description = "`event: state` with a StateChange as data",
        content_type = "text/event-stream", body = StateChange)))]
async fn events(
    State(d): State<Arc<Daemon>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe before taking the snapshot, so no change falls in between.
    let rx = d.machines.subscribe();
    let logs = d.machines.log().subscribe();
    let stats = d.stats.subscribe();
    let initial: VecDeque<StateChange> = d.machines.list().into();
    let closing = d.machines.closing();
    let stream = futures_util::stream::unfold(
        (initial, rx, logs, stats, closing),
        |(mut initial, mut rx, mut logs, mut stats, mut closing)| async move {
            use tokio::sync::broadcast::error::RecvError;
            let event = match initial.pop_front() {
                Some(c) => state_event(&c),
                None => loop {
                    tokio::select! {
                        got = rx.recv() => match got {
                            Ok(c) => break state_event(&c),
                            Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return None,
                        },
                        got = logs.recv() => match got {
                            Ok(e) => break Event::default()
                                .event("log")
                                .json_data(&e)
                                .expect("a log entry serializes"),
                            Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return None,
                        },
                        got = stats.recv() => match got {
                            Ok(s) => break Event::default()
                                .event("stats")
                                .json_data(&s)
                                .expect("a sample serializes"),
                            Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return None,
                        },
                        _ = closing.wait_for(|c| *c) => return None,
                    }
                },
            };
            Some((Ok(event), (initial, rx, logs, stats, closing)))
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::default())
}

fn state_event(change: &StateChange) -> Event {
    Event::default()
        .event("state")
        .json_data(change)
        .expect("a state change serializes")
}

/// Who the host is and how it is doing now: names, uptime, load, memory,
/// QEMU version. Changes from moment to moment; plans do not use it.
#[utoipa::path(get, path = "/v1/host/status", tag = "host",
    responses((status = 200, description = "Host status", body = HostStatus)))]
async fn host_status(State(d): State<Arc<Daemon>>) -> Response {
    let root = d.host_root.clone();
    let mut status = tokio::task::spawn_blocking(move || kiln_hostinfo::probe_status(&root))
        .await
        .expect("host status probe panicked");
    let d2 = d.clone();
    let qemu = tokio::task::spawn_blocking(move || d2.default_qemu())
        .await
        .expect("reading host.toml panicked");
    status.qemu = qemu_version(&qemu).await;
    Json(status).into_response()
}

/// First line of `<qemu> --version`, once per binary.
async fn qemu_version(binary: &str) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    if let Some(v) = CACHE.lock().unwrap().get_or_insert_default().get(binary) {
        return v.clone();
    }
    let out = tokio::process::Command::new(binary)
        .arg("--version")
        .kill_on_drop(true)
        .output();
    let version = match tokio::time::timeout(Duration::from_secs(5), out).await {
        Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty()),
        _ => None,
    };
    CACHE
        .lock()
        .unwrap()
        .get_or_insert_default()
        .insert(binary.to_string(), version.clone());
    version
}

/// Measures how late timers fire on host CPUs (like `cyclictest`), from
/// the host side: one SCHED_FIFO thread per CPU wakes every `interval_us`
/// for `seconds` and records how late it ran, and the interrupts each CPU
/// took meanwhile are counted. CPUs a running VM's vCPUs may use are
/// skipped, so guests are not disturbed. Answers when done; one
/// measurement at a time.
#[utoipa::path(post, path = "/v1/host/bench", tag = "host",
    request_body(content = kiln_api::BenchRequest, description = "What to measure; every field may be left out"),
    responses(
        (status = 200, description = "The measurement", body = kiln_api::BenchResult),
        (status = 409, description = "Another measurement is running (`bench_running`)", body = ApiError),
        (status = 422, description = "Bad settings or no CPU left to measure (`invalid_bench`)", body = ApiError),
    ))]
async fn host_bench(State(d): State<Arc<Daemon>>, body: axum::body::Bytes) -> Response {
    let req: kiln_api::BenchRequest = if body.is_empty() {
        kiln_api::BenchRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_bench",
                    format!("请求体读不懂：{e}"),
                );
            }
        }
    };
    let Ok(_running) = d.bench.clone().try_lock_owned() else {
        return error(
            StatusCode::CONFLICT,
            "bench_running",
            "已经有一次测量在进行，等它结束再测",
        );
    };
    let host = probe(&d).await;
    let online: Vec<u32> = host
        .cpu
        .cpus
        .iter()
        .filter(|c| c.online)
        .map(|c| c.id)
        .collect();
    let mut busy = std::collections::BTreeMap::new();
    for m in d.machines.up() {
        let p = m.placement();
        let cpus: Vec<u32> = match p.mode {
            kiln_plan::PinMode::None => online.clone(),
            kiln_plan::PinMode::Shared => p
                .pool
                .map(|c| c.cpus().to_vec())
                .unwrap_or_else(|| online.clone()),
            _ if !p.vcpus.is_empty() => p.vcpus.clone(),
            _ => p
                .held
                .map(|c| c.cpus().to_vec())
                .unwrap_or_else(|| online.clone()),
        };
        for cpu in cpus {
            busy.entry(cpu)
                .or_insert_with(|| format!("虚拟机 {} 的 vCPU 可以跑在这个核上", m.name));
        }
    }
    let (settings, skipped) = match crate::bench::settings(&req, &online, &busy) {
        Ok(s) => s,
        Err(e) => return error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_bench", e),
    };
    let root = d.host_root.clone();
    let result = tokio::task::spawn_blocking(move || crate::bench::run(&settings, &root, skipped))
        .await
        .expect("bench panicked");
    Json(result).into_response()
}

/// The host changes in effect for running VMs, from their undo journals:
/// what was changed and what stopping the VMs puts back.
#[utoipa::path(get, path = "/v1/host/changes", tag = "host",
    responses((status = 200, description = "Changes in effect, by owner", body = Vec<HostChangeGroup>)))]
async fn host_changes(State(d): State<Arc<Daemon>>) -> Response {
    let machines = d.machines.clone();
    let groups = tokio::task::spawn_blocking(move || machines.host_changes())
        .await
        .expect("host changes snapshot panicked");
    Json(groups).into_response()
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct LogParams {
    /// Only entries about this VM.
    vm: Option<String>,
    /// At most this many, the newest; default 200.
    limit: Option<usize>,
}

/// kilnd's event log since it started, oldest first: state changes, host
/// changes, power operations, adjustments, USB devices. Kept in memory,
/// the newest 1000 entries.
#[utoipa::path(get, path = "/v1/log", tag = "host",
    params(LogParams),
    responses((status = 200, description = "Entries, oldest first", body = Vec<LogEntry>)))]
async fn event_log(State(d): State<Arc<Daemon>>, Query(p): Query<LogParams>) -> Response {
    Json(
        d.machines
            .log()
            .recent(p.vm.as_deref(), p.limit.unwrap_or(200)),
    )
    .into_response()
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct AuditParams {
    /// Only requests about this VM.
    vm: Option<String>,
    /// At most this many, the newest; default 200, at most 5000.
    limit: Option<usize>,
}

/// kilnd's audit log, newest first: every request that changed something,
/// every remote-screen connection and every refused caller, with who sent
/// it (uid from the socket) and what kilnd answered. Kept on disk across
/// restarts (`--audit-log`).
#[utoipa::path(get, path = "/v1/audit", tag = "host",
    params(AuditParams),
    responses(
        (status = 200, description = "Records, newest first", body = Vec<kiln_api::AuditEntry>),
        (status = 500, description = "The audit file cannot be read", body = ApiError),
    ))]
async fn audit_log(State(d): State<Arc<Daemon>>, Query(p): Query<AuditParams>) -> Response {
    let limit = p.limit.unwrap_or(200).min(5000);
    let read = tokio::task::spawn_blocking(move || {
        d.audit
            .recent(p.vm.as_deref(), limit)
            .map_err(|e| format!("读不了审计日志：{e}"))
    })
    .await
    .expect("reading the audit log panicked");
    match read {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "audit_unreadable", e),
    }
}

async fn probe(d: &Daemon) -> HostInfo {
    let root = d.host_root.clone();
    tokio::task::spawn_blocking(move || kiln_hostinfo::probe(&root))
        .await
        .expect("host probe panicked")
}

/// Plans `spec`; `current` is where the VM runs now when it is being
/// adjusted.
/// For the event log: what a start changed for itself.
fn describe_once(o: &StartOptions) -> String {
    let mut parts = Vec::new();
    if !o.args.is_empty() {
        let edits: Vec<String> = o
            .args
            .iter()
            .map(|e| serde_json::to_string(e).unwrap_or_default())
            .collect();
        parts.push(format!("临时改了 QEMU 参数 {}", edits.join(" ")));
    }
    if !o.skip_plugins.is_empty() {
        parts.push(format!("不跑插件 {}", o.skip_plugins.join("、")));
    }
    format!("这次启动{}（没写进配置）", parts.join("；"))
}

/// Plans `spec` and runs its plugins. `once` holds changes for one start,
/// applied between the configuration's own edits and the plugins.
async fn make_plan(
    d: &Daemon,
    spec: &kiln_spec::VmSpec,
    current: Option<kiln_plan::Placement>,
    once: Option<StartOptions>,
) -> Plan {
    let host = probe(d).await;
    let (runner, spec) = (d.plugin_runner(), spec.clone());
    let mut ctx = d.plan.clone();
    ctx.held = d.machines.held();
    ctx.current = current;
    let host_config = d.host_config();
    tokio::task::spawn_blocking(move || {
        if let Ok(config) = &host_config {
            ctx.host_config = config.clone();
        }
        let mut plan = kiln_plan::plan(&spec, &host, &ctx);
        if let Some(tz) = plan.qemu.timezone.clone()
            && !std::path::Path::new("/usr/share/zoneinfo")
                .join(&tz)
                .is_file()
        {
            plan.reject(
                "clock.timezone_unknown",
                format!("宿主机上没有时区 {tz}（/usr/share/zoneinfo/{tz}），QEMU 会悄悄改用 UTC"),
            );
        }
        if let Err(e) = host_config {
            plan.reject("host.invalid_config", format!("host.toml 有错误：{e}"));
        }
        if let Some(o) = once {
            kiln_plan::apply_arg_edits(&mut plan, &o.args, kiln_plan::SOURCE_ONCE);
            kiln_plan::skip_plugins(&mut plan, &o.skip_plugins);
        }
        runner.apply_all(&spec, &host, &mut plan);
        plan
    })
    .await
    .expect("planning panicked")
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    tokio::task::spawn_blocking(f)
        .await
        .expect("blocking task panicked")
}

impl IntoResponse for StoreError {
    fn into_response(self) -> Response {
        match self {
            StoreError::NotFound => error(StatusCode::NOT_FOUND, "vm_not_found", "no such VM"),
            StoreError::Invalid(issues) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(
                    ApiError::new("invalid_config", "the configuration is not valid")
                        .with_issues(issues),
                ),
            )
                .into_response(),
            StoreError::Io(e) => {
                tracing::error!(error = %e, "configuration storage");
                error(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
            }
            e @ StoreError::Exists => error(StatusCode::CONFLICT, "vm_exists", e.to_string()),
            e @ StoreError::Changed => error(StatusCode::CONFLICT, "config_changed", e.to_string()),
            e @ StoreError::Running => error(StatusCode::CONFLICT, "vm_running", e.to_string()),
        }
    }
}

trait IntoResponseOrError {
    fn into_response_or_error(self) -> Response;
}

impl<T: IntoResponse> IntoResponseOrError for Result<T, StoreError> {
    fn into_response_or_error(self) -> Response {
        match self {
            Ok(v) => v.into_response(),
            Err(e) => e.into_response(),
        }
    }
}

/// Axum answers a path, query or body it cannot read (and a wrong method)
/// in plain text; turn every error response that is not already an
/// [`ApiError`] into one, so clients only ever see one error format.
async fn uniform_errors(req: Request, next: Next) -> Response {
    use axum::http::header;
    let res = next.run(req).await;
    let status = res.status();
    if !(status.is_client_error() || status.is_server_error()) {
        return res;
    }
    let is_json = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if is_json {
        return res;
    }
    let (parts, body) = res.into_parts();
    let text = axum::body::to_bytes(body, 64 * 1024)
        .await
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .unwrap_or_default();
    let code = match status {
        StatusCode::BAD_REQUEST => "bad_request",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
        StatusCode::UNPROCESSABLE_ENTITY => "invalid_body",
        StatusCode::PAYLOAD_TOO_LARGE => "body_too_large",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        _ => "error",
    };
    let message = if text.is_empty() {
        status.canonical_reason().unwrap_or("error").to_string()
    } else {
        text
    };
    let mut out = error(status, code, message);
    if let Some(allow) = parts.headers.get(header::ALLOW) {
        out.headers_mut().insert(header::ALLOW, allow.clone());
    }
    out
}

async fn not_found(req: Request) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("no route for {} {}", req.method(), req.uri().path()),
    )
}

pub(crate) fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(ApiError::new(code, message))).into_response()
}
