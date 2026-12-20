//! Host files: browsing directories and making disk images.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use kiln_api::{ApiError, CreatedDisk, DirListing, DiskStorage, NewDisk};

use super::{Answer, blocking};
use crate::daemon::Daemon;

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct DirParams {
    /// An absolute path; without it, the default directory for new disk
    /// images when it exists, else `/`.
    path: Option<String>,
}

/// One directory of the host: names, kinds and sizes, for picking disk
/// images and ISOs. Any directory may be listed. Symbolic links count as
/// what they point to; at most 5000 entries.
#[utoipa::path(get, path = "/v1/fs", tag = "host",
    params(DirParams),
    responses(
        (status = 200, description = "The directory", body = DirListing),
        (status = 404, description = "Nothing at that path", body = ApiError),
        (status = 422, description = "Not an absolute path, or not a directory", body = ApiError),
        (status = 500, description = "The directory could not be read", body = ApiError),
    ))]
pub(super) async fn list_dir(
    State(d): State<Arc<Daemon>>,
    Query(p): Query<DirParams>,
) -> Answer<Json<DirListing>> {
    let listed = blocking(move || {
        let path = p.path.unwrap_or_else(|| {
            let dir = crate::disks::default_dir(&d);
            if dir.is_dir() {
                dir.display().to_string()
            } else {
                "/".into()
            }
        });
        crate::browse::list(&path, &d.host_root)
    })
    .await?;
    Ok(Json(listed))
}

/// Where new disk images go by default, and the free space there.
#[utoipa::path(get, path = "/v1/disks", tag = "vms",
    responses((status = 200, description = "The default directory", body = DiskStorage)))]
pub(super) async fn disk_storage(State(d): State<Arc<Daemon>>) -> Json<DiskStorage> {
    Json(super::off_thread(move || crate::disks::storage(&d)).await)
}

/// Creates an empty qcow2 disk image with qemu-img. Never overwrites: the
/// path must be free. The default directory (`<state_dir>/disks`) is made
/// when missing; any other directory must exist.
#[utoipa::path(post, path = "/v1/disks", tag = "vms",
    request_body = NewDisk,
    responses(
        (status = 200, description = "Created", body = CreatedDisk),
        (status = 409, description = "Something is at that path already", body = ApiError),
        (status = 422, description = "Not an image Kiln makes: path or size", body = ApiError),
        (status = 500, description = "qemu-img failed", body = ApiError),
    ))]
pub(super) async fn create_disk(
    State(d): State<Arc<Daemon>>,
    Json(req): Json<NewDisk>,
) -> Answer<Json<CreatedDisk>> {
    let made = crate::disks::create(&d, &req).await?;
    d.machines.log().info(
        None,
        format!(
            "建了磁盘镜像 {}（{}）",
            made.path,
            kiln_spec::MemSize::from_mib(made.size_mib)
        ),
    );
    Ok(Json(made))
}
