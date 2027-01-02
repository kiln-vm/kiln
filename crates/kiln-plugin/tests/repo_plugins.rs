//! The plugins kept in this repository (`plugins/<name>/`): every fixture
//! passes, and an installed copy runs the way kilnd runs it.

use std::path::{Path, PathBuf};

use kiln_hostinfo::HostInfo;
use kiln_plan::PlanContext;
use kiln_plugin::{PLUGIN_FAILED, Plugin, Runner, Sandbox, Trust, UNKNOWN_BRAND, run_fixture};

fn plugins_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v
}

/// `plugins/<name>/`: plugins kept in the repository (not the examples).
fn repo_plugins() -> Vec<PathBuf> {
    subdirs(&plugins_root())
        .into_iter()
        .filter(|p| !p.ends_with("examples"))
        .collect()
}

fn check_fixtures(plugin: &Plugin, fixtures_of: &Path) {
    let cases = subdirs(&fixtures_of.join("tests"));
    assert!(
        !cases.is_empty(),
        "{} has no fixtures",
        fixtures_of.display()
    );
    for case in cases {
        let r = run_fixture(plugin, &case, &Sandbox::default(), false);
        assert!(r.passed(), "{} / {}: {:#?}", plugin.name(), r.name, r);
    }
}

/// Whether a tool an example needs is installed; without it the example
/// is skipped, unless KILN_REQUIRE_EXAMPLES is set (as in CI).
fn have(tool: &str, check: &[&str]) -> bool {
    let ok = std::process::Command::new(tool)
        .args(check)
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        assert!(
            std::env::var_os("KILN_REQUIRE_EXAMPLES").is_none(),
            "{tool} is required for the plugin examples"
        );
        eprintln!("skipped: {tool} is not installed");
    }
    ok
}

#[test]
fn every_fixture_passes() {
    let plugins = repo_plugins();
    assert!(!plugins.is_empty());
    for dir in plugins {
        let plugin = Plugin::open(&dir, Trust::Development).unwrap();
        check_fixtures(&plugin, &dir);
    }
}

/// The minimal plugins in other languages (`plugins/examples/`), so the
/// code shown in docs/PLUGINS.md keeps working.
#[test]
fn examples_pass() {
    for dir in subdirs(&plugins_root().join("examples")) {
        let name = dir.file_name().unwrap().to_str().unwrap().to_string();
        match name.as_str() {
            // A workspace member with its own test (tests/fixtures.rs).
            "oem-strings-rust" => assert!(dir.join("Cargo.toml").exists()),
            "oem-strings-jq" => {
                if have("jq", &["--version"]) {
                    check_fixtures(&Plugin::open(&dir, Trust::Development).unwrap(), &dir);
                }
            }
            "oem-strings-go" => {
                if have("go", &["version"]) {
                    let tmp = tempfile::tempdir().unwrap();
                    let build = tmp.path().join(&name);
                    std::fs::create_dir(&build).unwrap();
                    for f in ["go.mod", "main.go", "plugin.toml"] {
                        std::fs::copy(dir.join(f), build.join(f)).unwrap();
                    }
                    let status = std::process::Command::new("go")
                        .args(["build", "-buildvcs=false", "-o", &name, "."])
                        .current_dir(&build)
                        .status()
                        .unwrap();
                    assert!(status.success(), "go build failed");
                    check_fixtures(&Plugin::open(&build, Trust::Development).unwrap(), &dir);
                }
            }
            other => panic!("plugins/examples/{other}: add how to test it here"),
        }
    }
}

#[test]
fn plugins_must_be_deterministic() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("moody");
    std::fs::create_dir_all(root.join("tests/one")).unwrap();
    std::fs::write(
        root.join("plugin.toml"),
        "name = \"moody\"\nversion = \"1\"\nplan_version = 2\nentry = \"run\"\n",
    )
    .unwrap();
    // Echoes the plan back with a warning that differs on every run.
    std::fs::write(
        root.join("run"),
        "#!/bin/sh\nprintf '{\"plan\":%s,\"warnings\":[\"%s\"]}' \"$(jq -c .plan)\" \"$$\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("tests/one/vm.toml"),
        "schema = 1\nname = \"m\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n",
    )
    .unwrap();
    if !have("jq", &["--version"]) {
        return;
    }
    let p = Plugin::open(&root, Trust::Development).unwrap();
    let r = run_fixture(&p, &root.join("tests/one"), &Sandbox::default(), false);
    assert!(r.report.unwrap_err().contains("必须是确定的"));
}

