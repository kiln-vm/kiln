//! Applies the host changes of a Kiln plan, and undoes them.
//!
//! Every change is first read (the value it replaces), written to an undo
//! journal on disk, and only then made. Undoing walks the journal
//! backwards and restores each value, but only while it is still the one
//! Kiln set: a value someone changed since is left alone, with a warning.
//! Because the journal is on disk before the change happens, every way out
//! (the VM stops, starting fails half-way, kilnd is killed) can undo
//! exactly what was done. Journals carry the boot ID: after a reboot their
//! changes are gone by themselves and nothing is undone.
//!
//! Paths are resolved under a root (normally `/`), so tests run against a
//! fake `/sys` and `/proc` tree. [`Faults`] makes writes fail or stop
//! midway, to prove that every partial state can be undone.

mod journal;
pub mod systemd;

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use kiln_plan::{HostChange, HostChangeEntry};
use kiln_spec::CpuList;

pub use journal::{JOURNAL_VERSION, Journal, JournalFile, Step, path_of};
pub use systemd::{Systemd, Units, VM_SLICE};

/// VFIO modules besides vfio-pci, in the order they can be unloaded.
const VFIO_MODULES: &[&str] = &["vfio_iommu_type1", "vfio_pci_core", "vfio"];

/// What can go wrong applying or undoing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    #[error("{0}")]
    Invalid(String),
    #[error("回滚日志 {0} 已经存在：上次的宿主机改动还没有还原")]
    JournalExists(PathBuf),
    #[error("回滚日志 {0} 读写失败：{1}")]
    Journal(PathBuf, String),
    #[error("回滚日志 {0} 无法读取：{1}")]
    BadJournal(PathBuf, String),
    #[error("{change}：读写 {path} 失败：{error}")]
    Io {
        change: String,
        path: String,
        error: String,
    },
    #[error("{0}")]
    Unsupported(String),
    #[error("服务 {unit} 没能启动：{error}")]
    Service { unit: String, error: String },
    /// Fault injection: applying stopped before write number `n`, as if
    /// kilnd had been killed there. Nothing was undone.
    #[error("故障注入：在第 {0} 次写入前中止")]
    Crashed(usize),
}

impl ExecError {
    fn journal(path: &Path, e: std::io::Error) -> ExecError {
        ExecError::Journal(path.to_path_buf(), e.to_string())
    }
}

/// Faults to inject, counted over the writes [`apply`] makes (from 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Faults {
    /// This write fails with an I/O error; `apply` then undoes the rest.
    pub fail_write: Option<usize>,
    /// `apply` stops just before this write without undoing anything, like
    /// a killed process: the journal stays for [`recover`].
    pub crash_write: Option<usize>,
}

/// Stands in for the kernel's reaction to a write, in tests: called with
/// the root, the path written (or `modprobe` / `modprobe -r`) and the value.
pub type KernelHook = Box<dyn Fn(&Path, &str, &str) + Send + Sync>;

/// The host whose state is changed, rooted at `root`.
pub struct Host {
    root: PathBuf,
    faults: Faults,
    writes: AtomicUsize,
    kernel: Option<KernelHook>,
    units: Option<Box<dyn Units>>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("root", &self.root)
            .field("faults", &self.faults)
            .finish_non_exhaustive()
    }
}

enum WriteError {
    Io(std::io::Error),
    Crash(usize),
}

impl Host {
    pub fn new(root: impl Into<PathBuf>) -> Host {
        Host::with_faults(root, Faults::default())
    }

    /// The real host.
    pub fn system() -> Host {
        Host::new("/")
    }

    /// Whether this is the real host (rooted at `/`), not a test tree.
    pub fn is_system(&self) -> bool {
        self.root == std::path::Path::new("/")
    }

    pub fn with_faults(root: impl Into<PathBuf>, faults: Faults) -> Host {
        Host {
            root: root.into(),
            faults,
            writes: AtomicUsize::new(0),
            kernel: None,
            units: None,
        }
    }

    /// systemd, for changes to units (`isolate_host`) and services.
    pub fn with_units(mut self, units: impl Units + 'static) -> Host {
        self.units = Some(Box::new(units));
        self
    }

    /// Puts processes into a systemd scope of their own (see
    /// [`Units::start_scope`]).
    pub fn start_scope(&self, name: &str, description: &str, pids: &[u32]) -> Result<(), String> {
        self.units()?.start_scope(name, description, pids)
    }

    fn units(&self) -> Result<&dyn Units, String> {
        self.units
            .as_deref()
            .ok_or_else(|| "没有连上 systemd，不能修改 systemd 单元".to_string())
    }

