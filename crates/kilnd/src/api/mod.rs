//! HTTP routes served on the daemon socket, and their OpenAPI description.
//! One module per resource; [`error`] turns domain errors into answers.

use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, FromRequest, Request};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use kiln_api::{ApiError, ErrorCode, HostInfo};
use serde::de::DeserializeOwned;
use utoipa::OpenApi;

use crate::daemon::Daemon;
use crate::listener::PeerInfo;

mod error;
mod files;
mod host;
mod logs;
mod machines;
mod plan;
mod snapshots;
mod system;
mod usb;
mod vms;
mod vnc;

pub use error::{Answer, Failure};
pub(crate) use machines::start;

/// The daemon's OpenAPI document. `api/openapi.json` is generated from it.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Kiln daemon API",
        description = "Served by kilnd on its Unix socket; the web gateway exposes it under /api."
    ),
    paths(
        system::health, system::version, system::whoami,
        host::host, host::host_advice, host::host_status, host::host_changes,
        system::event_log, system::audit_log, host::host_bench,
        vms::list_vms, vms::get_vm, vms::put_vm, vms::delete_vm, vms::vm_history,
        vms::vm_history_version, vms::edit_text,
        files::disk_storage, files::create_disk,
        host::get_host_config, host::put_host_config, host::edit_host_config,
        host::check_qemu, plan::qemu_locks, files::list_dir, system::stats_history,
        vnc::vm_vnc, host::host_cpus,
        snapshots::list_snapshots, snapshots::take_snapshot, snapshots::revert_snapshot,
        snapshots::delete_snapshot,
        plan::vm_plan, plan::preview_start, plan::plan_text,
        machines::vm_status, machines::start_vm, machines::shutdown_vm, machines::stop_vm,
        machines::reset_vm, machines::pause_vm, machines::resume_vm, machines::adjust_vm,
        usb::list_usb, usb::attach_usb, usb::detach_usb, system::events,
        logs::list_logs, logs::read_log
    ),
    components(schemas(ApiError, ErrorCode)),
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
        .route("/v1/health", get(system::health))
        .route("/v1/version", get(system::version))
        .route("/v1/whoami", get(system::whoami))
        .route("/v1/log", get(system::event_log))
        .route("/v1/audit", get(system::audit_log))
        .route("/v1/stats", get(system::stats_history))
        .route("/v1/events", get(system::events))
        .route("/v1/host", get(host::host))
        .route("/v1/host/advice", get(host::host_advice))
        .route("/v1/host/status", get(host::host_status))
        .route("/v1/host/changes", get(host::host_changes))
        .route("/v1/host/bench", post(host::host_bench))
        .route("/v1/host/cpus", get(host::host_cpus))
        .route(
            "/v1/host/config",
            get(host::get_host_config).put(host::put_host_config),
        )
        .route("/v1/host/config/edit", post(host::edit_host_config))
        .route("/v1/qemu", get(host::check_qemu))
        .route("/v1/qemu/locks", get(plan::qemu_locks))
        .route("/v1/vms", get(vms::list_vms))
        .route(
            "/v1/vms/{name}",
            get(vms::get_vm).put(vms::put_vm).delete(vms::delete_vm),
        )
        .route("/v1/vms/{name}/history", get(vms::vm_history))
        .route("/v1/vms/{name}/logs", get(logs::list_logs))
        .route("/v1/vms/{name}/logs/{run}/{process}", get(logs::read_log))
        .route("/v1/vms/{name}/history/{id}", get(vms::vm_history_version))
        .route("/v1/edit", post(vms::edit_text))
        .route(
            "/v1/vms/{name}/snapshots",
            get(snapshots::list_snapshots).post(snapshots::take_snapshot),
        )
        .route(
            "/v1/vms/{name}/snapshots/{id}",
            delete(snapshots::delete_snapshot),
        )
        .route(
            "/v1/vms/{name}/snapshots/{id}/revert",
            post(snapshots::revert_snapshot),
        )
        .route(
            "/v1/disks",
            get(files::disk_storage).post(files::create_disk),
        )
        .route("/v1/fs", get(files::list_dir))
        .route(
            "/v1/vms/{name}/plan",
            get(plan::vm_plan).post(plan::preview_start),
        )
        .route("/v1/plan", post(plan::plan_text))
        .route("/v1/vms/{name}/status", get(machines::vm_status))
        .route("/v1/vms/{name}/start", post(machines::start_vm))
        .route("/v1/vms/{name}/shutdown", post(machines::shutdown_vm))
        .route("/v1/vms/{name}/stop", post(machines::stop_vm))
        .route("/v1/vms/{name}/reset", post(machines::reset_vm))
        .route("/v1/vms/{name}/pause", post(machines::pause_vm))
        .route("/v1/vms/{name}/resume", post(machines::resume_vm))
        .route("/v1/vms/{name}/adjust", post(machines::adjust_vm))
        .route(
            "/v1/vms/{name}/usb",
            get(usb::list_usb).post(usb::attach_usb),
        )
        .route("/v1/vms/{name}/usb/{id}", delete(usb::detach_usb))
        .route("/v1/vms/{name}/vnc", get(vnc::vm_vnc))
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
        return Failure::new(
            ErrorCode::Forbidden,
            format!(
                "uid {} is not allowed to use kilnd; add the user to the socket's group (usually `kiln`)",
                peer.cred.uid
            ),
        )
        .into_response();
    }
    next.run(req).await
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
        StatusCode::BAD_REQUEST => ErrorCode::BadRequest,
        StatusCode::UNSUPPORTED_MEDIA_TYPE => ErrorCode::UnsupportedMediaType,
        StatusCode::UNPROCESSABLE_ENTITY => ErrorCode::InvalidBody,
        StatusCode::PAYLOAD_TOO_LARGE => ErrorCode::BodyTooLarge,
        StatusCode::METHOD_NOT_ALLOWED => ErrorCode::MethodNotAllowed,
        StatusCode::NOT_FOUND => ErrorCode::NotFound,
        _ => ErrorCode::Internal,
    };
    let message = if text.is_empty() {
        status.canonical_reason().unwrap_or("error").to_string()
    } else {
        text
    };
    let mut out = Failure::new(code, message).into_response();
    if let Some(allow) = parts.headers.get(header::ALLOW) {
        out.headers_mut().insert(header::ALLOW, allow.clone());
    }
    out
}

