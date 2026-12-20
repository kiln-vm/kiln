//! VM configurations: the files, their history, and form edits.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use kiln_api::{
    ApiError, ConfigVersion, ConfigVersionText, EditRequest, EditedText, ErrorCode, VmDocument,
    VmState, VmSummary,
};

use super::{Answer, Failure, blocking};
use crate::daemon::Daemon;
use crate::vms;

/// VM configurations.
#[utoipa::path(get, path = "/v1/vms", tag = "vms",
    responses((status = 200, description = "All configuration files", body = Vec<VmSummary>)))]
pub(super) async fn list_vms(State(d): State<Arc<Daemon>>) -> Answer<Json<Vec<VmSummary>>> {
    Ok(Json(blocking(move || vms::list(&d)).await?))
}

/// One VM configuration: the file and its parsed form.
#[utoipa::path(get, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "The configuration", body = VmDocument),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
pub(super) async fn get_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmDocument>> {
    Ok(Json(super::read_vm(&d, &name).await?))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct PutParams {
    /// Only create: refuse with 409 `vm_exists` when the VM exists.
    #[serde(default)]
    create: bool,
    /// Only replace this revision (from `GET /v1/vms/{name}`): refuse with
    /// 409 `config_changed` when the file changed since.
    revision: Option<String>,
}

/// Creates or replaces a VM configuration. The body is the TOML file; an
/// identity seed is added when missing, comments are kept. The version it
/// replaces is kept in the history.
#[utoipa::path(put, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name"), PutParams),
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "Stored", body = VmDocument),
        (status = 409, description = "Exists (`create`) or changed since `revision`; nothing stored", body = ApiError),
        (status = 422, description = "Not valid; nothing stored", body = ApiError),
    ))]
pub(super) async fn put_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(p): Query<PutParams>,
    body: String,
) -> Answer<Json<VmDocument>> {
    let (d2, n) = (d.clone(), name.clone());
    let check = vms::WriteCheck {
        create: p.create,
        revision: p.revision,
    };
    let (doc, existed) = blocking(move || {
        let existed = d2.vm_path(&n).exists();
        vms::write_checked(&d2, &n, &body, &check).map(|doc| (doc, existed))
    })
    .await?;
    let running = super::machines::id_of(&d, &name)
        .await
        .is_some_and(|id| d.machines.state(&id) != VmState::Stopped);
    d.machines.log().info(
        Some(&name),
        if !existed {
            "配置：新建"
        } else if running {
            "配置：已保存，下次启动时生效"
        } else {
            "配置：已保存"
        },
    );
    Ok(Json(doc))
}

/// Deletes a stopped VM's configuration. The file is kept in the history;
/// disks and UEFI / TPM state are not touched.
#[utoipa::path(delete, path = "/v1/vms/{name}", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 409, description = "Not stopped", body = ApiError),
    ))]
pub(super) async fn delete_vm(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<StatusCode> {
    let (d2, n) = (d.clone(), name.clone());
    blocking(move || vms::delete(&d2, &n)).await?;
    d.machines
        .log()
        .warn(Some(&name), "配置：已删除（旧配置留在历史里）");
    Ok(StatusCode::NO_CONTENT)
}

/// Earlier versions of a VM's configuration, newest first, at most 50.
#[utoipa::path(get, path = "/v1/vms/{name}/history", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses((status = 200, description = "Saved versions; empty when there are none", body = Vec<ConfigVersion>)))]
pub(super) async fn vm_history(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<Vec<ConfigVersion>>> {
    Ok(Json(blocking(move || vms::history(&d, &name)).await?))
}

/// One earlier version with its text.
#[utoipa::path(get, path = "/v1/vms/{name}/history/{id}", tag = "vms",
    params(("name" = String, Path, description = "VM name"), ("id" = String, Path, description = "Version id")),
    responses(
        (status = 200, description = "The version", body = ConfigVersionText),
        (status = 404, description = "No such version", body = ApiError),
    ))]
pub(super) async fn vm_history_version(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Answer<Json<ConfigVersionText>> {
    Ok(Json(
        blocking(move || vms::history_version(&d, &name, &id)).await?,
    ))
}

/// Applies field edits to a configuration's text, keeping comments and
/// layout, and parses the result; for form editing. With no edits it only
/// parses. Nothing is stored.
#[utoipa::path(post, path = "/v1/edit", tag = "vms",
    request_body = EditRequest,
    responses(
        (status = 200, description = "The edited text; `issues` when it is not a valid configuration", body = EditedText),
        (status = 422, description = "The starting text is not TOML, or a path does not fit it", body = ApiError),
    ))]
pub(super) async fn edit_text(Json(req): Json<EditRequest>) -> Answer<Json<EditedText>> {
    let text = kiln_spec::edit_text(&req.text, &req.edits).map_err(|e| {
        Failure::with_issues(
            ErrorCode::InvalidConfig,
            "the edits do not fit the text",
            e.issues,
        )
    })?;
    let (spec, issues) = match kiln_spec::parse(&text) {
        Ok(s) => (Some(s), Vec::new()),
        Err(e) => (None, e.issues),
    };
    Ok(Json(EditedText { text, spec, issues }))
}
