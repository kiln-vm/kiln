//! The daemon's Unix socket: binding it, taking it over from systemd, and
//! tagging every accepted connection with its peer credentials.

use std::io;
use std::os::fd::{FromRawFd, RawFd};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use kiln_api::AuthReason;
use tokio::net::{UnixListener, UnixStream};

use crate::policy::{AccessPolicy, PeerCred};

/// First file descriptor systemd passes (`SD_LISTEN_FDS_START`).
const SD_LISTEN_FDS_START: RawFd = 3;

/// How the daemon got its socket.
#[derive(Debug)]
pub enum SocketOrigin {
    /// Passed in by systemd socket activation: systemd owns the file.
    Systemd,
    /// Bound by the daemon itself: it removes the file on exit.
    Bound(PathBuf),
}

/// Takes the socket systemd passed in, if this process was socket-activated.
///
/// Must run before any other thread starts: it reads and then clears the
/// `LISTEN_*` variables so that child processes never inherit them.
pub fn take_systemd_socket() -> anyhow::Result<Option<std::os::unix::net::UnixListener>> {
    let pid_matches = std::env::var("LISTEN_PID")
        .ok()
        .and_then(|p| p.parse::<u32>().ok())
        .is_some_and(|p| p == std::process::id());
    if !pid_matches {
        return Ok(None);
    }
    let fds: u32 = std::env::var("LISTEN_FDS")
        .context("LISTEN_PID is set but LISTEN_FDS is not")?
        .parse()
        .context("LISTEN_FDS is not a number")?;
    // SAFETY: called from `main` before the runtime or any thread exists.
    unsafe {
        std::env::remove_var("LISTEN_PID");
        std::env::remove_var("LISTEN_FDS");
        std::env::remove_var("LISTEN_FDNAMES");
    }
    if fds != 1 {
        bail!("systemd passed {fds} sockets; kilnd expects exactly one (see kilnd.socket)");
    }
    // SAFETY: systemd hands this descriptor to us and nothing else owns it.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(SD_LISTEN_FDS_START) };
    let fd = std::os::fd::AsFd::as_fd(&listener);
    nix::fcntl::fcntl(
        fd,
        nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
    )
    .context("setting FD_CLOEXEC on the systemd socket")?;
    listener
        .local_addr()
        .context("systemd socket is not a Unix stream socket")?;
    Ok(Some(listener))
}

/// Binds the socket at `path` with the given file mode and group.
///
/// A stale socket file left by a crashed daemon is replaced; a live one (some
/// other kilnd answers on it) or a path that is not a socket is an error.
pub fn bind_socket(
    path: &Path,
    mode: u32,
    group: Option<u32>,
) -> anyhow::Result<std::os::unix::net::UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                bail!("another kilnd is already listening on {}", path.display());
            }
            std::fs::remove_file(path)
                .with_context(|| format!("removing stale socket {}", path.display()))?;
        }
        Ok(_) => bail!(
            "{} exists and is not a socket; refusing to replace it",
            path.display()
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("inspecting {}", path.display())),
    }
    // Under the usual umask (022) the socket is born without group or world
    // write permission, so nobody else can connect before the chmod below.
    let listener = std::os::unix::net::UnixListener::bind(path)
        .with_context(|| format!("binding {}", path.display()))?;
    if let Some(gid) = group {
        match nix::unistd::chown(path, None, Some(nix::unistd::Gid::from_raw(gid))) {
            Ok(()) => {}
            // An ordinary user who is not in the group (development runs):
            // the socket keeps the user's own group, as when it is missing.
            Err(nix::errno::Errno::EPERM) if !nix::unistd::geteuid().is_root() => {
                tracing::warn!(gid, path = %path.display(), "cannot give the socket the group; only root and the daemon's own user can connect");
            }
            Err(e) => {
                return Err(e).with_context(|| format!("setting the group of {}", path.display()));
            }
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("setting the mode of {}", path.display()))?;
    Ok(listener)
}

/// Looks up a group id by name.
pub fn group_id(name: &str) -> anyhow::Result<Option<u32>> {
    Ok(nix::unistd::Group::from_name(name)
        .with_context(|| format!("looking up group {name}"))?
        .map(|g| g.gid.as_raw()))
}

/// What a request handler learns about the connection it came in on.
#[derive(Debug, Clone)]
pub struct PeerInfo {
    pub cred: PeerCred,
    /// `None` when the policy refused the peer; the request is then answered
    /// with 403 before it reaches any handler.
    pub auth: Option<AuthReason>,
}

/// A Unix listener that reads each peer's credentials on accept.
pub struct PeerListener {
    inner: UnixListener,
    policy: AccessPolicy,
}

impl PeerListener {
    pub fn new(
        listener: std::os::unix::net::UnixListener,
        policy: AccessPolicy,
    ) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self {
            inner: UnixListener::from_std(listener)?,
            policy,
        })
    }
}

impl Listener for PeerListener {
    type Io = UnixStream;
    type Addr = PeerInfo;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let stream = match self.inner.accept().await {
                Ok((stream, _)) => stream,
                Err(e) => {
                    tracing::warn!(error = %e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let cred = match stream.peer_cred() {
                Ok(c) => PeerCred::with_proc_groups(c.uid(), c.gid(), c.pid()),
                Err(e) => {
                    tracing::warn!(error = %e, "could not read peer credentials; dropping connection");
                    continue;
                }
            };
            let auth = self.policy.authorize(&cred);
            if auth.is_none() {
                tracing::warn!(uid = cred.uid, gid = cred.gid, pid = ?cred.pid, "refusing unauthorized peer");
            }
            return (stream, PeerInfo { cred, auth });
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a Unix listener has no peer of its own",
        ))
    }
}

impl Connected<IncomingStream<'_, PeerListener>> for PeerInfo {
    fn connect_info(stream: IncomingStream<'_, PeerListener>) -> Self {
        stream.remote_addr().clone()
    }
}
