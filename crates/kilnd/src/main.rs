use std::path::PathBuf;

use anyhow::Context;
use clap::builder::{OsStringValueParser, TypedValueParser};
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

    /// Persistent state: UEFI variables, TPM state, history, identities, snapshots.
    #[arg(long, default_value = "/var/lib/kiln")]
    state_dir: PathBuf,

    /// Runtime directory: running VMs' instance directories.
    #[arg(long, default_value = "/run/kiln")]
    run_dir: PathBuf,

    /// QEMU executable, unless a VM names its own.
    #[arg(long, env = "KILN_QEMU", default_value = "/usr/bin/qemu-system-x86_64")]
    qemu: String,

    #[arg(long, default_value = "/usr/bin/swtpm")]
    swtpm: String,

    /// qemu-img, for creating disk images.
    #[arg(long, default_value = "/usr/bin/qemu-img")]
    qemu_img: PathBuf,

    /// Dedicated user plan plugins run as, when kilnd runs as root.
    #[arg(long, default_value = "kiln-plugin")]
    plugin_user: String,

    /// Dedicated user QEMU and swtpm run as, when kilnd runs as root.
    /// VMs do not start when it does not exist; `root` runs them as root.
    #[arg(long, default_value = "kiln-qemu")]
    qemu_user: String,

    /// Audit log: one JSON line per request that changes something.
    /// An empty value keeps records only in kilnd's own log (the journal).
    // clap's parser for paths refuses an empty value.
    #[arg(
        long,
        default_value = "/var/log/kiln/audit.log",
        value_parser = OsStringValueParser::new().map(PathBuf::from)
    )]
    audit_log: PathBuf,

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

    let run_as = kilnd::machines::RunAs::resolve(&args.qemu_user).map_err(anyhow::Error::msg)?;
    match &run_as {
        kilnd::machines::RunAs::Missing(name) => {
            tracing::warn!(user = %name, "QEMU user does not exist; VMs will not start")
        }
        kilnd::machines::RunAs::Kilnd if nix::unistd::geteuid().is_root() => {
            tracing::warn!("QEMU runs as root (--qemu-user root)")
        }
        _ => {}
    }
    let plugin_user = nix::unistd::User::from_name(&args.plugin_user)
        .context("looking up the plugin user")?
        .map(|u| (u.uid.as_raw(), u.gid.as_raw()));
    if plugin_user.is_none() && nix::unistd::geteuid().is_root() {
        tracing::warn!(user = %args.plugin_user, "plugin user does not exist; plan plugins will not run");
    }
    let daemon = std::sync::Arc::new(kilnd::Daemon {
        config_dir: args.config_dir.clone(),
        plugins_dir: args.plugins_dir.clone(),
        host_root: args.host_root.clone(),
        plan: kiln_plan::PlanContext {
            qemu_binary: args.qemu.clone(),
            swtpm_binary: args.swtpm.clone(),
            ..kiln_plan::PlanContext::default()
        },
        plugin_user,
        qemu_img: args.qemu_img.clone(),
        machines: std::sync::Arc::new(
            kilnd::machines::Machines::with_host_changes(kilnd::machines::HostChanges::system(
                &args.host_root,
                args.state_dir.join("journal"),
            ))
            .with_run_as(run_as)
            .with_host_root(&args.host_root)
            .with_layout(kilnd::machines::Layout {
                state: args.state_dir.clone(),
                run: args.run_dir.clone(),
            }),
        ),
        stats: std::sync::Arc::default(),
        audit: std::sync::Arc::new(if args.audit_log.as_os_str().is_empty() {
            kilnd::audit::Audit::default()
        } else {
            kilnd::audit::Audit::to_file(&args.audit_log)
        }),
        ..kilnd::Daemon::default()
    });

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
    let machines = daemon.machines.clone();
    let config_dir = args.config_dir.clone();
    // Every VM file gets its ID before anything is looked up by it.
    let ids = kilnd::migrate::ids(&daemon);
    let result = runtime.block_on(async {
        // VMs a previous kilnd left running.
        machines.recover(&ids).await;
        // A USB device plugged in again gets a new device file; hand it to
        // the QEMU waiting for it.
        tokio::spawn(machines.clone().watch_usb());
        // Then the storage of the VMs that do not run moves to the ID
        // layout; the others move before their next start.
        for (vm, r) in kilnd::migrate::all(&daemon, &ids) {
            match r {
                Ok(n) => tracing::info!(vm = %vm, entries = n, "storage migrated"),
                Err(e) => tracing::warn!(vm = %vm, error = %e, "storage not migrated"),
            }
        }
        // What should run: autostart after a host boot, restarts of what
        // ended while kilnd was away, and from now on after each run.
        let todo = kilnd::lifecycle::on_start(&daemon, &ids);
        tokio::spawn(kilnd::lifecycle::run(daemon.clone(), todo));
        let listener = PeerListener::new(std_listener, policy)?;
        tracing::info!(origin = ?origin, uid = nix::unistd::geteuid().as_raw(), "kilnd {} listening", env!("CARGO_PKG_VERSION"));
        let served = kilnd::serve_with(listener, daemon, shutdown_signal()).await;

        // VMs keep running when only kilnd stops (an upgrade, a restart):
        // the next kilnd takes them over. When the whole host shuts down,
        // shut the guests down properly first.
        if host_is_stopping() {
            let grace = kilnd::daemon::read_host_config(&config_dir)
                .map(|c| c.shutdown.timeout.0)
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "host.toml unreadable; using the default shutdown timeout");
                    kiln_spec::ShutdownTimeout::default().0
                });
            tracing::info!(timeout = ?grace, "host is shutting down; shutting down VMs");
            for (vm, result) in machines.shutdown_all(grace).await {
                match result {
                    Ok(how) => tracing::info!(vm = %vm, ?how, "VM stopped"),
                    Err(e) => tracing::error!(vm = %vm, error = %e, "VM did not stop"),
                }
            }
        } else {
            machines.release().await;
        }
        served
    });

    if let SocketOrigin::Bound(path) = &origin {
        let _ = std::fs::remove_file(path);
    }
    tracing::info!("kilnd stopped");
    result.context("serving the API")
}

/// Whether systemd is shutting the host down (`systemctl is-system-running`
/// says `stopping`). Without systemd the answer is no.
fn host_is_stopping() -> bool {
    kilnd::tool::run_sync(
        std::path::Path::new("systemctl"),
        ["is-system-running"],
        std::time::Duration::from_secs(5),
    )
    .is_ok_and(|out| String::from_utf8_lossy(&out).trim() == "stopping")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_log_can_be_turned_off() {
        let audit_log = |args: &[&str]| Args::try_parse_from(args).unwrap().audit_log;
        let default = PathBuf::from("/var/log/kiln/audit.log");
        assert_eq!(audit_log(&["kilnd"]), default);
        assert_eq!(audit_log(&["kilnd", "--audit-log", ""]), PathBuf::new());
        assert_eq!(audit_log(&["kilnd", "--audit-log="]), PathBuf::new());
    }
}
