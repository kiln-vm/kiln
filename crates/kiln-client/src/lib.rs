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
use kiln_api::{ApiError, Health, HostInfo, Peer, Plan, VersionInfo, VmDocument, VmSummary};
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
    #[error("「{0}」is not a VM name")]
    InvalidName(String),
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
            if let Err(e) = conn.await {
                log_connection_error(&e);
            }
        });
        req.headers_mut()
            .insert(HOST, HeaderValue::from_static(DAEMON_HOST));
        Ok(sender.send_request(req).await?)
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

    pub async fn list_vms(&self) -> Result<Vec<VmSummary>, Error> {
        self.get_json("/v1/vms").await
    }

    pub async fn get_vm(&self, name: &str) -> Result<VmDocument, Error> {
        self.get_json(&format!("/v1/vms/{}", checked(name)?)).await
    }

    /// Stores a configuration; the daemon adds an identity seed if missing.
    pub async fn put_vm(&self, name: &str, toml: &str) -> Result<VmDocument, Error> {
        self.send_toml(
            hyper::Method::PUT,
            &format!("/v1/vms/{}", checked(name)?),
            toml,
        )
        .await
    }

    pub async fn plan_vm(&self, name: &str) -> Result<Plan, Error> {
        self.get_json(&format!("/v1/vms/{}/plan", checked(name)?))
            .await
    }

    /// Plans a configuration without storing it.
    pub async fn plan_toml(&self, toml: &str) -> Result<Plan, Error> {
        self.send_toml(hyper::Method::POST, "/v1/plan", toml).await
    }
}

/// VM names go into the URL path, so only valid names are sent.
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
