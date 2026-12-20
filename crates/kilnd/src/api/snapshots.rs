//! Snapshots of stopped VMs: disks and firmware state.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kiln_api::{ApiError, ErrorCode, NewSnapshot, Snapshot};

use super::{Answer, Failure, read_vm};
use crate::daemon::Daemon;
use crate::snapshots::{self, SnapshotError};

/// Snapshot ids are the creation time in milliseconds.
fn snapshot_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}

/// `name` and `id` as given, or `snapshot_not_found`: anything else cannot
/// name a snapshot (and must not reach a path).
fn check(name: &str, id: &str) -> Result<(), Failure> {
    if kiln_spec::valid_name(name) && snapshot_id(id) {
        Ok(())
    } else {
        Err(SnapshotError::NotFound.into())
    }
}

fn shown(label: Option<&str>, otherwise: &str) -> String {
    label.map_or_else(|| otherwise.to_string(), |l| format!("「{l}」"))
}

/// A stopped VM's snapshots, newest first.
#[utoipa::path(get, path = "/v1/vms/{name}/snapshots", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Its snapshots; empty when there are none", body = Vec<Snapshot>),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
pub(super) async fn list_snapshots(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<Vec<Snapshot>>> {
    read_vm(&d, &name).await?;
    Ok(Json(snapshots::list(&d, &name).await?))
}

/// Takes a snapshot of a stopped VM: an internal snapshot on every writable
/// qcow2 disk, and a copy of its UEFI variables and TPM state. The VM does
/// not start meanwhile.
#[utoipa::path(post, path = "/v1/vms/{name}/snapshots", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    request_body = NewSnapshot,
    responses(
        (status = 201, description = "Taken", body = Snapshot),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 409, description = "The VM is not stopped, or another snapshot operation runs (`vm_busy`)", body = ApiError),
        (status = 422, description = "The configuration is not valid, or a disk is not qcow2 (`snapshot_unsupported`)", body = ApiError),
    ))]
pub(super) async fn take_snapshot(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(req): Json<NewSnapshot>,
) -> Answer<(StatusCode, Json<Snapshot>)> {
    let doc = read_vm(&d, &name).await?;
    let Some(spec) = doc.spec else {
        return Err(Failure::with_issues(
            ErrorCode::InvalidConfig,
            "配置有错误，改好后再拍快照",
            doc.issues,
        ));
    };
    let s = snapshots::take(&d, &name, &spec, req.label).await?;
    d.machines.log().info(
        Some(&name),
        format!(
            "快照：已拍{}（{} 块磁盘）",
            shown(s.label.as_deref(), ""),
            s.disks.len()
        ),
    );
    Ok((StatusCode::CREATED, Json(s)))
}

/// Rolls a stopped VM back to a snapshot: its disks and firmware state.
/// What was written since is lost; the snapshot stays.
#[utoipa::path(post, path = "/v1/vms/{name}/snapshots/{id}/revert", tag = "vms",
    params(("name" = String, Path, description = "VM name"), ("id" = String, Path, description = "Snapshot id")),
    responses(
        (status = 200, description = "Rolled back", body = Snapshot),
        (status = 404, description = "No such snapshot", body = ApiError),
        (status = 409, description = "The VM is not stopped (`vm_busy`)", body = ApiError),
    ))]
pub(super) async fn revert_snapshot(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Answer<Json<Snapshot>> {
    check(&name, &id)?;
    let s = snapshots::revert(&d, &name, &id).await?;
    d.machines.log().warn(
        Some(&name),
        format!("快照：已回滚到{}", shown(s.label.as_deref(), "快照")),
    );
    Ok(Json(s))
}

/// Deletes a snapshot from the disks and its record.
#[utoipa::path(delete, path = "/v1/vms/{name}/snapshots/{id}", tag = "vms",
    params(("name" = String, Path, description = "VM name"), ("id" = String, Path, description = "Snapshot id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such snapshot", body = ApiError),
        (status = 409, description = "The VM is not stopped (`vm_busy`)", body = ApiError),
    ))]
pub(super) async fn delete_snapshot(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Answer<StatusCode> {
    check(&name, &id)?;
    snapshots::delete(&d, &name, &id).await?;
    d.machines.log().info(Some(&name), "快照：已删除一个");
    Ok(StatusCode::NO_CONTENT)
}