    /// Starts a service and waits until it is on; counted as a write.
    fn start_service(&self, unit: &str) -> Result<(), WriteError> {
        self.fault()?;
        self.units()
            .and_then(|u| u.start(unit))
            .map_err(|e| WriteError::Io(std::io::Error::other(e)))
    }

    /// Sets a unit's `AllowedCPUs`; counted as a write.
    fn set_allowed_cpus(&self, unit: &str, cpus: &str) -> Result<(), WriteError> {
        self.fault()?;
        self.units()
            .and_then(|u| u.set_allowed_cpus(unit, cpus))
            .map_err(|e| WriteError::Io(std::io::Error::other(e)))
    }

    /// Counts a write and injects the fault planned for it.
    fn fault(&self) -> Result<(), WriteError> {
        let n = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if self.faults.crash_write == Some(n) {
            return Err(WriteError::Crash(n));
        }
        if self.faults.fail_write == Some(n) {
            return Err(WriteError::Io(std::io::Error::other("故障注入：写入失败")));
        }
        Ok(())
    }

    /// For tests on a fake tree: `hook` does what the kernel would do
    /// after a write (bind a driver, load a module).
    pub fn with_kernel(mut self, hook: impl Fn(&Path, &str, &str) + Send + Sync + 'static) -> Host {
        self.kernel = Some(Box::new(hook));
        self
    }

    fn path(&self, abs: &str) -> PathBuf {
        self.root.join(abs.trim_start_matches('/'))
    }

    fn read(&self, abs: &str) -> std::io::Result<String> {
        Ok(fs::read_to_string(self.path(abs))?.trim_end().to_string())
    }

    /// One write of a change, counted for fault injection.
    fn write(&self, abs: &str, value: &str) -> Result<(), WriteError> {
        self.fault()?;
        self.write_raw(abs, value).map_err(WriteError::Io)
    }

    fn write_raw(&self, abs: &str, value: &str) -> std::io::Result<()> {
        // One write call: sysfs takes the value from a single write.
        let mut f = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(self.path(abs))?;
        f.write_all(value.as_bytes())?;
        if let Some(kernel) = &self.kernel {
            kernel(&self.root, abs, value);
        }
        Ok(())
    }

    /// Loads (or with `remove`, unloads) a kernel module; counted as a write.
    fn modprobe(&self, name: &str, remove: bool) -> Result<(), WriteError> {
        if !remove {
            self.fault()?;
        }
        let verb = if remove { "modprobe -r" } else { "modprobe" };
        if let Some(kernel) = &self.kernel {
            kernel(&self.root, verb, name);
            return Ok(());
        }
        let mut cmd = std::process::Command::new("modprobe");
        if remove {
            cmd.arg("-r");
        }
        let out = cmd.arg(name).output().map_err(WriteError::Io)?;
        if out.status.success() {
            Ok(())
        } else {
            Err(WriteError::Io(std::io::Error::other(format!(
                "{verb} {name}：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))))
        }
    }

    /// The driver a PCI function is bound to.
    fn driver_of(&self, address: &str) -> Option<String> {
        fs::read_link(self.path(&format!("/sys/bus/pci/devices/{address}/driver")))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    }

    fn exists(&self, abs: &str) -> bool {
        self.path(abs).exists()
    }

    fn list(&self, abs: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(abs))
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// How many writes `apply` made or tried so far (for fault injection).
    pub fn writes_made(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    /// The current boot's ID; journals from another boot are void.
    pub fn boot_id(&self) -> String {
        self.read("/proc/sys/kernel/random/boot_id")
            .unwrap_or_else(|_| "unknown".into())
    }
}

/// The result of undoing a journal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Undone {
    /// Values left alone or that could not be restored.
    pub warnings: Vec<String>,
    /// Every step is resolved and the journal is gone. When false the
    /// journal keeps the steps that failed, for a later try.
    pub complete: bool,
}

/// Changes that are in effect, with their journal.
#[derive(Debug)]
pub struct Applied {
    journal: Journal,
    /// What was done, for the user (e.g. how many IRQs moved).
    pub notes: Vec<String>,
    /// What the user should know although it was done.
    pub warnings: Vec<String>,
}

/// Applying failed: what went wrong, and how undoing what was done went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub error: ExecError,
    /// `None` when nothing was undone (a simulated crash).
    pub undone: Option<Undone>,
}

impl std::error::Error for Failed {}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)?;
        for w in self.undone.iter().flat_map(|u| &u.warnings) {
            write!(f, "；还原时：{w}")?;
        }
        Ok(())
    }
}

