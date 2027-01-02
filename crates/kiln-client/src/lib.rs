//! HTTP-over-Unix-socket client for `kilnd`.
//!
//! The CLI uses the typed helpers; the web gateway uses [`Client::send`] to
//! forward requests as they are.

use std::error::Error as StdError;
use std::io;
use std::path::{Path, PathBuf};

use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Body, Bytes, Incoming};
use hyper::header::{HOST, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use kiln_api::{
    ApiError, Health, HostInfo, Peer, Plan, StartOptions, StateChange, StopResult,
    UsbAttachRequest, UsbAttached, VersionInfo, VmDocument, VmStatus, VmSummary,
};
use serde::de::DeserializeOwned;
use tokio::net::UnixStream;

/// Value of the `Host` header on requests to the daemon.
const DAEMON_HOST: &str = "kilnd";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot connect to kilnd at {path}: {source}{hint}", hint = connect_hint(source))]
    Connect { path: PathBuf, source: io::Error },
    #[error("HTTP error talking to kilnd: {0}")]
    Http(#[from] hyper::Error),
    #[error("kilnd answered {status}: {} ({}){}", .body.message, .body.code, issues(&.body.issues))]
    Api { status: StatusCode, body: ApiError },
    #[error("'{0}' is not a VM name")]
    InvalidName(String),
    /// A snapshot or device ID that cannot be one.
    #[error("'{0}' is not a valid ID")]
    InvalidId(String),
    #[error("kilnd answered {status} with an unreadable body")]
    Status { status: StatusCode },
    #[error("could not decode kilnd's answer: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("invalid request: {0}")]
    Request(#[from] hyper::http::Error),
}

fn issues(list: &[kiln_api::Issue]) -> String {
    list.iter().map(|i| format!("\n  {i}")).collect()
}

fn connect_hint(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => " (is kilnd running?)",
        io::ErrorKind::PermissionDenied => {
            " (no permission on the socket; is your user in the `kiln` group? log in again after adding it)"
        }
        io::ErrorKind::ConnectionRefused => " (stale socket; is kilnd running?)",
        _ => "",
    }
}

/// A handle on the daemon socket. Cheap to clone; each request opens its own
/// connection.
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Sends `req` to the daemon and returns its response unread.
    ///
    /// The `Host` header is always replaced: callers never get to address the
    /// daemon as anything else.
    pub async fn send<B>(&self, mut req: Request<B>) -> Result<Response<Incoming>, Error>
    where
        B: Body + Send + 'static,
        B::Data: Send,
        B::Error: Into<Box<dyn StdError + Send + Sync>>,
    {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|source| Error::Connect {
                path: self.socket.clone(),
                source,
            })?;
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            if let Err(e) = conn.with_upgrades().await {
                log_connection_error(&e);
            }
        });
        req.headers_mut()
            .insert(HOST, HeaderValue::from_static(DAEMON_HOST));
        Ok(sender.send_request(req).await?)
    }

    /// `GET path` asking to switch to `protocol` (`Upgrade:`); after kilnd
    /// agrees, the returned stream carries that protocol. Any other answer
    /// becomes an error, [`Error::Api`] when kilnd explained it.
    pub async fn upgrade(
        &self,
        path: &str,
        protocol: &str,
    ) -> Result<TokioIo<hyper::upgrade::Upgraded>, Error> {
        self.upgrade_as(path, protocol, None).await
    }

    /// [`Client::upgrade`], saying what the caller is ([`kiln_api::CLIENT_HEADER`]).
    pub async fn upgrade_as(
        &self,
        path: &str,
        protocol: &str,
        client: Option<&str>,
    ) -> Result<TokioIo<hyper::upgrade::Upgraded>, Error> {
        let mut req = Request::get(path)
            .header(hyper::header::CONNECTION, "upgrade")
            .header(hyper::header::UPGRADE, protocol);
        if let Some(c) = client.and_then(|c| HeaderValue::from_str(c).ok()) {
            req = req.header(kiln_api::CLIENT_HEADER, c);
        }
        let req = req.body(Empty::<Bytes>::new())?;
        let resp = self.send(req).await?;
        if resp.status() != StatusCode::SWITCHING_PROTOCOLS {
            let status = resp.status();
            return match Self::decode::<serde_json::Value>(resp).await {
                Err(e) => Err(e),
                Ok(_) => Err(Error::Status { status }),
            };
        }
        Ok(TokioIo::new(hyper::upgrade::on(resp).await?))
    }

    /// `GET path`, decoding a JSON answer; non-2xx answers become [`Error::Api`].
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let req = Request::get(path).body(Empty::<Bytes>::new())?;
        Self::decode(self.send(req).await?).await
    }

    /// Sends a TOML body with `method`, decoding a JSON answer.
    pub async fn send_toml<T: DeserializeOwned>(
        &self,
        method: hyper::Method,
        path: &str,
        toml: &str,
    ) -> Result<T, Error> {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(hyper::header::CONTENT_TYPE, "application/toml")
            .body(Full::new(Bytes::from(toml.to_string())))?;
        Self::decode(self.send(req).await?).await
    }

    async fn decode<T: DeserializeOwned>(resp: Response<Incoming>) -> Result<T, Error> {
        let status = resp.status();
        let body = resp.into_body().collect().await?.to_bytes();
        if !status.is_success() {
            return Err(match serde_json::from_slice::<ApiError>(&body) {
                Ok(body) => Error::Api { status, body },
                Err(_) => Error::Status { status },
            });
        }
        // 204 and the like: nothing, read as JSON null (fits `()`).
        if body.is_empty() {
            return Ok(serde_json::from_slice(b"null")?);
        }
        Ok(serde_json::from_slice(&body)?)
    }

    pub async fn health(&self) -> Result<Health, Error> {
        self.get_json("/v1/health").await
    }

    pub async fn version(&self) -> Result<VersionInfo, Error> {
        self.get_json("/v1/version").await
    }

    pub async fn whoami(&self) -> Result<Peer, Error> {
        self.get_json("/v1/whoami").await
    }

    pub async fn host(&self) -> Result<HostInfo, Error> {
        self.get_json("/v1/host").await
    }

    /// Kernel and BIOS settings checked against what VMs need.
    pub async fn host_advice(&self) -> Result<kiln_api::HostAdvice, Error> {
        self.get_json("/v1/host/advice").await
    }

    /// Names, uptime, load and free memory of the host.
    pub async fn host_status(&self) -> Result<kiln_api::HostStatus, Error> {
        self.get_json("/v1/host/status").await
    }

    /// The host changes in effect for running VMs.
    pub async fn host_changes(&self) -> Result<Vec<kiln_api::HostChangeGroup>, Error> {
        self.get_json("/v1/host/changes").await
    }

    /// Which host CPUs are reserved and which running VMs use the rest.
    pub async fn host_cpus(&self) -> Result<kiln_api::CpuAllocation, Error> {
        self.get_json("/v1/host/cpus").await
    }

    /// `host.toml`: its text, parsed settings and kilnd's `--qemu`.
    pub async fn get_host_config(&self) -> Result<kiln_api::HostConfigDocument, Error> {
        self.get_json("/v1/host/config").await
    }

    /// Saves `host.toml`; when `revision` is given, refuses if changed since.
    pub async fn put_host_config(
        &self,
        toml: &str,
        revision: Option<&str>,
    ) -> Result<kiln_api::HostConfigDocument, Error> {
        let path = match revision {
            Some(rev) => format!("/v1/host/config?revision={}", encode_query(rev)),
            None => "/v1/host/config".into(),
        };
        self.send_toml(hyper::Method::PUT, &path, toml).await
    }

    /// Checks whether a QEMU binary path is usable; `None` checks the default.
    pub async fn check_qemu(&self, binary: Option<&str>) -> Result<kiln_api::QemuCheck, Error> {
        let path = match binary {
            Some(b) => format!("/v1/qemu?binary={}", encode_query(b)),
            None => "/v1/qemu".into(),
        };
        self.get_json(&path).await
    }

    /// The monitoring samples kept in memory (last 10 minutes, oldest first).
    pub async fn stats(&self) -> Result<kiln_api::StatsHistory, Error> {
        self.get_json("/v1/stats").await
    }

    /// Default directory for new disk images and its free space.
    pub async fn disk_storage(&self) -> Result<kiln_api::DiskStorage, Error> {
        self.get_json("/v1/disks").await
    }

    /// Creates an empty qcow2 disk image; never overwrites.
    pub async fn create_disk(
        &self,
        req: &kiln_api::NewDisk,
    ) -> Result<kiln_api::CreatedDisk, Error> {
        self.send_json(hyper::Method::POST, "/v1/disks", Some(req))
            .await
    }

    /// Lists one directory on the host (`None` lists the default disk directory).
    pub async fn list_dir(&self, path: Option<&str>) -> Result<kiln_api::DirListing, Error> {
        let uri = match path {
            Some(p) => format!("/v1/fs?path={}", encode_query(p)),
            None => "/v1/fs".into(),
        };
        self.get_json(&uri).await
    }

    /// The newest `limit` entries of kilnd's event log, oldest first.
    pub async fn log(
        &self,
        vm: Option<&str>,
        limit: usize,
    ) -> Result<Vec<kiln_api::LogEntry>, Error> {
        let path = match vm {
            Some(vm) => format!("/v1/log?vm={}&limit={limit}", checked(vm)?),
            None => format!("/v1/log?limit={limit}"),
        };
        self.get_json(&path).await
    }

    /// kilnd's audit log, newest first.
    pub async fn audit(
        &self,
        vm: Option<&str>,
        limit: usize,
    ) -> Result<Vec<kiln_api::AuditEntry>, Error> {
        let path = match vm {
            Some(vm) => format!("/v1/audit?vm={}&limit={limit}", checked(vm)?),
            None => format!("/v1/audit?limit={limit}"),
        };
        self.get_json(&path).await
    }

    /// Measures timer latency on host CPUs; returns when done.
    pub async fn bench(
        &self,
        req: &kiln_api::BenchRequest,
    ) -> Result<kiln_api::BenchResult, Error> {
        self.send_json(hyper::Method::POST, "/v1/host/bench", Some(req))
            .await
    }

    pub async fn list_vms(&self) -> Result<Vec<VmSummary>, Error> {
        self.get_json("/v1/vms").await
    }

    pub async fn get_vm(&self, name: &str) -> Result<VmDocument, Error> {
        self.get_json(&format!("/v1/vms/{}", checked(name)?)).await
    }

    /// Stores a configuration; the daemon adds an identity seed if missing.
    pub async fn put_vm(&self, name: &str, toml: &str) -> Result<VmDocument, Error> {
        self.put_vm_revision(name, toml, None).await
    }

    /// Stores a configuration; when `revision` is given, refuses if the file
    /// changed since.
    pub async fn put_vm_revision(
        &self,
        name: &str,
        toml: &str,
        revision: Option<&str>,
    ) -> Result<VmDocument, Error> {
        let query = revision
            .map(|rev| format!("?revision={}", encode_query(rev)))
            .unwrap_or_default();
        self.send_toml(
            hyper::Method::PUT,
            &format!("/v1/vms/{}{query}", checked(name)?),
            toml,
        )
        .await
    }

    /// Deletes a stopped VM's configuration. Kept in history; disks and
    /// firmware state are left untouched.
    pub async fn delete_vm(&self, name: &str) -> Result<(), Error> {
        self.send_json(
            hyper::Method::DELETE,
            &format!("/v1/vms/{}", checked(name)?),
            None::<&()>,
        )
        .await
    }

    /// Earlier versions of a VM's configuration, newest first.
    pub async fn vm_history(&self, name: &str) -> Result<Vec<kiln_api::ConfigVersion>, Error> {
        self.get_json(&format!("/v1/vms/{}/history", checked(name)?))
            .await
    }

    /// One earlier version of a VM's configuration with its text.
    pub async fn vm_history_version(
        &self,
        name: &str,
        id: &str,
    ) -> Result<kiln_api::ConfigVersionText, Error> {
        self.get_json(&format!(
            "/v1/vms/{}/history/{}",
            checked(name)?,
            numeric_id(id)?
        ))
        .await
    }

    /// Opens a raw RFB (VNC) stream to a running VM via `Upgrade: kiln-vnc`.
    /// When `client` is given, sends it in `kiln-client` for the audit log.
    pub async fn vnc(
        &self,
        name: &str,
        control: bool,
        client: Option<&str>,
    ) -> Result<TokioIo<hyper::upgrade::Upgraded>, Error> {
        let query = if control { "?control=true" } else { "" };
        self.upgrade_as(
            &format!("/v1/vms/{}/vnc{query}", checked(name)?),
            "kiln-vnc",
            client,
        )
        .await
    }

    pub async fn plan_vm(&self, name: &str) -> Result<Plan, Error> {
        self.get_json(&format!("/v1/vms/{}/plan", checked(name)?))
            .await
    }

    /// The plan a start with these one-time changes would use.
    pub async fn preview_start(&self, name: &str, once: &StartOptions) -> Result<Plan, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/plan", checked(name)?),
            Some(once),
        )
        .await
    }

    /// Plans and starts a stored VM with changes for this start only.
    pub async fn start_vm_with(&self, name: &str, once: &StartOptions) -> Result<VmStatus, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/start", checked(name)?),
            Some(once),
        )
        .await
    }

    /// Plans a configuration without storing it.
    pub async fn plan_toml(&self, toml: &str) -> Result<Plan, Error> {
        self.send_toml(hyper::Method::POST, "/v1/plan", toml).await
    }

    /// Sends `method path` with `body` as JSON (or no body) and decodes the
    /// JSON answer.
    pub async fn send_json<T: DeserializeOwned>(
        &self,
        method: hyper::Method,
        path: &str,
        body: Option<&impl serde::Serialize>,
    ) -> Result<T, Error> {
        let builder = Request::builder().method(method).uri(path);
        let req = match body {
            Some(b) => builder
                .header(hyper::header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(serde_json::to_vec(b)?)))?,
            None => builder.body(Full::new(Bytes::new()))?,
        };
        Self::decode(self.send(req).await?).await
    }

    async fn vm_action<T: DeserializeOwned>(&self, name: &str, action: &str) -> Result<T, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/{action}", checked(name)?),
            None::<&()>,
        )
        .await
    }

    pub async fn vm_status(&self, name: &str) -> Result<VmStatus, Error> {
        self.get_json(&format!("/v1/vms/{}/status", checked(name)?))
            .await
    }

    /// Plans and starts a stored VM; returns once the guest runs.
    pub async fn start_vm(&self, name: &str) -> Result<VmStatus, Error> {
        self.vm_action(name, "start").await
    }

    /// Presses the power button and waits up to `timeout_secs` (the
    /// daemon's default when `None`) before stopping QEMU.
    pub async fn shutdown_vm(
        &self,
        name: &str,
        timeout_secs: Option<u64>,
    ) -> Result<StopResult, Error> {
        let query = timeout_secs.map_or(String::new(), |t| format!("?timeout={t}"));
        self.vm_action(name, &format!("shutdown{query}")).await
    }

    /// Stops QEMU at once.
    pub async fn stop_vm(&self, name: &str) -> Result<StopResult, Error> {
        self.vm_action(name, "stop").await
    }

    pub async fn reset_vm(&self, name: &str) -> Result<VmStatus, Error> {
        self.vm_action(name, "reset").await
    }

    pub async fn pause_vm(&self, name: &str) -> Result<VmStatus, Error> {
        self.vm_action(name, "pause").await
    }

    pub async fn resume_vm(&self, name: &str) -> Result<VmStatus, Error> {
        self.vm_action(name, "resume").await
    }

    /// Changes a running VM's placement and host tuning; see
    /// [`kiln_api::AdjustRequest`].
    pub async fn adjust_vm(
        &self,
        name: &str,
        req: &kiln_api::AdjustRequest,
    ) -> Result<kiln_api::Adjusted, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/adjust", checked(name)?),
            Some(req),
        )
        .await
    }

    pub async fn usb_list(&self, name: &str) -> Result<Vec<UsbAttached>, Error> {
        self.get_json(&format!("/v1/vms/{}/usb", checked(name)?))
            .await
    }

    pub async fn usb_attach(
        &self,
        name: &str,
        device: &UsbAttachRequest,
    ) -> Result<UsbAttached, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/usb", checked(name)?),
            Some(device),
        )
        .await
    }

    /// The runs whose process logs a VM keeps, newest first.
    pub async fn logs(&self, name: &str) -> Result<Vec<kiln_api::LogRun>, Error> {
        self.get_json(&format!("/v1/vms/{}/logs", checked(name)?))
            .await
    }

    /// The end of one process's log of one run.
    pub async fn process_log(
        &self,
        name: &str,
        run: u64,
        process: &str,
    ) -> Result<kiln_api::LogText, Error> {
        if !process
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
        {
            return Err(Error::InvalidName(process.to_string()));
        }
        self.get_json(&format!("/v1/vms/{}/logs/{run}/{process}", checked(name)?))
            .await
    }

    /// Every identity a VM has had, and the brands a new one can have.
    pub async fn identities(&self, name: &str) -> Result<kiln_api::VmIdentities, Error> {
        self.get_json(&format!("/v1/vms/{}/identities", checked(name)?))
            .await
    }

    /// Gives a VM a new identity, of another brand when one is given.
    pub async fn create_identity(
        &self,
        name: &str,
        brand: Option<String>,
    ) -> Result<kiln_api::IdentityChange, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/identities", checked(name)?),
            Some(&kiln_api::NewIdentity { brand }),
        )
        .await
    }

    /// Gives a VM identity `number` again.
    pub async fn use_identity(
        &self,
        name: &str,
        number: u32,
    ) -> Result<kiln_api::IdentityChange, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/identities/{number}/use", checked(name)?),
            None::<&()>,
        )
        .await
    }

    /// A VM's snapshots, newest first.
    pub async fn snapshots(&self, name: &str) -> Result<Vec<kiln_api::Snapshot>, Error> {
        self.get_json(&format!("/v1/vms/{}/snapshots", checked(name)?))
            .await
    }

    /// Takes a snapshot of a stopped VM.
    pub async fn take_snapshot(
        &self,
        name: &str,
        label: Option<String>,
    ) -> Result<kiln_api::Snapshot, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!("/v1/vms/{}/snapshots", checked(name)?),
            Some(&kiln_api::NewSnapshot { label }),
        )
        .await
    }

    /// Rolls a stopped VM back to snapshot `id`.
    pub async fn revert_snapshot(&self, name: &str, id: &str) -> Result<kiln_api::Snapshot, Error> {
        self.send_json(
            hyper::Method::POST,
            &format!(
                "/v1/vms/{}/snapshots/{}/revert",
                checked(name)?,
                snapshot_id(id)?
            ),
            None::<&()>,
        )
        .await
    }

    /// Deletes snapshot `id`.
    pub async fn delete_snapshot(&self, name: &str, id: &str) -> Result<(), Error> {
        self.send_json(
            hyper::Method::DELETE,
            &format!("/v1/vms/{}/snapshots/{}", checked(name)?, snapshot_id(id)?),
            None::<&()>,
        )
        .await
    }

    /// Unplugs USB device `id`; returns the devices left.
    pub async fn usb_detach(&self, name: &str, id: &str) -> Result<Vec<UsbAttached>, Error> {
        // Device IDs go into the URL path too.
        let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if id.is_empty() || !id.chars().all(safe) {
            return Err(Error::InvalidId(id.to_string()));
        }
        self.send_json(
            hyper::Method::DELETE,
            &format!("/v1/vms/{}/usb/{id}", checked(name)?),
            None::<&()>,
        )
        .await
    }

    /// Follows `GET /v1/events`: every VM that is not stopped, then each
    /// change of state.
    pub async fn events(&self) -> Result<EventStream, Error> {
        let req = Request::get("/v1/events").body(Empty::<Bytes>::new())?;
        let resp = self.send(req).await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(Self::decode::<serde_json::Value>(resp)
                .await
                .err()
                .unwrap_or(Error::Status { status }));
        }
        Ok(EventStream {
            body: resp.into_body(),
            buf: Vec::new(),
        })
    }
}

