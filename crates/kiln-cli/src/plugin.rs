//! `kiln plugin …`: works on plugin directories directly, without kilnd.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::Subcommand;
use kiln_plugin::{Fixture, Plugin, Runner, Sandbox, Trust, run_fixture};

#[derive(Subcommand)]
pub enum PluginCommand {
    /// List installed plugins and whether kilnd would accept them.
    List {
        #[arg(long, env = "KILN_PLUGINS_DIR", default_value = kiln_plugin::DEFAULT_PLUGINS_DIR)]
        plugins_dir: PathBuf,
    },
    /// Install (or update) the plugin in DIR. Needs root for the default
    /// location: `sudo kiln plugin install DIR`.
    Install {
        dir: PathBuf,
        #[arg(long, env = "KILN_PLUGINS_DIR", default_value = kiln_plugin::DEFAULT_PLUGINS_DIR)]
        plugins_dir: PathBuf,
    },
    /// Print the exact JSON the plugin in DIR reads on stdin for a fixture,
    /// to feed it by hand: `kiln plugin input DIR --fixture F | DIR/entry`.
    Input {
        dir: PathBuf,
        /// A fixture directory (vm.toml, optional host.json).
        #[arg(long)]
        fixture: PathBuf,
    },
    /// Run the plugin in DIR against its test fixtures (`DIR/tests/<case>/`)
    /// in the same sandbox kilnd uses, and compare with `expect.json`.
    Test {
        dir: PathBuf,
        /// A fixture directory; repeatable. Default: every one under DIR/tests.
        #[arg(long)]
        fixture: Vec<PathBuf>,
        /// Write the results to `expect.json` instead of comparing.
        #[arg(long)]
        bless: bool,
    },
}

pub fn run(cmd: &PluginCommand, json: bool) -> anyhow::Result<ExitCode> {
    match cmd {
        PluginCommand::List { plugins_dir } => {
            let list = runner(plugins_dir).list();
            if json {
                let v: Vec<_> = list
                    .iter()
                    .map(|(name, r)| match r {
                        Ok(m) => serde_json::json!({"name": name, "manifest": m}),
                        Err(e) => serde_json::json!({"name": name, "error": e}),
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else if list.is_empty() {
                println!("no plugins in {}", plugins_dir.display());
            } else {
                for (name, r) in list {
                    match r {
                        Ok(m) => println!(
                            "{name:<20} {:<10} {}",
                            m.version,
                            m.description.unwrap_or_default()
                        ),
                        Err(e) => println!("{name:<20} BROKEN     {e}"),
                    }
                }
            }
        }
        PluginCommand::Install { dir, plugins_dir } => {
            let default = Path::new(kiln_plugin::DEFAULT_PLUGINS_DIR);
            if plugins_dir == default && !nix::unistd::geteuid().is_root() {
                bail!(
                    "installing into {} needs root: sudo kiln plugin install {}",
                    default.display(),
                    dir.display()
                );
            }
            let p = runner(plugins_dir)
                .install(dir)
                .map_err(anyhow::Error::msg)?;
            println!(
                "installed {} {} → {}",
                p.name(),
                p.manifest.version,
                p.dir.display()
            );
        }
        PluginCommand::Input { dir, fixture } => {
            let plugin = Plugin::open(dir, Trust::Development).map_err(anyhow::Error::msg)?;
            let f = Fixture::load(fixture).map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string_pretty(&f.input(&plugin))?);
        }
        PluginCommand::Test {
            dir,
            fixture,
            bless,
        } => return test(dir, fixture, *bless, json),
    }
    Ok(ExitCode::SUCCESS)
}

fn runner(plugins_dir: &Path) -> Runner {
    Runner {
        plugins_dir: plugins_dir.to_path_buf(),
        sandbox: sandbox(),
    }
}

/// As root, run plugins as the same dedicated user kilnd uses.
fn sandbox() -> Sandbox {
    let user = nix::unistd::User::from_name("kiln-plugin")
        .ok()
        .flatten()
        .map(|u| (u.uid.as_raw(), u.gid.as_raw()));
    Sandbox { user }
}

fn test(dir: &Path, fixtures: &[PathBuf], bless: bool, json: bool) -> anyhow::Result<ExitCode> {
    let plugin = Plugin::open(dir, Trust::Development).map_err(anyhow::Error::msg)?;
    let cases = if fixtures.is_empty() {
        let tests = plugin.dir.join("tests");
        let mut v: Vec<PathBuf> = std::fs::read_dir(&tests)
            .with_context(|| format!("no fixtures: {}", tests.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        v.sort();
        v
    } else {
        fixtures.to_vec()
    };
    if cases.is_empty() {
        bail!("no fixtures to run");
    }
    let sandbox = sandbox();
    let mut failed = 0;
    let mut results = Vec::new();
    for case in &cases {
        let r = run_fixture(&plugin, case, &sandbox, bless);
        let ok = r.passed();
        if !ok {
            failed += 1;
        }
        if json {
            results.push(serde_json::json!({
                "fixture": r.name,
                "passed": ok,
                "report": r.report.as_ref().ok(),
                "error": r.report.as_ref().err(),
                "expected": r.expected,
            }));
            continue;
        }
        match (&r.report, &r.expected) {
            (Ok(_), Some(_)) if ok => {
                println!("ok    {}{}", r.name, if bless { " (blessed)" } else { "" })
            }
            (Err(e), _) => println!("FAIL  {}: {e}", r.name),
            (Ok(_), None) => println!(
                "FAIL  {}: no expect.json (run with --bless to write one)",
                r.name
            ),
            (Ok(got), Some(want)) => {
                println!("FAIL  {}", r.name);
                println!(
                    "  expected: {}",
                    serde_json::to_string_pretty(want)?.replace('\n', "\n  ")
                );
                println!(
                    "  got:      {}",
                    serde_json::to_string_pretty(got)?.replace('\n', "\n  ")
                );
            }
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&results)?);
    } else {
        println!(
            "{} {}: {} passed, {failed} failed",
            plugin.name(),
            plugin.manifest.version,
            cases.len() - failed
        );
    }
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
