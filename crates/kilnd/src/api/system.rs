//! The daemon itself: liveness, version, the caller, logs and event streams.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use kiln_api::{
    API_VERSION, ApiError, ErrorCode, Health, HealthStatus, LogEntry, Peer, StateChange,
    StatsHistory, VersionInfo,
};

use super::{Answer, Failure, blocking};
use crate::daemon::Daemon;
use crate::listener::PeerInfo;

/// Liveness check.
#[utoipa::path(get, path = "/v1/health", tag = "daemon",
    responses((status = 200, description = "The daemon is up", body = Health)))]
pub(super) async fn health() -> Json<Health> {
    Json(Health {
        status: HealthStatus::Ok,
    })
}

/// Daemon and API version.
#[utoipa::path(get, path = "/v1/version", tag = "daemon",
    responses((status = 200, description = "Version information", body = VersionInfo)))]
pub(super) async fn version() -> Json<VersionInfo> {
    Json(VersionInfo {
        name: "kilnd".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: API_VERSION.into(),
    })
}

/// The caller, as identified by the socket's peer credentials.
#[utoipa::path(get, path = "/v1/whoami", tag = "daemon",
    responses(
        (status = 200, description = "The calling peer", body = Peer),
        (status = 403, description = "The peer is not allowed", body = ApiError),
    ))]
pub(super) async fn whoami(ConnectInfo(peer): ConnectInfo<PeerInfo>) -> Answer<Json<Peer>> {
    match peer.auth {
        Some(reason) => Ok(Json(Peer {
            uid: peer.cred.uid,
            gid: peer.cred.gid,
            pid: peer.cred.pid,
            authorized_by: reason,
        })),
        None => Err(Failure::new(ErrorCode::Forbidden, "peer is not allowed")),
    }
}

/// The monitoring samples kept in memory: every 2 seconds, how busy each
/// host CPU was and, per running VM, each vCPU's run time, its wait for a
/// host CPU (host-side steal) and its VM exits, with hints about what looks
/// wrong over the last 30 seconds. New samples come as `stats` events on
/// `GET /v1/events`.
#[utoipa::path(get, path = "/v1/stats", tag = "machines",
    responses((status = 200, description = "The last 10 minutes, oldest first", body = StatsHistory)))]
pub(super) async fn stats_history(State(d): State<Arc<Daemon>>) -> Json<StatsHistory> {
    Json(d.stats.history())
}

/// State changes as Server-Sent Events: first one `state` event for every
/// VM that is not stopped, then each change as it happens. New entries of
/// the event log come as `log` events with a `LogEntry`, and monitoring
/// samples as `stats` events with a `StatsSample`; clients that only want
/// states skip them.
#[utoipa::path(get, path = "/v1/events", tag = "machines",
    responses((status = 200, description = "`event: state` with a StateChange as data",
        content_type = "text/event-stream", body = StateChange)))]
pub(super) async fn events(
    State(d): State<Arc<Daemon>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe before taking the snapshot, so no change falls in between.
    let rx = d.machines.subscribe();
    let logs = d.machines.log().subscribe();
    let stats = d.stats.subscribe();
    let initial: VecDeque<StateChange> = d.machines.list().into();
    let closing = d.machines.closing();
    let stream = futures_util::stream::unfold(
        (initial, rx, logs, stats, closing),
        |(mut initial, mut rx, mut logs, mut stats, mut closing)| async move {
            use tokio::sync::broadcast::error::RecvError;
            let event = match initial.pop_front() {
                Some(c) => state_event(&c),
                None => loop {
                    tokio::select! {
                        got = rx.recv() => match got {
                            Ok(c) => break state_event(&c),
                            Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return None,
                        },
                        got = logs.recv() => match got {
                            Ok(e) => break Event::default()
                                .event("log")
                                .json_data(&e)
                                .expect("a log entry serializes"),
                            Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return None,
                        },
                        got = stats.recv() => match got {
                            Ok(s) => break Event::default()
                                .event("stats")
                                .json_data(&s)
                                .expect("a sample serializes"),
                            Err(RecvError::Lagged(_)) => {}
                            Err(RecvError::Closed) => return None,
                        },
                        _ = closing.wait_for(|c| *c) => return None,
                    }
                },
            };
            Some((Ok(event), (initial, rx, logs, stats, closing)))
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::default())
}

fn state_event(change: &StateChange) -> Event {
    Event::default()
        .event("state")
        .json_data(change)
        .expect("a state change serializes")
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct LogParams {
    /// Only entries about this VM.
    vm: Option<String>,
    /// At most this many, the newest; default 200.
    limit: Option<usize>,
}

/// kilnd's event log since it started, oldest first: state changes, host
/// changes, power operations, adjustments, USB devices. Kept in memory,
/// the newest 1000 entries.
#[utoipa::path(get, path = "/v1/log", tag = "host",
    params(LogParams),
    responses((status = 200, description = "Entries, oldest first", body = Vec<LogEntry>)))]
pub(super) async fn event_log(
    State(d): State<Arc<Daemon>>,
    Query(p): Query<LogParams>,
) -> Answer<Json<Vec<LogEntry>>> {
    let id = match p.vm {
        Some(name) => {
            let dd = d.clone();
            match blocking(move || crate::vms::stored_id_of(&dd, &name)).await {
                Ok(Some(id)) => Some(id),
                Ok(None) | Err(crate::vms::StoreError::NotFound) => return Ok(Json(Vec::new())),
                Err(e) => return Err(e.into()),
            }
        }
        None => None,
    };
    Ok(Json(
        d.machines.log().recent(id.as_ref(), p.limit.unwrap_or(200)),
    ))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct AuditParams {
    /// Only requests about this VM.
    vm: Option<String>,
    /// At most this many, the newest; default 200, at most 5000.
    limit: Option<usize>,
}

/// kilnd's audit log, newest first: every request that changed something,
/// every remote-screen connection and every refused caller, with who sent
/// it (uid from the socket) and what kilnd answered. Kept on disk across
/// restarts (`--audit-log`).
#[utoipa::path(get, path = "/v1/audit", tag = "host",
    params(AuditParams),
    responses(
        (status = 200, description = "Records, newest first", body = Vec<kiln_api::AuditEntry>),
        (status = 500, description = "The audit file cannot be read", body = ApiError),
    ))]
pub(super) async fn audit_log(
    State(d): State<Arc<Daemon>>,
    Query(p): Query<AuditParams>,
) -> Answer<Json<Vec<kiln_api::AuditEntry>>> {
    let limit = p.limit.unwrap_or(200).min(5000);
    blocking(move || d.audit.recent(p.vm.as_deref(), limit))
        .await
        .map(Json)
        .map_err(|e| Failure::new(ErrorCode::AuditUnreadable, format!("读不了审计日志：{e}")))
}