/// State changes read from `GET /v1/events` (Server-Sent Events).
#[derive(Debug)]
pub struct EventStream {
    body: Incoming,
    buf: Vec<u8>,
}

impl EventStream {
    /// The next change; `None` when the daemon ends the stream.
    pub async fn next(&mut self) -> Option<Result<StateChange, Error>> {
        loop {
            if let Some(end) = self.buf.windows(2).position(|w| w == b"\n\n") {
                let block: Vec<u8> = self.buf.drain(..end + 2).collect();
                if let Some(change) = parse_event(&String::from_utf8_lossy(&block)) {
                    return Some(change);
                }
                continue;
            }
            match self.body.frame().await? {
                Ok(frame) => {
                    if let Ok(data) = frame.into_data() {
                        self.buf.extend_from_slice(&data);
                    }
                }
                Err(e) => return Some(Err(e.into())),
            }
        }
    }
}

/// One SSE block; only `state` events count, keep-alive comments do not.
fn parse_event(block: &str) -> Option<Result<StateChange, Error>> {
    let mut event = "message";
    let mut data = String::new();
    for line in block.lines() {
        if let Some(v) = line.strip_prefix("event:") {
            event = v.trim();
        } else if let Some(v) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(v.strip_prefix(' ').unwrap_or(v));
        }
    }
    (event == "state" && !data.is_empty()).then(|| serde_json::from_str(&data).map_err(Error::from))
}

