//! Runtime observations use the supplied host root. Callers acting on
//! real pidfds, credentials or scheduler IDs must use the real kernel view.
use std::{fs, io, path::Path};

pub fn boot_id(root: &Path) -> io::Result<String> {
    let id = fs::read_to_string(root.join("proc/sys/kernel/random/boot_id"))?;
    let id = id.trim();
    if id.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty boot_id"));
    }
    Ok(id.to_string())
}

pub fn online_cpus(root: &Path) -> Option<Vec<u32>> {
    let text = fs::read_to_string(root.join("sys/devices/system/cpu/online")).ok()?;
    crate::parse_cpulist(text.trim())
}

pub fn clocksource(root: &Path) -> Option<String> {
    fs::read_to_string(root.join("sys/devices/system/clocksource/clocksource0/current_clocksource"))
        .ok()
        .map(|s| s.trim().to_string())
}

pub fn interrupts(root: &Path) -> String {
    fs::read_to_string(root.join("proc/interrupts")).unwrap_or_default()
}

pub fn proc_stat(root: &Path) -> String {
    fs::read_to_string(root.join("proc/stat")).unwrap_or_default()
}

pub fn block_size(root: &Path, major: u64, minor: u64) -> Option<u64> {
    fs::read_to_string(root.join(format!("sys/dev/block/{major}:{minor}/size")))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?
        .checked_mul(512)
}

pub fn in_scope(root: &Path, pid: u32, name: &str) -> bool {
    fs::read_to_string(root.join(format!("proc/{pid}/cgroup")))
        .is_ok_and(|c| c.lines().any(|l| l.ends_with(&format!("/{name}"))))
}

pub fn process_status(root: &Path, pid: i32) -> io::Result<String> {
    fs::read_to_string(root.join(format!("proc/{pid}/status")))
}

/// Only a missing process or a zombie is evidence of exit. Permission
/// errors or an unreadable stat file must not free a running VM's devices.
pub fn start_time(root: &Path, pid: i32) -> io::Result<Option<u64>> {
    let stat = match fs::read_to_string(root.join(format!("proc/{pid}/stat"))) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid process stat");
    let mut fields = stat
        .rsplit_once(')')
        .ok_or_else(invalid)?
        .1
        .split_whitespace();
    if matches!(fields.next(), Some("Z" | "X")) {
        return Ok(None);
    }
    let ticks = fields
        .nth(18)
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    Ok(Some(ticks))
}

pub fn running_secs(root: &Path, pid: i32, ticks: u64) -> Option<u64> {
    if ticks == 0 {
        return None;
    }
    let up: f64 = fs::read_to_string(root.join("proc/uptime"))
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let started = start_time(root, pid).ok()?? as f64 / ticks as f64;
    Some((up - started).max(0.0) as u64)
}

pub fn threads(root: &Path, pid: i32) -> io::Result<Vec<i32>> {
    let mut tids = Vec::new();
    for entry in fs::read_dir(root.join(format!("proc/{pid}/task")))? {
        if let Ok(tid) = entry?.file_name().to_string_lossy().parse() {
            tids.push(tid);
        }
    }
    Ok(tids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_reads_stay_inside_supplied_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("proc/sys/kernel/random")).unwrap();
        fs::create_dir_all(root.join("proc/42/task/43")).unwrap();
        fs::create_dir_all(root.join("sys/devices/system/cpu")).unwrap();
        fs::create_dir_all(root.join("sys/devices/system/clocksource/clocksource0")).unwrap();
        fs::create_dir_all(root.join("sys/dev/block/8:0")).unwrap();
        fs::write(root.join("proc/sys/kernel/random/boot_id"), "boot-a\n").unwrap();
        fs::write(root.join("proc/uptime"), "100.5 0.0\n").unwrap();
        fs::write(
            root.join("proc/42/stat"),
            "42 (q) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 2050 0 0\n",
        )
        .unwrap();
        fs::write(
            root.join("proc/42/cgroup"),
            "0::/machine.slice/kiln-a.scope\n",
        )
        .unwrap();
        fs::write(root.join("sys/devices/system/cpu/online"), "0-1,4\n").unwrap();
        fs::write(
            root.join("sys/devices/system/clocksource/clocksource0/current_clocksource"),
            "tsc\n",
        )
        .unwrap();
        fs::write(root.join("sys/dev/block/8:0/size"), "8\n").unwrap();

        assert_eq!(boot_id(root).unwrap(), "boot-a");
        assert_eq!(online_cpus(root), Some(vec![0, 1, 4]));
        assert_eq!(clocksource(root).as_deref(), Some("tsc"));
        assert_eq!(block_size(root, 8, 0), Some(4096));
        assert!(in_scope(root, 42, "kiln-a.scope"));
        assert_eq!(start_time(root, 42).unwrap(), Some(2050));
        assert_eq!(running_secs(root, 42, 100), Some(80));
        assert_eq!(threads(root, 42).unwrap(), vec![43]);
        assert_eq!(start_time(root, 99).unwrap(), None);

        // Zombie counts as exited; empty boot_id and corrupt stat error.
        fs::write(
            root.join("proc/42/stat"),
            "42 (q) Z 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 2050 0 0\n",
        )
        .unwrap();
        assert_eq!(start_time(root, 42).unwrap(), None);
        fs::write(root.join("proc/42/stat"), "corrupt\n").unwrap();
        assert!(start_time(root, 42).is_err());
        fs::write(root.join("proc/sys/kernel/random/boot_id"), "  \n").unwrap();
        assert!(boot_id(root).is_err());
    }
}
