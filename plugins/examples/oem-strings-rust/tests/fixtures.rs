//! Runs this example's fixtures the way `kiln plugin test` does, with the
//! binary cargo just built copied into a scratch plugin directory.

use std::path::Path;

use kiln_plugin::{Plugin, Sandbox, Trust, run_fixture};

#[test]
fn fixtures_pass() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("oem-strings-rust");
    std::fs::create_dir(&dir).unwrap();
    std::fs::copy(src.join("plugin.toml"), dir.join("plugin.toml")).unwrap();
    std::fs::copy(
        env!("CARGO_BIN_EXE_oem-strings-rust"),
        dir.join("oem-strings-rust"),
    )
    .unwrap();

    let plugin = Plugin::open(&dir, Trust::Development).unwrap();
    let mut cases: Vec<_> = std::fs::read_dir(src.join("tests"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    assert_eq!(cases.len(), 3);
    for case in cases {
        let r = run_fixture(&plugin, &case, &Sandbox::default(), false);
        assert!(r.passed(), "{}: {r:#?}", r.name);
    }
}
