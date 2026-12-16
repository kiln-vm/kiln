//! HTTP routes served on the daemon socket, and their OpenAPI description.

use axum::extract::{ConnectInfo, Request};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use kiln_api::{API_VERSION, ApiError, Health, HealthStatus, Peer, VersionInfo};
use utoipa::OpenApi;

use crate::listener::PeerInfo;

/// The daemon's OpenAPI document. `api/openapi.json` is generated from it.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Kiln daemon API",
        description = "Served by kilnd on its Unix socket; the web gateway exposes it under /api."
    ),
    paths(health, version, whoami),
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
pub fn router() -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/version", get(version))
        .route("/v1/whoami", get(whoami))
        .fallback(not_found)
        .layer(middleware::from_fn(require_authorized_peer))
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
