//! systemd over D-Bus: which CPUs host units may use (`AllowedCPUs`), a
//! scope of its own for each VM's processes, so limits on the host's units
//! never reach the VM, and the services that are on while a VM runs.

use std::time::{Duration, Instant};

use kiln_spec::CpuList;
use zbus::blocking::{Connection, Proxy, proxy};
use zbus::proxy::CacheProperties;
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
    /// Whether the service is on. One of `Type=oneshot` with
    /// `RemainAfterExit=yes` is from when its commands are done until it is
    /// stopped.
    fn is_on(&self, service: &str) -> Result<bool, String>;
    /// Starts the service and waits until it is on.
    fn start(&self, service: &str) -> Result<(), String>;
    /// Stops the service and waits until it is off. Fails also when it is
    /// off but its stop commands failed.
    fn stop(&self, service: &str) -> Result<(), String>;
}

/// How long to wait for a service to start or stop. Its own time limits
/// end it earlier, but a oneshot service has none for starting unless its
/// unit sets `TimeoutStartSec=`.
const SERVICE_WAIT: Duration = Duration::from_secs(180);

/// The systemd manager on a D-Bus connection.
pub struct Systemd {
    conn: Connection,
}

const DEST: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
const SERVICE: &str = "org.freedesktop.systemd1.Service";

fn err(e: zbus::Error) -> String {
    match e {
        // systemd's own words, e.g. `Unit kiln-x.service not found.`
        zbus::Error::MethodError(_, Some(text), _) => text,
        e => e.to_string(),
    }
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

    /// A service whose properties are asked for each time: systemd tells
    /// only subscribers about changes, so a cached value would never move.
    fn service(&self, unit: &str) -> Result<Service<'_>, String> {
        let path: OwnedObjectPath = self.manager()?.call("LoadUnit", &(unit,)).map_err(err)?;
        let live = |iface: &'static str| {
            proxy::Builder::new(&self.conn)
                .destination(DEST)?
                .path(path.clone())?
                .interface(iface)?
                .cache_properties(CacheProperties::No)
                .build()
        };
        Ok(Service {
            name: unit.to_string(),
            unit: live(UNIT).map_err(err)?,
            service: live(SERVICE).map_err(err)?,
        })
    }
}

/// One systemd service, seen as it is at each question.
struct Service<'a> {
    name: String,
    unit: Proxy<'a>,
    service: Proxy<'a>,
}

impl Service<'_> {
    /// `active`, `inactive`, `failed`, `activating`, …
    fn state(&self) -> Result<String, String> {
        self.unit.get_property("ActiveState").map_err(err)
    }

    /// Waits until systemd has nothing left to do for it, and returns the
    /// state it ended in. A failed start is over for systemd before the
    /// service's own `ExecStopPost=` is; that is waited for too.
    fn settled(&self) -> Result<String, String> {
        let deadline = Instant::now() + SERVICE_WAIT;
        loop {
            let (job, _): (u32, OwnedObjectPath) = self.unit.get_property("Job").map_err(err)?;
            if job == 0 {
                let state = self.state()?;
                if state != "deactivating" {
                    return Ok(state);
                }
            }
            if Instant::now() > deadline {
                let waited = SERVICE_WAIT.as_secs();
                return Err(self.see_log(&format!("等了 {waited} 秒还没完成")));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Why it failed: the service's own words when it left some
    /// (`systemd-notify --status=…`), else `otherwise`.
    fn explain(&self, otherwise: &str) -> String {
        let said: String = self.service.get_property("StatusText").unwrap_or_default();
        match said.trim() {
            "" => self.see_log(otherwise),
            said => self.see_log(said),
        }
    }

    fn see_log(&self, what: &str) -> String {
        format!("{what}（详细记录：journalctl -u {}）", self.name)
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

    fn is_on(&self, service: &str) -> Result<bool, String> {
        let state = self.service(service)?.state()?;
        Ok(matches!(state.as_str(), "active" | "reloading"))
    }

    fn start(&self, service: &str) -> Result<(), String> {
        let s = self.service(service)?;
        let _job: OwnedObjectPath = self
            .manager()?
            .call("StartUnit", &(service, "replace"))
            .map_err(err)?;
        match s.settled()?.as_str() {
            "active" => Ok(()),
            _ => Err(s.explain("它的启动命令失败了")),
        }
    }

    fn stop(&self, service: &str) -> Result<(), String> {
        let s = self.service(service)?;
        if matches!(s.state()?.as_str(), "inactive" | "failed") {
            return Ok(());
        }
        // When the host shuts down systemd stops it by itself, in its own
        // order: one ordered before kilnd waits for kilnd to be gone.
        let host: String = self.manager()?.get_property("SystemState").map_err(err)?;
        if host == "stopping" {
            return Ok(());
        }
        let _job: OwnedObjectPath = self
            .manager()?
            .call("StopUnit", &(service, "replace"))
            .map_err(err)?;
        match s.settled()?.as_str() {
            "inactive" => Ok(()),
            _ => Err(s.explain("它的停止命令失败了")),
        }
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
