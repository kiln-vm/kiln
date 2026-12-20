//! The audit log: who asked kilnd to do what, and what kilnd answered.
//!
//! Recorded: every request that changes something (anything but GET and
//! HEAD), every remote-screen connection, and every request from a caller
//! that was not let in. Each record is one JSON line in the audit file
//! (`/var/log/kiln/audit.log`, mode 0600) and one line in kilnd's own log
//! (the journal under systemd). The file is rotated at [`MAX_BYTES`];
//! [`KEEP`] old files are kept.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use kiln_api::{ApiError, AuditEntry, CLIENT_HEADER};

use crate::daemon::Daemon;
use crate::listener::PeerInfo;

/// The audit file is rotated when it grows past this size.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Rotated files kept (`audit.log.1` … `audit.log.4`).
pub const KEEP: u32 = 4;
/// Request bodies up to this size are kept in the record when they are JSON.
const BODY_KEPT: usize = 4 * 1024;
/// Bodies of audited requests are read up to this size; larger ones are
/// refused (kilnd's handlers take at most 2 MiB anyway).
const BODY_LIMIT: usize = 4 * 1024 * 1024;
/// Error bodies are read up to this size to copy their message.
const ERROR_LIMIT: usize = 64 * 1024;

/// Where the audit log goes. Without a path (tests, `--audit-log ''`)
/// records go only to kilnd's own log.
#[derive(Debug, Default)]
pub struct Audit {
    path: Option<PathBuf>,
    file: Mutex<Option<File>>,
    names: Mutex<HashMap<u32, Option<String>>>,
}

impl Audit {
    pub fn to_file(path: impl Into<PathBuf>) -> Self {
        Audit {
            path: Some(path.into()),
            ..Audit::default()
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Writes one record. Failing to write is logged, never fatal: kilnd
    /// keeps serving, and the record still reaches kilnd's own log.
    pub fn record(&self, entry: &AuditEntry) {
        let line = serde_json::to_string(entry).expect("audit entries always serialize");
        tracing::info!(target: "kiln::audit", "{line}");
        let Some(path) = &self.path else { return };
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = append(path, &mut file, &line) {
            tracing::error!(path = %path.display(), error = %e, "could not write the audit log");
            *file = None;
        }
    }

    /// The newest records first, at most `limit`, optionally only those
    /// about `vm`. Reads the current file and then the rotated ones.
    pub fn recent(&self, vm: Option<&str>, limit: usize) -> std::io::Result<Vec<AuditEntry>> {
        let Some(path) = &self.path else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for n in 0..=KEEP {
            let file = match File::open(rotated(path, n)) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let mut lines: Vec<AuditEntry> = BufReader::new(file)
                .lines()
                .map_while(Result::ok)
                .filter_map(|l| serde_json::from_str(&l).ok())
                .filter(|e: &AuditEntry| vm.is_none() || e.vm.as_deref() == vm)
                .collect();
            lines.reverse();
            for e in lines {
                if out.len() == limit {
                    return Ok(out);
                }
                out.push(e);
            }
        }
        Ok(out)
    }

    fn user_name(&self, uid: u32) -> Option<String> {
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        names
            .entry(uid)
            .or_insert_with(|| {
                nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(uid))
                    .ok()
                    .flatten()
                    .map(|u| u.name)
            })
            .clone()
    }
}

fn rotated(path: &Path, n: u32) -> PathBuf {
    if n == 0 {
        return path.to_path_buf();
    }
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

fn open(path: &Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

fn append(path: &Path, file: &mut Option<File>, line: &str) -> std::io::Result<()> {
    if file.is_none() {
        *file = Some(open(path)?);
    }
    let f = file.as_mut().expect("opened above");
    if f.metadata()?.len() >= MAX_BYTES {
        for n in (1..KEEP).rev() {
            let from = rotated(path, n);
            if from.exists() {
                std::fs::rename(&from, rotated(path, n + 1))?;
            }
        }
        std::fs::rename(path, rotated(path, 1))?;
        *file = Some(open(path)?);
    }
    let f = file.as_mut().expect("opened above");
    f.write_all(format!("{line}\n").as_bytes())
}

/// Whether a request is recorded once the caller is let in.
fn audited(method: &Method, path: &str) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) || path.ends_with("/vnc")
}

/// The VM a path names: `/v1/vms/<name>/...`.
fn vm_of(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/v1/vms/")?;
    let name = rest.split(['/', '?']).next()?;
    kiln_api::valid_vm_name(name).then(|| name.to_string())
}

/// Middleware: records audited requests after kilnd has answered them.
pub async fn layer(
    State(d): State<Arc<Daemon>>,
    ConnectInfo(peer): ConnectInfo<PeerInfo>,
    req: Request,
    next: Next,
) -> Response {
    let allowed = peer.auth.is_some();
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());
    if allowed && !audited(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    let started = Instant::now();
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let method = req.method().to_string();
    let client = req
        .headers()
        .get(CLIENT_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.chars().take(200).collect::<String>());

    // Keep the body of allowed requests; a refused caller's body is not read.
    let (mut body_json, mut body_bytes) = (None, 0);
    let req = if allowed {
        let (parts, body) = req.into_parts();
        let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
            Ok(b) => b,
            Err(_) => {
                let res = crate::api::Failure::new(
                    kiln_api::ErrorCode::BodyTooLarge,
                    format!("请求体超过 {} MiB", BODY_LIMIT / 1024 / 1024),
                )
                .into_response();
                keep(
                    &d,
                    AuditEntry {
                        time,
                        uid: peer.cred.uid,
                        user: None,
                        pid: peer.cred.pid,
                        client,
                        allowed,
                        vm: vm_of(&path),
                        path,
                        method,
                        status: res.status().as_u16(),
                        millis: started.elapsed().as_millis() as u64,
                        error: Some("body_too_large".into()),
                        body: None,
                        body_bytes: 0,
                    },
                )
                .await;
                return res;
            }
        };
        body_bytes = bytes.len() as u64;
        if bytes.len() <= BODY_KEPT {
            body_json = serde_json::from_slice(&bytes).ok();
        }
        Request::from_parts(parts, Body::from(bytes))
    } else {
        req
    };

