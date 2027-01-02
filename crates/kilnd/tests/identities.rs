//! A VM's identities over the API: listing them, making new ones and going
//! back, with a plugin that offers brands. Needs python3.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use kiln_api::{VmDocument, VmIdentity};
use kiln_client::{Client, Error};
use kiln_plugin::{Runner, Sandbox};
use kilnd::listener::{self, PeerListener};
use kilnd::policy::AccessPolicy;
use tokio::sync::oneshot;

const VM: &str = r#"
schema = 2
name = "demo"

[cpu]
cores = 1

[memory]
size = "512M"

[[network]]
mode = "user"
mac = "02:00:00:00:00:01"

[identity]
# from the first installation
uuid = "00000000-0000-4000-8000-000000000001"

[[plugin]]
name = "oem"
"#;

/// Gives the guest the brand asked for, and a serial number that follows
/// from the VM's UUID.
const PLUGIN: &str = r#"#!/usr/bin/env python3
import json, sys
plan = json.load(sys.stdin)["plan"]
brand = plan["identity"].get("brand", "initech")
serial = plan["identity"]["uuid"][:13]
for arg in plan["qemu"]["args"]:
    if arg["id"] == "smbios-type1":
        arg["value"] = f"type=1,manufacturer={brand},product=One,serial={serial}"
warnings = ["always said"] + (["globex is loud"] if brand == "globex" else [])
json.dump({"plan": plan, "warnings": warnings}, sys.stdout)
"#;

/// A daemon under `dir` with the plugin installed.
fn start(dir: &Path) -> (Client, oneshot::Sender<()>) {
    let src = dir.join("oem");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(
        src.join("plugin.toml"),
        "name = \"oem\"\nversion = \"1\"\nplan_version = 2\nentry = \"oem.py\"\nbrands = [\"acme\", \"globex\"]\n",
    )
    .unwrap();
    std::fs::write(src.join("oem.py"), PLUGIN).unwrap();
    std::fs::set_permissions(src.join("oem.py"), PermissionsExt::from_mode(0o755)).unwrap();
    let plugins_dir = dir.join("plugins");
    let runner = Runner {
        plugins_dir: plugins_dir.clone(),
        sandbox: Sandbox::default(),
    };
    runner.install(&src).unwrap();

    let path = dir.join("kilnd.sock");
    let listener = PeerListener::new(
        listener::bind_socket(&path, 0o600, None).unwrap(),
        AccessPolicy {
            daemon_uid: nix::unistd::geteuid().as_raw(),
            group: None,
            allowed_uids: vec![],
        },
    )
    .unwrap();
    let mut daemon = kilnd::Daemon::with_config_dir(dir.join("etc"));
    daemon.plugins_dir = plugins_dir;
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(kilnd::serve_with(listener, daemon, async {
        let _ = rx.await;
    }));
    (Client::new(path), tx)
}

/// An identity's number, whether the configuration has it, and the brand
/// the guest sees.
fn short(i: &VmIdentity) -> (u32, bool, &str) {
    let guest = i.guest.as_ref().unwrap();
    let brand = guest.system.manufacturer.as_deref().unwrap();
    (i.number, i.current, brand)
}

fn refused(e: Error) -> (u16, String, Vec<kiln_api::Issue>) {
    match e {
        Error::Api { status, body } => (status.as_u16(), body.code.to_string(), body.issues),
        other => panic!("expected an API error, got {other}"),
    }
}

#[tokio::test]
async fn identities_are_made_listed_and_brought_back() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start(dir.path());
    let seed = |doc: &VmDocument| doc.spec.as_ref().unwrap().identity.clone();

    let first = client.put_vm("demo", VM).await.unwrap();
    let all = client.identities("demo").await.unwrap();
    assert_eq!(all.brands, ["acme", "globex"]);
    assert_eq!(all.identities.len(), 1);
    assert_eq!(short(&all.identities[0]), (1, true, "initech"));
    assert!(!all.identities[0].running);

    // New numbers, the brand as it was. What is set by hand elsewhere is
    // the same as before, and the answer says so.
    let made = client.create_identity("demo", None).await.unwrap();
    assert_eq!(short(&made.identity), (2, true, "initech"));
    assert_eq!(made.previous, Some(1));
    assert_eq!(made.unchanged, ["net0 mac"]);
    assert!(made.warnings.is_empty(), "{:?}", made.warnings);
    let doc = client.get_vm("demo").await.unwrap();
    assert_ne!(seed(&doc).seed, seed(&first).seed);
    assert_eq!(seed(&doc).uuid, None);

    // Another brand, with what the plugin has to say about it.
    let made = client.create_identity("demo", Some("globex".into())).await;
    let made = made.unwrap();
    assert_eq!(short(&made.identity), (3, true, "globex"));
    assert_eq!(made.warnings, ["globex is loud"]);
    // It stays the brand until another one is asked for.
    let made = client.create_identity("demo", None).await.unwrap();
    assert_eq!(short(&made.identity), (4, true, "globex"));
    assert!(made.warnings.is_empty(), "{:?}", made.warnings);

    // A brand no plugin offers changes nothing.
    let before = client.get_vm("demo").await.unwrap();
    let e = client.create_identity("demo", Some("hp".into())).await;
    let (status, code, issues) = refused(e.unwrap_err());
    assert_eq!((status, code.as_str()), (422, "invalid_config"));
    assert_eq!(issues[0].path, "identity.brand");
    assert!(issues[0].message.contains("acme、globex"), "{issues:?}");
    let e = client.use_identity("demo", 9).await.unwrap_err();
    let (status, code, _) = refused(e);
    assert_eq!((status, code.as_str()), (404, "identity_not_found"));
    assert_eq!(client.get_vm("demo").await.unwrap(), before);

    // Back to the first: the same settings, so the same computer, brand
    // included.
    let back = client.use_identity("demo", 1).await.unwrap();
    assert_eq!(back.previous, Some(4));
    assert_eq!(back.identity, all.identities[0]);
    let doc = client.get_vm("demo").await.unwrap();
    assert_eq!(seed(&doc), seed(&first));
    // Once more is no change.
    let again = client.use_identity("demo", 1).await.unwrap();
    assert_eq!(again.previous, Some(1));
    assert!(again.unchanged.is_empty());
    assert_eq!(client.get_vm("demo").await.unwrap(), doc);

    let now = client.identities("demo").await.unwrap().identities;
    let now: Vec<_> = now.iter().map(short).collect();
    assert_eq!(
        now,
        [
            (1, true, "initech"),
            (2, false, "initech"),
            (3, false, "globex"),
            (4, false, "globex"),
        ]
    );
}

#[tokio::test]
async fn a_broken_plugin_keeps_the_identity_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _stop) = start(dir.path());
    let doc = client.put_vm("demo", VM).await.unwrap();
    let entry = dir.path().join("plugins/oem/oem.py");
    std::fs::write(
        &entry,
        "#!/usr/bin/env python3\nraise SystemExit(\"out of ink\")\n",
    )
    .unwrap();

    let all = client.identities("demo").await.unwrap().identities;
    assert_eq!(all[0].guest, None);
    let problem = all[0].problem.as_deref().unwrap();
    assert!(problem.contains("out of ink"), "{problem}");
    let e = client.create_identity("demo", None).await.unwrap_err();
    let (status, code, _) = refused(e);
    assert_eq!((status, code.as_str()), (422, "not_startable"));
    assert_eq!(client.get_vm("demo").await.unwrap(), doc);
}
