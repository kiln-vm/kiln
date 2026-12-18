//! What the host is and how it is doing right now: names, uptime, load,
//! free memory. Unlike [`crate::HostInfo`] this changes from moment to
//! moment, so plans never depend on it; it is for display.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Answer of `GET /v1/host/status`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
pub struct HostStatus {
    /// `/proc/sys/kernel/hostname`.
    pub hostname: Option<String>,
    /// The machine's maker, from DMI (`sys_vendor`), e.g. `LENOVO`.
    pub vendor: Option<String>,
    /// The machine's model as people know it: DMI `product_version` when it
    /// reads like a name (Lenovo keeps it there), else `product_name`.
    pub model: Option<String>,
    /// DMI `bios_version`.
    pub bios: Option<String>,
    /// `PRETTY_NAME` of os-release.
    pub os: Option<String>,
    pub uptime_secs: Option<u64>,
    /// 1, 5 and 15 minute load averages.
    pub load: Option<[f64; 3]>,
    pub memory_total_mib: Option<u64>,
    /// `MemAvailable`: what can be used without swapping.
    pub memory_available_mib: Option<u64>,
    /// First line of `qemu-system-x86_64 --version`; filled in by kilnd.
    pub qemu: Option<String>,
}

/// Reads the host rooted at `root` (normally `/`).
pub fn probe_status(root: &Path) -> HostStatus {
    let read = |rel: &str| -> Option<String> {
        let s = fs::read_to_string(root.join(rel)).ok()?;
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    let dmi = |f: &str| read(&format!("sys/class/dmi/id/{f}")).filter(|v| !placeholder(v));

    let product = dmi("product_name");
    let version = dmi("product_version");
    // A version with a space and a letter is a model name ("Legion R9000P
    // ARX8", "ThinkPad X1 Carbon"); a bare "1.0" is not.
    let model = match version {
        Some(v) if v.contains(' ') && v.chars().any(|c| c.is_alphabetic()) => Some(v),
        _ => product,
    };

    let meminfo = read("proc/meminfo").unwrap_or_default();
    let mem = |key: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kib| kib / 1024)
    };

    HostStatus {
        hostname: read("proc/sys/kernel/hostname"),
        vendor: dmi("sys_vendor"),
        model,
        bios: dmi("bios_version"),
        os: read("etc/os-release")
            .or_else(|| read("usr/lib/os-release"))
            .and_then(|t| os_name(&t)),
        uptime_secs: read("proc/uptime")
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .map(|s| s as u64),
        load: read("proc/loadavg").and_then(|s| {
            let mut it = s.split_whitespace().map(|v| v.parse::<f64>().ok());
            Some([it.next()??, it.next()??, it.next()??])
        }),
        memory_total_mib: mem("MemTotal"),
        memory_available_mib: mem("MemAvailable"),
        qemu: None,
    }
}

/// Values firmware vendors leave in DMI fields they did not fill.
fn placeholder(v: &str) -> bool {
    let l = v.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "default string"
            | "to be filled by o.e.m."
            | "system product name"
            | "system version"
            | "not specified"
            | "none"
            | "0"
    )
}

fn os_name(text: &str) -> Option<String> {
    let line = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
    let v = line.trim().trim_matches('"').trim_matches('\'');
    (!v.is_empty()).then(|| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, content: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    #[test]
    fn reads_a_full_host() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        write(r, "proc/sys/kernel/hostname", "box\n");
        write(r, "sys/class/dmi/id/sys_vendor", "LENOVO\n");
        write(r, "sys/class/dmi/id/product_name", "82WM\n");
        write(
            r,
            "sys/class/dmi/id/product_version",
            "Legion R9000P ARX8\n",
        );
        write(r, "sys/class/dmi/id/bios_version", "LPCN65WW\n");
        write(
            r,
            "etc/os-release",
            "NAME=\"CachyOS Linux\"\nPRETTY_NAME=\"CachyOS\"\n",
        );
        write(r, "proc/uptime", "10644.40 323367.13\n");
        write(r, "proc/loadavg", "0.63 0.37 0.32 3/2413 556513\n");
        write(
            r,
            "proc/meminfo",
            "MemTotal:       15512092 kB\nMemFree: 1 kB\nMemAvailable:    8083272 kB\n",
        );
        let s = probe_status(r);
        assert_eq!(s.hostname.as_deref(), Some("box"));
        assert_eq!(s.vendor.as_deref(), Some("LENOVO"));
        assert_eq!(s.model.as_deref(), Some("Legion R9000P ARX8"));
        assert_eq!(s.bios.as_deref(), Some("LPCN65WW"));
        assert_eq!(s.os.as_deref(), Some("CachyOS"));
        assert_eq!(s.uptime_secs, Some(10644));
        assert_eq!(s.load, Some([0.63, 0.37, 0.32]));
        assert_eq!(s.memory_total_mib, Some(15148));
        assert_eq!(s.memory_available_mib, Some(7893));
        assert_eq!(s.qemu, None);
    }

    #[test]
    fn falls_back_and_skips_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        write(r, "sys/class/dmi/id/sys_vendor", "To Be Filled By O.E.M.\n");
        write(r, "sys/class/dmi/id/product_name", "X570 AORUS\n");
        write(r, "sys/class/dmi/id/product_version", "1.0\n");
        write(
            r,
            "usr/lib/os-release",
            "PRETTY_NAME='Debian GNU/Linux 13 (trixie)'\n",
        );
        let s = probe_status(r);
        assert_eq!(s.vendor, None);
        assert_eq!(s.model.as_deref(), Some("X570 AORUS"));
        assert_eq!(s.os.as_deref(), Some("Debian GNU/Linux 13 (trixie)"));
        assert_eq!(s.hostname, None);
        assert_eq!(s.load, None);
    }
}
