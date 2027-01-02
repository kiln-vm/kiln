use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use kiln_client::Client;

#[macro_use]
mod output;

mod edit;
mod plugin;
mod show;
mod vnc;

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
    /// What the daemon knows about this host: CPUs, KVM, IOMMU, devices,
    /// firmware, status, host.toml and active host changes.
    Host {
        /// Instead, check kernel and BIOS settings and suggest kernel
        /// command-line options. Changes nothing.
        #[arg(long)]
        advice: bool,
        #[command(subcommand)]
        command: Option<HostCommand>,
    },
    /// VM configurations and running VMs.
    #[command(subcommand)]
    Vm(VmCommand),
    /// Disk images: list storage or create a new qcow2 image.
    #[command(subcommand)]
    Disk(DiskCommand),
    /// USB devices of a running VM: list, plug in, unplug. Changes last for
    /// this run only.
    #[command(subcommand)]
    Usb(UsbCommand),
    /// Follow state changes of all VMs until interrupted.
    Events,
    /// kilnd's event log (newest entries, oldest first).
    Log {
        /// Only entries about this VM.
        #[arg(long)]
        vm: Option<String>,
        /// At most this many entries.
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Recent host CPU and running VM vCPU / VM-exit monitoring samples.
    Stats {
        /// Show a summary line for every sample kept in memory (up to 10 minutes).
        #[arg(long)]
        all: bool,
    },
    /// kilnd's audit log, newest first: who changed what, and the answer.
    Audit {
        /// Only requests about this VM.
        #[arg(long)]
        vm: Option<String>,
        /// At most this many records.
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Measure how late timers fire on host CPUs, from the host side
    /// (like cyclictest). CPUs running VMs use are skipped.
    Bench {
        /// CPUs to measure, e.g. 4-7,20-23 [default: every free CPU].
        #[arg(long)]
        cpus: Option<String>,
        /// How long to measure, in seconds.
        #[arg(long, default_value_t = 10)]
        seconds: u32,
        /// Timer period in microseconds.
        #[arg(long, default_value_t = 1000)]
        interval_us: u32,
        /// SCHED_FIFO priority of the measuring threads; 0 for normal scheduling.
        #[arg(long, default_value_t = 80)]
        priority: u8,
    },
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
        #[command(flatten)]
        once: OnceArgs,
    },
}

/// Changes for one start only; the configuration stays as it is.
#[derive(clap::Args, Default)]
struct OnceArgs {
    /// Apply this argument set of the configuration: the `[[qemu.arg]]`
    /// entries with `with = "<NAME>"`. Repeatable.
    #[arg(long = "with", value_name = "NAME")]
    with: Vec<String>,
    /// Edit a QEMU argument for this start, written like one `[[qemu.arg]]`
    /// entry as a TOML inline table, e.g. '{ id = "cpu", unset = ["invtsc"] }'
    /// or '{ flag = "-device", value = "virtio-rng-pci" }'. Repeatable.
    #[arg(long = "edit", value_name = "TOML")]
    edits: Vec<String>,
    /// Do not run this plugin of the configuration this time. Repeatable.
    #[arg(long = "skip-plugin", value_name = "NAME")]
    skip_plugins: Vec<String>,
}

impl OnceArgs {
    fn options(&self) -> anyhow::Result<kiln_api::StartOptions> {
        let args = self
            .edits
            .iter()
            .map(|t| {
                let mut table: toml::Table = toml::from_str(&format!("e = {t}"))?;
                let e = table.remove("e").context("empty")?;
                Ok(e.try_into::<kiln_spec::ArgEdit>()?)
            })
            .map(|r: anyhow::Result<_>| r.with_context(|| "--edit takes a TOML inline table"))
            .collect::<anyhow::Result<_>>()?;
        Ok(kiln_api::StartOptions {
            with: self.with.clone(),
            args,
            skip_plugins: self.skip_plugins.clone(),
        })
    }
}

#[derive(Subcommand)]
enum HostCommand {
    /// Check kernel and BIOS settings and suggest kernel command-line options.
    Advice,
    /// Live host status: hostname, machine model, uptime, load, memory, QEMU.
    Status,
    /// Which host CPUs are reserved and which running VMs hold the rest.
    Cpus,
    /// Host changes currently in effect for running VMs (undo journals).
    Changes,
    /// Check whether a QEMU binary path is usable (default: host's default QEMU).
    Qemu {
        /// Absolute path to a QEMU binary.
        binary: Option<String>,
    },
    /// View or update `host.toml`.
    #[command(subcommand)]
    Config(HostConfigCommand),
}

