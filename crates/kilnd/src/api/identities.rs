//! A VM's identities: the computer its guest sees.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kiln_api::{ApiError, IdentityChange, NewIdentity, VmIdentities};

use super::{Answer, OptionalJson};
use crate::daemon::Daemon;
use crate::identities;

/// Every identity the VM has had, each with the computer the guest sees,
/// and the brands a new one can have. None is ever dropped.
#[utoipa::path(get, path = "/v1/vms/{name}/identities", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Its identities", body = VmIdentities),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 422, description = "The configuration is not valid", body = ApiError),
    ))]
pub(super) async fn list_identities(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<VmIdentities>> {
    Ok(Json(identities::list(&d, &name).await?))
}

/// Gives the VM a new identity: new numbers, and another brand when one is
/// asked for. Saved in the configuration, so a running VM has it from its
/// next start. Disks and TPM state are not touched.
#[utoipa::path(post, path = "/v1/vms/{name}/identities", tag = "vms",
    params(("name" = String, Path, description = "VM name")),
    request_body(content = NewIdentity, description = "May be left out"),
    responses(
        (status = 201, description = "Made and saved", body = IdentityChange),
        (status = 404, description = "No such VM", body = ApiError),
        (status = 409, description = "The configuration changed meanwhile; nothing saved", body = ApiError),
        (status = 422, description = "The configuration or the brand is not valid, or a plugin failed; nothing saved", body = ApiError),
    ))]
pub(super) async fn create_identity(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    OptionalJson(new): OptionalJson<NewIdentity>,
) -> Answer<(StatusCode, Json<IdentityChange>)> {
    let brand = new.unwrap_or_default().brand;
    let made = identities::create(&d, &name, brand).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

/// Gives the VM one of its identities again, its brand included. Saved in
/// the configuration, so a running VM has it from its next start.
#[utoipa::path(post, path = "/v1/vms/{name}/identities/{number}/use", tag = "vms",
    params(
        ("name" = String, Path, description = "VM name"),
        ("number" = u32, Path, description = "The identity's number"),
    ),
    responses(
        (status = 200, description = "Saved", body = IdentityChange),
        (status = 404, description = "No such VM or identity", body = ApiError),
        (status = 409, description = "The configuration changed meanwhile; nothing saved", body = ApiError),
        (status = 422, description = "The configuration is not valid, or a plugin failed; nothing saved", body = ApiError),
    ))]
pub(super) async fn use_identity(
    State(d): State<Arc<Daemon>>,
    Path((name, number)): Path<(String, u32)>,
) -> Answer<Json<IdentityChange>> {
    Ok(Json(identities::switch(&d, &name, number).await?))
}
