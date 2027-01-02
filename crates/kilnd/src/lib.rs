//! `kilnd`: the privileged Kiln daemon.
//!
//! It owns everything that needs root (VFIO, cgroups, QEMU processes) and
//! talks only over a Unix socket. Callers are identified by their socket peer
//! credentials; the web gateway is just another caller.

pub mod api;
pub mod audit;
pub mod bench;
pub mod browse;
pub mod daemon;
pub mod disks;
pub mod hostconf;
pub mod identities;
pub mod lifecycle;
pub mod listener;
pub mod machines;
pub mod migrate;
pub mod policy;
pub mod snapshots;
mod start;
pub mod stats;
pub mod tool;
pub mod vms;
pub mod vnc;

use std::future::Future;
use std::sync::Arc;

pub use daemon::Daemon;
use listener::{PeerInfo, PeerListener};

/// Serves the API on `listener` with default settings until `shutdown`
/// completes.
pub async fn serve(
    listener: PeerListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_with(listener, Daemon::default(), shutdown).await
}

/// Serves the API on `listener` with `daemon`'s settings.
pub async fn serve_with(
    listener: PeerListener,
    daemon: impl Into<Arc<Daemon>>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let daemon: Arc<Daemon> = daemon.into();
    // Event streams never end by themselves; end them so the graceful
    // shutdown does not wait for their clients.
    let machines = daemon.machines.clone();
    let shutdown = async move {
        shutdown.await;
        machines.close_streams();
    };
    tokio::spawn(stats::run(daemon.clone()));
    axum::serve(
        listener,
        api::router(daemon).into_make_service_with_connect_info::<PeerInfo>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}