#[derive(Subcommand)]
enum HostConfigCommand {
    /// Print the stored `host.toml` (or the minimal default when none exists).
    Show,
    /// Store a `host.toml` file after validating it.
    Apply { file: PathBuf },
    /// Open `host.toml` in `$VISUAL` / `$EDITOR` and save it on exit.
    Edit,
}

#[derive(Subcommand)]
enum DiskCommand {
    /// Show the default disk directory, free space and files (or list PATH).
    #[command(visible_alias = "ls")]
    List {
        /// Absolute host directory path to list; defaults to `<state_dir>/disks`.
        path: Option<String>,
    },
    /// Create an empty qcow2 disk image via kilnd; never overwrites.
    Create {
        /// File name inside the default disk directory (`.qcow2` added if omitted),
        /// or an absolute path ending in `.qcow2`.
        path: String,
        /// Virtual size, e.g. `128G` or `1T`.
        #[arg(long)]
        size: String,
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
    /// Open a stored VM configuration in `$VISUAL` / `$EDITOR` and save it.
    Edit { name: String },
    /// Delete a stopped VM's configuration. Kept in history; disks and
    /// firmware state are left untouched.
    Delete { name: String },
    /// Earlier versions of a VM's configuration: list, view, or revert to one.
    #[command(subcommand)]
    History(HistoryCommand),
    /// Plan and start a VM; returns once the guest runs.
    Start {
        name: String,
        #[command(flatten)]
        once: OnceArgs,
    },
    /// Expose a running VM's VNC screen on a local TCP port for a VNC viewer.
    Vnc {
        name: String,
        /// Request keyboard and mouse control (requires `display.input = true`).
        #[arg(long)]
        control: bool,
        /// Local address to listen on.
        #[arg(long, default_value = "127.0.0.1:5900")]
        listen: String,
        /// Exit after the first VNC viewer disconnects.
        #[arg(long)]
        once: bool,
    },
    /// Press the power button and wait for the guest to shut down; stop
    /// QEMU if it has not after the timeout.
    Shutdown {
        name: String,
        /// Seconds to wait; default `[shutdown] timeout` in host.toml.
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Stop QEMU at once, without asking the guest (like pulling the plug).
    Stop { name: String },
    /// Reset the guest, like the reset button.
    Reset { name: String },
    /// Pause the guest.
    Pause { name: String },
    /// Let a paused guest run again.
    Resume { name: String },
    /// State of one VM, or of all of them.
    Status { name: Option<String> },
    /// The computer the guest sees: brand, model and serial numbers. Every
    /// identity a VM has had is kept, and it can go back to any of them.
    #[command(subcommand)]
    Identity(IdentityCommand),
    /// Snapshots of a stopped VM's disks and firmware state.
    #[command(subcommand)]
    Snapshot(SnapshotCommand),
    /// QEMU's and its helpers' logs of the recent runs (the newest ten).
    /// With no run, lists the runs; `latest` is the newest.
    Logs {
        name: String,
        /// The run: its number from the list, or `latest`.
        run: Option<String>,
        /// Which process's log.
        #[arg(long, default_value = "qemu")]
        process: String,
    },
    /// Change a running VM: where its threads run, their priority, host
    /// tuning. Other changes need a restart. Lasts until the VM stops,
    /// unless --save.
    Adjust {
        name: String,
        /// `exclusive`, `shared`, `none` or a host CPU list.
        #[arg(long)]
        pin: Option<String>,
        /// Host CPUs for QEMU's other threads, or `default`.
        #[arg(long, value_name = "CPUS|default")]
        emulator_cpus: Option<String>,
        /// Host CPUs for the disks' IO threads, or `default`.
        #[arg(long, value_name = "CPUS|default")]
        iothread_cpus: Option<String>,
        /// Nice value of the vCPU threads (−20 to 19), or `default`.
        #[arg(long, value_name = "N|default", allow_hyphen_values = true)]
        nice: Option<String>,
        /// Keep host processes off the VM's CPUs.
        #[arg(long, value_name = "on|off")]
        isolate_host: Option<OnOff>,
        /// Move host interrupts off the VM's CPUs.
        #[arg(long, value_name = "on|off")]
        migrate_irqs: Option<OnOff>,
        /// The `performance` governor on the VM's CPUs.
        #[arg(long, value_name = "on|off")]
        performance: Option<OnOff>,
        /// KVM's halt_poll_ns, or `default`.
        #[arg(long, value_name = "NS|default")]
        halt_poll_ns: Option<String>,
        /// Also write the changes into the configuration file.
        #[arg(long)]
        save: bool,
    },
}

#[derive(Subcommand)]
enum HistoryCommand {
    /// List saved earlier versions of a VM's configuration, newest first.
    List { name: String },
    /// Print one saved earlier version of a VM's configuration.
    Show { name: String, id: String },
    /// Replace the current configuration with an earlier version.
    Revert { name: String, id: String },
}

#[derive(Subcommand)]
enum IdentityCommand {
    /// List every identity a VM has had; `*` marks the one it starts with.
    List { name: String },
    /// Show the brand, models and numbers of an identity.
    Show {
        name: String,
        /// Its number in the list; by default the one the VM starts with.
        number: Option<u32>,
    },
    /// Make a new identity and switch to it; the VM has it from its next
    /// start.
    Create {
        name: String,
        /// The brand, one of those `list` shows; by default it stays as it
        /// is.
        #[arg(long)]
        brand: Option<String>,
    },
    /// Switch to an identity in the list, its brand included; the VM has it
    /// from its next start.
    Use { name: String, number: u32 },
}

#[derive(Subcommand)]
enum SnapshotCommand {
    /// List a VM's snapshots, newest first.
    List { name: String },
    /// Take a snapshot; the VM must be stopped.
    Create {
        name: String,
        /// A name for it.
        #[arg(long)]
        label: Option<String>,
    },
    /// Roll the disks and firmware state back to a snapshot. What was
    /// written since is lost.
    Revert { name: String, id: String },
    /// Delete a snapshot.
    Delete { name: String, id: String },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

/// `default` → `Some(None)`; anything else parsed.
fn or_default<T: std::str::FromStr>(
    v: &Option<String>,
    what: &str,
) -> anyhow::Result<Option<Option<T>>>
where
    T::Err: std::fmt::Display,
{
    match v.as_deref() {
        None => Ok(None),
        Some("default") => Ok(Some(None)),
        Some(s) => s
            .parse()
            .map(|v| Some(Some(v)))
            .map_err(|e| anyhow::anyhow!("--{what}: {e}")),
    }
}

#[derive(Subcommand)]
enum UsbCommand {
    /// USB devices plugged into a running VM.
    List { vm: String },
    /// Plug a host USB device into a running VM: give `vendor:product`
    /// (as `lsusb` shows the ID), or --bus and --addr.
    Attach {
        vm: String,
        /// `258a:01b6`: reconnects by itself after a replug.
        #[arg(required_unless_present = "bus", conflicts_with_all = ["bus", "addr"])]
        device: Option<String>,
        /// Bus number, with --addr: exactly this device.
        #[arg(long, requires = "addr")]
        bus: Option<u32>,
        /// Device address on the bus (lsusb's "Device").
        #[arg(long, requires = "bus")]
        addr: Option<u32>,
    },
    /// Unplug a USB device from a running VM; the ID is from `kiln usb list`.
    Detach { vm: String, id: String },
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
        Command::Host {
            advice: true,
            command: Some(_),
        } => {
            anyhow::bail!("--advice cannot be combined with a host subcommand");
        }
        Command::Host {
            advice: true,
            command: None,
        }
        | Command::Host {
            advice: false,
            command: Some(HostCommand::Advice),
        } => {
            let a = client.host_advice().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&a)?);
            } else {
                for n in &a.notes {
                    let level = match n.level {
                        kiln_plan::Level::Info => "info",
                        kiln_plan::Level::Warn => "warning",
                        kiln_plan::Level::Error => "error",
                    };
                    println!("{level:<8} {}", n.message);
                }
                if a.cmdline.is_empty() {
                    println!("\nno kernel command-line changes suggested");
                } else {
                    println!(
                        "\nsuggested kernel command-line options (add them in the boot loader, then reboot):\n  {}",
                        a.cmdline.join(" ")
                    );
                }
            }
        }
        Command::Host {
            advice: false,
            command: None,
        } => {
            let h = client.host().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&h)?);
            } else {
                print!("{}", show::host(&h));
            }
        }
        Command::Host {
            advice: false,
            command: Some(HostCommand::Status),
        } => {
            let s = client.host_status().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                print!("{}", show::host_status(&s));
            }
        }
        Command::Host {
            advice: false,
            command: Some(HostCommand::Cpus),
        } => {
            let c = client.host_cpus().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                print!("{}", show::host_cpus(&c));
            }
        }
        Command::Host {
            advice: false,
            command: Some(HostCommand::Changes),
        } => {
            let g = client.host_changes().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&g)?);
            } else {
                print!("{}", show::host_changes(&g));
            }
        }
        Command::Host {
            advice: false,
            command: Some(HostCommand::Qemu { binary }),
        } => {
            let q = client.check_qemu(binary.as_deref()).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&q)?);
            } else {
                println!("{:<10} {}", "binary", q.binary);
                if let Some(v) = &q.version {
                    println!("{:<10} {v}", "version");
                }
                if let Some(p) = &q.problem {
                    println!("{:<10} {p}", "problem");
                }
            }
            if q.problem.is_some() {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Host {
            advice: false,
            command: Some(HostCommand::Config(cmd)),
        } => match cmd {
            HostConfigCommand::Show => {
                let doc = client.get_host_config().await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&doc)?);
                } else {
                    if !doc.exists {
                        eprintln!("# host.toml does not exist yet (showing default template)");
                    }
                    print!("{}", doc.text);
                    for i in &doc.issues {
                        eprintln!("invalid: {i}");
                    }
                }
            }
            HostConfigCommand::Apply { file } => {
                let text = std::fs::read_to_string(file)
                    .with_context(|| format!("reading {}", file.display()))?;
                let doc = client.put_host_config(&text, None).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&doc)?);
                } else {
                    println!("stored host.toml");
                }
            }
            HostConfigCommand::Edit => {
                let doc = client.get_host_config().await?;
                let rev = doc.revision.clone();
                let outcome = edit::edit_and_save("host", &doc.text, |edited| {
                    let rev = rev.clone();
                    async move { client.put_host_config(&edited, Some(&rev)).await }
                })
                .await?;
                match outcome {
                    edit::EditOutcome::Unchanged => {
                        if args.json {
                            println!("{}", serde_json::json!({ "changed": false }));
                        } else {
                            println!("no changes");
                        }
                    }
                    edit::EditOutcome::Saved(saved) => {
                        if args.json {
                            println!("{}", serde_json::to_string_pretty(&saved)?);
                        } else {
                            println!("stored host.toml");
                        }
                    }
                }
            }
        },
        Command::Disk(DiskCommand::List { path }) => match path {
            None => {
                let storage = client.disk_storage().await?;
                let listing = match client.list_dir(Some(&storage.dir)).await {
                    Ok(l) => Some(l),
                    Err(kiln_client::Error::Api { status, .. }) if status == 404 => None,
                    Err(e) => return Err(e.into()),
                };
                if args.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "storage": storage,
                            "listing": listing,
                        }))?
                    );
                } else {
                    println!("{:<10} {}", "directory", storage.dir);
                    if let Some(free) = storage.free_bytes {
                        println!("{:<10} {}", "free", show::human_bytes(free));
                    }
                    match listing {
                        Some(l) if !l.entries.is_empty() => {
                            for line in show::dir_listing(&l).lines().skip(1) {
                                println!("{line}");
                            }
                        }
                        _ => println!("  (empty)"),
                    }
                }
            }
            Some(dir) => {
                let listing = client.list_dir(Some(dir)).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&listing)?);
                } else {
                    print!("{}", show::dir_listing(&listing));
                }
            }
        },
        Command::Disk(DiskCommand::Create { path, size }) => {
            let full_path = resolve_disk_path(client, path).await?;
            let created = client
                .create_disk(&kiln_api::NewDisk {
                    path: full_path,
                    size: size.clone(),
                })
                .await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&created)?);
            } else {
                println!(
                    "created {} ({})",
                    created.path,
                    kiln_spec::MemSize::from_mib(created.size_mib)
                );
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
                    let invalid = if vm.valid { "" } else { "  (invalid)" };
                    println!(
                        "{:<24} {:<13} {}{invalid}",
                        vm.name,
                        state_name(vm.state),
                        vm.description
                    );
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
        Command::Vm(VmCommand::Edit { name }) => {
            let doc = client.get_vm(name).await?;
            let rev = doc.revision.clone();
            let outcome = edit::edit_and_save(&format!("vm-{name}"), &doc.text, |edited| {
                let rev = rev.clone();
                async move { client.put_vm_revision(name, &edited, Some(&rev)).await }
            })
            .await?;
            match outcome {
                edit::EditOutcome::Unchanged => {
                    if args.json {
                        println!("{}", serde_json::json!({ "vm": name, "changed": false }));
                    } else {
                        println!("no changes");
                    }
                }
                edit::EditOutcome::Saved(saved) => {
                    if args.json {
                        println!("{}", serde_json::to_string_pretty(&saved)?);
                    } else {
                        println!("stored {name}");
                    }
                }
            }
        }
        Command::Vm(VmCommand::Delete { name }) => {
            client.delete_vm(name).await?;
            if args.json {
                println!("{}", serde_json::json!({ "deleted": name }));
            } else {
                println!(
                    "deleted {name} (kept in history; disks and firmware state were not touched)"
                );
            }
        }
        Command::Vm(VmCommand::History(cmd)) => match cmd {
            HistoryCommand::List { name } => {
                let list = client.vm_history(name).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else if list.is_empty() {
                    println!("no history");
                } else {
                    for v in list {
                        println!(
                            "{:<16} {}  {}",
                            v.id,
                            local_time(v.time),
                            show::human_bytes(v.size)
                        );
                    }
                }
            }
            HistoryCommand::Show { name, id } => {
                let ver = client.vm_history_version(name, id).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&ver)?);
                } else {
                    print!("{}", ver.text);
                }
            }
            HistoryCommand::Revert { name, id } => {
                let ver = client.vm_history_version(name, id).await?;
                let doc = client.put_vm(name, &ver.text).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&doc)?);
                } else {
                    println!("reverted {name} to version {id}");
                }
            }
        },
        Command::Vm(VmCommand::Start { name, once }) => {
            let st = client.start_vm_with(name, &once.options()?).await?;
            print_status(args.json, &st)?;
        }
        Command::Vm(VmCommand::Vnc {
            name,
            control,
            listen,
            once,
        }) => {
            vnc::bridge(client, name, listen, *control, *once, args.json).await?;
        }
        Command::Vm(VmCommand::Shutdown { name, timeout }) => {
            if !args.json {
                println!("pressing the power button of {name}…");
            }
            let r = client.shutdown_vm(name, *timeout).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                match r.how {
                    kiln_api::Stopped::Graceful => println!("{name} shut down"),
                    kiln_api::Stopped::Forced => {
                        println!("{name} did not shut down in time and was stopped")
                    }
                }
            }
        }
        Command::Vm(VmCommand::Stop { name }) => {
            let r = client.stop_vm(name).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("{name} stopped");
            }
        }
        Command::Vm(VmCommand::Reset { name }) => {
            print_status(args.json, &client.reset_vm(name).await?)?;
        }
        Command::Vm(VmCommand::Pause { name }) => {
            print_status(args.json, &client.pause_vm(name).await?)?;
        }
        Command::Vm(VmCommand::Resume { name }) => {
            print_status(args.json, &client.resume_vm(name).await?)?;
        }
        Command::Vm(VmCommand::Adjust {
            name,
            pin,
            emulator_cpus,
            iothread_cpus,
            nice,
            isolate_host,
            migrate_irqs,
            performance,
            halt_poll_ns,
            save,
        }) => {
            let on = |v: &Option<OnOff>| v.map(|v| matches!(v, OnOff::On));
            let changes = kiln_spec::Tune {
                pin: pin
                    .as_deref()
                    .map(|p| serde_json::from_value(serde_json::Value::String(p.into())))
                    .transpose()
                    .map_err(|e| anyhow::anyhow!("--pin: {e}"))?,
                emulator_cpus: or_default(emulator_cpus, "emulator-cpus")?,
                iothread_cpus: or_default(iothread_cpus, "iothread-cpus")?,
                vcpu_nice: or_default(nice, "nice")?,
                isolate_host: on(isolate_host),
                migrate_irqs: on(migrate_irqs),
                performance: on(performance),
                halt_poll_ns: or_default(halt_poll_ns, "halt-poll-ns")?,
            };
            if changes.is_empty() {
                anyhow::bail!("nothing to change: give at least one setting (see --help)");
            }
            let r = client
                .adjust_vm(
                    name,
                    &kiln_api::AdjustRequest {
                        changes,
                        save: *save,
                    },
                )
                .await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                let p = &r.placement;
                if p.pinned() {
                    println!("{:<10} {}", "vcpus", p.vcpu_set());
                } else if let Some(pool) = &p.pool {
                    println!("{:<10} shared pool {pool}", "vcpus");
                }
                if let Some(e) = &p.emulator {
                    println!("{:<10} {e}", "emulator");
                }
                for n in &r.host {
                    println!("{:<10} {n}", "host");
                }
                for w in &r.warnings {
                    println!("{:<10} {w}", "warning");
                }
                if r.saved {
                    println!("saved to the configuration");
                }
            }
        }
        Command::Vm(VmCommand::Identity(cmd)) => match cmd {
            IdentityCommand::List { name } => {
                let all = client.identities(name).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&all)?);
                } else {
                    print!("{}", show::identities(&all.identities, local_time));
                    if !all.brands.is_empty() {
                        println!("\nbrands for `create --brand`: {}", all.brands.join(", "));
                    }
                }
            }
            IdentityCommand::Show { name, number } => {
                let all = client.identities(name).await?.identities;
                let id = match number {
                    Some(n) => all.iter().find(|i| i.number == *n).with_context(|| {
                        format!("{name} has no identity {n}; see `kiln vm identity list {name}`")
                    })?,
                    None => all
                        .iter()
                        .find(|i| i.current)
                        .context("the configuration has no identity yet; store it once")?,
                };
                if args.json {
                    println!("{}", serde_json::to_string_pretty(id)?);
                } else {
                    print!("{}", show::identity(id, &all, &local_time(id.since)));
                }
            }
            IdentityCommand::Create { name, brand } => {
                let done = client.create_identity(name, brand.clone()).await?;
                print_identity_change(args.json, name, "created", &done)?;
            }
            IdentityCommand::Use { name, number } => {
                let done = client.use_identity(name, *number).await?;
                print_identity_change(args.json, name, "switched to", &done)?;
            }
        },
        Command::Vm(VmCommand::Snapshot(cmd)) => match cmd {
            SnapshotCommand::List { name } => {
                let all = client.snapshots(name).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&all)?);
                } else if all.is_empty() {
                    println!("no snapshots");
                } else {
                    for s in all {
                        println!(
                            "{:<16} {}  {}{}",
                            s.id,
                            local_time(s.created),
                            s.label.as_deref().unwrap_or("(unnamed)"),
                            if s.missing.is_empty() {
                                String::new()
                            } else {
                                format!("  missing: {}", s.missing.join(", "))
                            }
                        );
                    }
                }
            }
            SnapshotCommand::Create { name, label } => {
                let s = client.take_snapshot(name, label.clone()).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&s)?);
                } else {
                    let plural = if s.disks.len() == 1 { "" } else { "s" };
                    println!("created snapshot {} ({} disk{plural})", s.id, s.disks.len());
                }
            }
            SnapshotCommand::Revert { name, id } => {
                let s = client.revert_snapshot(name, id).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&s)?);
                } else {
                    println!("reverted to snapshot {}", s.id);
                }
            }
            SnapshotCommand::Delete { name, id } => {
                client.delete_snapshot(name, id).await?;
                if !args.json {
                    println!("deleted snapshot {id}");
                }
            }
        },
        Command::Vm(VmCommand::Logs { name, run, process }) => {
            let runs = client.logs(name).await?;
            match run.as_deref() {
                None if args.json => println!("{}", serde_json::to_string_pretty(&runs)?),
                None if runs.is_empty() => println!("no logs"),
                None => {
                    for r in &runs {
                        println!(
                            "{:<15} {}  {}",
                            r.run,
                            local_time(r.run),
                            r.processes.join(" ")
                        );
                    }
                }
                Some(which) => {
                    let run = if which == "latest" {
                        runs.first()
                            .map(|r| r.run)
                            .ok_or_else(|| anyhow::anyhow!("{name} has no logs"))?
                    } else {
                        which.parse().map_err(|_| {
                            anyhow::anyhow!(
                                "run must be a number from the list or `latest`: {which}"
                            )
                        })?
                    };
                    let log = client.process_log(name, run, process).await?;
                    if args.json {
                        println!("{}", serde_json::to_string_pretty(&log)?);
                    } else {
                        if log.truncated {
                            eprintln!("(showing last 256 KiB)");
                        }
                        print!("{}", log.text);
                    }
                }
            }
        }
        Command::Vm(VmCommand::Status { name: Some(name) }) => {
            print_status(args.json, &client.vm_status(name).await?)?;
        }
        Command::Vm(VmCommand::Status { name: None }) => {
            let list = client.list_vms().await?;
            if args.json {
                let states: Vec<_> = list
                    .iter()
                    .map(|v| serde_json::json!({ "vm": v.name, "state": v.state }))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&states)?);
            } else {
                for vm in list {
                    println!("{:<24} {}", vm.name, state_name(vm.state));
                }
            }
        }
        Command::Usb(UsbCommand::List { vm }) => {
            let list = client.usb_list(vm).await?;
            print_usb(args.json, &list)?;
        }
        Command::Usb(UsbCommand::Attach {
            vm,
            device,
            bus,
            addr,
        }) => {
            let req = match device {
                Some(d) => {
                    let (vendor, product) = d
                        .split_once(':')
                        .context("write the device as vendor:product, e.g. 258a:01b6")?;
                    kiln_api::UsbAttachRequest {
                        vendor: Some(vendor.into()),
                        product: Some(product.into()),
                        ..Default::default()
                    }
                }
                None => kiln_api::UsbAttachRequest {
                    bus: *bus,
                    addr: *addr,
                    ..Default::default()
                },
            };
            let u = client.usb_attach(vm, &req).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&u)?);
            } else {
                println!("plugged into {vm} as {}", u.id);
            }
        }
        Command::Usb(UsbCommand::Detach { vm, id }) => {
            let left = client.usb_detach(vm, id).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&left)?);
            } else {
                println!("unplugged {id} from {vm}");
            }
        }
        Command::Log { vm, limit } => {
            let entries = client.log(vm.as_deref(), *limit).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("no log entries");
            } else {
                for e in &entries {
                    print!("{}", show::log_entry(e, &local_time(e.time)));
                }
            }
        }
        Command::Stats { all } => {
            let history = client.stats().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&history)?);
            } else if history.samples.is_empty() {
                println!("no samples yet");
            } else if *all {
                for s in &history.samples {
                    print!("{}", show::stats_summary_line(s, &local_time(s.time)));
                }
            } else {
                let latest = history.samples.last().unwrap();
                print!("{}", show::stats_sample(latest, &local_time(latest.time)));
            }
        }
        Command::Audit { vm, limit } => {
            let entries = client.audit(vm.as_deref(), *limit).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("no records");
            } else {
                for e in entries.iter().rev() {
                    print!("{}", show::audit_entry(e, &local_time(e.time)));
                }
            }
        }
        Command::Bench {
            cpus,
            seconds,
            interval_us,
            priority,
        } => {
            let req = kiln_api::BenchRequest {
                cpus: cpus.clone(),
                seconds: Some(*seconds),
                interval_us: Some(*interval_us),
                priority: Some(*priority),
            };
            if !args.json {
                eprintln!("measuring for {seconds} s ...");
            }
            let r = client.bench(&req).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print!("{}", show::bench(&r));
            }
        }
        Command::Events => {
            let mut events = client.events().await?;
            while let Some(change) = events.next().await {
                let change = change?;
                if args.json {
                    println!("{}", serde_json::to_string(&change)?);
                } else {
                    println!("{:<24} {}", change.vm, state_name(change.state));
                }
            }
        }
        Command::Plan {
            name,
            file,
            argv,
            once,
        } => {
            let once = once.options()?;
            let plan = match (name, file) {
                (_, Some(_)) if !once.is_empty() => {
                    anyhow::bail!(
                        "--with, --edit and --skip-plugin work on a stored VM, not with --file"
                    )
                }
                (_, Some(f)) => {
                    let text = std::fs::read_to_string(f)
                        .with_context(|| format!("reading {}", f.display()))?;
                    client.plan_toml(&text).await?
                }
                (Some(n), None) if once.is_empty() => client.plan_vm(n).await?,
                (Some(n), None) => client.preview_start(n, &once).await?,
                (None, None) => unreachable!("clap requires one"),
            };
            if args.json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else if *argv {
                println!("{}", show::command_line(&plan.command_line(), " "));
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

fn print_identity_change(
    json: bool,
    vm: &str,
    done: &str,
    change: &kiln_api::IdentityChange,
) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(change)?);
        return Ok(());
    }
    let id = &change.identity;
    let computer = id.guest.as_ref().map(show::computer).unwrap_or_default();
    if change.previous == Some(id.number) {
        println!("identity {} is in use already: {computer}", id.number);
        return Ok(());
    }
    println!("{done} identity {}: {computer}", id.number);
    for w in &change.warnings {
        println!("warning: {w}");
    }
    if !change.unchanged.is_empty() {
        println!("the same as before: {}", change.unchanged.join(", "));
    }
    let back = change.previous.map_or(String::new(), |p| {
        format!("; `kiln vm identity use {vm} {p}` goes back")
    });
    println!("{vm} has it from its next start{back}");
    Ok(())
}

