//! End-to-end tests over a real Unix socket.

use std::path::Path;

use kiln_api::{AuthReason, ErrorCode, HealthStatus};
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
            assert_eq!(body.code, ErrorCode::NotFound);
        }
        other => panic!("expected a 404, got {other:?}"),
    }
}

#[tokio::test]
async fn unreadable_requests_answer_the_same_json_error_format() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start(
        dir.path(),
        AccessPolicy {
            daemon_uid: my_uid(),
            group: None,
            allowed_uids: vec![],
        },
    );
    // Axum rejects this query itself, in plain text unless kilnd converts it.
    match client
        .get_json::<serde_json::Value>("/v1/log?limit=abc")
        .await
    {
        Err(Error::Api { status, body }) => {
            assert_eq!(status, 400);
            assert_eq!(body.code, ErrorCode::BadRequest);
            assert!(body.message.contains("limit"), "{}", body.message);
        }
        other => panic!("expected a JSON 400, got {other:?}"),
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
            assert_eq!(body.code, ErrorCode::Forbidden);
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

/// Starts a daemon whose configuration lives in `dir/etc`.
fn start_with_config(dir: &Path) -> (Client, oneshot::Sender<()>) {
    let path = dir.join("kilnd.sock");
    let std_listener = listener::bind_socket(&path, 0o600, None).unwrap();
    let policy = AccessPolicy {
        daemon_uid: my_uid(),
        group: None,
        allowed_uids: vec![],
    };
    let listener = PeerListener::new(std_listener, policy).unwrap();
    let daemon = kilnd::Daemon::with_config_dir(dir.join("etc"));
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(kilnd::serve_with(listener, daemon, async {
        let _ = rx.await;
    }));
    (Client::new(path), tx)
}

const VM: &str = "# demo\nschema = 1\nname = \"demo\"\n[guest]\nos = \"linux\"\n[cpu]\ncores = 1\npin = \"none\"\n[memory]\nsize = \"512M\"\n[display]\ntype = \"none\"\n";

#[tokio::test]
async fn vm_configurations_round_trip_and_plan() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start_with_config(dir.path());

    assert!(client.list_vms().await.unwrap().is_empty());
    assert!(matches!(client.get_vm("demo").await, Err(Error::Api { status, .. }) if status == 404));
    assert!(matches!(
        client.get_vm("../etc").await,
        Err(Error::InvalidName(_))
    ));

    // Invalid files are refused with field-level issues and nothing is stored.
    match client
        .put_vm(
            "demo",
            "schema = 1\nname = \"demo\"\n[cpu]\ncores = 0\n[memory]\nsize = \"1G\"",
        )
        .await
    {
        Err(Error::Api { status, body }) => {
            assert_eq!(status, 422);
            assert_eq!(body.code, ErrorCode::InvalidConfig);
            assert_eq!(body.issues[0].path, "cpu.cores");
        }
        other => panic!("{other:?}"),
    }
    assert!(client.list_vms().await.unwrap().is_empty());

    let doc = client.put_vm("demo", VM).await.unwrap();
    assert!(doc.text.starts_with("# demo\n"), "comments are kept");
    assert!(
        doc.spec.as_ref().unwrap().identity.seed.is_some(),
        "a seed is added"
    );
    let stored = std::fs::read_to_string(dir.path().join("etc/vms/demo.toml")).unwrap();
    assert_eq!(stored, doc.text);
    assert_eq!(client.list_vms().await.unwrap()[0].name, "demo");

    let plan = client.plan_vm("demo").await.unwrap();
    assert_eq!(plan.vm, "demo");
    assert!(!plan.identity.temporary);
    assert!(plan.command_line().iter().any(|a| a == "-nodefaults"));

    // An unsaved edit can be planned too; without a seed its identity is temporary.
    let preview = client
        .plan_toml(&VM.replace("cores = 1", "cores = 2"))
        .await
        .unwrap();
    assert!(preview.identity.temporary);
    assert!(
        preview
            .command_line()
            .iter()
            .any(|a| a.starts_with("2,sockets=1,cores=2"))
    );

    // One-time changes: previewed without touching the stored file.
    let once: kiln_api::StartOptions = serde_json::from_value(serde_json::json!({
        "args": [{"flag": "-device", "value": "virtio-rng-pci,id=rng0"}],
        "skip_plugins": ["ghost"],
    }))
    .unwrap();
    let preview = client.preview_start("demo", &once).await.unwrap();
    assert_eq!(
        preview.command_line().last().unwrap(),
        "virtio-rng-pci,id=rng0"
    );
    assert!(preview.notes.iter().any(|n| n.code == "plugin.skip_unused"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("etc/vms/demo.toml")).unwrap(),
        stored
    );
    let bad: kiln_api::StartOptions =
        serde_json::from_value(serde_json::json!({"args": [{"id": "cpu"}]})).unwrap();
    match client.preview_start("demo", &bad).await {
        Err(Error::Api { status, body }) => {
            assert_eq!(
                (status.as_u16(), body.code.to_string().as_str()),
                (422, "invalid_start_options")
            );
            assert_eq!(body.issues[0].path, "args[0]");
        }
        other => panic!("{other:?}"),
    }

    // An argument set of the configuration, asked for by name.
    let sets = format!(
        "{VM}[[qemu.arg]]\nflag = \"-device\"\nvalue = \"virtio-rng-pci,id=rng1\"\nwith = \"extra\"\n"
    );
    client.put_vm("demo", &sets).await.unwrap();
    let with = |names: &[&str]| kiln_api::StartOptions {
        with: names.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    };
    let has_it = |p: &kiln_api::Plan| p.command_line().iter().any(|a| a.contains("id=rng1"));
    assert!(!has_it(&client.plan_vm("demo").await.unwrap()));
    let preview = client.preview_start("demo", &with(&["extra"])).await;
    let preview = preview.unwrap();
    assert!(has_it(&preview));
    assert!(preview.notes.iter().any(|n| n.code == "qemu.arg_sets"));
    // A name that is no set stops a preview and a start alike.
    let wrong = with(&["extra", "extar"]);
    for answer in [
        client.preview_start("demo", &wrong).await.map(|_| ()),
        client.start_vm_with("demo", &wrong).await.map(|_| ()),
    ] {
        match answer {
            Err(Error::Api { status, body }) => {
                assert_eq!(
                    (status.as_u16(), body.code.to_string().as_str()),
                    (422, "invalid_start_options")
                );
                assert_eq!(body.issues[0].path, "with[1]");
            }
            other => panic!("{other:?}"),
        }
    }
    let inside: kiln_api::StartOptions = serde_json::from_value(
        serde_json::json!({"args": [{"id": "cpu", "unset": ["x"], "with": "extra"}]}),
    )
    .unwrap();
    match client.preview_start("demo", &inside).await {
        Err(Error::Api { body, .. }) => assert_eq!(body.issues[0].path, "args[0].with"),
        other => panic!("{other:?}"),
    }

    let bad_tz =
        format!("{VM}\n[clock]\nrtc_base = \"localtime\"\nrtc_timezone = \"No/SuchZone\"\n");
    let tz_plan = client.plan_toml(&bad_tz).await.unwrap();
    assert!(!tz_plan.ok);
    assert!(
        tz_plan
            .notes
            .iter()
            .any(|n| n.code == "clock.timezone_unknown"),
        "{:?}",
        tz_plan.notes
    );
    let id = doc.spec.unwrap().id.unwrap();
    let dup = format!(
        "id = \"{id}\"\n{}",
        VM.replace("name = \"demo\"", "name = \"copy\"")
    );
    let dup_plan = client.plan_toml(&dup).await.unwrap();
    assert!(!dup_plan.ok);
    assert!(
        dup_plan
            .notes
            .iter()
            .any(|n| n.code == "config.duplicate_id"),
        "{:?}",
        dup_plan.notes
    );

    let host = client.host().await.unwrap();
    assert!(!host.cpu.cpus.is_empty());
}