#[test]
fn installed_plugins_run_like_kilnd_runs_them() {
    let dir = tempfile::tempdir().unwrap();
    let plugins_dir = dir.path().join("plugins");
    let runner = Runner {
        plugins_dir: plugins_dir.clone(),
        sandbox: Sandbox::default(),
    };
    let src = repo_plugins()
        .into_iter()
        .find(|p| p.ends_with("asset-tag"))
        .unwrap();
    let installed = runner.install(&src).unwrap();
    assert_eq!(
        installed.dir,
        plugins_dir.join("asset-tag").canonicalize().unwrap()
    );
    // Reinstalling replaces it in place.
    runner.install(&src).unwrap();
    assert_eq!(runner.list().len(), 1);
    assert!(runner.list()[0].1.is_ok());

    let text = std::fs::read_to_string(src.join("tests/chassis/vm.toml")).unwrap();
    let spec = kiln_spec::parse(&text).unwrap();
    let host = HostInfo::default();
    let mut plan = kiln_plan::plan(&spec, &host, &PlanContext::default());
    runner.apply_all(&spec, &host, &mut plan);
    let arg = plan.arg("smbios-type3").unwrap();
    assert_eq!(arg.source.to_string(), "kiln+plugin:asset-tag");
    assert!(
        plan.command_line()
            .iter()
            .any(|a| a.ends_with("asset=LINE3,,PLC-07")),
        "{:?}",
        plan.notes
    );

    // A file someone else may write is refused, and the plan says why.
    use std::os::unix::fs::PermissionsExt;
    let entry = plugins_dir.join("asset-tag/asset-tag.py");
    std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o777)).unwrap();
    let mut plan = kiln_plan::plan(&spec, &host, &PlanContext::default());
    runner.apply_all(&spec, &host, &mut plan);
    assert!(!plan.ok);
    let note = plan.notes.last().unwrap();
    assert_eq!(note.code, "plugin.failed");
    assert!(
        note.message.contains("可被其他用户写入"),
        "{}",
        note.message
    );

    // A plugin that is not installed.
    let mut spec2 = spec.clone();
    spec2.plugins[0].name = "missing".into();
    let mut plan = kiln_plan::plan(&spec2, &host, &PlanContext::default());
    runner.apply_all(&spec2, &host, &mut plan);
    assert!(plan.notes.last().unwrap().message.contains("没有安装"));
}

#[test]
fn the_brand_must_be_one_a_plugin_offers() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let runner = Runner {
        plugins_dir: dir.path().join("plugins"),
        sandbox: Sandbox::default(),
    };
    // Hands the plan back as it is.
    let install = |name: &str, more: &str| {
        let src = dir.path().join("src").join(name);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("plugin.toml"),
            format!(
                "name = \"{name}\"\nversion = \"1\"\nplan_version = 2\nentry = \"run\"\n{more}"
            ),
        )
        .unwrap();
        let entry = src.join("run");
        std::fs::write(
            &entry,
            "#!/usr/bin/env python3\nimport json, sys\njson.dump({\"plan\": json.load(sys.stdin)[\"plan\"]}, sys.stdout)\n",
        )
        .unwrap();
        std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o755)).unwrap();
        runner.install(&src).unwrap();
    };
    install("oem", "brands = [\"acme\", \"globex\"]\n");
    install("plain", "");

    let run = |brand: &str, plugins: &[&str], skip: &[&str]| {
        let mut text = format!(
            "schema = 2\nname = \"b\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n[identity]\nbrand = \"{brand}\"\n"
        );
        for p in plugins {
            text += &format!("[[plugin]]\nname = \"{p}\"\n");
        }
        let spec = kiln_spec::parse(&text).unwrap();
        let host = HostInfo::default();
        let mut plan = kiln_plan::plan(&spec, &host, &PlanContext::default());
        let skip: Vec<String> = skip.iter().map(|s| s.to_string()).collect();
        kiln_plan::skip_plugins(&mut plan, &skip);
        runner.apply_all(&spec, &host, &mut plan);
        let about = |code: &str| {
            let mut found = plan.notes.iter().filter(|n| n.code == code);
            found.next().map(|n| n.message.clone())
        };
        (about(UNKNOWN_BRAND), about(PLUGIN_FAILED))
    };
    assert_eq!(run("globex", &["plain", "oem"], &[]), (None, None));
    // The answer names the brands there are.
    let (unknown, failed) = run("hp", &["plain", "oem"], &[]);
    assert!(unknown.unwrap().contains("acme、globex"));
    assert_eq!(failed, None);
    let (unknown, _) = run("acme", &["plain"], &[]);
    assert!(unknown.unwrap().contains("没有提供品牌的插件"));
    // Leaving the plugin out must still start the VM.
    assert_eq!(run("acme", &["oem"], &["oem"]), (None, None));
    // A plugin that cannot be opened is what is wrong, not the brand.
    let (unknown, failed) = run("acme", &["oem", "missing"], &[]);
    assert_eq!(unknown, None);
    assert!(failed.unwrap().contains("没有安装"));
}

