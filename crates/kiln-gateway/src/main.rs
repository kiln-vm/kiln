use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use kiln_gateway::{Settings, token};
use tracing_subscriber::EnvFilter;

/// The Kiln web gateway. Run it as your own user, not as root.
#[derive(Parser)]
#[command(version)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// Address to listen on.
    #[arg(long, env = "KILN_GATEWAY_LISTEN", default_value = "127.0.0.1:8730")]
    listen: SocketAddr,

    /// The daemon's socket.
    #[arg(long, env = "KILN_SOCKET", default_value = kiln_api::DEFAULT_SOCKET)]
    daemon_socket: PathBuf,

    /// Token file [default: $XDG_CONFIG_HOME/kiln/gateway-token].
    #[arg(long, env = "KILN_GATEWAY_TOKEN_FILE")]
    token_file: Option<PathBuf>,

    /// Extra host name the gateway answers to, e.g. behind a reverse proxy
    /// (repeatable; a missing port means the listen port).
    #[arg(long = "allow-host")]
    allow_hosts: Vec<String>,

    /// Allow listening on a non-loopback address. Traffic is plain HTTP, so
    /// only do this behind a TLS reverse proxy or on a trusted network.
    #[arg(long)]
    allow_remote: bool,

    /// No login: every browser on this computer that opens the page can
    /// manage the VMs. Only with a loopback --listen and no --allow-host;
    /// other programs and users on this computer can then use it too.
    #[arg(long, env = "KILN_GATEWAY_NO_LOGIN")]
    no_login: bool,

    /// Allow running as root (not recommended: the gateway needs no privileges).
    #[arg(long)]
    allow_root: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the web UI and API (the default).
    Serve,
    /// Print a URL that logs a browser in, creating the token if needed.
    LoginUrl,
    /// Replace the token. Browsers already logged in stay logged in until
    /// the gateway restarts.
    RotateToken,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let token_path = args.token_file.clone().unwrap_or_else(token::default_path);

    match args.command {
        Some(Command::LoginUrl) => {
            let t = token::load_or_create(&token_path)?;
            println!("http://{}/#token={}", args.listen, t.expose());
            return Ok(());
        }
        Some(Command::RotateToken) => {
            token::rotate(&token_path)?;
            eprintln!("new token written to {}", token_path.display());
            return Ok(());
        }
        Some(Command::Serve) | None => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    if nix_is_root() && !args.allow_root {
        bail!("kiln-gateway should run as an ordinary user; pass --allow-root to override");
    }
    if !args.listen.ip().is_loopback() && !args.allow_remote {
        bail!(
            "{} is not a loopback address; pass --allow-remote if you really want to expose plain HTTP",
            args.listen
        );
    }
    if args.listen.ip().is_unspecified() && args.allow_hosts.is_empty() {
        tracing::warn!(
            "listening on all addresses: add --allow-host <name> or every request will be refused"
        );
    }

    if args.no_login && (!args.listen.ip().is_loopback() || !args.allow_hosts.is_empty()) {
        bail!("--no-login needs a loopback --listen address and no --allow-host");
    }
    let tok = token::load_or_create(&token_path)?;
    let state = kiln_gateway::state(Settings {
        listen: args.listen,
        daemon_socket: args.daemon_socket.clone(),
        token: tok,
        extra_hosts: args.allow_hosts.clone(),
        no_login: args.no_login,
    });
    tracing::info!(hosts = ?state.hosts.names(), daemon = %args.daemon_socket.display(), "kiln-gateway {} on http://{}", env!("CARGO_PKG_VERSION"), args.listen);
    if args.no_login {
        tracing::warn!(
            "no login: anyone on this computer who opens http://{} can manage the VMs",
            args.listen
        );
    } else {
        tracing::info!("run `kiln-gateway login-url` to get a login link");
    }

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?
        .block_on(async move {
            let listener = tokio::net::TcpListener::bind(args.listen)
                .await
                .with_context(|| format!("binding {}", args.listen))?;
            axum::serve(
                listener,
                kiln_gateway::router(state).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await
            .context("serving HTTP")
        })
}

fn nix_is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("installing the SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("installing the SIGINT handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}
