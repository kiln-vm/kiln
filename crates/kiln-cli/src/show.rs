//! Text renderings for the terminal.

use std::collections::BTreeMap;
use std::fmt::Write;

use kiln_hostinfo::HostInfo;
use kiln_plan::{HostChange, Level, Plan, Resource};

/// Quotes one shell word when needed.
fn quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:=,@%+".contains(&b));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// argv as a shell command line; `sep` goes between an option and the next one.
pub fn command_line(argv: &[String], sep: &str) -> String {
    let mut out = String::new();
    for (i, a) in argv.iter().enumerate() {
        if i > 0 {
            let next_is_flag = a.starts_with('-');
            out.push_str(if next_is_flag { sep } else { " " });
        }
        out.push_str(&quote(a));
    }
    out
}

fn cpus(list: &[u32]) -> String {
    kiln_spec::CpuList::new(list.iter().copied()).to_string()
}

pub fn host(h: &HostInfo) -> String {
    let mut o = String::new();
    let online: Vec<u32> = h
        .cpu
        .cpus
        .iter()
        .filter(|c| c.online)
        .map(|c| c.id)
        .collect();
    let _ = writeln!(
        o,
        "cpu       {} ({:?}), {} CPUs online: {}",
        h.cpu.model_name,
        h.cpu.vendor,
        online.len(),
        cpus(&online)
    );
    // L3 domains with their best preferred-core rank.
    let mut l3: BTreeMap<Vec<u32>, Option<u32>> = BTreeMap::new();
    for c in &h.cpu.cpus {
        let e = l3.entry(c.l3.clone()).or_insert(None);
        *e = (*e).max(c.rank);
    }
    for (dom, rank) in &l3 {
        let rank = rank.map(|r| format!(", best rank {r}")).unwrap_or_default();
        let _ = writeln!(o, "  L3      CPUs {}{rank}", cpus(dom));
    }
    if let Some(d) = &h.cpu.scaling_driver {
        let _ = writeln!(o, "  cpufreq {d}");
    }
    let _ = writeln!(
        o,
        "memory    {} MiB, 2M huge pages {}/{} free",
        h.memory.total_mib, h.memory.hugepages_2m_free, h.memory.hugepages_2m_total
    );
    let k = &h.kvm;
    let _ = writeln!(
        o,
        "kvm       {}{}{}",
        if k.available {
            "available"
        } else {
            "NOT available"
        },
        k.module
            .as_deref()
            .map(|m| format!(", {m}"))
            .unwrap_or_default(),
        k.halt_poll_ns
            .map(|n| format!(", halt_poll_ns {n}"))
            .unwrap_or_default(),
    );
    let _ = writeln!(
        o,
        "iommu     {}",
        if h.iommu.enabled {
            format!("{} groups", h.iommu.groups)
        } else {
            "off".into()
        }
    );
    let _ = writeln!(o, "kernel    {}", h.kernel.release);
    let _ = writeln!(o, "pci");
    for d in &h.pci {
        let class = match d.base_class() {
            Some(0x01) => "storage",
            Some(0x02) => "network",
            Some(0x03) => "display",
            Some(0x04) => "multimedia",
            Some(0x06) => "bridge",
            Some(0x0c) => "serial bus",
            _ => "other",
        };
        if class == "bridge" {
            continue;
        }
        let _ = writeln!(
            o,
            "  {}  {}:{}  {:<10} group {:<4} {}{}",
            d.address,
            d.vendor.trim_start_matches("0x"),
            d.device.trim_start_matches("0x"),
            class,
            d.iommu_group
                .map(|g| g.to_string())
                .unwrap_or_else(|| "-".into()),
            d.driver.as_deref().unwrap_or("(no driver)"),
            if d.boot_vga { "  [boot display]" } else { "" },
        );
    }
    let _ = writeln!(o, "usb");
    for u in &h.usb {
        let _ = writeln!(
            o,
            "  {:03}:{:03}  {}:{}  {}",
            u.bus,
            u.device,
            u.vendor.trim_start_matches("0x"),
            u.product.trim_start_matches("0x"),
            u.product_name.as_deref().unwrap_or(""),
        );
    }
    let _ = writeln!(o, "bridges");
    for b in &h.bridges {
        let _ = writeln!(
            o,
            "  {:<12} {:<5} {:<20} {}",
            b.name,
            if b.up { "up" } else { "down" },
            if b.allowed {
                "allowed for VMs"
            } else {
                "not in bridge.conf"
            },
            b.ports.join(" "),
        );
    }
    let _ = writeln!(o, "firmware");
    for f in &h.firmware {
        let _ = writeln!(
            o,
            "  {}  [{}]",
            f.executable.as_deref().unwrap_or("?"),
            f.features.join(", ")
        );
    }
    for p in &h.problems {
        let _ = writeln!(o, "problem   {p}");
    }
    o
}

