//! USB devices plugged into running VMs for one run.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use kiln_api::{ApiError, ErrorCode, UsbAttachRequest, UsbAttached};

use super::machines::running;
use super::{Answer, Failure};
use crate::daemon::Daemon;
use crate::machines::UsbTarget;

/// USB devices plugged into a running VM, from its configuration or later.
#[utoipa::path(get, path = "/v1/vms/{name}/usb", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "The devices", body = Vec<UsbAttached>),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn list_usb(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<Vec<UsbAttached>>> {
    let m = running(&d, &name).await?;
    Ok(Json(m.usb_list().await?))
}

/// Plugs a host USB device into a running VM, for this run only.
#[utoipa::path(post, path = "/v1/vms/{name}/usb", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    request_body = UsbAttachRequest,
    responses(
        (status = 200, description = "Plugged in", body = UsbAttached),
        (status = 400, description = "Neither bus and address nor vendor and product", body = ApiError),
        (status = 404, description = "No such device on the host", body = ApiError),
        (status = 409, description = "Not running, already plugged in, the IDs match several devices, or the VM has no USB controller", body = ApiError),
    ))]
pub(super) async fn attach_usb(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Json(req): Json<UsbAttachRequest>,
) -> Answer<Json<UsbAttached>> {
    let m = running(&d, &name).await?;
    let target = usb_target(&req)?;
    let id = m.usb_attach(target).await?;
    let u = m
        .usb_list()
        .await?
        .into_iter()
        .find(|u| u.id == id)
        .ok_or_else(|| {
            Failure::new(
                ErrorCode::UsbFailed,
                format!("USB 设备 {id} 接入后没有出现"),
            )
        })?;
    Ok(Json(u))
}

/// Which host device a request means; whether the host has it is for
/// [`Machine::usb_attach`](crate::machines::Machine::usb_attach) to find.
fn usb_target(req: &UsbAttachRequest) -> Result<UsbTarget, Failure> {
    let bad = || {
        Failure::new(
            ErrorCode::BadUsbRequest,
            "写总线和地址（bus、addr），或者厂商和产品 ID（vendor、product），二选一",
        )
    };
    match (req.bus, req.addr, &req.vendor, &req.product) {
        (Some(bus), Some(addr), None, None) => Ok(UsbTarget::Address { bus, addr }),
        (None, None, Some(v), Some(p)) => match (v.parse(), p.parse()) {
            (Ok(vendor), Ok(product)) => Ok(UsbTarget::Ids { vendor, product }),
            _ => Err(bad()),
        },
        _ => Err(bad()),
    }
}

/// Unplugs a USB device from a running VM and waits until it is gone;
/// returns the devices left.
#[utoipa::path(delete, path = "/v1/vms/{name}/usb/{id}", tag = "machines",
    params(
        ("name" = String, Path, description = "VM name"),
        ("id" = String, Path, description = "Device ID, from the list"),
    ),
    responses(
        (status = 200, description = "Removed; the devices left", body = Vec<UsbAttached>),
        (status = 404, description = "No USB device with that ID", body = ApiError),
        (status = 409, description = "Not running", body = ApiError),
    ))]
pub(super) async fn detach_usb(
    State(d): State<Arc<Daemon>>,
    Path((name, id)): Path<(String, String)>,
) -> Answer<Json<Vec<UsbAttached>>> {
    let m = running(&d, &name).await?;
    m.usb_detach(&id).await?;
    Ok(Json(m.usb_list().await?))
}