fn state_name(s: kiln_api::VmState) -> &'static str {
    use kiln_api::VmState::*;
    match s {
        Stopped => "stopped",
        Starting => "starting",
        Running => "running",
        Paused => "paused",
        ShuttingDown => "shutting down",
        Stopping => "stopping",
        Lost => "lost",
    }
}

fn print_status(json: bool, st: &kiln_api::VmStatus) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(st)?);
        return Ok(());
    }
    println!("{:<10} {}", "vm", st.vm);
    println!("{:<10} {}", "state", state_name(st.state));
    if let Some(pid) = st.pid {
        println!("{:<10} {pid}", "pid");
    }
    if let Some(up) = st.uptime_secs {
        println!("{:<10} {}", "uptime", show::duration_secs(up));
    }
    if let Some(p) = &st.placement {
        if p.pinned() {
            println!("{:<10} {}", "vcpus", p.vcpu_set());
        } else if let Some(pool) = &p.pool {
            println!("{:<10} shared pool {pool}", "vcpus");
        }
        if let Some(e) = &p.emulator {
            println!("{:<10} {e}", "emulator");
        }
    }
    if let Some(e) = &st.last_exit {
        let why = match e.reason {
            kiln_api::ExitReason::GuestShutdown => "guest shut down",
            kiln_api::ExitReason::UserShutdown => "shut down on request",
            kiln_api::ExitReason::Forced => "stopped on request",
            kiln_api::ExitReason::GuestCrashed => "guest crashed",
            kiln_api::ExitReason::QemuFailed => "QEMU failed",
            kiln_api::ExitReason::ExternalStop => "QEMU ended by a signal from outside",
            kiln_api::ExitReason::Unknown => "unknown",
        };
        let status = e
            .status
            .as_deref()
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        println!("{:<10} {}  {why}{status}", "last exit", local_time(e.time));
        for l in &e.log_tail {
            println!("{:<10} {l}", "");
        }
    }
    Ok(())
}

