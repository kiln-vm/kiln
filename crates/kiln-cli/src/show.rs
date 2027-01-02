//! Text renderings for the terminal.

use std::collections::BTreeMap;
use std::fmt::Write;

use kiln_api::VmIdentity;
use kiln_hostinfo::HostInfo;
use kiln_plan::{GuestIdentity, GuestPart, HostChange, Level, Plan, Resource};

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
                HostChange::Service { unit } => format!("start {unit}"),
                HostChange::VfioBind {
                    address,
                    from_driver,
                    ..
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

    let _ = writeln!(
        o,
        "\nidentity{}",
        if p.identity.temporary {
            " (temporary: no seed yet)"
        } else {
            ""
        }
    );
    o.push_str(&parts(&p.guest_identity()));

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

/// Every part of the computer a guest sees, one a line.
fn parts(g: &GuestIdentity) -> String {
    let named = |part: &GuestPart, name: String| {
        let serial = part.serial.as_ref().map(|s| format!("serial {s}"));
        [Some(name).filter(|n| !n.is_empty()), serial]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ")
    };
    let part = |p: &GuestPart| named(p, words(&[&p.manufacturer, &p.product]));
    let mut rows = vec![
        ("uuid", g.uuid.clone().unwrap_or_default()),
        ("system", named(&g.system, computer(g))),
        ("board", part(&g.board)),
        ("chassis", part(&g.chassis)),
        ("bios", words(&[&g.bios.manufacturer, &g.bios.version])),
        ("memory", part(&g.memory)),
    ];
    rows.extend(g.disks.iter().map(|(id, d)| (id.as_str(), part(d))));
    rows.extend(
        g.macs
            .iter()
            .map(|(id, m)| (id.as_str(), format!("mac {m}"))),
    );
    rows.retain(|(_, text)| !text.is_empty());
    let width = rows.iter().map(|(what, _)| what.len()).max().unwrap_or(0);
    rows.iter()
        .map(|(what, text)| format!("  {what:<width$}  {text}\n"))
        .collect()
}

fn words(list: &[&Option<String>]) -> String {
    let set: Vec<&str> = list.iter().filter_map(|w| w.as_deref()).collect();
    set.join(" ")
}

/// The computer's model, with its product family when the name does not
/// say it.
fn model(g: &GuestIdentity) -> String {
    let product = g.system.product.as_deref().unwrap_or_default();
    match &g.family {
        Some(family) if product.is_empty() => family.clone(),
        Some(family) if !product.contains(family.as_str()) => format!("{product} ({family})"),
        _ => product.to_string(),
    }
}

/// Brand and model in one: `LENOVO 82WM (Legion R9000P ARX8)`.
pub fn computer(g: &GuestIdentity) -> String {
    let model = model(g);
    match &g.system.manufacturer {
        Some(brand) if !model.starts_with(brand.as_str()) => {
            format!("{brand} {model}").trim_end().to_string()
        }
        _ => model,
    }
}

/// When a VM runs with another identity than its configuration has: what
/// that means for `id`, one of the two.
fn waiting(id: &VmIdentity, all: &[VmIdentity]) -> Option<&'static str> {
    match (id.current, id.running) {
        (false, true) => Some("running now"),
        (true, false) if all.iter().any(|i| i.running) => Some("from the next start"),
        _ => None,
    }
}

/// A VM's identities as a table, `*` at the one its configuration has.
pub fn identities(all: &[VmIdentity], time: fn(u64) -> String) -> String {
    let mut rows = vec![["", "#", "SINCE", "BRAND", "MODEL"].map(str::to_string)];
    for i in all {
        let (brand, mut model) = match (&i.guest, &i.problem) {
            (Some(g), _) => (g.system.manufacturer.clone(), model(g)),
            (None, problem) => (None, problem.clone().unwrap_or_default()),
        };
        if let Some(note) = waiting(i, all) {
            model = format!("{model}  ({note})").trim_start().to_string();
        }
        rows.push([
            if i.current { "*" } else { "" }.to_string(),
            i.number.to_string(),
            time(i.since),
            brand.unwrap_or_else(|| "-".into()),
            model,
        ]);
    }
    let width = |n: usize| rows.iter().map(|r| r[n].chars().count()).max().unwrap_or(0);
    let (number, since, brand) = (width(1), width(2), width(3));
    rows.iter()
        .map(|[mark, n, t, b, m]| {
            let row = format!("{mark:<1}  {n:>number$}  {t:<since$}  {b:<brand$}  {m}");
            format!("{}\n", row.trim_end())
        })
        .collect()
}

