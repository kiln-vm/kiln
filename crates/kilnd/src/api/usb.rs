//! USB devices plugged into running VMs for one run.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use kiln_api::{ApiError, ErrorCode, HostInfo, UsbAttachRequest, UsbAttached};

use super::machines::running;
use super::{Answer, Failure, probe};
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
    let target = usb_target(&req, &probe(&d).await)?;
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
    d.machines.log().info(
        Some(&name),
        match (&u.vendor, &u.product) {
            (Some(v), Some(p)) => format!("接入 USB 设备 {v}:{p}（{}）", u.id),
            _ => format!("接入 USB 设备 {}", u.id),
        },
    );
    Ok(Json(u))
}

/// Which host device a request means.
fn usb_target(req: &UsbAttachRequest, host: &HostInfo) -> Result<UsbTarget, Failure> {
    let bad = || {
        Failure::new(
            ErrorCode::BadUsbRequest,
            "写总线和地址（bus、addr），或者厂商和产品 ID（vendor、product），二选一",
        )
    };
    match (req.bus, req.addr, &req.vendor, &req.product) {
        (Some(bus), Some(addr), None, None) => {
            if !host.usb.iter().any(|u| u.bus == bus && u.device == addr) {
                return Err(Failure::new(
                    ErrorCode::UsbNotFound,
                    format!("宿主机上没有总线 {bus} 地址 {addr} 的 USB 设备"),
                ));
            }
            Ok(UsbTarget::Address { bus, addr })
        }
        (None, None, Some(v), Some(p)) => {
            let (Some(vendor), Some(product)) = (
                kiln_spec::normalize_usb_id(v),
                kiln_spec::normalize_usb_id(p),
            ) else {
                return Err(bad());
            };
            let matches: Vec<_> = host
                .usb
                .iter()
                .filter(|u| u.vendor == vendor && u.product == product)
                .collect();
            match matches.as_slice() {
                [] => Err(Failure::new(
                    ErrorCode::UsbNotFound,
                    format!("宿主机上没有插着 {vendor}:{product} 的 USB 设备"),
                )),
                [_] => Ok(UsbTarget::Ids {
                    vendor: u16::from_str_radix(&vendor[2..], 16).map_err(|_| bad())?,
                    product: u16::from_str_radix(&product[2..], 16).map_err(|_| bad())?,
                }),
                several => {
                    let at: Vec<_> = several
                        .iter()
                        .map(|u| format!("总线 {} 地址 {}", u.bus, u.device))
                        .collect();
                    Err(Failure::new(
                        ErrorCode::UsbAmbiguous,
                        format!(
                            "宿主机上有 {} 个 {vendor}:{product}（{}），请按总线和地址指定",
                            several.len(),
                            at.join("、")
                        ),
                    ))
                }
            }
        }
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
    d.machines
        .log()
        .info(Some(&name), format!("拔出 USB 设备 {id}"));
    Ok(Json(m.usb_list().await?))
}
