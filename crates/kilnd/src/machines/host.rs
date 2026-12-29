//! Host changes of running VMs, made through `kiln-exec` with its undo
//! journal.
//!
//! A VM's own changes (its VFIO devices) are journaled under its ID (a VM
//! kilnd 0.7 started: its name) and undone when it stops. The others are
//! merged across the VMs that want them and journaled under an owner of
//! their own:
//! - `_isolate`: host units may use only the CPUs no isolating VM holds;
//! - `_irqs`: the same for host interrupts;
//! - `_governor`: the `performance` governor on every VM's CPUs;
//! - `_kvm-<param>`: a KVM module parameter, shared while the VMs agree on
//!   its value; a VM that wants another value is refused;
//! - `_service-<name>`: a systemd service, on while any VM wants it.
//!
//! Services come first and go last: what they set up (a device the desktop
//! has let go of), the other changes build on. They help, they are no
//! condition: the start goes on without one that fails, and whether the VM
//! can have its devices shows when those are taken. Only a start turns one
//! on, never a VM that runs already.
//!
//! When the set of VMs or what one of them wants changes, the merged change
//! is undone and made again for the new set (or only undone, when no VM
//! wants it any more).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;

use kiln_exec::{Applied, Host};
use kiln_plan::{HostChange, HostChangeEntry, Plan};
use kiln_spec::CpuList;

/// Why host changes could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireError {
    /// Another running VM wants a different value for a shared setting.
    Clash(String),
    /// Making the changes failed; what was done is undone.
    Failed(String),
}

/// The host changes in effect for running VMs.
pub struct HostChanges {
    host: Host,
    dir: PathBuf,
    state: Mutex<State>,
}

impl std::fmt::Debug for HostChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostChanges")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    /// The name of each VM, by its key ([`key`]), for what people read.
    names: BTreeMap<String, String>,
    /// Each VM's own changes.
    own: HashMap<String, Applied>,
    /// Shared owner → VM → the change it asked for.
    wants: BTreeMap<SharedOwner, BTreeMap<String, HostChange>>,
    /// Shared owner → the merged change in effect (`None`: taken over from
    /// a journal, contents unknown) and its journal.
    applied: BTreeMap<SharedOwner, (Option<HostChange>, Applied)>,
    /// Running VMs whose plan is not known (taken over degraded, or lost):
    /// they may rely on any shared change in effect, so while there are
    /// any, shared changes are only added, never changed or undone.
    unknown: BTreeSet<String>,
}

impl State {
    /// VM `vm` does without the shared change of `owner`.
    fn unwant(&mut self, owner: &SharedOwner, vm: &str) {
        if let Some(w) = self.wants.get_mut(owner) {
            w.remove(vm);
            if w.is_empty() {
                self.wants.remove(owner);
            }
        }
    }
}

/// What making host changes did.
#[derive(Debug, Default)]
pub struct Done {
    /// What was done, for the user.
    pub notes: Vec<String>,
    /// What did not go as asked: a service that failed, a value that could
    /// not be put back.
    pub warnings: Vec<String>,
    /// How many of the VM's services failed.
    pub missed: usize,
}

impl Done {
    fn add(&mut self, other: Done) {
        self.notes.extend(other.notes);
        self.warnings.extend(other.warnings);
    }

    /// All of it, for a change that was made.
    fn said(self) -> Vec<String> {
        self.warnings.into_iter().chain(self.notes).collect()
    }
}

/// What a VM is known by here: its ID; its name for a plan without one.
fn key(plan: &Plan) -> String {
    plan.vm_id
        .as_ref()
        .map_or_else(|| plan.vm.clone(), |id| id.to_string())
}

/// The name of VM `key`, for messages.
fn name_of<'a>(st: &'a State, key: &'a str) -> &'a str {
    st.names.get(key).map_or(key, String::as_str)
}

/// Serialized only at the journal and API boundaries. Unknown journals
/// from earlier versions must still be adopted and rolled back.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SharedOwner {
    Governor,
    Irqs,
    Isolate,
    Kvm(String),
    Legacy(String),
    /// The unit, `kiln-<name>.service`. Last in this order, so that undoing
    /// every shared change undoes the services after the rest.
    Service(String),
}

impl SharedOwner {
    fn is_service(&self) -> bool {
        matches!(self, Self::Service(_))
    }