/// `id`, one of a VM's identities, with everything the guest sees.
pub fn identity(id: &VmIdentity, all: &[VmIdentity], since: &str) -> String {
    let note = waiting(id, all)
        .or(id.current.then_some("in use"))
        .map(|n| format!(" ({n})"))
        .unwrap_or_default();
    let mut o = format!("identity {}, since {since}{note}\n", id.number);
    match (&id.guest, &id.problem) {
        (Some(g), _) => o.push_str(&parts(g)),
        (None, problem) => {
            let _ = writeln!(o, "  {}", problem.as_deref().unwrap_or("not known"));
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

/// Formats a duration in seconds as e.g. `2d 3h 14m` or `42s`.
pub fn duration_secs(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

/// Formats a byte count using binary units (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

pub fn host_status(s: &kiln_api::HostStatus) -> String {
    let mut o = String::new();
    if let Some(h) = &s.hostname {
        let _ = writeln!(o, "{:<10} {h}", "hostname");
    }
    match (&s.vendor, &s.model) {
        (Some(v), Some(m)) => {
            let _ = writeln!(o, "{:<10} {v} {m}", "machine");
        }
        (Some(v), None) => {
            let _ = writeln!(o, "{:<10} {v}", "machine");
        }
        (None, Some(m)) => {
            let _ = writeln!(o, "{:<10} {m}", "machine");
        }
        (None, None) => {}
    }
    if let Some(b) = &s.bios {
        let _ = writeln!(o, "{:<10} {b}", "bios");
    }
    if let Some(os) = &s.os {
        let _ = writeln!(o, "{:<10} {os}", "os");
    }
    if let Some(up) = s.uptime_secs {
        let _ = writeln!(o, "{:<10} {}", "uptime", duration_secs(up));
    }
    if let Some([l1, l5, l15]) = s.load {
        let _ = writeln!(o, "{:<10} {l1:.2}  {l5:.2}  {l15:.2}", "load");
    }
    match (s.memory_available_mib, s.memory_total_mib) {
        (Some(avail), Some(total)) => {
            let _ = writeln!(o, "{:<10} {avail} / {total} MiB available", "memory");
        }
        (None, Some(total)) => {
            let _ = writeln!(o, "{:<10} {total} MiB total", "memory");
        }
        (Some(avail), None) => {
            let _ = writeln!(o, "{:<10} {avail} MiB available", "memory");
        }
        (None, None) => {}
    }
    if let Some(q) = &s.qemu {
        let _ = writeln!(o, "{:<10} {q}", "qemu");
    }
    o
}

pub fn host_cpus(a: &kiln_api::CpuAllocation) -> String {
    let mut o = String::new();
    let reserved = if a.reserved.is_empty() {
        "(none)"
    } else {
        a.reserved.as_str()
    };
    let _ = writeln!(o, "{:<10} {reserved}", "reserved");
    if a.vms.is_empty() {
        let _ = writeln!(o, "{:<10} (none running)", "vms");
        return o;
    }
    let _ = writeln!(o, "vms");
    for v in &a.vms {
        let p = &v.placement;
        let mut parts = Vec::new();
        if p.pinned() {
            parts.push(format!("vcpus {}", p.vcpu_set()));
        } else if let Some(pool) = &p.pool {
            parts.push(format!("shared pool {pool}"));
        } else {
            parts.push("vcpus unpinned".into());
        }
        if v.threads > 1 {
            parts.push(format!("{} threads/core", v.threads));
        }
        if let Some(e) = &p.emulator {
            parts.push(format!("emulator {e}"));
        }
        if let Some(io) = &p.iothreads {
            parts.push(format!("iothreads {io}"));
        }
        if let Some(held) = &p.held {
            parts.push(format!("held {held}"));
        }
        let _ = writeln!(o, "  {:<20} {}", v.vm, parts.join(", "));
    }
    o
}

pub fn host_changes(groups: &[kiln_api::HostChangeGroup]) -> String {
    if groups.is_empty() {
        return "no active host changes\n".into();
    }
    let mut o = String::new();
    for g in groups {
        if g.vms.is_empty() {
            let _ = writeln!(o, "{}", g.owner);
        } else {
            let _ = writeln!(o, "{}  (vms: {})", g.owner, g.vms.join(", "));
        }
        for s in &g.steps {
            let transition = match (&s.before, &s.after) {
                (Some(b), Some(a)) => format!("{b} → {a}"),
                (None, Some(a)) => format!("(none) → {a}"),
                (Some(b), None) => format!("{b} → (none)"),
                (None, None) => String::new(),
            };
            let _ = writeln!(o, "  {:<12} {:<24} {transition}", s.kind, s.target);
        }
    }
    o
}

pub fn dir_listing(l: &kiln_api::DirListing) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "{:<10} {}", "directory", l.path);
    if l.entries.is_empty() {
        let _ = writeln!(o, "  (empty)");
        return o;
    }
    for e in &l.entries {
        let kind = match e.kind {
            kiln_api::EntryKind::Dir => "dir",
            kiln_api::EntryKind::File => "file",
            kiln_api::EntryKind::Block => "block",
            kiln_api::EntryKind::Broken => "broken",
            kiln_api::EntryKind::Other => "other",
        };
        let size = e.size.map(human_bytes).unwrap_or_else(|| "-".into());
        let link = e
            .link
            .as_deref()
            .map(|t| format!(" -> {t}"))
            .unwrap_or_default();
        let _ = writeln!(o, "  {kind:<7} {:>10}  {}{link}", size, e.name);
    }
    if l.truncated {
        let _ = writeln!(o, "  (truncated)");
    }
    o
}

pub fn log_entry(e: &kiln_api::LogEntry, time: &str) -> String {
    let level = match e.level {
        Level::Error => "error",
        Level::Warn => "warn ",
        Level::Info => "info ",
    };
    let vm = e.vm.as_deref().unwrap_or("-");
    format!("{time}  {level}  {vm:<16}  {}\n", e.message)
}

pub fn stats_sample(s: &kiln_api::StatsSample, time: &str) -> String {
    let mut o = String::new();
    let cs = s.host.clocksource.as_deref().unwrap_or("-");
    let _ = writeln!(
        o,
        "sample {time}  (interval {} ms, clocksource {cs})",
        s.interval_ms
    );
    if !s.host.cpus.is_empty() {
        let count = s.host.cpus.len();
        let avg = s.host.cpus.iter().map(|c| c.busy as f64).sum::<f64>() / count as f64;
        let hottest = s
            .host
            .cpus
            .iter()
            .max_by(|a, b| a.busy.total_cmp(&b.busy))
            .unwrap();
        let _ = writeln!(
            o,
            "host   {count} CPUs  avg {avg:.1}%  max CPU {} ({:.1}%)",
            hottest.cpu, hottest.busy
        );
    }
    for h in &s.host.hints {
        let _ = writeln!(o, "  hint [{}] {}", hint_level(h.level), h.message);
    }
    if s.vms.is_empty() {
        let _ = writeln!(o, "vms    (none running)");
        return o;
    }
    for vm in &s.vms {
        let _ = writeln!(o, "\nvm     {}  (other threads {:.1}%)", vm.vm, vm.other);
        if let Some(ex) = &vm.exits {
            let _ = writeln!(
                o,
                "  exits  {:.0}/s  (halt {:.0}, io {:.0}, mmio {:.0}, irq {:.0})",
                ex.total, ex.halt, ex.io, ex.mmio, ex.irq
            );
        }
        if !vm.vcpus.is_empty() {
            let _ = writeln!(
                o,
                "  {:>4}  {:>6}  {:>7}  {:>7}  {:>10}",
                "vCPU", "host", "busy%", "wait%", "exits/s"
            );
            for v in &vm.vcpus {
                let host_cpu = v
                    .host_cpu
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "-".into());
                let exits = v
                    .exits
                    .map(|e| format!("{:.0}", e.total))
                    .unwrap_or_else(|| "-".into());
                let _ = writeln!(
                    o,
                    "  {:>4}  {:>6}  {:>6.1}%  {:>6.1}%  {:>10}",
                    v.index, host_cpu, v.busy, v.wait, exits
                );
            }
        }
        for h in &vm.hints {
            let _ = writeln!(o, "  hint [{}] {}", hint_level(h.level), h.message);
        }
    }
    o
}

pub fn stats_summary_line(s: &kiln_api::StatsSample, time: &str) -> String {
    let host_avg = if s.host.cpus.is_empty() {
        0.0
    } else {
        s.host.cpus.iter().map(|c| c.busy as f64).sum::<f64>() / s.host.cpus.len() as f64
    };
    let vms: Vec<String> = s
        .vms
        .iter()
        .map(|vm| {
            let busy = if vm.vcpus.is_empty() {
                0.0
            } else {
                vm.vcpus.iter().map(|v| v.busy as f64).sum::<f64>() / vm.vcpus.len() as f64
            };
            let wait = vm.vcpus.iter().map(|v| v.wait).fold(0.0_f32, f32::max);
            let exits = vm
                .exits
                .map(|e| format!(" {:.0}ex/s", e.total))
                .unwrap_or_default();
            format!("{}: {busy:.1}% (wait {wait:.1}%{exits})", vm.vm)
        })
        .collect();
    if vms.is_empty() {
        format!("{time}  host {host_avg:5.1}%\n")
    } else {
        format!("{time}  host {host_avg:5.1}%  |  {}\n", vms.join("  "))
    }
}

fn hint_level(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Warn => "warn",
        Level::Info => "info",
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

    #[test]
    fn formatting_helpers() {
        assert_eq!(duration_secs(42), "42s");
        assert_eq!(duration_secs(125), "2m 5s");
        assert_eq!(duration_secs(3661), "1h 1m 1s");
        assert_eq!(duration_secs(90061), "1d 1h 1m");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_bytes(1024 * 1024 * 1024), "1.0 GiB");
    }

    /// Identity `number` of a VM, with this computer.
    fn vm_identity(number: u32, system: [&str; 2], family: &str) -> VmIdentity {
        let text = |s: &str| Some(s.to_string()).filter(|s| !s.is_empty());
        VmIdentity {
            number,
            since: u64::from(number) * 100,
            current: false,
            running: false,
            guest: Some(GuestIdentity {
                uuid: text("u-1"),
                system: GuestPart {
                    manufacturer: text(system[0]),
                    product: text(system[1]),
                    version: None,
                    serial: text("S1"),
                },
                family: text(family),
                disks: [(
                    "disk0".to_string(),
                    GuestPart {
                        product: text("Disk One"),
                        serial: text("D1"),
                        ..GuestPart::default()
                    },
                )]
                .into(),
                macs: [("net0".to_string(), "02:00:00:00:00:01".to_string())].into(),
                ..GuestIdentity::default()
            }),
            problem: None,
        }
    }

    #[test]
    fn identities_as_text() {
        let time = |t: u64| format!("t{t}");
        let mut all = vec![
            vm_identity(1, ["Acme", "A1"], "Rocket"),
            vm_identity(2, ["Globex", "Globex G2"], "Globex"),
            vm_identity(3, ["", ""], ""),
            VmIdentity {
                guest: None,
                problem: Some("out of ink".into()),
                ..vm_identity(4, ["", ""], "")
            },
        ];
        all[1].current = true;
        all[1].running = true;
        let table = "   #  SINCE  BRAND   MODEL
   1  t100   Acme    A1 (Rocket)
*  2  t200   Globex  Globex G2
   3  t300   -
   4  t400   -       out of ink
";
        assert_eq!(identities(&all, time), table);
        assert_eq!(
            identity(&all[1], &all, "t200"),
            "identity 2, since t200 (in use)
  uuid    u-1
  system  Globex G2  serial S1
  disk0   Disk One  serial D1
  net0    mac 02:00:00:00:00:01
"
        );
        assert_eq!(
            identity(&all[2], &all, "t300").lines().nth(2).unwrap(),
            "  system  serial S1"
        );
        assert_eq!(
            identity(&all[3], &all, "t400"),
            "identity 4, since t400\n  out of ink\n"
        );

        // Changed while the VM runs.
        all[1].current = false;
        all[2].current = true;
        let table = identities(&all, time);
        assert!(
            table.contains("Globex  Globex G2  (running now)\n"),
            "{table}"
        );
        assert!(
            table.contains("*  3  t300   -       (from the next start)\n"),
            "{table}"
        );
        let shown = identity(&all[2], &all, "t300");
        assert!(shown.starts_with("identity 3, since t300 (from the next start)\n"));
    }
}
