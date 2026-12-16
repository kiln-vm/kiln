//! HTTP-over-Unix-socket client for `kilnd`.
//!
//! The CLI uses the typed helpers; the web gateway uses [`Client::send`] to
//! forward requests as they are.

use std::error::Error as StdError;
use std::io;
use std::path::{Path, PathBuf};

use http_body_util::{BodyExt, Empty};
use hyper::body::{Body, Bytes, Incoming};
use hyper::header::{HOST, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use kiln_api::{ApiError, Health, Peer, VersionInfo};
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
    #[error("kilnd answered {status}: {} ({})", .body.message, .body.code)]
    Api { status: StatusCode, body: ApiError },
    #[error("kilnd answered {status} with an unreadable body")]
    Status { status: StatusCode },
    #[error("could not decode kilnd's answer: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("invalid request: {0}")]
    Request(#[from] hyper::http::Error),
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
        let resp = self.send(req).await?;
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
}

/// Connection-level errors after the response was handed back (for example
/// the peer hanging up mid-body) are not actionable for callers.
fn log_connection_error(e: &hyper::Error) {
    if std::env::var_os("KILN_CLIENT_DEBUG").is_some() {
        eprintln!("kiln-client: connection error: {e}");
    }
}