fn print_usb(json: bool, list: &[kiln_api::UsbAttached]) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(list)?);
    } else if list.is_empty() {
        println!("no USB devices");
    } else {
        for u in list {
            let what = match (&u.vendor, &u.product, u.bus, u.addr) {
                (Some(v), Some(p), _, _) => format!("{v}:{p}"),
                (_, _, Some(b), Some(a)) => format!("bus {b} addr {a}"),
                _ => "-".into(),
            };
            println!("{:<24} {what}", u.id);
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

/// Turns either an absolute path or a bare filename into the absolute `.qcow2`
/// path expected by `POST /v1/disks`.
async fn resolve_disk_path(client: &Client, input: &str) -> anyhow::Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("disk path cannot be empty");
    }
    if trimmed.starts_with('/') {
        return Ok(trimmed.to_string());
    }
    if trimmed.contains('/') || trimmed == "." || trimmed == ".." {
        anyhow::bail!(
            "give either a bare filename for the default disk directory, or an absolute path starting with /"
        );
    }
    let storage = client.disk_storage().await?;
    let file = if trimmed.ends_with(".qcow2") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.qcow2")
    };
    Ok(PathBuf::from(storage.dir).join(file).display().to_string())
}

/// Milliseconds since the epoch as local `YYYY-MM-DD HH:MM:SS`.
fn local_time(ms: u64) -> String {
    let secs = (ms / 1000) as nix::libc::time_t;
    // SAFETY: localtime_r only writes into the `tm` we pass it.
    let mut tm: nix::libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { nix::libc::localtime_r(&secs, &mut tm) }.is_null() {
        return format!("{secs}");
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_existing_and_new_commands() {
        // Existing host forms stay backwards-compatible.
        let a = Args::try_parse_from(["kiln", "host"]).unwrap();
        assert!(matches!(
            a.command,
            Command::Host {
                advice: false,
                command: None
            }
        ));
        let a = Args::try_parse_from(["kiln", "host", "--advice"]).unwrap();
        assert!(matches!(
            a.command,
            Command::Host {
                advice: true,
                command: None
            }
        ));

        // New host subcommands.
        for argv in [
            vec!["kiln", "host", "advice"],
            vec!["kiln", "host", "status"],
            vec!["kiln", "host", "cpus"],
            vec!["kiln", "host", "changes"],
            vec!["kiln", "host", "qemu"],
            vec!["kiln", "host", "qemu", "/usr/bin/qemu-system-x86_64"],
            vec!["kiln", "host", "config", "show"],
            vec!["kiln", "host", "config", "edit"],
            vec!["kiln", "host", "config", "apply", "/tmp/host.toml"],
        ] {
            Args::try_parse_from(argv).unwrap();
        }

        // New vm, disk, log, stats subcommands.
        for argv in [
            vec!["kiln", "vm", "edit", "win11"],
            vec!["kiln", "vm", "delete", "win11"],
            vec!["kiln", "vm", "history", "list", "win11"],
            vec!["kiln", "vm", "history", "show", "win11", "1700000000000"],
            vec!["kiln", "vm", "history", "revert", "win11", "1700000000000"],
            vec!["kiln", "vm", "identity", "list", "win11"],
            vec!["kiln", "vm", "identity", "show", "win11"],
            vec!["kiln", "vm", "identity", "show", "win11", "1"],
            vec!["kiln", "vm", "identity", "create", "win11"],
            vec![
                "kiln", "vm", "identity", "create", "win11", "--brand", "dell",
            ],
            vec!["kiln", "vm", "identity", "use", "win11", "1"],
            vec!["kiln", "vm", "vnc", "win11"],
            vec![
                "kiln",
                "vm",
                "vnc",
                "win11",
                "--control",
                "--listen",
                "127.0.0.1:5901",
                "--once",
            ],
            vec!["kiln", "disk", "list"],
            vec!["kiln", "disk", "ls", "/var/lib/kiln"],
            vec!["kiln", "disk", "create", "data", "--size", "128G"],
            vec!["kiln", "log"],
            vec!["kiln", "log", "--vm", "win11", "--limit", "20"],
            vec!["kiln", "stats"],
            vec!["kiln", "stats", "--all"],
        ] {
            Args::try_parse_from(argv).unwrap();
        }

        // `vm history revert` requires both name and version ID.
        assert!(Args::try_parse_from(["kiln", "vm", "history", "revert", "win11"]).is_err());
    }
}
