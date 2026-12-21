//! Start plans: for stored VMs, with one-time changes, or for a text.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use kiln_api::{ApiError, ErrorCode, Locked, Plan, QemuLocks, StartOptions};

use super::{Failure, read_vm};
use crate::daemon::Daemon;
use crate::start::make_plan;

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