async fn not_found(req: Request) -> Failure {
    Failure::new(
        ErrorCode::NotFound,
        format!("no route for {} {}", req.method(), req.uri().path()),
    )
}

/// A JSON body that may be left out: empty or only whitespace is `None`.
/// Unreadable JSON is `bad_request`, JSON of the wrong shape `invalid_body`.
pub struct OptionalJson<T>(pub Option<T>);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for OptionalJson<T> {
    type Rejection = Failure;

    async fn from_request(req: Request, state: &S) -> Result<Self, Failure> {
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| Failure::new(ErrorCode::BadRequest, e.body_text()))?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(OptionalJson(None));
        }
        serde_json::from_slice(&bytes)
            .map(|v| OptionalJson(Some(v)))
            .map_err(|e| {
                let code = match e.classify() {
                    serde_json::error::Category::Data => ErrorCode::InvalidBody,
                    serde_json::error::Category::Io
                    | serde_json::error::Category::Syntax
                    | serde_json::error::Category::Eof => ErrorCode::BadRequest,
                };
                Failure::new(code, e.to_string())
            })
    }
}

/// Runs blocking work (files, `/sys`, `/proc`) off the async threads.
async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f)
        .await
        .expect("blocking task panicked")
}

/// [`off_thread`] for work that can fail.
async fn blocking<T: Send + 'static, E: Send + 'static>(
    f: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E> {
    off_thread(f).await
}

/// What the host looks like now.
async fn probe(d: &Daemon) -> HostInfo {
    let root = d.host_root.clone();
    off_thread(move || kiln_hostinfo::probe(&root)).await
}

/// `host.toml`, read off the async threads.
async fn host_config(
    d: &Arc<Daemon>,
) -> Result<kiln_spec::HostConfig, crate::daemon::HostConfigError> {
    let d = d.clone();
    blocking(move || d.host_config()).await
}

/// The VM's stored configuration.
async fn read_vm(d: &Arc<Daemon>, name: &str) -> Result<kiln_api::VmDocument, Failure> {
    let (d, name) = (d.clone(), name.to_string());
    Ok(blocking(move || crate::vms::read(&d, &name)).await?)
}
