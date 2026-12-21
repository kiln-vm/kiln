//! `kiln-gateway`: the web front door, run as an ordinary user.
//!
//! It serves the web UI, logs browsers in with the token from its token file,
//! and forwards `/api/*` to `kilnd`'s Unix socket. It holds no privileges of
//! its own: the daemon decides what this user may do.

pub mod guard;
pub mod proxy;
pub mod screen;
pub mod session;
pub mod token;
pub mod web;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use kiln_api::{ApiError, ErrorCode};
use kiln_client::Client;
use serde::{Deserialize, Serialize};

use guard::AllowedHosts;
use session::Sessions;
use token::Token;

/// How long a browser stays logged in.
pub const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);

const CSP: &str = "default-src 'self'; connect-src 'self'; img-src 'self' data:; \
style-src 'self' 'unsafe-inline'; font-src 'self'; object-src 'none'; base-uri 'none'; \
form-action 'self'; frame-ancestors 'none'";

pub struct Settings {
    pub listen: SocketAddr,
    pub daemon_socket: std::path::PathBuf,
    pub token: Token,
    pub extra_hosts: Vec<String>,
    /// Let every request in without logging in. Only for a gateway that
    /// listens on a loopback address and answers to no other names (the
    /// caller checks): then the Host and Origin rules still keep other
    /// sites out, and only programs on this computer can reach it.
    pub no_login: bool,
}

pub struct Inner {
    pub client: Client,
    pub token: Token,
    pub no_login: bool,
    pub sessions: Sessions,
    pub hosts: AllowedHosts,
}

pub type AppState = Arc<Inner>;

pub fn state(settings: Settings) -> AppState {
    Arc::new(Inner {
        client: Client::new(settings.daemon_socket),
        token: settings.token,
        no_login: settings.no_login,
        sessions: Sessions::new(SESSION_TTL),
        hosts: AllowedHosts::new(settings.listen, &settings.extra_hosts),
    })
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/api/v1/vms/{name}/vnc", get(screen::vnc))
        .route("/api/{*rest}", any(proxy::forward))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_login));
    Router::new()
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/session", get(session_status))
        .merge(api)
        .fallback(web::serve)
        .layer(middleware::from_fn_with_state(state.clone(), guard::check))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// What the gateway tells kilnd about a request it forwards
/// ([`kiln_api::CLIENT_HEADER`]): `gateway` and the browser's address.
pub(crate) fn client_label(extensions: &axum::http::Extensions) -> String {
    match extensions.get::<axum::extract::ConnectInfo<SocketAddr>>() {
        Some(axum::extract::ConnectInfo(addr)) => format!("gateway {addr}"),
        None => "gateway".to_string(),
    }
}

pub(crate) fn json_error(code: ErrorCode, message: impl Into<String>) -> Response {
    let status = StatusCode::from_u16(code.status()).expect("error codes have valid statuses");
    (status, Json(ApiError::new(code, message))).into_response()
}

fn is_logged_in(state: &Inner, headers: &HeaderMap) -> bool {
    if state.no_login {
        return true;
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if let Some(candidate) = bearer {
        return state.token.matches(candidate.trim());
    }
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(session::from_cookie_header)
        .any(|id| state.sessions.is_valid(id))
}

async fn require_login(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if !is_logged_in(&state, req.headers()) {
        return json_error(ErrorCode::Unauthorized, "log in first");
    }
    next.run(req).await
}

#[derive(Deserialize)]
struct LoginBody {
    token: String,
}

async fn login(
    State(state): State<AppState>,
    body: Result<Json<LoginBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    // Axum's own rejection is plain text; answer in the API's error format.
    let body = match body {
        Ok(Json(body)) => body,
        Err(e) => {
            let code = if e.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
                ErrorCode::UnsupportedMediaType
            } else {
                ErrorCode::BadRequest
            };
            return json_error(code, e.body_text());
        }
    };
    if !state.token.matches(body.token.trim()) {
        // Slows guessing; the token is 256 bits, so this is belt and braces.
        tokio::time::sleep(Duration::from_millis(400)).await;
        return json_error(ErrorCode::InvalidToken, "the token is not valid");
    }
    let id = state.sessions.create();
    let cookie = format!(
        "{}={id}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        session::COOKIE,
        state.sessions.ttl().as_secs()
    );
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    for id in headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(session::from_cookie_header)
    {
        state.sessions.revoke(id);
    }
    let cookie = format!(
        "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0",
        session::COOKIE
    );
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

#[derive(Serialize)]
struct SessionStatus {
    authenticated: bool,
}

async fn session_status(State(state): State<AppState>, headers: HeaderMap) -> Json<SessionStatus> {
    Json(SessionStatus {
        authenticated: is_logged_in(&state, &headers),
    })
}

async fn security_headers(req: Request, next: Next) -> Response {
    let dynamic = req.uri().path().starts_with("/api/") || req.uri().path().starts_with("/auth/");
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if dynamic {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}
