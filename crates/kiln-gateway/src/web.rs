//! Static files: the built web UI when present, else a small built-in page
//! that can log in and show the daemon's status.

use std::borrow::Cow;

use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::{Embed, EmbeddedFile};

/// The Svelte UI's build output (`web/dist`), embedded at compile time.
#[derive(Embed)]
#[folder = "../../web/dist/"]
#[allow_missing = true]
struct Dist;

/// Fallback page shipped with the gateway.
#[derive(Embed)]
#[folder = "builtin/"]
struct Builtin;

fn has_dist() -> bool {
    Dist::get("index.html").is_some()
}

fn lookup(path: &str) -> Option<EmbeddedFile> {
    if has_dist() {
        Dist::get(path)
    } else {
        Builtin::get(path)
    }
}

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path: Cow<str> = if path.is_empty() {
        "index.html".into()
    } else {
        path.into()
    };

    if let Some(file) = lookup(&path) {
        return file_response(&path, file);
    }
    // Client-side routes (no file extension) get the app shell.
    let last = path.rsplit('/').next().unwrap_or_default();
    if !last.contains('.')
        && !path.starts_with("api/")
        && let Some(index) = lookup("index.html")
    {
        return file_response("index.html", index);
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

fn file_response(path: &str, file: EmbeddedFile) -> Response {
    let mime = file.metadata.mimetype().to_owned();
    // Vite puts content-hashed files under assets/; everything else may change.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut resp = file.data.into_owned().into_response();
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    resp
}
