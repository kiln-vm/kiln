//! Forwards `/api/<path>` to the daemon's `/<path>`.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderName};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use http_body_util::Limited;

use crate::{AppState, json_error};

/// Largest request body forwarded to the daemon.
pub const MAX_BODY: usize = 1024 * 1024;

/// Headers that describe one hop, plus the gateway's own credentials, which
/// the daemon never needs to see.
const DROP: [HeaderName; 10] = [
    header::CONNECTION,
    header::HOST,
    header::COOKIE,
    header::AUTHORIZATION,
    header::PROXY_AUTHORIZATION,
    header::PROXY_AUTHENTICATE,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

fn strip(headers: &mut HeaderMap) {
    // Names listed in `Connection` are hop-by-hop too.
    let listed: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::try_from(n.trim()).ok())
        .collect();
    for name in DROP.iter().chain(listed.iter()) {
        headers.remove(name);
    }
    headers.remove("keep-alive");
}

pub async fn forward(State(state): State<AppState>, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let Some(rest) = path_and_query.strip_prefix("/api") else {
        return json_error(StatusCode::NOT_FOUND, "not_found", "not an API path");
    };
    parts.uri = match rest.parse::<Uri>() {
        Ok(uri) => uri,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "bad_path", "malformed path"),
    };
    strip(&mut parts.headers);
    // Tell kilnd's audit log where the request came from; a browser's own
    // value is replaced.
    let client = crate::client_label(&parts.extensions);
    if let Ok(v) = header::HeaderValue::from_str(&client) {
        parts.headers.insert(kiln_api::CLIENT_HEADER, v);
    }
    let upstream = Request::from_parts(parts, Limited::new(body, MAX_BODY));

    match state.client.send(upstream).await {
        Ok(resp) => {
            let (mut parts, body) = resp.into_parts();
            strip(&mut parts.headers);
            Response::from_parts(parts, Body::new(body))
        }
        Err(e) => {
            tracing::warn!(error = %e, "forwarding to kilnd failed");
            json_error(StatusCode::BAD_GATEWAY, "daemon_unavailable", e.to_string())
        }
    }
}