impl Applied {
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// Undoes every change, newest first.
    pub fn rollback(self, host: &Host) -> Undone {
        undo(host, self.journal)
    }
}

/// Applies `changes` for `owner` (a VM name), journaled under `dir`. On
/// failure everything done so far is undone before returning.
pub fn apply(
    host: &Host,
    dir: &Path,
    owner: &str,
    changes: &[HostChangeEntry],
) -> Result<Applied, Failed> {
    let fail = |error| Failed {
        error,
        undone: None,
    };
    let journal = Journal::create(dir, owner, &host.boot_id()).map_err(fail)?;
    let mut run = Run {
        host,
        journal,
        notes: Vec::new(),
        warnings: Vec::new(),
    };
    // Planned VFIO devices keep their IRQs, as do devices already on vfio-pci.
    let vfio: BTreeSet<String> = changes
        .iter()
        .filter_map(|c| match &c.change {
            HostChange::VfioBind { address, .. } => Some(address.clone()),
            _ => None,
        })
        .collect();
    for entry in changes {
        if let Err(error) = run.change(entry, &vfio) {
            if let ExecError::Crashed(_) = error {
                return Err(fail(error));
            }
            let undone = undo(host, run.journal);
            return Err(Failed {
                error,
                undone: Some(undone),
            });
        }
    }
    Ok(Applied {
        journal: run.journal,
        notes: run.notes,
        warnings: run.warnings,
    })
}

/// Takes over the journal of `owner`, whose changes are in effect (its VM
/// still runs). `None` when there is none.
pub fn adopt(host: &Host, dir: &Path, owner: &str) -> Result<Option<Applied>, ExecError> {
    let path = path_of(dir, owner);
    if !path.exists() {
        return Ok(None);
    }
    let journal = Journal::load(&path)?;
    if journal.file.boot_id != host.boot_id() {
        // A VM cannot outlive a reboot; the journal is stale.
        journal.remove()?;
        return Ok(None);
    }
    Ok(Some(Applied {
        journal,
        notes: Vec::new(),
        warnings: Vec::new(),
    }))
}

/// Undoes every journal under `dir` whose owner `keep` does not claim:
/// changes left behind by VMs that are no longer running.
pub fn recover(
    host: &Host,
    dir: &Path,
    keep: impl Fn(&str) -> bool,
) -> Vec<(String, Result<Undone, ExecError>)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(".json.tmp") {
            // An interrupted save; the journal next to it is complete.
            let _ = fs::remove_file(&path);
            continue;
        }
        let Some(owner) = name.strip_suffix(".json").map(str::to_string) else {
            continue;
        };
        if keep(&owner) {
            continue;
        }
        let result = Journal::load(&path).map(|journal| {
            if journal.file.boot_id != host.boot_id() {
                let removed = journal.remove();
                return Undone {
                    warnings: removed.err().map(|e| e.to_string()).into_iter().collect(),
                    complete: true,
                };
            }
            undo(host, journal)
        });
        out.push((owner, result));
    }
    out
}