/// `kiln+plugin:a+plugin:b` → `  (changed by a, b)`; nothing for Kiln's own.
fn by_plugin(source: &kiln_plan::Sources) -> String {
    use kiln_plan::ArgSource;
    let plugins: Vec<_> = source
        .iter()
        .filter_map(|s| match s {
            ArgSource::Plugin(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    match (
        plugins.is_empty(),
        matches!(source.iter().next(), Some(ArgSource::Plugin(_))),
    ) {
        (true, _) => String::new(),
        (false, true) => format!("  (added by {})", plugins.join(", ")),
        (false, false) => format!("  (changed by {})", plugins.join(", ")),
    }
}

pub fn plan(p: &Plan) -> String {
    let mut o = String::new();
    let state = if p.ok {
        "ok"
    } else {
        "HAS ERRORS — cannot start"
    };
    let _ = writeln!(o, "plan for {}: {state}\n", p.vm);

    let _ = writeln!(o, "qemu");
    let _ = writeln!(o, "  {}\n", command_line(&p.command_line(), " \\\n    "));
    let from_plugins: Vec<_> = p
        .qemu
        .args
        .iter()
        .filter(|a| {
            a.source
                .iter()
                .any(|s| matches!(s, kiln_plan::ArgSource::Plugin(_)))
        })
        .collect();
    if !from_plugins.is_empty() {
        let _ = writeln!(o, "set by plugins");
        for a in from_plugins {
            let value = a
                .value
                .as_ref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            let _ = writeln!(o, "  {}{value}{}", a.flag, by_plugin(&a.source));
        }
        let _ = writeln!(o);
    }

    let pl = &p.placement;
    let _ = writeln!(o, "placement");
    if pl.pinned() {
        let _ = writeln!(
            o,
            "  vCPUs 0-{} → host CPUs {}",
            pl.vcpus.len() - 1,
            cpus(&pl.vcpus)
        );
    } else {
        let _ = writeln!(o, "  vCPUs not pinned");
    }
    if let Some(e) = &pl.emulator {
        let _ = writeln!(o, "  other QEMU threads → host CPUs {e}");
    }
    if let Some(n) = pl.nice {
        let _ = writeln!(o, "  vCPU nice {n}");
    }

    if !p.host_changes.is_empty() {
        let _ = writeln!(
            o,
            "\nhost changes (undone in reverse order when the VM stops)"
        );
        for entry in &p.host_changes {
            let line = match &entry.change {
                HostChange::VfioBind {
                    address,
                    from_driver,
                } => {
                    format!(
                        "bind {address} to vfio-pci (now {})",
                        from_driver.as_deref().unwrap_or("no driver")
                    )
                }
                HostChange::KvmParam { name, from, to } => {
                    format!("kvm {name}: {} → {to}", from.as_deref().unwrap_or("?"))
                }
                HostChange::CpuGovernor { cpus, from, to } => {
                    format!(
                        "cpufreq governor of CPUs {cpus}: {} → {to}",
                        from.as_deref().unwrap_or("mixed")
                    )
                }
                HostChange::IsolateHost {
                    allowed_cpus,
                    units,
                } => {
                    format!("keep {} on CPUs {allowed_cpus}", units.join(", "))
                }
                HostChange::IrqAffinity { cpus } => {
                    format!("move host IRQs (not VFIO) to CPUs {cpus}")
                }
            };
            let by = by_plugin(&entry.source);
            let _ = writeln!(o, "  {line}{by}");
        }
    }

    if !p.resources.is_empty() {
        let _ = writeln!(o, "\nresources (@{{id}} above)");
        for r in &p.resources {
            let _ = writeln!(o, "  {:<24} {}", r.id(), resource(r));
        }
    }
    if !p.helpers.is_empty() {
        let _ = writeln!(o, "\nbefore QEMU");
        for h in &p.helpers {
            let argv: Vec<String> = std::iter::once(h.binary.clone())
                .chain(h.args.iter().map(ToString::to_string))
                .collect();
            let _ = writeln!(o, "  run {}: {}", h.name, command_line(&argv, " "));
        }
    }

    let id = &p.identity;
    let _ = writeln!(
        o,
        "\nidentity{}",
        if id.temporary {
            " (temporary: no seed yet)"
        } else {
            ""
        }
    );
    let _ = writeln!(
        o,
        "  uuid {}  serial {}  board {}",
        id.uuid, id.serial, id.board_serial
    );
    for (nic, mac) in &id.macs {
        let _ = writeln!(o, "  {nic} mac {mac}");
    }
    for (disk, serial) in &id.disk_serials {
        let _ = writeln!(o, "  {disk} serial {serial}");
    }

    if !p.plugins.is_empty() {
        let _ = writeln!(o, "\nplugins (in order): {}", p.plugins.join(", "));
    }

    if !p.notes.is_empty() {
        let _ = writeln!(o, "\nnotes");
        let mut notes: Vec<_> = p.notes.iter().collect();
        notes.sort_by_key(|n| std::cmp::Reverse(n.level));
        for n in notes {
            let level = match n.level {
                Level::Error => "error",
                Level::Warn => "warn ",
                Level::Info => "info ",
            };
            let src = if n.source == "kiln" {
                String::new()
            } else {
                format!(" [{}]", n.source)
            };
            let _ = writeln!(o, "  {level} {}{src}", n.message);
        }
    }
    o
}

/// One audit record on one line.
pub fn audit_entry(e: &kiln_api::AuditEntry, time: &str) -> String {
    let who = match &e.user {
        Some(u) => format!("{u}({})", e.uid),
        None => format!("uid {}", e.uid),
    };
    let mut line = format!("{time}  {who:<16} {} {} -> {}", e.method, e.path, e.status);
    if !e.allowed {
        line.push_str(" (refused)");
    }
    if let Some(c) = &e.client {
        line.push_str(&format!("  via {c}"));
    }
    if let Some(err) = &e.error {
        line.push_str(&format!("\n    {err}"));
    }
    if let Some(body) = e
        .body
        .as_ref()
        .filter(|b| !matches!(b, serde_json::Value::Object(m) if m.is_empty()))
    {
        line.push_str(&format!("\n    body: {body}"));
    }
    line.push('\n');
    line
}

/// A bench result as a table.
pub fn bench(r: &kiln_api::BenchResult) -> String {
    let mut out = format!(
        "{} s, every {} us, scheduling {}, clock source {}\n\n",
        r.seconds, r.interval_us, r.scheduling, r.clocksource
    );
    out.push_str(&format!(
        "{:>4} {:>8} {:>8} {:>8} {:>8} {:>9} {:>9} {:>7} {:>9}  {}\n",
        "CPU",
        "samples",
        "min us",
        "avg us",
        "p99 us",
        "p99.9 us",
        "max us",
        ">100us",
        "irq/s",
        "busiest interrupts"
    ));
    for c in &r.cpus {
        let top: Vec<String> = c
            .top_irqs
            .iter()
            .map(|i| format!("{} {} ({})", i.irq, i.name, i.count))
            .collect();
        out.push_str(&format!(
            "{:>4} {:>8} {:>8.1} {:>8.1} {:>8.1} {:>9.1} {:>9.1} {:>7} {:>9.1}  {}\n",
            c.cpu,
            c.samples,
            c.min_us,
            c.avg_us,
            c.p99_us,
            c.p999_us,
            c.max_us,
            c.over_100us,
            c.irqs_per_second,
            top.join(", ")
        ));
    }
    if !r.skipped.is_empty() {
        out.push_str("\nnot measured:\n");
        for s in &r.skipped {
            out.push_str(&format!("  CPU {}: {}\n", s.cpu, s.reason));
        }
    }
    for n in &r.notes {
        out.push_str(&format!("\nnote: {n}"));
    }
    if !r.notes.is_empty() {
        out.push('\n');
    }
    out
}

/// What kilnd delivers for a resource, in a line.
fn resource(r: &Resource) -> String {
    match r {
        Resource::Image {
            path,
            format,
            writable,
            backing,
            ..
        } => format!(
            "image {path} ({}, {}){}",
            format.driver(),
            if *writable { "read-write" } else { "read-only" },
            backing
                .as_deref()
                .map(|b| format!(" on {b}"))
                .unwrap_or_default()
        ),
        Resource::File { path, .. } => format!("file {path} (copied for QEMU)"),
        Resource::Tap {
            bridge: Some(b), ..
        } => format!("new tap on bridge {b}"),
        Resource::Tap { ifname, .. } => {
            format!("tap {}", ifname.as_deref().unwrap_or_default())
        }
        Resource::VfioGroup { group, .. } => format!("/dev/vfio/{group}"),
        Resource::UsbDevice {
            vendor, product, ..
        } => format!("USB device {vendor}:{product}"),
        Resource::Socket { .. } => "socket in the VM's run directory".into(),
        Resource::StateFile { name, template, .. } => match template {
            Some(t) => format!("state file {name} (from {t} the first time)"),
            None => format!("state file {name}"),
        },
        Resource::StateDir { name, .. } => format!("state directory {name}/ (QEMU's user)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote("-device"), "-device");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        let argv: Vec<String> = ["qemu", "-S", "-name", "guest=x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            command_line(&argv, " \\\n  "),
            "qemu \\\n  -S \\\n  -name guest=x"
        );
    }
}