    fn from_journal(s: &str) -> Self {
        match s {
            "_governor" => Self::Governor,
            "_irqs" => Self::Irqs,
            "_isolate" => Self::Isolate,
            _ => match (s.strip_prefix("_kvm-"), s.strip_prefix("_service-")) {
                (Some(name), _) => Self::Kvm(name.into()),
                (_, Some(name)) => Self::Service(format!("{name}.service")),
                _ => Self::Legacy(s.into()),
            },
        }
    }

    /// What a journal of this owner holds, when its name says it all.
    fn known_change(&self) -> Option<HostChange> {
        match self {
            Self::Service(unit) => Some(HostChange::Service { unit: unit.clone() }),
            _ => None,
        }
    }
}

impl std::fmt::Display for SharedOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Governor => f.write_str("_governor"),
            Self::Irqs => f.write_str("_irqs"),
            Self::Isolate => f.write_str("_isolate"),
            Self::Kvm(name) => write!(f, "_kvm-{name}"),
            Self::Legacy(s) => f.write_str(s),
            Self::Service(unit) => {
                let name = unit.strip_suffix(".service").unwrap_or(unit);
                write!(f, "_service-{name}")
            }
        }
    }
}

/// None means the change belongs exclusively to this VM.
fn shared_owner(change: &HostChange) -> Option<SharedOwner> {
    match change {
        HostChange::IsolateHost { .. } => Some(SharedOwner::Isolate),
        HostChange::IrqAffinity { .. } => Some(SharedOwner::Irqs),
        HostChange::KvmParam { name, .. } => Some(SharedOwner::Kvm(name.clone())),
        HostChange::CpuGovernor { .. } => Some(SharedOwner::Governor),
        HostChange::Service { unit } => Some(SharedOwner::Service(unit.clone())),
        HostChange::VfioBind { .. } => None,
    }
}