fn undo(host: &Host, mut journal: Journal) -> Undone {
    let mut warnings = Vec::new();
    let mut left = Vec::new();
    for step in journal.file.steps.iter().rev() {
        match step {
            Step::Write {
                change,
                path,
                before,
                after,
            } => match host.read(path) {
                Ok(now) if same(&now, after) => {
                    if let Err(e) = host.write_raw(path, before) {
                        warnings.push(format!("{change}：{path} 没能还原成 {before}：{e}"));
                        left.push(step.clone());
                    }
                }
                Ok(now) if same(&now, before) => {}
                Ok(now) => warnings.push(format!(
                    "{change}：{path} 已被改成 {now}（Kiln 设的是 {after}），保留不动"
                )),
                // The thing is gone (an IRQ freed, a CPU unplugged): nothing
                // to restore.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    warnings.push(format!("{change}：读 {path} 失败：{e}"));
                    left.push(step.clone());
                }
            },
            Step::NewIrqs {
                change,
                known,
                after,
                restore,
            } => {
                for irq in host.list("/proc/irq") {
                    if irq.parse::<u32>().is_err() || known.contains(&irq) {
                        continue;
                    }
                    let path = format!("/proc/irq/{irq}/smp_affinity_list");
                    if let Ok(now) = host.read(&path)
                        && same(&now, after)
                        && let Err(e) = host.write_raw(&path, restore)
                        // Per-CPU and kernel-managed IRQs refuse; fine.
                        && !matches!(e.raw_os_error(), Some(5 | 22))
                    {
                        warnings.push(format!("{change}：{path} 没能还原成 {restore}：{e}"));
                    }
                }
            }
            Step::Bind {
                change,
                address,
                driver,
                driver_override,
            } => {
                if let Err(w) = unbind(host, address, driver.as_deref(), driver_override.as_deref())
                {
                    warnings.push(format!("{change}：{w}"));
                    if w.retry {
                        left.push(step.clone());
                    }
                }
            }
            Step::AllowedCpus {
                change,
                unit,
                before,
                after,
            } => {
                let shown = |v: &str| {
                    if v.is_empty() {
                        "不限".to_string()
                    } else {
                        v.to_string()
                    }
                };
                match host.units().and_then(|u| u.allowed_cpus(unit)) {
                    Ok(now) if same(&now, after) => {
                        if let Err(e) = host.units().and_then(|u| u.set_allowed_cpus(unit, before))
                        {
                            warnings.push(format!(
                                "{change}：{unit} 的 AllowedCPUs 没能还原成 {}：{e}",
                                shown(before)
                            ));
                            left.push(step.clone());
                        }
                    }
                    Ok(now) if same(&now, before) => {}
                    Ok(now) => warnings.push(format!(
                        "{change}：{unit} 的 AllowedCPUs 已被改成 {}（Kiln 设的是 {}），保留不动",
                        shown(&now),
                        shown(after)
                    )),
                    Err(e) => {
                        warnings.push(format!("{change}：读 {unit} 的 AllowedCPUs 失败：{e}"));
                        left.push(step.clone());
                    }
                }
            }
            Step::Service { change, unit } => {
                if let Err(e) = host.units().and_then(|u| u.stop(unit)) {
                    warnings.push(format!("{change}：服务 {unit} 没能正常停止：{e}"));
                    // Off all the same (its stop commands failed): there is
                    // nothing left to undo.
                    let on = host.units().and_then(|u| u.is_on(unit));
                    if on.unwrap_or(true) {
                        left.push(step.clone());
                    }
                }
            }
            Step::Module { change, name, also } => {
                let dir = format!("/sys/bus/pci/drivers/{name}");
                let in_use = host.list(&dir).iter().any(|n| pci_address(n));
                if in_use {
                    continue;
                }
                if host.exists(&dir)
                    && let Err(WriteError::Io(e)) = host.modprobe(name, true)
                {
                    warnings.push(format!("{change}：没能卸载模块 {name}：{e}"));
                    continue;
                }
                for m in also {
                    let sys = format!("/sys/module/{m}");
                    let unused = host
                        .read(&format!("{sys}/refcnt"))
                        .is_ok_and(|r| r.trim() == "0");
                    if host.exists(&sys)
                        && unused
                        && let Err(WriteError::Io(e)) = host.modprobe(m, true)
                    {
                        warnings.push(format!("{change}：没能卸载模块 {m}：{e}"));
                    }
                }
            }
        }
    }
    let complete = left.is_empty();
    let saved = if complete {
        journal.remove()
    } else {
        left.reverse();
        journal.file.steps = left;
        journal.save()
    };
    if let Err(e) = saved {
        warnings.push(e.to_string());
    }
    Undone { warnings, complete }
}

