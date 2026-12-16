//! Request checks that run before anything else.
//!
//! - `Host` must name the gateway itself. A page on evil.example that rebinds
//!   its DNS to 127.0.0.1 still sends `Host: evil.example`, so it is refused.
//! - State-changing requests that rely on the cookie must carry an `Origin`
//!   naming the gateway, which stops cross-site request forgery.

use std::net::SocketAddr;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

use crate::{AppState, json_error};

/// The `host:port` names the gateway answers to, lower case.
#[derive(Debug, Clone)]
pub struct AllowedHosts(Vec<String>);

impl AllowedHosts {
    /// The listen address itself, the loopback names when it is a loopback
    /// address, and any extra names (a missing port means the listen port).
    pub fn new(listen: SocketAddr, extra: &[String]) -> Self {
        let port = listen.port();
        let mut hosts = vec![listen.to_string()];
        if listen.ip().is_loopback() {
            hosts.extend([
                format!("127.0.0.1:{port}"),
                format!("localhost:{port}"),
                format!("[::1]:{port}"),
            ]);
        }
        for h in extra {
            let h = h.trim().to_ascii_lowercase();
            if h.is_empty() {
                continue;
            }
            let has_port = h
                .rsplit_once(':')
                .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
                && !h.ends_with(']');
            hosts.push(if has_port { h } else { format!("{h}:{port}") });
        }
        hosts.sort();
        hosts.dedup();
        Self(hosts)
    }

    pub fn allows_host(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.0.contains(&host)
    }

    pub fn allows_origin(&self, origin: &str) -> bool {
        let origin = origin.to_ascii_lowercase();
        ["http://", "https://"]
            .iter()
            .filter_map(|scheme| origin.strip_prefix(scheme))
            .any(|host| self.0.iter().any(|h| h == host))
    }

    pub fn names(&self) -> &[String] {
        &self.0
    }
}

/// Middleware applying the Host and Origin rules to every request.
pub async fn check(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    match host {
        None => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "host_missing",
                "the Host header is required",
            );
        }
        Some(h) if !state.hosts.allows_host(h) => {
            return json_error(
                StatusCode::FORBIDDEN,
                "host_not_allowed",
                format!(
                    "this gateway does not answer to `{h}`; add it with --allow-host if that is intended"
                ),
            );
        }
        Some(_) => {}
    }

    let api_path = req.uri().path().starts_with("/api/") || req.uri().path().starts_with("/auth/");
    let cross_site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("cross-site"));
    if api_path && cross_site {
        return json_error(
            StatusCode::FORBIDDEN,
            "cross_site",
            "cross-site requests are not allowed",
        );
    }

    let unsafe_method = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let upgrade = headers.contains_key(header::UPGRADE);
    // A browser cannot attach an Authorization header cross-origin without a
    // CORS preflight, which this gateway never grants; only cookie-borne
    // requests need the Origin check.
    let uses_bearer = headers.contains_key(header::AUTHORIZATION);
    if (unsafe_method || upgrade) && !uses_bearer {
        let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
        if !origin.is_some_and(|o| state.hosts.allows_origin(o)) {
            return json_error(
                StatusCode::FORBIDDEN,
                "origin_not_allowed",
                "missing or foreign Origin header",
            );
        }
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_listen_accepts_all_loopback_names() {
        let h = AllowedHosts::new("127.0.0.1:8730".parse().unwrap(), &[]);
        for ok in ["127.0.0.1:8730", "LOCALHOST:8730", "[::1]:8730"] {
            assert!(h.allows_host(ok), "{ok}");
        }
        for bad in [
            "127.0.0.1",
            "localhost:8731",
            "evil.example:8730",
            "127.0.0.1:8730.evil",
        ] {
            assert!(!h.allows_host(bad), "{bad}");
        }
    }

    #[test]
    fn extra_hosts_get_the_listen_port() {
        let h = AllowedHosts::new(
            "127.0.0.1:8730".parse().unwrap(),
            &["kiln.lan".into(), "box:9000".into()],
        );
        assert!(h.allows_host("kiln.lan:8730"));
        assert!(h.allows_host("box:9000"));
        assert!(!h.allows_host("kiln.lan"));
    }

    #[test]
    fn origins_must_match_exactly() {
        let h = AllowedHosts::new("127.0.0.1:8730".parse().unwrap(), &[]);
        assert!(h.allows_origin("http://127.0.0.1:8730"));
        assert!(h.allows_origin("https://localhost:8730"));
        assert!(!h.allows_origin("http://127.0.0.1:8730.evil.example"));
        assert!(!h.allows_origin("null"));
        assert!(!h.allows_origin("http://evil.example"));
    }
}
