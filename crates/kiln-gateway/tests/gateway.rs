//! The gateway's router against a real kilnd on a temporary socket.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use kiln_gateway::{Settings, token::Token};
use kilnd::listener::{self, PeerListener};
use kilnd::policy::AccessPolicy;
use tokio::sync::oneshot;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:8730";
const ORIGIN: &str = "http://127.0.0.1:8730";

struct Fixture {
    app: Router,
    token: Token,
    _dir: tempfile::TempDir,
    _stop: Option<oneshot::Sender<()>>,
}

fn start_daemon(dir: &Path) -> (PathBuf, oneshot::Sender<()>) {
    let path = dir.join("kilnd.sock");
    let l = listener::bind_socket(&path, 0o600, None).unwrap();
    let policy = AccessPolicy {
        daemon_uid: nix::unistd::geteuid().as_raw(),
        group: None,
        allowed_uids: vec![],
    };
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(kilnd::serve(PeerListener::new(l, policy).unwrap(), async {
        let _ = rx.await;
    }));
    (path, tx)
}

fn fixture(with_daemon: bool) -> Fixture {
    fixture_with(with_daemon, false)
}

fn fixture_with(with_daemon: bool, no_login: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let (socket, stop) = if with_daemon {
        let (p, s) = start_daemon(dir.path());
        (p, Some(s))
    } else {
        (dir.path().join("absent.sock"), None)
    };
    let token = Token::generate();
    let state = kiln_gateway::state(Settings {
        listen: HOST.parse().unwrap(),
        daemon_socket: socket,
        token: token.clone(),
        extra_hosts: vec![],
        no_login,
    });
    Fixture {
        app: kiln_gateway::router(state),
        token,
        _dir: dir,
        _stop: stop,
    }
}

fn get(path: &str) -> axum::http::request::Builder {
    Request::get(path).header(header::HOST, HOST)
}

fn login_req(token: &str, origin: Option<&str>) -> Request<Body> {
    let mut b = Request::post("/auth/login")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    b.body(Body::from(
        serde_json::json!({ "token": token }).to_string(),
    ))
    .unwrap()
}

async fn send(
    app: &Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (parts.status, parts.headers, json)
}

/// Logs in and returns the `Cookie` header value to send back.
async fn log_in(f: &Fixture) -> String {
    let (status, headers, _) = send(&f.app, login_req(f.token.expose(), Some(ORIGIN))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let set_cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(
        set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"),
        "{set_cookie}"
    );
    set_cookie.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn foreign_host_is_refused() {
    let f = fixture(false);
    let req = Request::get("/")
        .header(header::HOST, "evil.example:8730")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&f.app, req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "host_not_allowed");
}

#[tokio::test]
async fn api_needs_login() {
    let f = fixture(true);
    let (status, _, body) = send(&f.app, get("/api/v1/health").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");
}

#[tokio::test]
async fn without_login_only_other_sites_are_kept_out() {
    let f = fixture_with(true, true);
    let (status, _, body) = send(&f.app, get("/api/v1/whoami").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, body) = send(&f.app, get("/auth/session").body(Body::empty()).unwrap()).await;
    assert_eq!(body["authenticated"], true);

    let foreign = Request::get("/api/v1/whoami")
        .header(header::HOST, "evil.example:8730")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, foreign).await.2["code"], "host_not_allowed");
    let forged = Request::post("/api/v1/vms/x/stop")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, "http://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, forged).await.2["code"], "origin_not_allowed");
    let cross = get("/api/v1/whoami")
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, cross).await.2["code"], "cross_site");
}

#[tokio::test]
async fn login_requires_same_origin_and_the_right_token() {
    let f = fixture(false);
    let (s, _, b) = send(&f.app, login_req(f.token.expose(), None)).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("origin_not_allowed"))
    );
    let (s, _, _) = send(
        &f.app,
        login_req(f.token.expose(), Some("http://evil.example")),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, b) = send(&f.app, login_req("wrong", Some(ORIGIN))).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("invalid_token"))
    );
}

#[tokio::test]
async fn unreadable_login_bodies_answer_json_errors() {
    let f = fixture(false);
    let bad = |content_type: &str, body: &'static str| {
        Request::post("/auth/login")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap()
    };
    let (s, _, b) = send(&f.app, bad("application/json", "{bad")).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("bad_request"))
    );
    let (s, _, b) = send(&f.app, bad("text/plain", "x")).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Some("unsupported_media_type")
        )
    );
}

#[tokio::test]
async fn cookie_session_reaches_the_daemon() {
    let f = fixture(true);
    let cookie = log_in(&f).await;
    let req = get("/api/v1/whoami")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&f.app, req).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["uid"], nix::unistd::geteuid().as_raw());
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");

    let req = get("/auth/session")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, req).await.2["authenticated"], true);
}

#[tokio::test]
async fn logout_ends_the_session() {
    let f = fixture(true);
    let cookie = log_in(&f).await;
    let req = Request::post("/auth/logout")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, req).await.0, StatusCode::NO_CONTENT);
    let req = get("/api/v1/health")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, req).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bearer_token_works_for_scripts() {
    let f = fixture(true);
    let req = get("/api/v1/version")
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", f.token.expose()),
        )
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&f.app, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "kilnd");

    let req = get("/api/v1/version")
        .header(header::AUTHORIZATION, "Bearer wrong")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, req).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn daemon_errors_pass_through_and_absence_is_502() {
    let f = fixture(true);
    let cookie = log_in(&f).await;
    let req = get("/api/v1/nope?x=1")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&f.app, req).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("not_found"))
    );

    let down = fixture(false);
    let cookie = log_in(&down).await;
    let req = get("/api/v1/health")
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&down.app, req).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("daemon_unavailable"))
    );
}

#[tokio::test]
async fn pages_are_served_with_security_headers() {
    let f = fixture(false);
    let (status, headers, _) = send(&f.app, get("/").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(
        headers
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
    assert_eq!(headers.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    // Client-side routes fall back to the app shell; missing files do not.
    assert_eq!(
        send(&f.app, get("/vms/plc").body(Body::empty()).unwrap())
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&f.app, get("/missing.js").body(Body::empty()).unwrap())
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn cross_site_fetches_are_refused() {
    let f = fixture(true);
    let req = get("/auth/session")
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&f.app, req).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("cross_site"))
    );
}