struct Warning {
    message: String,
    /// The step may succeed later; keep it in the journal.
    retry: bool,
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Undoes a [`Step::Bind`] from whatever state a crash left: never bound,
/// unbound from its driver, or on vfio-pci.
fn unbind(
    host: &Host,
    address: &str,
    driver: Option<&str>,
    driver_override: Option<&str>,
) -> Result<(), Warning> {
    let dev = format!("/sys/bus/pci/devices/{address}");
    if !host.exists(&dev) {
        return Ok(());
    }
    let warn = |message: String, retry| Warning { message, retry };
    let now = host.driver_of(address);
    match now.as_deref() {
        Some("vfio-pci") => host
            .write_raw(&format!("{dev}/driver/unbind"), address)
            .map_err(|e| warn(format!("{address} 没能从 vfio-pci 解绑：{e}"), true))?,
        None => {}
        Some(d) if Some(d) == driver => {}
        Some(other) => {
            return Err(warn(
                format!("{address} 现在由 {other} 驱动（不是 Kiln 绑的），保留不动"),
                false,
            ));
        }
    }
    let ov = format!("{dev}/driver_override");
    if host.read(&ov).is_ok_and(|v| v == "vfio-pci") {
        // An empty write clears the override.
        host.write_raw(&ov, driver_override.unwrap_or("\n"))
            .map_err(|e| warn(format!("{address} 的 driver_override 没能还原：{e}"), true))?;
    }
    if let Some(d) = driver
        && host.driver_of(address).as_deref() != Some(d)
    {
        let _ = host.write_raw("/sys/bus/pci/drivers_probe", address);
        let after = host.driver_of(address);
        if after.as_deref() != Some(d) {
            return Err(warn(
                format!(
                    "{address} 没能换回驱动 {d}（现在：{}）",
                    after.as_deref().unwrap_or("没有驱动")
                ),
                false,
            ));
        }
    }
    Ok(())
}

/// `0000:01:00.0`
fn pci_address(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[4] == b':'
        && b[7] == b':'
        && b[10] == b'.'
        && (b'0'..=b'7').contains(&b[11])
        && b.iter()
            .enumerate()
            .filter(|(i, _)| ![4, 7, 10, 11].contains(i))
            .all(|(_, c)| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// Values as the kernel prints them may differ in form from what was
/// written: compare CPU lists and hex masks by meaning.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if a == b {
        return true;
    }
    if let (Ok(x), Ok(y)) = (a.parse::<CpuList>(), b.parse::<CpuList>()) {
        return x == y;
    }
    let mask = |s: &str| {
        let hex: String = s.chars().filter(|c| *c != ',').collect();
        hex.chars()
            .all(|c| c.is_ascii_hexdigit())
            .then(|| hex.trim_start_matches('0').to_ascii_lowercase())
    };
    matches!((mask(a), mask(b)), (Some(x), Some(y)) if x == y)
}

struct Run<'a> {
    host: &'a Host,
    journal: Journal,
    notes: Vec<String>,
    warnings: Vec<String>,
}