    let res = next.run(req).await;
    let status = res.status();
    let (res, error) = if status.is_client_error() || status.is_server_error() {
        let (parts, body) = res.into_parts();
        let bytes = axum::body::to_bytes(body, ERROR_LIMIT)
            .await
            .unwrap_or_default();
        let error = serde_json::from_slice::<ApiError>(&bytes)
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|_| status.to_string());
        (Response::from_parts(parts, Body::from(bytes)), Some(error))
    } else {
        (res, None)
    };
    keep(
        &d,
        AuditEntry {
            time,
            uid: peer.cred.uid,
            user: None,
            pid: peer.cred.pid,
            client,
            allowed,
            vm: vm_of(&path),
            path,
            method,
            status: status.as_u16(),
            millis: started.elapsed().as_millis() as u64,
            error,
            body: body_json,
            body_bytes,
        },
    )
    .await;
    res
}

/// Writes `entry` off the async threads, with the caller's user name.
async fn keep(d: &Daemon, mut entry: AuditEntry) {
    let audit = d.audit.clone();
    let written = tokio::task::spawn_blocking(move || {
        entry.user = audit.user_name(entry.uid);
        audit.record(&entry);
    })
    .await;
    if let Err(e) = written {
        tracing::error!(error = %e, "writing the audit record panicked");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: u64, vm: Option<&str>) -> AuditEntry {
        AuditEntry {
            time: n,
            uid: 1000,
            user: None,
            pid: None,
            client: None,
            allowed: true,
            method: "POST".into(),
            path: format!("/v1/vms/{}/start", vm.unwrap_or("x")),
            vm: vm.map(str::to_string),
            status: 200,
            millis: 1,
            error: None,
            body: None,
            body_bytes: 0,
        }
    }

    #[test]
    fn what_is_audited() {
        assert!(audited(&Method::POST, "/v1/vms/a/start"));
        assert!(audited(&Method::DELETE, "/v1/vms/a"));
        assert!(audited(&Method::GET, "/v1/vms/a/vnc"));
        assert!(!audited(&Method::GET, "/v1/vms/a"));
        assert_eq!(
            vm_of("/v1/vms/win11/shutdown?timeout=5").as_deref(),
            Some("win11")
        );
        assert_eq!(vm_of("/v1/vms/win11").as_deref(), Some("win11"));
        assert_eq!(vm_of("/v1/host/config"), None);
    }

    #[test]
    fn newest_first_across_rotated_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.log");
        let audit = Audit::to_file(&path);
        for n in 0..5 {
            audit.record(&entry(n, Some(if n % 2 == 0 { "a" } else { "b" })));
        }
        // Pretend the first file was rotated: move it aside and write more.
        drop(audit.file.lock().unwrap().take());
        std::fs::rename(&path, rotated(&path, 1)).unwrap();
        for n in 5..7 {
            audit.record(&entry(n, Some("a")));
        }
        let all: Vec<u64> = audit
            .recent(None, 100)
            .unwrap()
            .iter()
            .map(|e| e.time)
            .collect();
        assert_eq!(all, [6, 5, 4, 3, 2, 1, 0]);
        let a: Vec<u64> = audit
            .recent(Some("a"), 3)
            .unwrap()
            .iter()
            .map(|e| e.time)
            .collect();
        assert_eq!(a, [6, 5, 4]);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn rotates_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.log");
        // A file already at the limit is rotated before the next record.
        std::fs::write(&path, vec![b'\n'; MAX_BYTES as usize]).unwrap();
        let audit = Audit::to_file(&path);
        audit.record(&entry(1, None));
        assert!(rotated(&path, 1).exists());
        assert_eq!(audit.recent(None, 10).unwrap().len(), 1);
    }
}