/// Refuses a plan that wants another value for a KVM parameter than a
/// running VM set.
fn clashes(st: &State, plan: &Plan) -> Result<(), AcquireError> {
    let me = key(plan);
    for entry in &plan.host_changes {
        if let HostChange::KvmParam { name, to, .. } = &entry.change
            && let Some(others) = st.wants.get(&SharedOwner::Kvm(name.clone()))
        {
            for (other, c) in others {
                if let HostChange::KvmParam { to: theirs, .. } = c
                    && theirs != to
                    && *other != me
                {
                    let other = name_of(st, other);
                    return Err(AcquireError::Clash(format!(
                        "KVM 参数 {name}：正在运行的虚拟机 {other} 设的是 {theirs}，这台要 {to}；同时运行的虚拟机必须一致"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn intersect(a: &CpuList, b: &CpuList) -> CpuList {
    a.difference(&a.difference(b))
}

/// What all VMs wanting a shared change get together.
fn merge(wants: Option<&BTreeMap<String, HostChange>>) -> Option<HostChange> {
    let mut it = wants?.values();
    let first = it.next()?.clone();
    Some(it.fold(first, |acc, c| match (acc, c) {
        (
            HostChange::IsolateHost {
                allowed_cpus,
                mut units,
            },
            HostChange::IsolateHost {
                allowed_cpus: other,
                units: more,
            },
        ) => {
            for u in more {
                if !units.contains(u) {
                    units.push(u.clone());
                }
            }
            HostChange::IsolateHost {
                allowed_cpus: intersect(&allowed_cpus, other),
                units,
            }
        }
        (HostChange::IrqAffinity { cpus }, HostChange::IrqAffinity { cpus: other }) => {
            HostChange::IrqAffinity {
                cpus: intersect(&cpus, other),
            }
        }
        (HostChange::CpuGovernor { cpus, to, .. }, HostChange::CpuGovernor { cpus: other, .. }) => {
            HostChange::CpuGovernor {
                cpus: CpuList::new(cpus.cpus().iter().chain(other.cpus()).copied()),
                from: None,
                to,
            }
        }
        (acc, _) => acc,
    }))
    .map(|c| match c {
        // What a plan saw before is not part of the change itself.
        HostChange::KvmParam { name, to, .. } => HostChange::KvmParam {
            name,
            from: None,
            to,
        },
        HostChange::CpuGovernor { cpus, to, .. } => HostChange::CpuGovernor {
            cpus,
            from: None,
            to,
        },
        other => other,
    })
}

impl HostChanges {
    /// Whether changes can be made at all: always on a test tree; on the
    /// real host only as root.
    pub fn privileged(&self) -> bool {
        !self.host.is_system() || nix::unistd::geteuid().is_root()
    }

    /// Changes `host`, journaled under `dir`.
    pub fn new(host: Host, dir: impl Into<PathBuf>) -> HostChanges {
        HostChanges {
            host,
            dir: dir.into(),
            state: Mutex::new(State::default()),
        }
    }

    /// The real host, with systemd when it can be reached.
    pub fn system(root: impl Into<PathBuf>, dir: impl Into<PathBuf>) -> HostChanges {
        let root = root.into();
        let mut host = Host::new(&root);
        if root == std::path::Path::new("/") {
            match kiln_exec::Systemd::system() {
                Ok(s) => host = host.with_units(s),
                Err(e) => tracing::warn!(
                    error = %e,
                    "no systemd; cpu.isolate_host and lifecycle.services will fail"
                ),
            }
        }
        HostChanges::new(host, dir)
    }

    /// Puts the processes of `plan`'s VM (QEMU and its helpers) into a
    /// systemd scope of their own, `kiln-<vm>.scope` under `machine.slice`,
    /// so limits on the host's units (`cpu.isolate_host`) never reach them.
    /// Only a plan that isolates the host needs it; otherwise a failure
    /// (kilnd not root, no systemd) is logged and they stay in kilnd's
    /// cgroup. Blocking.
    pub fn into_scope(&self, plan: &Plan, pids: &[u32]) -> Result<(), String> {
        let needed = plan
            .host_changes
            .iter()
            .any(|h| matches!(h.change, HostChange::IsolateHost { .. }));
        let name = format!("kiln-{}.scope", key(plan));
        // Already in it (a VM adjusted while it runs).
        if let Some(pid) = pids.first()
            && kiln_hostinfo::runtime::in_scope(std::path::Path::new("/"), *pid, &name)
        {
            return Ok(());
        }
        match self
            .host
            .start_scope(&name, &format!("Kiln VM {}", plan.vm), pids)
        {
            Ok(()) => Ok(()),
            Err(e) if needed => Err(format!("没能把虚拟机放进 systemd 的 {name}：{e}")),
            Err(e) => {
                tracing::debug!(vm = %plan.vm, error = %e, "VM stays in kilnd's cgroup");
                Ok(())
            }
        }
    }

    /// Makes the host changes of `plan`. Blocking.
    pub fn acquire(&self, plan: &Plan) -> Result<Done, AcquireError> {
        let mut st = self.state.lock().unwrap();
        let vm = &key(plan);
        clashes(&st, plan)?;
        st.names.insert(vm.clone(), plan.vm.clone());
        let mut own = Vec::new();
        let mut services = Vec::new();
        let mut others = BTreeSet::new();
        for entry in &plan.host_changes {
            let Some(owner) = shared_owner(&entry.change) else {
                own.push(entry.clone());
                continue;
            };
            st.wants
                .entry(owner.clone())
                .or_default()
                .insert(vm.clone(), entry.change.clone());
            if owner.is_service() {
                services.push(owner);
            } else {
                others.insert(owner);
            }
        }
        let made = self.make(&mut st, vm, &services, &own, &others);
        made.map_err(|mut e| {
            for w in self.release_locked(&mut st, vm) {
                tracing::warn!(vm = %vm, warning = %w, "undoing host changes");
                e.push_str(&format!("；还原时：{w}"));
            }
            AcquireError::Failed(e)
        })
    }

    /// Makes the changes VM `vm` asked for, in order: its services as they
    /// are listed, its own changes, the other shared ones. A failure names
    /// the services that failed before it: they may be the reason.
    fn make(
        &self,
        st: &mut State,
        vm: &str,
        services: &[SharedOwner],
        own: &[HostChangeEntry],
        others: &BTreeSet<SharedOwner>,
    ) -> Result<Done, String> {
        let mut done = Done::default();
        let mut without = String::new();
        for owner in services {
            match self.settle(st, owner) {
                Ok(d) => done.add(d),
                Err(e) => {
                    st.unwant(owner, vm);
                    without.push_str(&format!("；{e}"));
                    done.warnings.push(format!("{e}。不靠它，继续启动"));
                    done.missed += 1;
                }
            }
        }
        let failed = |e: String| format!("{e}{without}");
        if !own.is_empty() {
            let applied = kiln_exec::apply(&self.host, &self.dir, vm, own)
                .map_err(|f| failed(f.to_string()))?;
            done.notes.extend(applied.notes.iter().cloned());
            done.warnings.extend(applied.warnings.iter().cloned());
            st.own.insert(vm.to_string(), applied);
        }
        for owner in others {
            done.add(self.settle(st, owner).map_err(failed)?);
        }
        Ok(done)
    }

    /// Changes what the running VM of `old` needs to what `new` asks for;
    /// returns notes on what was done. Only shared changes can differ: a
    /// VM's own (its devices) take a restart, and its services were for the
    /// start. On failure the earlier changes are made again. Blocking.
    pub fn update(&self, old: &Plan, new: &Plan) -> Result<Vec<String>, AcquireError> {
        let mut st = self.state.lock().unwrap();
        clashes(&st, new)?;
        let vm = &key(new);
        let shared = |p: &Plan| -> BTreeMap<SharedOwner, HostChange> {
            p.host_changes
                .iter()
                .filter_map(|e| Some((shared_owner(&e.change)?, e.change.clone())))
                .filter(|(owner, _)| !owner.is_service())
                .collect()
        };
        let after = shared(new);
        let owners: BTreeSet<SharedOwner> = shared(old)
            .into_keys()
            .chain(after.keys().cloned())
            .collect();
        let before: BTreeMap<SharedOwner, Option<HostChange>> = owners
            .iter()
            .map(|o| (o.clone(), st.wants.get(o).and_then(|w| w.get(vm)).cloned()))
            .collect();
        let want = |st: &mut State, owner: &SharedOwner, change: Option<HostChange>| match change {
            Some(c) => {
                st.wants
                    .entry(owner.clone())
                    .or_default()
                    .insert(vm.clone(), c);
            }
            None => st.unwant(owner, vm),
        };
        for owner in &owners {
            want(&mut st, owner, after.get(owner).cloned());
        }
        let mut notes = Vec::new();
        for owner in &owners {
            match self.settle(&mut st, owner) {
                Ok(done) => notes.extend(done.said()),
                Err(e) => {
                    for (owner, change) in &before {
                        want(&mut st, owner, change.clone());
                    }
                    for owner in &owners {
                        if let Err(e) = self.settle(&mut st, owner) {
                            tracing::warn!(vm = %vm, %owner, error = %e, "restoring a shared host change");
                        }
                    }
                    return Err(AcquireError::Failed(e));
                }
            }
        }
        Ok(notes)
    }

    /// The changes in effect, by owner: each VM's own first, then the
    /// shared ones, with the VMs that need them.
    pub fn snapshot(&self) -> Vec<kiln_api::HostChangeGroup> {
        let st = self.state.lock().unwrap();
        let mut own: Vec<_> = st.own.iter().collect();
        own.sort_by(|a, b| a.0.cmp(b.0));
        let mut out: Vec<kiln_api::HostChangeGroup> = own
            .into_iter()
            .map(|(vm, applied)| kiln_api::HostChangeGroup {
                owner: name_of(&st, vm).to_string(),
                vms: vec![name_of(&st, vm).to_string()],
                steps: applied.journal().steps().iter().map(step_view).collect(),
            })
            .collect();
        for (owner, (_, applied)) in &st.applied {
            out.push(kiln_api::HostChangeGroup {
                owner: owner.to_string(),
                vms: st
                    .wants
                    .get(owner)
                    .map(|w| w.keys().map(|k| name_of(&st, k).to_string()).collect())
                    .unwrap_or_default(),
                steps: applied.journal().steps().iter().map(step_view).collect(),
            });
        }
        out
    }

    /// Undoes what the VM journaled under `vm` (its ID, or its name for a
    /// VM kilnd 0.7 started) needed; returns warnings. Blocking.
    pub fn release(&self, vm: &str) -> Vec<String> {
        let mut st = self.state.lock().unwrap();
        let warnings = self.release_locked(&mut st, vm);
        st.names.remove(vm);
        warnings
    }

    fn release_locked(&self, st: &mut State, vm: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let owners: Vec<SharedOwner> = st
            .wants
            .iter_mut()
            .filter_map(|(o, w)| w.remove(vm).map(|_| o.clone()))
            .collect();
        st.wants.retain(|_, w| !w.is_empty());
        // The reverse of [`HostChanges::make`].
        let (services, others): (Vec<_>, Vec<_>) =
            owners.into_iter().partition(SharedOwner::is_service);
        for owner in &others {
            warnings.extend(self.unsettled(st, owner));
        }
        if let Some(applied) = st.own.remove(vm) {
            warnings.extend(applied.rollback(&self.host).warnings);
        }
        for owner in services.iter().rev() {
            warnings.extend(self.unsettled(st, owner));
        }
        // The last VM of unknown needs is gone: shared changes follow the
        // known ones again.
        if st.unknown.remove(vm) && st.unknown.is_empty() {
            warnings.extend(self.settle_all(st));
        }
        warnings
    }

    fn settle_all(&self, st: &mut State) -> Vec<String> {
        let owners: BTreeSet<SharedOwner> =
            st.applied.keys().chain(st.wants.keys()).cloned().collect();
        owners
            .iter()
            .flat_map(|owner| self.unsettled(st, owner))
            .collect()
    }

    /// [`HostChanges::settle`] for a VM that is gone: only what went wrong.
    fn unsettled(&self, st: &mut State, owner: &SharedOwner) -> Vec<String> {
        self.settle(st, owner)
            .map_or_else(|e| vec![e], |done| done.warnings)
    }

    /// Brings the shared change of `owner` in line with who wants it.
    fn settle(&self, st: &mut State, owner: &SharedOwner) -> Result<Done, String> {
        let desired = merge(st.wants.get(owner));
        let mut done = Done::default();
        if let Some((current, _)) = st.applied.get(owner) {
            if current.is_some() && *current == desired {
                return Ok(done);
            }
            if !st.unknown.is_empty() {
                if desired.is_none() {
                    return Ok(done);
                }
                return Err(format!(
                    "共享的宿主机设置 {owner} 可能正被状态不明的虚拟机（{}）依赖，现在不能改；它们停止后再试",
                    st.unknown
                        .iter()
                        .map(|k| name_of(st, k))
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
        }
        if let Some((_, applied)) = st.applied.remove(owner) {
            done.warnings = applied.rollback(&self.host).warnings;
        }
        let Some(change) = desired else {
            return Ok(done);
        };
        let entry = HostChangeEntry {
            id: owner.to_string(),
            source: kiln_plan::ArgSource::Kiln.into(),
            change: change.clone(),
        };
        let applied = kiln_exec::apply(&self.host, &self.dir, &owner.to_string(), &[entry])
            .map_err(|f| f.to_string())?;
        done.notes.extend(applied.notes.iter().cloned());
        done.warnings.extend(applied.warnings.iter().cloned());
        st.applied.insert(owner.clone(), (Some(change), applied));
        Ok(done)
    }

    /// After a kilnd restart: keeps the changes of the VMs that still run
    /// (`plans`), undoes those of VMs that stopped meanwhile, and makes the
    /// shared changes match the running VMs again. The changes of the VMs
    /// in `unknown` (lost, plan unreadable) are left as they are, and so
    /// are the shared ones while there are such VMs: what they need is not
    /// known. Blocking.
    pub fn take_over(&self, plans: &[Plan], unknown: &[(String, String)]) -> Vec<String> {
        let mut st = self.state.lock().unwrap();
        let mut warnings = Vec::new();
        for p in plans {
            st.names.insert(key(p), p.vm.clone());
        }
        for (k, name) in unknown {
            st.names.insert(k.clone(), name.clone());
        }
        let keys: Vec<String> = plans
            .iter()
            .map(key)
            .chain(unknown.iter().map(|(k, _)| k.clone()))
            .collect();
        let running: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
        // Each VM's own journal, so stopping it undoes what it changed,
        // also when its plan is not known.
        for vm in &running {
            match kiln_exec::adopt(&self.host, &self.dir, vm) {
                Ok(Some(a)) => {
                    st.own.insert(vm.to_string(), a);
                }
                Ok(None) => {}
                Err(e) => warnings.push(e.to_string()),
            }
        }
        for plan in plans {
            for entry in &plan.host_changes {
                if let Some(owner) = shared_owner(&entry.change) {
                    st.wants
                        .entry(owner)
                        .or_default()
                        .insert(key(plan), entry.change.clone());
                }
            }
        }
        // Shared journals: taken over with unknown contents, then settled.
        // A service's is known, so one a running VM needs stays on.
        let shared: Vec<String> = std::fs::read_dir(&self.dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        n.strip_suffix(".json")
                            .filter(|o| o.starts_with('_'))
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        for owner in &shared {
            match kiln_exec::adopt(&self.host, &self.dir, owner) {
                Ok(Some(a)) => {
                    let owner = SharedOwner::from_journal(owner);
                    let change = owner.known_change();
                    st.applied.insert(owner, (change, a));
                }
                Ok(None) => {}
                Err(e) => warnings.push(e.to_string()),
            }
        }
        // A service that is not on was for a start that did without it.
        let State { wants, applied, .. } = &mut *st;
        wants.retain(|owner, _| !owner.is_service() || applied.contains_key(owner));
        for (owner, result) in kiln_exec::recover(&self.host, &self.dir, |o| {
            running.contains(o) || o.starts_with('_')
        }) {
            match result {
                Ok(u) => warnings.extend(u.warnings),
                Err(e) => warnings.push(format!("{owner}：{e}")),
            }
        }
        st.unknown = unknown.iter().map(|(k, _)| k.clone()).collect();
        if !unknown.is_empty() {
            warnings.push(format!(
                "这些虚拟机的计划不得而知（{}），共享的宿主机改动在它们停止前只加不减",
                unknown
                    .iter()
                    .map(|(_, n)| n.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        warnings.extend(self.settle_all(&mut st));
        warnings
    }
}

fn step_view(step: &kiln_exec::Step) -> kiln_api::HostChangeStep {
    use kiln_exec::Step;
    let change = step.change().to_string();
    let (kind, target, before, after) = match step {
        Step::Write {
            path,
            before,
            after,
            ..
        } => (
            "write",
            path.clone(),
            Some(before.clone()),
            Some(after.clone()),
        ),
        Step::NewIrqs {
            known,
            after,
            restore,
            ..
        } => (
            "new_irqs",
            format!("新出现的中断（已有 {} 个不在内）", known.len()),
            Some(restore.clone()),
            Some(after.clone()),
        ),
        Step::Bind {
            address, driver, ..
        } => (
            "bind",
            address.clone(),
            driver.clone(),
            Some("vfio-pci".to_string()),
        ),
        Step::Module { name, also, .. } => {
            let target = if also.is_empty() {
                name.clone()
            } else {
                format!("{name}（附带 {}）", also.join("、"))
            };
            ("module", target, None, Some("已加载".to_string()))
        }
        Step::AllowedCpus {
            unit,
            before,
            after,
            ..
        } => {
            let all = |v: &String| {
                if v.is_empty() {
                    "不限".to_string()
                } else {
                    v.clone()
                }
            };
            (
                "allowed_cpus",
                unit.clone(),
                Some(all(before)),
                Some(all(after)),
            )
        }
        Step::Service { unit, .. } => (
            "service",
            unit.clone(),
            Some("没开".to_string()),
            Some("已启动".to_string()),
        ),
    };
    kiln_api::HostChangeStep {
        change,
        kind: kind.to_string(),
        target,
        before,
        after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolate(cpus: &str) -> HostChange {
        HostChange::IsolateHost {
            allowed_cpus: cpus.parse().unwrap(),
            units: vec!["system.slice".into()],
        }
    }

    #[test]
    fn shared_changes_merge() {
        let mut wants = BTreeMap::new();
        wants.insert("a".to_string(), isolate("0-1,8-15"));
        wants.insert("b".to_string(), isolate("0-7"));
        assert_eq!(merge(Some(&wants)), Some(isolate("0-1")));
        let kvm = |from: Option<&str>| HostChange::KvmParam {
            name: "halt_poll_ns".into(),
            from: from.map(str::to_string),
            to: "50000".into(),
        };
        let mut wants = BTreeMap::new();
        wants.insert("a".to_string(), kvm(Some("200000")));
        wants.insert("b".to_string(), kvm(Some("50000")));
        assert_eq!(merge(Some(&wants)), Some(kvm(None)));
        assert_eq!(merge(None), None);
    }
}
