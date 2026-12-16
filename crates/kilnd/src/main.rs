use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use kilnd::listener::{self, PeerListener, SocketOrigin};
use kilnd::policy::AccessPolicy;
use tracing_subscriber::EnvFilter;
use utoipa::OpenApi;

/// The Kiln daemon. Runs as root and serves its API on a Unix socket.
#[derive(Parser)]
#[command(version)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// Socket path, used when not started by systemd socket activation.
    #[arg(long, env = "KILN_SOCKET", default_value = kiln_api::DEFAULT_SOCKET)]
    socket: PathBuf,

    /// Group allowed to connect; the socket file gets this group.
    /// Missing groups are skipped with a warning.
    #[arg(long, default_value = "kiln")]
    socket_group: String,

    /// File mode of the socket, in octal.
    #[arg(long, default_value = "660", value_parser = parse_octal)]
    socket_mode: u32,

    /// Extra uid allowed to connect (repeatable).
    #[arg(long = "allow-uid")]
    allow_uids: Vec<u32>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon (the default).
    Serve,
    /// Print the OpenAPI document and exit.
    Openapi,
}

fn parse_octal(s: &str) -> Result<u32, String> {
    u32::from_str_radix(s, 8).map_err(|e| format!("not an octal mode: {e}"))
}

fn main() -> anyhow::Result<()> {
    // Socket activation is checked first, while this is the only thread.
    let activated = listener::take_systemd_socket()?;
    let args = Args::parse();

    if let Some(Command::Openapi) = args.command {
        println!("{}", kilnd::api::ApiDoc::openapi().to_pretty_json()?);
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let group = match listener::group_id(&args.socket_group)? {
        Some(gid) => Some(gid),
        None => {
            tracing::warn!(group = %args.socket_group, "socket group does not exist; only root and the daemon's own user can connect");
            None
        }
    };
    let policy = AccessPolicy {
        daemon_uid: nix::unistd::geteuid().as_raw(),
        group,
        allowed_uids: args.allow_uids.clone(),
    };

    let (std_listener, origin) = match activated {
        Some(l) => (l, SocketOrigin::Systemd),
        None => (
            listener::bind_socket(&args.socket, args.socket_mode, group)?,
            SocketOrigin::Bound(args.socket.clone()),
        ),
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    let result = runtime.block_on(async {
        let listener = PeerListener::new(std_listener, policy)?;
        tracing::info!(origin = ?origin, uid = nix::unistd::geteuid().as_raw(), "kilnd {} listening", env!("CARGO_PKG_VERSION"));
        kilnd::serve(listener, shutdown_signal()).await
    });

    if let SocketOrigin::Bound(path) = &origin {
        let _ = std::fs::remove_file(path);
    }
    tracing::info!("kilnd stopped");
    result.context("serving the API")
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("installing the SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("installing the SIGINT handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    tracing::info!("shutting down");
}
