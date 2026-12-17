//! systemd over D-Bus: which CPUs host units may use (`AllowedCPUs`), and
//! a scope of its own for each VM's processes, so limits on the host's
//! units never reach the VM.

use std::time::{Duration, Instant};

use kiln_spec::CpuList;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

/// The slice VM scopes go into, as systemd's convention for VMs.
pub const VM_SLICE: &str = "machine.slice";

/// The part of systemd the executor needs; faked in tests.
pub trait Units: Send + Sync {
    /// The unit's `AllowedCPUs` as a CPU list; empty when unrestricted.
    fn allowed_cpus(&self, unit: &str) -> Result<String, String>;
    /// Sets `AllowedCPUs` until the next boot; an empty list lifts the
    /// restriction.
    fn set_allowed_cpus(&self, unit: &str, cpus: &str) -> Result<(), String>;
    /// Puts `pids` into a new transient scope `name` under [`VM_SLICE`] and
    /// waits until they are in it. The scope ends when its processes do.
    fn start_scope(&self, name: &str, description: &str, pids: &[u32]) -> Result<(), String>;
}

/// The systemd manager on a D-Bus connection.
pub struct Systemd {
    conn: Connection,
}

const DEST: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

fn err(e: zbus::Error) -> String {
    e.to_string()
}

impl Systemd {
    /// The system manager (needs root to change anything).
    pub fn system() -> Result<Systemd, String> {
        Ok(Systemd {
            conn: Connection::system().map_err(err)?,
        })
    }

    /// The calling user's manager; for tests.
    pub fn session() -> Result<Systemd, String> {
        Ok(Systemd {
            conn: Connection::session().map_err(err)?,
        })
    }

    fn manager(&self) -> Result<Proxy<'_>, String> {
        Proxy::new(&self.conn, DEST, PATH, MANAGER).map_err(err)
    }

    fn unit(&self, unit: &str) -> Result<Proxy<'_>, String> {
        let iface = match unit.rsplit_once('.').map(|(_, t)| t) {
            Some("slice") => "org.freedesktop.systemd1.Slice",
            Some("scope") => "org.freedesktop.systemd1.Scope",
            Some("service") => "org.freedesktop.systemd1.Service",
            _ => return Err(format!("不支持的 systemd 单元 {unit}")),
        };
        let path: OwnedObjectPath = self.manager()?.call("LoadUnit", &(unit,)).map_err(err)?;
        Proxy::new(&self.conn, DEST, path, iface).map_err(err)
    }
}

impl Units for Systemd {
    /// Puts `pids` into a new transient scope `name` under [`VM_SLICE`] and
    /// waits until they are in it. The scope ends when its processes do.
    fn start_scope(&self, name: &str, description: &str, pids: &[u32]) -> Result<(), String> {
        let props: Vec<(&str, Value<'_>)> = vec![
            ("Description", Value::from(description)),
            ("Slice", Value::from(VM_SLICE)),
            ("PIDs", Value::from(pids.to_vec())),
            ("CollectMode", Value::from("inactive-or-failed")),
        ];
        let aux: Vec<(&str, Vec<(&str, Value<'_>)>)> = Vec::new();
        let _job: OwnedObjectPath = self
            .manager()?
            .call("StartTransientUnit", &(name, "fail", props, aux))
            .map_err(err)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let wanted = format!("/{name}");
        loop {
            let moved = pids.iter().all(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
                    .is_ok_and(|c| c.lines().any(|l| l.trim_end().ends_with(&wanted)))
            });
            if moved {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("进程没有进入 {name}"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn allowed_cpus(&self, unit: &str) -> Result<String, String> {
        let mask: Vec<u8> = self
            .unit(unit)?
            .get_property("AllowedCPUs")
            .map_err(|e| e.to_string())?;
        Ok(from_mask(&mask).to_string())
    }

    fn set_allowed_cpus(&self, unit: &str, cpus: &str) -> Result<(), String> {
        let list: CpuList = if cpus.is_empty() {
            CpuList::new([])
        } else {
            cpus.parse()
                .map_err(|e| format!("CPU 列表「{cpus}」：{e}"))?
        };
        let props: Vec<(&str, Value<'_>)> = vec![("AllowedCPUs", Value::from(to_mask(&list)))];
        self.manager()?
            .call::<_, _, ()>("SetUnitProperties", &(unit, true, props))
            .map_err(err)
    }
}

/// systemd's CPU mask: byte `i` bit `j` is CPU `8i + j`.
pub fn to_mask(cpus: &CpuList) -> Vec<u8> {
    let mut bytes = Vec::new();
    for &cpu in cpus.cpus() {
        let i = cpu as usize / 8;
        if bytes.len() <= i {
            bytes.resize(i + 1, 0);
        }
        bytes[i] |= 1 << (cpu % 8);
    }
    bytes
}

pub fn from_mask(mask: &[u8]) -> CpuList {
    CpuList::new(mask.iter().enumerate().flat_map(|(i, b)| {
        (0..8)
            .filter(move |j| b & (1 << j) != 0)
            .map(move |j| (i * 8 + j) as u32)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_round_trip() {
        let cpus: CpuList = "0,9,16-31".parse().unwrap();
        let mask = to_mask(&cpus);
        assert_eq!(mask, [0x01, 0x02, 0xff, 0xff]);
        assert_eq!(from_mask(&mask), cpus);
        assert!(to_mask(&CpuList::new([])).is_empty());
    }
}
