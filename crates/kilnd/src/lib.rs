//! `kilnd`: the privileged Kiln daemon.
//!
//! It owns everything that needs root (VFIO, cgroups, QEMU processes) and
//! talks only over a Unix socket. Callers are identified by their socket peer
//! credentials; the web gateway is just another caller.

pub mod api;
pub mod listener;
pub mod policy;

use std::future::Future;

use listener::{PeerInfo, PeerListener};

/// Serves the API on `listener` until `shutdown` completes.
pub async fn serve(
    listener: PeerListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        api::router().into_make_service_with_connect_info::<PeerInfo>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}