/// Snapshot and history version ids are digits; anything else never reaches
/// the URL.
fn numeric_id(id: &str) -> Result<&str, Error> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::InvalidId(id.to_string()));
    }
    Ok(id)
}

fn snapshot_id(id: &str) -> Result<&str, Error> {
    numeric_id(id)
}

/// Percent-encodes one query parameter value (RFC 3986 unreserved bytes stay).
fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn checked(name: &str) -> Result<&str, Error> {
    if kiln_api::valid_vm_name(name) {
        Ok(name)
    } else {
        Err(Error::InvalidName(name.to_string()))
    }
}

/// Connection-level errors after the response was handed back (for example
/// the peer hanging up mid-body) are not actionable for callers.
fn log_connection_error(e: &hyper::Error) {
    if std::env::var_os("KILN_CLIENT_DEBUG").is_some() {
        eprintln!("kiln-client: connection error: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query_components() {
        assert_eq!(encode_query("abc-123_4.5~"), "abc-123_4.5~");
        assert_eq!(
            encode_query("/opt/vm studio/qemu?a=1&b=2"),
            "%2Fopt%2Fvm%20studio%2Fqemu%3Fa%3D1%26b%3D2"
        );
    }

    #[test]
    fn validates_numeric_ids() {
        assert_eq!(numeric_id("1700000000000").unwrap(), "1700000000000");
        assert!(numeric_id("").is_err());
        assert!(numeric_id("../123").is_err());
        assert!(numeric_id("12a").is_err());
    }
}
