//! End-to-end tests over a real Unix socket.

use std::path::Path;

use kiln_api::{AuthReason, HealthStatus};
use kiln_client::{Client, Error};
use kilnd::listener::{self, PeerListener};
use kilnd::policy::AccessPolicy;
use tokio::sync::oneshot;

fn my_uid() -> u32 {
    nix::unistd::geteuid().as_raw()
}

/// Starts a daemon on `dir/kilnd.sock`; dropping the sender stops it.
fn start(dir: &Path, policy: AccessPolicy) -> (Client, oneshot::Sender<()>) {
    let path = dir.join("kilnd.sock");
    let std_listener = listener::bind_socket(&path, 0o660, None).unwrap();
    let listener = PeerListener::new(std_listener, policy).unwrap();
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(kilnd::serve(listener, async {
        let _ = rx.await;
    }));
    (Client::new(path), tx)
}

#[tokio::test]
async fn own_user_gets_health_version_and_whoami() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start(
        dir.path(),
        AccessPolicy {
            daemon_uid: my_uid(),
            group: None,
            allowed_uids: vec![],
        },
    );

    assert_eq!(client.health().await.unwrap().status, HealthStatus::Ok);
    let v = client.version().await.unwrap();
    assert_eq!((v.name.as_str(), v.api_version.as_str()), ("kilnd", "v1"));
    let me = client.whoami().await.unwrap();
    assert_eq!(me.uid, my_uid());
    assert_eq!(me.pid, Some(std::process::id() as i32));
    let expected = if my_uid() == 0 {
        AuthReason::Root
    } else {
        AuthReason::DaemonUser
    };
    assert_eq!(me.authorized_by, expected);
}

#[tokio::test]
async fn unknown_routes_answer_json_404() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start(
        dir.path(),
        AccessPolicy {
            daemon_uid: my_uid(),
            group: None,
            allowed_uids: vec![],
        },
    );
    match client.get_json::<serde_json::Value>("/v1/nope").await {
        Err(Error::Api { status, body }) => {
            assert_eq!(status, 404);
            assert_eq!(body.code, "not_found");
        }
        other => panic!("expected a 404, got {other:?}"),
    }
}

#[tokio::test]
async fn peers_outside_the_policy_get_403() {
    if my_uid() == 0 {
        // Root is always allowed, so there is nobody to refuse.
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start(
        dir.path(),
        AccessPolicy {
            daemon_uid: 0,
            group: None,
            allowed_uids: vec![],
        },
    );
    match client.health().await {
        Err(Error::Api { status, body }) => {
            assert_eq!(status, 403);
            assert_eq!(body.code, "forbidden");
        }
        other => panic!("expected a 403, got {other:?}"),
    }
}

#[tokio::test]
async fn a_live_socket_is_not_replaced_but_a_stale_one_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kilnd.sock");
    let first = listener::bind_socket(&path, 0o600, None).unwrap();
    let err = listener::bind_socket(&path, 0o600, None).unwrap_err();
    assert!(err.to_string().contains("already listening"), "{err}");
    drop(first);
    listener::bind_socket(&path, 0o600, None).expect("stale socket should be replaced");

    let file = dir.path().join("not-a-socket");
    std::fs::write(&file, b"keep me").unwrap();
    assert!(listener::bind_socket(&file, 0o600, None).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
}

#[test]
fn socket_gets_the_requested_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.sock");
    let _l = listener::bind_socket(&path, 0o660, None).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o660);
}