impl Run<'_> {
    fn change(
        &mut self,
        entry: &HostChangeEntry,
        vfio: &BTreeSet<String>,
    ) -> Result<(), ExecError> {
        let id = entry.id.as_str();
        match &entry.change {
            HostChange::KvmParam { name, to, .. } => {
                if !simple_name(name) {
                    return Err(ExecError::Invalid(format!(
                        "{id}：KVM 参数名「{name}」不合法"
                    )));
                }
                let path = format!("/sys/module/kvm/parameters/{name}");
                if !self.host.exists(&path) {
                    return Err(ExecError::Invalid(format!("{id}：KVM 没有参数 {name}")));
                }
                self.write(id, &path, to, false)?;
            }
            HostChange::CpuGovernor { cpus, to, .. } => {
                if !simple_name(to) {
                    return Err(ExecError::Invalid(format!("{id}：调频策略「{to}」不合法")));
                }
                for cpu in cpus.cpus() {
                    let dir = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq");
                    let available = self
                        .host
                        .read(&format!("{dir}/scaling_available_governors"))
                        .unwrap_or_default();
                    if !available.split_whitespace().any(|g| g == to) {
                        return Err(ExecError::Invalid(format!(
                            "{id}：CPU {cpu} 不支持调频策略 {to}（可用：{available}）"
                        )));
                    }
                    self.write(id, &format!("{dir}/scaling_governor"), to, false)?;
                }
            }
            HostChange::IrqAffinity { cpus } => self.irqs(id, cpus, vfio)?,
            HostChange::VfioBind { address, force, .. } => self.vfio(id, address, *force)?,
            HostChange::Service { unit } => self.service(id, unit)?,
            HostChange::IsolateHost {
                allowed_cpus,
                units,
            } => self.isolate(id, allowed_cpus, units)?,
        }
        Ok(())
    }

    /// Keeps host units off the VM's CPUs.
    fn isolate(&mut self, id: &str, cpus: &CpuList, units: &[String]) -> Result<(), ExecError> {
        if cpus.is_empty() {
            return Err(ExecError::Invalid(format!("{id}：宿主机没有可用的 CPU")));
        }
        let after = cpus.to_string();
        for unit in units {
            let ok_name = unit.rsplit_once('.').is_some_and(|(n, t)| {
                matches!(t, "slice" | "scope" | "service")
                    && !n.is_empty()
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_@:".contains(&b))
            });
            if !ok_name {
                return Err(ExecError::Invalid(format!(
                    "{id}：systemd 单元名「{unit}」不合法"
                )));
            }
            let io = |e: String| ExecError::Io {
                change: id.to_string(),
                path: format!("{unit} AllowedCPUs"),
                error: e,
            };
            let before = self
                .host
                .units()
                .and_then(|u| u.allowed_cpus(unit))
                .map_err(io)?;
            if same(&before, &after) {
                continue;
            }
            self.journal.file.steps.push(Step::AllowedCpus {
                change: id.to_string(),
                unit: unit.clone(),
                before,
                after: after.clone(),
            });
            self.journal.save()?;
            match self.host.set_allowed_cpus(unit, &after) {
                Ok(()) => {}
                Err(WriteError::Crash(n)) => return Err(ExecError::Crashed(n)),
                Err(WriteError::Io(e)) => return Err(io(e.to_string())),
            }
        }
        self.notes.push(format!(
            "宿主机进程（{}）限制在 CPU {after}",
            units.join("、")
        ));
        Ok(())
    }

    /// Has a service on. One that is on already is someone else's: it is
    /// left on now and when undoing.
    fn service(&mut self, id: &str, unit: &str) -> Result<(), ExecError> {
        if !kiln_spec::valid_service(unit) {
            return Err(ExecError::Invalid(format!(
                "{id}：服务名「{unit}」不合法，应为 kiln-<名称>.service"
            )));
        }
        let failed = |error: String| ExecError::Service {
            unit: unit.to_string(),
            error,
        };
        let on = self.host.units().and_then(|u| u.is_on(unit));
        if on.map_err(failed)? {
            self.notes
                .push(format!("服务 {unit} 本来就开着，停虚拟机时也不关"));
            return Ok(());
        }
        self.journal.file.steps.push(Step::Service {
            change: id.to_string(),
            unit: unit.to_string(),
        });
        self.journal.save()?;
        match self.host.start_service(unit) {
            Ok(()) => {}
            Err(WriteError::Crash(n)) => return Err(ExecError::Crashed(n)),
            Err(WriteError::Io(e)) => return Err(failed(e.to_string())),
        }
        self.notes.push(format!("服务 {unit} 已启动"));
        Ok(())
    }

    /// Moves a PCI function to vfio-pci; with `force` also one the host
    /// shows a screen, holds mounts or reaches the network with.
    fn vfio(&mut self, id: &str, address: &str, force: bool) -> Result<(), ExecError> {
        if !pci_address(address) {
            return Err(ExecError::Invalid(format!(
                "{id}：PCI 地址「{address}」不合法"
            )));
        }
        let dev = format!("/sys/bus/pci/devices/{address}");
        if !self.host.exists(&dev) {
            return Err(ExecError::Invalid(format!(
                "{id}：宿主机上没有 PCI 设备 {address}"
            )));
        }
        let driver = self.host.driver_of(address);
        if driver.as_deref() == Some("vfio-pci") {
            return Ok(());
        }
        // The plan looked too, but before the services were started.
        let uses = kiln_hostinfo::host_use(&self.host.root, address);
        if !force && !uses.is_empty() {
            let uses: Vec<String> = uses.iter().map(ToString::to_string).collect();
            return Err(ExecError::Invalid(format!(
                "{id}：{address} 宿主机还在用（{}），不能直通",
                uses.join("；")
            )));
        }
        self.check_users(id, address, driver.as_deref())?;
        let io = |path: &str, e: std::io::Error| ExecError::Io {
            change: id.to_string(),
            path: path.to_string(),
            error: e.to_string(),
        };
        let vfio_dir = "/sys/bus/pci/drivers/vfio-pci";
        if !self.host.exists(vfio_dir) {
            // What else of VFIO comes with it now or when QEMU opens it,
            // in the order to unload.
            let also = VFIO_MODULES
                .iter()
                .filter(|m| !self.host.exists(&format!("/sys/module/{m}")))
                .map(|m| m.to_string())
                .collect();
            self.journal.file.steps.push(Step::Module {
                change: id.to_string(),
                name: "vfio-pci".into(),
                also,
            });
            self.journal.save()?;
            match self.host.modprobe("vfio-pci", false) {
                Ok(()) => {}
                Err(WriteError::Crash(n)) => return Err(ExecError::Crashed(n)),
                Err(WriteError::Io(e)) => return Err(io("modprobe vfio-pci", e)),
            }
            if !self.host.exists(vfio_dir) {
                return Err(ExecError::Unsupported(format!(
                    "{id}：加载 vfio-pci 模块后仍然没有这个驱动"
                )));
            }
        }
        let ov = format!("{dev}/driver_override");
        let driver_override = self
            .host
            .read(&ov)
            .ok()
            .filter(|v| !v.is_empty() && v != "(null)");
        self.journal.file.steps.push(Step::Bind {
            change: id.to_string(),
            address: address.to_string(),
            driver: driver.clone(),
            driver_override,
        });
        self.journal.save()?;
        let step = |host: &Host, path: &str, value: &str| match host.write(path, value) {
            Ok(()) => Ok(()),
            Err(WriteError::Crash(n)) => Err(ExecError::Crashed(n)),
            Err(WriteError::Io(e)) => Err(io(path, e)),
        };
        step(self.host, &ov, "vfio-pci")?;
        if driver.is_some() {
            step(self.host, &format!("{dev}/driver/unbind"), address)?;
        }
        step(self.host, "/sys/bus/pci/drivers_probe", address)?;
        let now = self.host.driver_of(address);
        if now.as_deref() != Some("vfio-pci") {
            return Err(ExecError::Io {
                change: id.to_string(),
                path: dev,
                error: format!(
                    "没能绑定到 vfio-pci（现在：{}）",
                    now.as_deref().unwrap_or("没有驱动")
                ),
            });
        }
        self.notes.push(format!(
            "{address}：{} → vfio-pci",
            driver.as_deref().unwrap_or("没有驱动")
        ));
        Ok(())
    }

    /// Refuses to take a device from host processes that have it open:
    /// unbinding a driver in use can hang or crash them.
    fn check_users(
        &mut self,
        id: &str,
        address: &str,
        driver: Option<&str>,
    ) -> Result<(), ExecError> {
        let nodes: Vec<String> = self
            .host
            .list(&format!("/sys/bus/pci/devices/{address}/drm"))
            .into_iter()
            .filter(|n| n.starts_with("card") || n.starts_with("renderD"))
            .map(|n| format!("/dev/dri/{n}"))
            .collect();
        let nvidia = driver == Some("nvidia");
        let mut users = BTreeSet::new();
        // Seeing what other users' processes have open takes
        // CAP_SYS_PTRACE; without it nobody seems to use the device.
        let mut hidden = false;
        for pid in self.host.list("/proc") {
            if pid.parse::<u32>().is_err() {
                continue;
            }
            for fd in self.host.list(&format!("/proc/{pid}/fd")) {
                let link = self.host.path(&format!("/proc/{pid}/fd/{fd}"));
                let target = match fs::read_link(link) {
                    Ok(target) => target,
                    Err(e) => {
                        hidden |= e.kind() == std::io::ErrorKind::PermissionDenied;
                        continue;
                    }
                };
                let target = target.to_string_lossy();
                if nodes.iter().any(|n| *n == target)
                    || (nvidia && target.starts_with("/dev/nvidia"))
                {
                    let comm = self
                        .host
                        .read(&format!("/proc/{pid}/comm"))
                        .unwrap_or_default();
                    users.insert(format!("{comm}（{pid}）"));
                    break;
                }
            }
        }
        if users.is_empty() {
            if hidden {
                self.warnings.push(format!(
                    "kilnd 没有权限看其他程序打开的文件（缺 CAP_SYS_PTRACE），不能确认有没有程序在用 {address}"
                ));
            }
            return Ok(());
        }
        Err(ExecError::Invalid(format!(
            "{id}：{address} 正在被宿主机进程使用：{}。先关掉它们再启动",
            users.into_iter().collect::<Vec<_>>().join("、")
        )))
    }

    /// Moves every IRQ that can move to `cpus`, except those of VFIO
    /// devices, and makes `cpus` the default for new IRQs.
    fn irqs(&mut self, id: &str, cpus: &CpuList, vfio: &BTreeSet<String>) -> Result<(), ExecError> {
        if cpus.is_empty() {
            return Err(ExecError::Invalid(format!("{id}：没有可以接收中断的 CPU")));
        }
        let keep = self.vfio_irqs(vfio);
        let list = cpus.to_string();
        let (mut moved, mut stuck) = (0, 0);
        for irq in self.host.list("/proc/irq") {
            if irq.parse::<u32>().is_err() || keep.contains(&irq) {
                continue;
            }
            let path = format!("/proc/irq/{irq}/smp_affinity_list");
            if !self.host.exists(&path) {
                continue;
            }
            // Per-CPU and kernel-managed IRQs refuse to move; that is fine.
            match self.write(id, &path, &list, true)? {
                Wrote::Changed => moved += 1,
                Wrote::Refused => stuck += 1,
                Wrote::Same => {}
            }
        }
        let default = "/proc/irq/default_smp_affinity";
        if let Ok(now) = self.host.read(default) {
            let mask = hex_mask(cpus, now.split(',').count());
            if !same(&now, &mask) {
                self.journal.file.steps.push(Step::NewIrqs {
                    change: id.to_string(),
                    known: self
                        .host
                        .list("/proc/irq")
                        .into_iter()
                        .filter(|n| n.parse::<u32>().is_ok())
                        .collect(),
                    after: list.clone(),
                    restore: mask_cpus(&now).to_string(),
                });
                self.journal.save()?;
            }
            self.write(id, default, &mask, false)?;
        }
        let mut note = format!("中断：{moved} 个移到 CPU {list}");
        if stuck > 0 {
            note.push_str(&format!("，{stuck} 个不能移动（每 CPU 中断或由内核管理）"));
        }
        if !keep.is_empty() {
            note.push_str(&format!("，直通设备的 {} 个留在原处", keep.len()));
        }
        self.notes.push(note);
        Ok(())
    }

    /// IRQs of devices passed through: those named in the plan and those
    /// already on vfio-pci.
    fn vfio_irqs(&self, planned: &BTreeSet<String>) -> BTreeSet<String> {
        let mut irqs = BTreeSet::new();
        for dev in self.host.list("/sys/bus/pci/devices") {
            let base = format!("/sys/bus/pci/devices/{dev}");
            let driver = fs::read_link(self.host.path(&format!("{base}/driver")))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
            if !planned.contains(&dev) && driver.as_deref() != Some("vfio-pci") {
                continue;
            }
            if let Ok(irq) = self.host.read(&format!("{base}/irq"))
                && irq != "0"
            {
                irqs.insert(irq);
            }
            irqs.extend(self.host.list(&format!("{base}/msi_irqs")));
        }
        irqs
    }

    /// Writes `value` to `path`, journaled first. With `best_effort`, a
    /// refused write is not an error.
    fn write(
        &mut self,
        change: &str,
        path: &str,
        value: &str,
        best_effort: bool,
    ) -> Result<Wrote, ExecError> {
        let io = |e: std::io::Error| ExecError::Io {
            change: change.to_string(),
            path: path.to_string(),
            error: e.to_string(),
        };
        let before = self.host.read(path).map_err(io)?;
        if same(&before, value) {
            return Ok(Wrote::Same);
        }
        self.journal.file.steps.push(Step::Write {
            change: change.to_string(),
            path: path.to_string(),
            before,
            after: value.to_string(),
        });
        self.journal.save()?;
        match self.host.write(path, value) {
            Ok(()) => {
                // Keep the kernel's own form of the value, to recognize it
                // when undoing.
                if let Ok(now) = self.host.read(path)
                    && now != value
                    && let Some(Step::Write { after, .. }) = self.journal.file.steps.last_mut()
                {
                    *after = now;
                    self.journal.save()?;
                }
                Ok(Wrote::Changed)
            }
            Err(WriteError::Crash(n)) => Err(ExecError::Crashed(n)),
            Err(WriteError::Io(e)) => {
                self.journal.file.steps.pop();
                self.journal.save()?;
                if best_effort {
                    Ok(Wrote::Refused)
                } else {
                    Err(io(e))
                }
            }
        }
    }
}

