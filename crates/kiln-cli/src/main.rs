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
    Host {
        /// Instead, check kernel and BIOS settings and suggest kernel
        /// command-line options. Changes nothing.
        #[arg(long)]
        advice: bool,
    },
    /// VM configurations and running VMs.
    #[command(subcommand)]
    Vm(VmCommand),
    /// USB devices of a running VM: list, plug in, unplug. Changes last for
    /// this run only.
    #[command(subcommand)]
    Usb(UsbCommand),
    /// Follow state changes of all VMs until interrupted.
    Events,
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
            args,
            skip_plugins: self.skip_plugins.clone(),
        })
    }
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
    /// Plan and start a VM; returns once the guest runs.
    Start {
        name: String,
        #[command(flatten)]
        once: OnceArgs,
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
        Command::Host { advice: true } => {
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
        Command::Host { advice: false } => {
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
        Command::Vm(VmCommand::Start { name, once }) => {
            let st = client.start_vm_with(name, &once.options()?).await?;
            print_status(args.json, &st)?;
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
        Command::Vm(VmCommand::Snapshot(cmd)) => match cmd {
            SnapshotCommand::List { name } => {
                let all = client.snapshots(name).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&all)?);
                } else if all.is_empty() {
                    println!("没有快照");
                } else {
                    for s in all {
                        println!(
                            "{:<16} {}  {}{}",
                            s.id,
                            local_time(s.created),
                            s.label.as_deref().unwrap_or("（未命名）"),
                            if s.missing.is_empty() {
                                String::new()
                            } else {
                                format!("  缺失：{}", s.missing.join("、"))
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
                    println!("已拍快照 {}（{} 块磁盘）", s.id, s.disks.len());
                }
            }
            SnapshotCommand::Revert { name, id } => {
                let s = client.revert_snapshot(name, id).await?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&s)?);
                } else {
                    println!("已回滚到快照 {}", s.id);
                }
            }
            SnapshotCommand::Delete { name, id } => {
                client.delete_snapshot(name, id).await?;
                if !args.json {
                    println!("已删除快照 {id}");
                }
            }
        },
        Command::Vm(VmCommand::Logs { name, run, process }) => {
            let runs = client.logs(name).await?;
            match run.as_deref() {
                None if args.json => println!("{}", serde_json::to_string_pretty(&runs)?),
                None if runs.is_empty() => println!("没有日志"),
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
                            .ok_or_else(|| anyhow::anyhow!("{name} 没有日志"))?
                    } else {
                        which.parse().map_err(|_| {
                            anyhow::anyhow!("运行要写列表里的数字或 latest：{which}")
                        })?
                    };
                    let log = client.process_log(name, run, process).await?;
                    if args.json {
                        println!("{}", serde_json::to_string_pretty(&log)?);
                    } else {
                        if log.truncated {
                            eprintln!("（只显示最后 256 KiB）");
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
                    anyhow::bail!("--edit and --skip-plugin work on a stored VM, not with --file")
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
