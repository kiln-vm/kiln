use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use kilnd::listener::{self, PeerListener, SocketOrigin};
use kilnd::policy::AccessPolicy;
use tracing_subscriber::EnvFilter;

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

    /// Configuration directory: holds `vms/`.
    #[arg(long, env = "KILN_CONFIG_DIR", default_value = "/etc/kiln")]
    config_dir: PathBuf,

    /// Installed plan plugins, one directory each.
    #[arg(long, env = "KILN_PLUGINS_DIR", default_value = kiln_plugin::DEFAULT_PLUGINS_DIR)]
    plugins_dir: PathBuf,

    /// Persistent state: UEFI variables, TPM state.
    #[arg(long, default_value = "/var/lib/kiln")]
    state_dir: String,

    /// Runtime directory for sockets.
    #[arg(long, default_value = "/run/kiln")]
    run_dir: String,

    /// QEMU executable, unless a VM names its own.
    #[arg(long, env = "KILN_QEMU", default_value = "/usr/bin/qemu-system-x86_64")]
    qemu: String,

    #[arg(long, default_value = "/usr/bin/swtpm")]
    swtpm: String,

    /// Dedicated user plan plugins run as, when kilnd runs as root.
    #[arg(long, default_value = "kiln-plugin")]
    plugin_user: String,

    /// Probe this directory instead of `/` (for testing).
    #[arg(long, default_value = "/", hide = true)]
    host_root: PathBuf,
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
        print!("{}", kilnd::api::openapi_json());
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

    let plugin_user = nix::unistd::User::from_name(&args.plugin_user)
        .context("looking up the plugin user")?
        .map(|u| (u.uid.as_raw(), u.gid.as_raw()));
    if plugin_user.is_none() && nix::unistd::geteuid().is_root() {
        tracing::warn!(user = %args.plugin_user, "plugin user does not exist; plan plugins will not run");
    }
    let daemon = kilnd::Daemon {
        config_dir: args.config_dir.clone(),
        plugins_dir: args.plugins_dir.clone(),
        host_root: args.host_root.clone(),
        plan: kiln_plan::PlanContext {
            qemu_binary: args.qemu.clone(),
            swtpm_binary: args.swtpm.clone(),
            state_dir: args.state_dir.clone(),
            run_dir: args.run_dir.clone(),
        },
        plugin_user,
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
        kilnd::serve_with(listener, daemon, shutdown_signal()).await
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