enum Wrote {
    Changed,
    Same,
    Refused,
}

fn simple_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `cpus` as a kernel CPU mask with `groups` comma-separated 32-bit groups,
/// most significant first.
/// The CPUs of a kernel CPU mask such as `ffffffff` or `ff,00000000`.
fn mask_cpus(mask: &str) -> CpuList {
    let mut cpus = Vec::new();
    for (i, word) in mask.trim().rsplit(',').enumerate() {
        let w = u32::from_str_radix(word, 16).unwrap_or(0);
        for bit in 0..32 {
            if w & (1 << bit) != 0 {
                cpus.push(i as u32 * 32 + bit);
            }
        }
    }
    CpuList::new(cpus)
}

fn hex_mask(cpus: &CpuList, groups: usize) -> String {
    let groups = groups.max(1);
    let mut words = vec![0u32; groups];
    for &cpu in cpus.cpus() {
        let w = cpu as usize / 32;
        if w < groups {
            words[groups - 1 - w] |= 1 << (cpu % 32);
        }
    }
    words
        .iter()
        .map(|w| format!("{w:08x}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_compare_by_meaning() {
        assert!(same("0-3", "0,1,2,3"));
        assert!(same("0000ffff", "ffff"));
        assert!(same("00000000,0000ffff", "0000ffff"));
        assert!(same("performance\n", "performance"));
        assert!(!same("performance", "powersave"));
        assert!(!same("0-3", "0-4"));
    }

    #[test]
    fn masks_are_built_per_group() {
        let cpus: CpuList = "16-31".parse().unwrap();
        assert_eq!(hex_mask(&cpus, 1), "ffff0000");
        let cpus: CpuList = "0,32".parse().unwrap();
        assert_eq!(hex_mask(&cpus, 2), "00000001,00000001");
    }
}
