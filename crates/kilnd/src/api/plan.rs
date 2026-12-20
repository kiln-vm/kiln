//! Start plans: for stored VMs, with one-time changes, or for a text.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use kiln_api::{ApiError, ErrorCode, Locked, Plan, QemuLocks, StartOptions};

use super::{Failure, probe, read_vm};
use crate::daemon::Daemon;

/// The start plan for a stored VM, with its plugins applied.
#[utoipa::path(get, path = "/v1/vms/{name}/plan", tag = "plan",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "The plan; `ok` is false when it has errors", body = Plan),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 422, description = "The configuration is not valid", body = ApiError),
    ))]
pub(super) async fn vm_plan(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Result<Json<Plan>, Failure> {
    let spec = stored_spec(&d, &name).await?;
    Ok(Json(make_plan(&d, &spec, None, None).await))
}

/// The plan a start with these one-time changes would use, to check them
/// before starting.
#[utoipa::path(post, path = "/v1/vms/{name}/plan", tag = "plan",
    params(("name" = String, Path, description = "VM name")),
    request_body = StartOptions,
    responses(
        (status = 200, description = "The plan; `ok` is false when it has errors", body = Plan),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 422, description = "The configuration or the changes are not valid", body = ApiError),
    ))]
pub(super) async fn preview_start(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(once): Json<StartOptions>,
) -> Result<Json<Plan>, Failure> {
    check_start_options(&once)?;
    let spec = stored_spec(&d, &name).await?;
    Ok(Json(make_plan(&d, &spec, None, Some(once)).await))
}

/// The plan for a configuration that is not stored, e.g. to preview an edit.
#[utoipa::path(post, path = "/v1/plan", tag = "plan",
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "The plan; `ok` is false when it has errors", body = Plan),
        (status = 422, description = "The configuration is not valid", body = ApiError),
    ))]
pub(super) async fn plan_text(
    State(d): State<Arc<Daemon>>,
    body: String,
) -> Result<Json<Plan>, Failure> {
    let spec = kiln_spec::parse(&body).map_err(|e| invalid_config(e.issues))?;
    Ok(Json(make_plan(&d, &spec, None, None).await))
}

/// The QEMU arguments edits may not change and the flags they may not
/// add, with why: the same lists that bind plan plugins.
#[utoipa::path(get, path = "/v1/qemu/locks", tag = "plan",
    responses((status = 200, description = "The locked arguments and flags", body = QemuLocks)))]
pub(super) async fn qemu_locks() -> Json<QemuLocks> {
    let list = |l: &[(&str, &str)]| {
        l.iter()
            .map(|(name, why)| Locked {
                name: (*name).into(),
                why: (*why).into(),
            })
            .collect()
    };
    Json(QemuLocks {
        args: list(kiln_plan::PROTECTED_ARGS),
        flags: list(kiln_plan::FORBIDDEN_FLAGS),
    })
}

pub(super) fn invalid_config(issues: Vec<kiln_api::Issue>) -> Failure {
    Failure::with_issues(
        ErrorCode::InvalidConfig,
        "the configuration is not valid",
        issues,
    )
}

/// The stored VM's parsed configuration, or why there is none.
pub(super) async fn stored_spec(d: &Arc<Daemon>, name: &str) -> Result<kiln_spec::VmSpec, Failure> {
    let doc = read_vm(d, name).await?;
    doc.spec.ok_or_else(|| invalid_config(doc.issues))
}

/// `invalid_start_options` when the one-time changes are not valid.
pub(super) fn check_start_options(once: &StartOptions) -> Result<(), Failure> {
    let issues = once.issues();
    if issues.is_empty() {
        Ok(())
    } else {
        Err(Failure::with_issues(
            ErrorCode::InvalidStartOptions,
            "the one-time changes are not valid",
            issues,
        ))
    }
}

/// For the event log: what a start changed for itself.
pub(super) fn describe_once(o: &StartOptions) -> String {
    let mut parts = Vec::new();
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
    format!("这次启动{}（没写进配置）", parts.join("；"))
}

/// Plans `spec` and runs its plugins. `current` is where the VM runs now
/// when it is being adjusted; `once` holds changes for one start, applied
/// between the configuration's own edits and the plugins.
pub(super) async fn make_plan(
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
    super::off_thread(move || {
        // The plan names every layer of each disk image.
        let mut host = host;
        host.images =
            kiln_hostinfo::probe_images(&d.host_root, spec.disks.iter().map(|x| x.path.as_str()));
        let host_config = d.host_config();
        if let Ok(config) = &host_config {
            ctx.host_config = config.clone();
        }
        let mut plan = kiln_plan::plan(&spec, &host, &ctx);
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
            kiln_plan::apply_arg_edits(&mut plan, &o.args, kiln_plan::SOURCE_ONCE);
            kiln_plan::skip_plugins(&mut plan, &o.skip_plugins);
        }
        runner.apply_all(&spec, &host, &mut plan);
        plan
    })
    .await
}