#[test]
fn assets_must_stay_inside_the_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("demo");
    std::fs::create_dir_all(root.join("assets/sub")).unwrap();
    std::fs::write(
        root.join("plugin.toml"),
        "name = \"demo\"\nversion = \"1\"\nplan_version = 2\nentry = \"run\"\n",
    )
    .unwrap();
    std::fs::write(root.join("run"), "#!/bin/sh\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("assets/sub/t.aml"), "x").unwrap();
    std::fs::write(dir.path().join("secret"), "x").unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret"), root.join("assets/link")).unwrap();

    let p = Plugin::open(&root, Trust::Development).unwrap();
    let assets = root.join("assets").canonicalize().unwrap();
    let ok = p
        .resolve_asset(&format!("{}/sub/../sub/t.aml", assets.display()))
        .unwrap();
    assert_eq!(ok, assets.join("sub/t.aml").display().to_string());
    for bad in [
        format!("{}/../plugin.toml", assets.display()),
        format!("{}/link", assets.display()),
        "/etc/passwd".to_string(),
        "sub/t.aml".to_string(),
        format!("{}/nope", assets.display()),
    ] {
        assert!(p.resolve_asset(&bad).is_err(), "{bad}");
    }
    // Installed plugins may not contain symlinks at all.
    assert!(
        Plugin::open(&root, Trust::Installed)
            .unwrap_err()
            .contains("符号链接")
    );
}

/// The appendix of docs/PLUGINS.md shows the example code verbatim.
#[test]
fn docs_show_the_example_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let docs = std::fs::read_to_string(root.join("docs/PLUGINS.md")).unwrap();
    for file in [
        "plugins/asset-tag/plugin.toml",
        "plugins/asset-tag/asset-tag.py",
        "plugins/examples/oem-strings-rust/Cargo.toml",
        "plugins/examples/oem-strings-rust/src/main.rs",
        "plugins/examples/oem-strings-go/go.mod",
        "plugins/examples/oem-strings-go/main.go",
        "plugins/examples/oem-strings-jq/plugin.toml",
        "plugins/examples/oem-strings-jq/oem-strings.sh",
    ] {
        let code = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(
            docs.contains(&format!("\n{code}```")),
            "docs/PLUGINS.md does not show the current {file}; paste it into the appendix"
        );
    }
}

/// Every file and symbol in the code index of docs/PLUGINS.md §8.1 exists:
/// `name()` must be defined as a function in that file, any other name must
/// appear in it as a whole word.
#[test]
fn docs_name_real_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let docs = std::fs::read_to_string(root.join("docs/PLUGINS.md")).unwrap();
    let table = docs
        .split("<!-- code-refs:start -->")
        .nth(1)
        .and_then(|rest| rest.split("<!-- code-refs:end -->").next())
        .expect("docs/PLUGINS.md has no code-refs table");
    let ticked = |cell: &str| -> Vec<String> {
        cell.split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect()
    };
    let word = |text: &str, name: &str| {
        text.match_indices(name).any(|(i, _)| {
            let ident = |c: char| c.is_alphanumeric() || c == '_';
            !text[..i].ends_with(ident) && !text[i + name.len()..].starts_with(ident)
        })
    };
    let mut checked = 0;
    for row in table.lines().filter(|l| l.starts_with('|')).skip(2) {
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        let files = ticked(cells[3]);
        let [file] = &files[..] else {
            panic!("row needs exactly one file: {row}");
        };
        let code = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|e| panic!("docs/PLUGINS.md names {file}: {e}"));
        for symbol in ticked(cells[4]) {
            let found = match symbol.strip_suffix("()") {
                Some(f) => {
                    let name = f.rsplit("::").next().unwrap();
                    word(&code, &format!("fn {name}"))
                }
                None => word(&code, &symbol),
            };
            assert!(found, "docs/PLUGINS.md §8.1: {symbol} is not in {file}");
            checked += 1;
        }
    }
    assert!(checked > 30, "only {checked} symbols checked");
}
