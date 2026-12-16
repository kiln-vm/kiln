use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use kiln_client::Client;

/// Command-line client for kilnd. Talks to the daemon socket directly.
#[derive(Parser)]
#[command(name = "kiln", version)]
struct Args {
    /// The daemon's socket.
    #[arg(long, global = true, env = "KILN_SOCKET", default_value = kiln_api::DEFAULT_SOCKET)]
    socket: PathBuf,

    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Health, version and who the daemon thinks you are.
    Status,
    /// Daemon and API version.
    Version,
    /// Who the daemon thinks you are.
    Whoami,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    let client = Client::new(&args.socket);
    match run(&client, &args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kiln: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(client: &Client, args: &Args) -> anyhow::Result<()> {
    match args.command {
        Command::Version => {
            let v = client.version().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("{} {} (API {})", v.name, v.version, v.api_version);
            }
        }
        Command::Whoami => {
            let p = client.whoami().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                println!("uid {} gid {} — {}", p.uid, p.gid, reason(p.authorized_by));
            }
        }
        Command::Status => {
            let (h, v, p) = tokio::try_join!(client.health(), client.version(), client.whoami())?;
            if args.json {
                let all = serde_json::json!({ "health": h, "version": v, "peer": p });
                println!("{}", serde_json::to_string_pretty(&all)?);
            } else {
                println!("socket   {}", client.socket().display());
                let health = match h.status {
                    kiln_api::HealthStatus::Ok => "ok",
                };
                println!(
                    "daemon   {} {} (API {}) — {health}",
                    v.name, v.version, v.api_version
                );
                println!(
                    "you      uid {} gid {} — {}",
                    p.uid,
                    p.gid,
                    reason(p.authorized_by)
                );
            }
        }
    }
    Ok(())
}

fn reason(r: kiln_api::AuthReason) -> &'static str {
    use kiln_api::AuthReason::*;
    match r {
        Root => "allowed as root",
        DaemonUser => "allowed as the daemon's own user",
        AllowedUser => "allowed by --allow-uid",
        Group => "allowed as a member of the socket group",
    }
}
