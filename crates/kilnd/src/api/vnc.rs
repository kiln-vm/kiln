//! The remote screen: a raw RFB stream after an HTTP upgrade.

use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use kiln_api::{ApiError, ErrorCode};

use super::{Answer, Failure, read_vm};
use crate::daemon::Daemon;

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct VncParams {
    /// Take over keyboard and mouse; only when the VM's configuration has
    /// `display.input = true`.
    #[serde(default)]
    control: bool,
}

/// The VM's remote screen as a raw RFB stream: send `Connection: upgrade`
/// and `Upgrade: kiln-vnc`; after `101` the connection carries VNC. The
/// picture always passes; keyboard, pointer, clipboard and resolution
/// changes from the viewer are dropped unless `control` is asked and
/// allowed. The gateway offers it to browsers as a WebSocket.
#[utoipa::path(get, path = "/v1/vms/{name}/vnc", tag = "machines",
    params(("name" = String, Path, description = "VM name"), VncParams),
    responses(
        (status = 101, description = "Switched to RFB"),
        (status = 400, description = "Not an upgrade request", body = ApiError),
        (status = 403, description = "`input_disabled`: control asked, but the configuration does not allow it", body = ApiError),
        (status = 409, description = "`vm_not_running` or `no_display`", body = ApiError),
        (status = 502, description = "`vnc_unavailable`: QEMU's VNC socket did not answer", body = ApiError),
    ))]
pub(super) async fn vm_vnc(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
    Query(p): Query<VncParams>,
    mut req: Request,
) -> Answer<Response> {
    let wants = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case(crate::vnc::UPGRADE));
    if !wants {
        return Err(Failure::new(
            ErrorCode::UpgradeRequired,
            "要用 Upgrade: kiln-vnc 连接",
        ));
    }
    let m = super::machines::running(&d, &name).await?;
    let Some(socket) = m.vnc_socket().map(std::path::Path::to_path_buf) else {
        return Err(Failure::new(
            ErrorCode::NoDisplay,
            "这台虚拟机没有虚拟显示（display.type = \"none\"），画面在直通的显卡上",
        ));
    };
    if p.control {
        let allowed = read_vm(&d, &name)
            .await
            .ok()
            .and_then(|doc| doc.spec)
            .is_some_and(|s| s.display.input);
        if !allowed {
            return Err(Failure::new(
                ErrorCode::InputDisabled,
                "这台虚拟机的配置没有允许键鼠输入（display.input），只能看画面",
            ));
        }
    }
    let qemu = tokio::net::UnixStream::connect(&socket)
        .await
        .map_err(|e| Failure::new(ErrorCode::VncUnavailable, format!("连不上 VNC：{e}")))?;
    let upgrade = hyper::upgrade::on(&mut req);
    let log = d.clone();
    tokio::spawn(async move {
        let viewer = match upgrade.await {
            Ok(u) => hyper_util::rt::TokioIo::new(u),
            Err(e) => {
                tracing::warn!(error = %e, "VNC upgrade failed");
                return;
            }
        };
        if p.control {
            log.machines
                .log()
                .warn(Some((&m.id, &name)), "远程画面：有人接管了键鼠");
        }
        match crate::vnc::pipe(viewer, qemu, p.control).await {
            Ok(f) if f.dropped > 0 => {
                tracing::debug!(vm = %name, dropped = f.dropped, "VNC viewer input dropped")
            }
            Ok(_) => {}
            Err(e) => tracing::info!(vm = %name, error = %e, "VNC connection ended"),
        }
        if p.control {
            log.machines
                .log()
                .info(Some((&m.id, &name)), "远程画面：键鼠接管结束");
        }
    });
    Ok(Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, crate::vnc::UPGRADE)
        .body(axum::body::Body::empty())
        .expect("a valid response"))
}
