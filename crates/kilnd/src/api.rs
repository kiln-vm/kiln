//! HTTP routes served on the daemon socket, and their OpenAPI description.

use std::sync::Arc;

use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use kiln_api::{
    API_VERSION, ApiError, Health, HealthStatus, HostInfo, Peer, Plan, VersionInfo, VmDocument,
    VmSummary,
};
use utoipa::OpenApi;

use crate::daemon::Daemon;
use crate::listener::PeerInfo;
use crate::vms::{self, StoreError};

/// The daemon's OpenAPI document. `api/openapi.json` is generated from it.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Kiln daemon API",
        description = "Served by kilnd on its Unix socket; the web gateway exposes it under /api."
    ),
    paths(health, version, whoami, host, list_vms, get_vm, put_vm, vm_plan, plan_text),
    components(schemas(ApiError)),
    modifiers(&NoLicense)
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
        .route("/v1/vms", get(list_vms))
        .route("/v1/vms/{name}", get(get_vm).put(put_vm))
        .route("/v1/vms/{name}/plan", get(vm_plan))
        .route("/v1/plan", post(plan_text))
        .fallback(not_found)
        .layer(middleware::from_fn(require_authorized_peer))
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

/// Creates or replaces a VM configuration. The body is the TOML file; an
/// identity seed is added when missing, comments are kept.
#[utoipa::path(put, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "Stored", body = VmDocument),
        (status = 422, description = "Not valid; nothing stored", body = ApiError),
    ))]
async fn put_vm(State(d): State<Arc<Daemon>>, Path(name): Path<String>, body: String) -> Response {
    blocking(move || vms::write(&d, &name, &body))
        .await
        .map(Json)
        .into_response_or_error()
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
        Some(spec) => Json(make_plan(&d, &spec).await).into_response(),
        None => StoreError::Invalid(doc.issues).into_response(),
    }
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
        Ok(spec) => Json(make_plan(&d, &spec).await).into_response(),
        Err(e) => StoreError::Invalid(e.issues).into_response(),
    }
}

async fn probe(d: &Daemon) -> HostInfo {
    let root = d.host_root.clone();
    tokio::task::spawn_blocking(move || kiln_hostinfo::probe(&root))
        .await
        .expect("host probe panicked")
}

async fn make_plan(d: &Daemon, spec: &kiln_spec::VmSpec) -> Plan {
    let host = probe(d).await;
    let (runner, ctx, spec) = (d.plugin_runner(), d.plan.clone(), spec.clone());
    tokio::task::spawn_blocking(move || {
        let mut plan = kiln_plan::plan(&spec, &host, &ctx);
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

async fn not_found(req: Request) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("no route for {} {}", req.method(), req.uri().path()),
    )
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(ApiError::new(code, message))).into_response()
}
