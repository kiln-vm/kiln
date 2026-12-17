use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use kiln_client::Client;

mod plugin;
mod show;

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
    /// What the daemon knows about this host: CPUs, KVM, IOMMU, devices, firmware.
    Host,
    /// VM configurations.
    #[command(subcommand)]
    Vm(VmCommand),
    /// Plan plugins: list, install, test. Works on files directly, without kilnd.
    #[command(subcommand)]
    Plugin(plugin::PluginCommand),
    /// Show the start plan for a VM: the QEMU command, host changes,
    /// placement and notes. Exits with 2 when the plan has errors.
    Plan {
        /// A stored VM.
        #[arg(required_unless_present = "file", conflicts_with = "file")]
        name: Option<String>,
        /// Plan a configuration file without storing it.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Print only the QEMU command line.
        #[arg(long)]
        argv: bool,
    },
}

#[derive(Subcommand)]
enum VmCommand {
    /// List configurations.
    List,
    /// Print a stored configuration.
    Show { name: String },
    /// Store a configuration file (create or replace). The name is taken
    /// from the file; an identity seed is added when missing.
    Apply { file: PathBuf },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    if let Command::Plugin(cmd) = &args.command {
        return plugin::run(cmd, args.json).unwrap_or_else(|e| {
            eprintln!("kiln: {e}");
            ExitCode::FAILURE
        });
    }
    let client = Client::new(&args.socket);
    match run(&client, &args).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("kiln: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Exit code for a plan that has errors.
const PLAN_HAS_ERRORS: u8 = 2;

async fn run(client: &Client, args: &Args) -> anyhow::Result<ExitCode> {
    match &args.command {
        Command::Host => {
            let h = client.host().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&h)?);
            } else {
                print!("{}", show::host(&h));
            }
        }
        Command::Vm(VmCommand::List) => {
            let list = client.list_vms().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("no VM configurations yet; store one with `kiln vm apply <file>`");
            } else {
                for vm in list {
                    let state = if vm.valid { "" } else { "  (invalid)" };
                    println!("{:<24} {}{state}", vm.name, vm.description);
                }
            }
        }
        Command::Vm(VmCommand::Show { name }) => {
            let doc = client.get_vm(name).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&doc)?);
            } else {
                print!("{}", doc.text);
                for i in &doc.issues {
                    eprintln!("invalid: {i}");
                }
            }
        }
        Command::Vm(VmCommand::Apply { file }) => {
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("reading {}", file.display()))?;
            let name = toml::from_str::<toml::Table>(&text)
                .ok()
                .and_then(|t| t.get("name")?.as_str().map(str::to_string))
                .context("the file has no `name`")?;
            let doc = client.put_vm(&name, &text).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&doc)?);
            } else {
                println!("stored {name}");
                if !text.contains("seed") && doc.text.contains("seed") {
                    println!(
                        "an identity seed was added; `kiln vm show {name}` prints the stored file"
                    );
                }
            }
        }
        Command::Plan { name, file, argv } => {
            let plan = match (name, file) {
                (_, Some(f)) => {
                    let text = std::fs::read_to_string(f)
                        .with_context(|| format!("reading {}", f.display()))?;
                    client.plan_toml(&text).await?
                }
                (Some(n), None) => client.plan_vm(n).await?,
                (None, None) => unreachable!("clap requires one"),
            };
            if args.json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else if *argv {
                println!("{}", show::command_line(&plan.qemu.argv, " "));
            } else {
                print!("{}", show::plan(&plan));
            }
            if !plan.ok {
                return Ok(ExitCode::from(PLAN_HAS_ERRORS));
            }
        }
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
        Command::Plugin(_) => unreachable!("handled in main"),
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
    Ok(ExitCode::SUCCESS)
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