#[tokio::test]
async fn directories_can_be_listed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("a.iso"), b"1234").unwrap();
    let (client, _stop) = start_with_config(dir.path());
    let path = dir.path().canonicalize().unwrap();
    let listing: kiln_api::DirListing = client
        .get_json(&format!("/v1/fs?path={}", path.display()))
        .await
        .unwrap();
    let names: Vec<(&str, Option<u64>)> = listing
        .entries
        .iter()
        .filter(|e| e.name == "sub" || e.name == "a.iso")
        .map(|e| (e.name.as_str(), e.size))
        .collect();
    assert_eq!(names, [("sub", None), ("a.iso", Some(4))]);
    match client
        .get_json::<kiln_api::DirListing>("/v1/fs?path=relative")
        .await
    {
        Err(Error::Api { status, body }) => {
            assert_eq!(
                (status.as_u16(), body.code.to_string().as_str()),
                (422, "not_a_directory")
            )
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn changes_and_refusals_are_audited() {
    let dir = tempfile::tempdir().unwrap();
    let audit_path = dir.path().join("log/audit.log");
    // An allowed caller.
    let path = dir.path().join("kilnd.sock");
    let listener = PeerListener::new(
        listener::bind_socket(&path, 0o600, None).unwrap(),
        AccessPolicy {
            daemon_uid: my_uid(),
            group: None,
            allowed_uids: vec![],
        },
    )
    .unwrap();
    let mut daemon = kilnd::Daemon::with_config_dir(dir.path().join("etc"));
    daemon.audit = std::sync::Arc::new(kilnd::audit::Audit::to_file(&audit_path));
    let (_tx, rx) = oneshot::channel::<()>();
    tokio::spawn(kilnd::serve_with(listener, daemon, async {
        let _ = rx.await;
    }));
    let client = Client::new(path);

    client.health().await.unwrap();
    client.put_vm("demo", VM).await.unwrap();
    let _ = client.start_vm("nosuch").await;
    let entries = client.audit(None, 10).await.unwrap();
    let seen: Vec<(&str, &str, u16)> = entries
        .iter()
        .map(|e| (e.method.as_str(), e.path.as_str(), e.status))
        .collect();
    // Newest first; reads (health, the audit itself) are not recorded.
    assert_eq!(
        seen,
        [
            ("POST", "/v1/vms/nosuch/start", 404),
            ("PUT", "/v1/vms/demo", 200),
        ]
    );
    assert!(
        entries[0]
            .error
            .as_deref()
            .unwrap()
            .starts_with("vm_not_found")
    );
    assert_eq!(entries[1].vm.as_deref(), Some("demo"));
    assert_eq!(entries[1].uid, my_uid());
    assert!(entries[1].body_bytes > 0);
    let demo = client.audit(Some("demo"), 10).await.unwrap();
    assert_eq!(demo.len(), 1);

    // A refused caller is recorded too, even for a read.
    if my_uid() != 0 {
        let path = dir.path().join("refused.sock");
        let listener = PeerListener::new(
            listener::bind_socket(&path, 0o600, None).unwrap(),
            AccessPolicy {
                daemon_uid: 0,
                group: None,
                allowed_uids: vec![],
            },
        )
        .unwrap();
        let mut daemon = kilnd::Daemon::with_config_dir(dir.path().join("etc"));
        daemon.audit = std::sync::Arc::new(kilnd::audit::Audit::to_file(&audit_path));
        let (_tx2, rx2) = oneshot::channel::<()>();
        tokio::spawn(kilnd::serve_with(listener, daemon, async {
            let _ = rx2.await;
        }));
        assert!(Client::new(path).health().await.is_err());
        let newest = &client.audit(None, 1).await.unwrap()[0];
        assert_eq!(
            (newest.allowed, newest.path.as_str(), newest.status),
            (false, "/v1/health", 403)
        );
    }
}
