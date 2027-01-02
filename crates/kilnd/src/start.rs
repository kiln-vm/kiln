//! Planning and starting a VM, shared by manual starts and lifecycle policy.
use crate::daemon::Daemon;
use crate::lifecycle::{Want, want};
use crate::machines::{AdjustError, Machine, MachineError, StartError};
use crate::vms::{self, StoreError};
use kiln_api::{AdjustRequest, Adjusted, HostInfo, Plan, StartOptions, Stopped, VmState};
use kiln_spec::VmId;
use std::sync::Arc;
use std::time::Duration;

pub(crate) const START_ATTEMPTS: usize = 3;

pub(crate) enum Origin {
    Manual(Option<StartOptions>),
    Automatic,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Config(#[from] StoreError),
    #[error(transparent)]
    Migrate(#[from] crate::migrate::MigrateError),
    #[error(transparent)]
    Start(#[from] StartError),
    #[error("这次启动的改动无效")]
    Options(Vec<kiln_api::Issue>),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ControlError {
    #[error(transparent)]
    Config(#[from] StoreError),
    #[error("虚拟机 {0} 已失联")]
    Lost(String),
    #[error("虚拟机 {0} 没有在运行")]
    NotRunning(String),
    #[error(transparent)]
    Machine(#[from] MachineError),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum AdjustCallError {
    #[error(transparent)]
    Control(#[from] ControlError),
    #[error(transparent)]
    Config(#[from] StoreError),
    #[error(transparent)]
    Invalid(kiln_spec::SpecError),
    #[error(transparent)]
    Adjust(#[from] AdjustError),
    #[error("改动已经生效，但没能写进配置文件：{0}")]
    SaveFailed(String),
}

fn running_machine(d: &Daemon, id: &VmId, name: &str) -> Result<Arc<Machine>, ControlError> {
    if d.machines.state(id) == VmState::Lost {
        return Err(ControlError::Lost(name.to_string()));
    }
    d.machines
        .get(id)
        .ok_or_else(|| ControlError::NotRunning(name.to_string()))
}

pub(crate) async fn shutdown(
    d: &Arc<Daemon>,
    name: &str,
    timeout_secs: Option<u64>,
) -> Result<Stopped, ControlError> {
    let (dd, n) = (d.clone(), name.to_string());
    let id = off_thread(move || vms::id_of(&dd, &n)).await?;
    let m = running_machine(d, &id, name)?;
    let grace = match timeout_secs {
        Some(secs) => Duration::from_secs(secs),
        None => {
            let dd = d.clone();
            off_thread(move || dd.host_config())
                .await
                .map(|c| c.shutdown.timeout.0)
                .unwrap_or_else(|_| kiln_spec::ShutdownTimeout::default().0)
        }
    };
    {
        let _guard = d.transitions.lock(&m.id).await;
        if !d
            .machines
            .get(&m.id)
            .is_some_and(|running| Arc::ptr_eq(&m, &running))
        {
            return Err(ControlError::NotRunning(name.to_string()));
        }
        want(d, &m.id, Want::Stopped).await;
    }
    Ok(m.shutdown(grace).await?)
}

pub(crate) async fn stop(d: &Arc<Daemon>, name: &str) -> Result<Stopped, ControlError> {
    let (dd, n) = (d.clone(), name.to_string());
    let id = off_thread(move || vms::id_of(&dd, &n)).await?;
    let _guard = d.transitions.lock(&id).await;
    want(d, &id, Want::Stopped).await;
    if d.machines.state(&id) == VmState::Lost {
        return Ok(d.machines.force_stop_lost(&id).await?);
    }
    let m = d
        .machines
        .get(&id)
        .ok_or_else(|| ControlError::NotRunning(name.to_string()))?;
    Ok(m.force_stop().await?)
}

pub(crate) async fn adjust(
    d: &Arc<Daemon>,
    name: &str,
    req: AdjustRequest,
) -> Result<Adjusted, AdjustCallError> {
    let (dd, n) = (d.clone(), name.to_string());
    let id = off_thread(move || vms::id_of(&dd, &n)).await?;
    let m = running_machine(d, &id, name)?;
    // The configuration it runs with; a VM started by an older kilnd only
    // has the stored one.
    let base = match m.spec() {
        Some(s) => s,
        None => {
            let (dd, n) = (d.clone(), name.to_string());
            let doc = off_thread(move || vms::read(&dd, &n)).await?;
            doc.spec.ok_or(StoreError::Invalid(doc.issues))?
        }
    };
    let spec = req.changes.apply(&base).map_err(AdjustCallError::Invalid)?;
    // Check the file can take the changes before changing anything.
    let text = if req.save {
        let (dd, n) = (d.clone(), name.to_string());
        let doc = off_thread(move || vms::read(&dd, &n)).await?;
        Some(
            req.changes
                .write_into(&doc.text)
                .map_err(AdjustCallError::Invalid)?,
        )
    } else {
        None
    };

    let mut attempt = 0;
    let (adjusted, plan) = loop {
        attempt += 1;
        let plan = make_plan(d, &spec, Some(m.placement()), None).await;
        match d.machines.adjust(&plan, Some(&spec)).await {
            Ok(a) => break (a, plan),
            // Another VM took the planned CPUs meanwhile: plan again.
            Err(AdjustError::CpuClash { .. }) if attempt < START_ATTEMPTS => {}
            Err(e) => {
                d.machines
                    .log()
                    .warn(Some((&m.id, name)), format!("运行中调整没有生效：{e}"));
                return Err(e.into());
            }
        }
    };
    let saved = match text {
        Some(t) => {
            let (d2, n) = (d.clone(), name.to_string());
            off_thread(move || vms::write(&d2, &n, &t))
                .await
                .map_err(|e| AdjustCallError::SaveFailed(store_message(&e)))?;
            true
        }
        None => false,
    };
    d.machines.log().info(
        Some((&m.id, name)),
        if saved {
            "运行中调整已生效，并写回了配置文件"
        } else {
            "运行中调整已生效（只对这次运行）"
        },
    );
    Ok(Adjusted {
        vm: name.to_string(),
        placement: adjusted.placement,
        host: adjusted.notes,
        warnings: plan
            .notes
            .iter()
            .filter(|n| n.level == kiln_plan::Level::Warn)
            .map(|n| n.message.clone())
            .collect(),
        saved,
    })
}

fn store_message(e: &vms::StoreError) -> String {
    match e {
        vms::StoreError::NotFound => "配置文件不见了".into(),
        vms::StoreError::Invalid(issues) => issues
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；"),
        vms::StoreError::Io(e) => e.to_string(),
        other @ (vms::StoreError::Exists | vms::StoreError::Changed | vms::StoreError::Running) => {
            other.to_string()
        }
    }
}

pub(crate) async fn manual(
    d: &Arc<Daemon>,
    name: String,
    once: Option<StartOptions>,
) -> Result<Arc<Machine>, Error> {
    if let Some(o) = &once {
        let issues = o.issues();
        if !issues.is_empty() {
            return Err(Error::Options(issues));
        }
    }
    let dd = d.clone();
    let id = off_thread(move || vms::ensure_id(&dd, &name)).await?;
    let guard = d.transitions.lock(&id).await;
    start(d, &id, Origin::Manual(once), guard).await
}

/// Keep the decision, launch and desired state update in one transition.
pub(crate) async fn start(
    d: &Arc<Daemon>,
    id: &VmId,
    origin: Origin,
    _guard: tokio::sync::OwnedMutexGuard<()>,
) -> Result<Arc<Machine>, Error> {
    let (once, manual) = match origin {
        Origin::Automatic => (None, false),
        Origin::Manual(once) => (once.filter(|o| !o.is_empty()), true),
    };
    let result = launch(d, id, once).await;
    match &result {
        Ok(_) if manual => want(d, id, Want::Running).await,
        Err(_) if d.machines.state(id) == kiln_api::VmState::Stopped => {
            want(d, id, Want::Stopped).await
        }
        _ => {}
    }
    result
}

async fn launch(
    d: &Arc<Daemon>,
    id: &VmId,
    once: Option<StartOptions>,
) -> Result<Arc<Machine>, Error> {
    if d.machines.state(id) == kiln_api::VmState::Lost {
        return Err(StartError::Lost {
            vm: d.machines.run_name(id).unwrap_or_else(|| id.to_string()),
            why: "等待重新接管".into(),
        }
        .into());
    }
    let (dd, key) = (d.clone(), id.clone());
    let with = once.as_ref().map(|o| o.with.clone()).unwrap_or_default();
    // The machine keeps the configuration it was started with, argument
    // sets included, so adjusting it later plans the same VM.
    let spec = off_thread(move || {
        let name = vms::name_of(&dd, &key)?;
        let doc = vms::read(&dd, &name)?;
        let spec = doc.spec.ok_or(StoreError::Invalid(doc.issues))?;
        if spec.id.as_ref() != Some(&key) {
            return Err(StoreError::Changed.into());
        }
        let spec = spec.with_arg_sets(&with).map_err(Error::Options)?;
        crate::migrate::vm(&dd, &name, &key)?;
        vms::keep_identity(&dd, &key, &name)?;
        Ok::<_, Error>(spec)
    })
    .await?;
    for attempt in 1..=START_ATTEMPTS {
        let plan = make_plan(d, &spec, None, once.clone()).await;
        let (dd, n) = (d.clone(), spec.name.clone());
        if off_thread(move || vms::id_of(&dd, n.as_str())).await? != *id {
            return Err(StoreError::Changed.into());
        }
        match d.machines.start_with(&plan, Some(&spec)).await {
            Ok(m) => {
                if let Some(o) = &once {
                    d.machines.log().info(Some((id, &m.name)), describe_once(o));
                }
                return Ok(m);
            }
            Err(StartError::CpuClash { .. }) if attempt < START_ATTEMPTS => continue,
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!("final attempt always returns")
}

/// Runs blocking work (files, `/sys`, `/proc`) off the async threads.
pub(crate) async fn off_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f)
        .await
        .expect("blocking task panicked")
}

/// What the host looks like now.
pub(crate) async fn probe(d: &Daemon) -> HostInfo {
    let root = d.host_root.clone();
    off_thread(move || kiln_hostinfo::probe(&root)).await
}

/// For the event log: what a start changed for itself.
pub(super) fn describe_once(o: &StartOptions) -> String {
    let mut parts = Vec::new();
    if !o.with.is_empty() {
        parts.push(format!("带上参数组 {}", o.with.join("、")));
    }
    if !o.args.is_empty() {
        let edits: Vec<String> = o
            .args
            .iter()
            .map(|e| serde_json::to_string(e).unwrap_or_default())
            .collect();
        parts.push(format!("临时改了 QEMU 参数 {}", edits.join(" ")));
    }
    if !o.skip_plugins.is_empty() {
        parts.push(format!("不跑插件 {}", o.skip_plugins.join("、")));
    }
    format!("这次启动{}（只对这一次，没写进配置）", parts.join("；"))
}

/// Plans `spec` and runs its plugins. `current` is where the VM runs now
/// when it is being adjusted; `once` holds changes for one start, applied
/// between the configuration's own edits and the plugins (its argument
/// sets are part of `spec` already).
pub(crate) async fn make_plan(
    d: &Daemon,
    spec: &kiln_spec::VmSpec,
    current: Option<kiln_plan::Placement>,
    once: Option<StartOptions>,
) -> Plan {
    let host = probe(d).await;
    let (runner, spec) = (d.plugin_runner(), spec.clone());
    let mut ctx = d.plan.clone();
    ctx.held = d.machines.held();
    ctx.current = current;
    let d = d.clone();
    off_thread(move || {
        // The plan names every layer of each disk image.
        let mut host = host;
        host.images =
            kiln_hostinfo::probe_images(&d.host_root, spec.disks.iter().map(|x| x.path.as_str()));
        let host_config = d.host_config();
        if let Ok(config) = &host_config {
            ctx.host_config = config.clone();
        }
        let mut plan = kiln_plan::plan(&spec, &host, &ctx);
        if let Some(id) = &spec.id
            && let Some(owner) = vms::id_owner(&d, id)
            && owner != spec.name.as_str()
        {
            plan.reject(
                "config.duplicate_id",
                format!(
                    "虚拟机 ID {id} 已经属于虚拟机 {owner}（配置可能是复制来的）：删掉 id 这一行再保存，会生成新的 ID"
                ),
            );
        }
        if let Some(tz) = plan.qemu.env.tz.clone()
            && !kiln_hostinfo::has_timezone(&d.host_root, &tz)
        {
            plan.reject(
                "clock.timezone_unknown",
                format!("宿主机上没有时区 {tz}（/usr/share/zoneinfo/{tz}），QEMU 会悄悄改用 UTC"),
            );
        }
        if let Err(e) = host_config {
            plan.reject("host.invalid_config", e.to_string());
        }
        if let Some(o) = once {
            kiln_plan::note_arg_sets(&mut plan, &o.with);
            kiln_plan::apply_arg_edits(&mut plan, &o.args, kiln_plan::SOURCE_ONCE);
            kiln_plan::skip_plugins(&mut plan, &o.skip_plugins);
        }
        runner.apply_all(&spec, &host, &mut plan);
        let missing: Vec<String> = plan
            .host_changes
            .iter()
            .filter_map(|h| match &h.change {
                kiln_plan::HostChange::Service { unit } => Some(unit),
                _ => None,
            })
            .filter(|unit| !kiln_hostinfo::has_unit(&d.host_root, unit))
            .cloned()
            .collect();
        for unit in missing {
            plan.warn(
                "service.not_found",
                format!("宿主机上没有服务 {unit}，启动时会跳过它"),
            );
        }
        plan
    })
    .await
}
