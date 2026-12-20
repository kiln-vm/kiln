//! What a plugin changed in a plan, and fixture tests built on that.
//!
//! A fixture is a directory `tests/<case>/` in the plugin with:
//!
//! - `vm.toml`: a VM configuration (its `[[plugin]]` entry for this plugin,
//!   if any, supplies `config`);
//! - `host.json` (optional): host facts, as `kiln host --json` prints them;
//!   an empty host when missing;
//! - `expect.json`: the expected [`Report`]. `--bless` writes it.

use std::path::Path;

use kiln_hostinfo::HostInfo;
use kiln_plan::{HostChange, Level, Plan, PlanContext, Resource};

use serde::{Deserialize, Serialize};

use crate::{Plugin, Sandbox};

/// The difference a plugin made, in a form stable across machines: paths
/// into the plugin's assets read `$ASSETS/...`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// Set when the plugin's result was refused; then nothing else is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Files the plugin added, as `id: path`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<ArgDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_changes: Vec<HostChangeDiff>,
    /// Notes the plugin's run added, as `level code: message`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// One QEMU argument added (`before` empty), removed (`after` empty) or
/// changed, rendered as `-flag value`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgDiff {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostChangeDiff {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<HostChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<HostChange>,
}

impl Report {
    pub fn between(before: &Plan, after: &Plan, assets: Option<&Path>) -> Report {
        let assets = assets.map(|a| a.display().to_string());
        let render = |p: &Plan, id: &str| {
            p.arg(id).map(|a| {
                let s = match &a.value {
                    Some(v) => format!("{} {v}", a.flag),
                    None => a.flag.to_string(),
                };
                match &assets {
                    Some(dir) => s.replace(dir.as_str(), "$ASSETS"),
                    None => s,
                }
            })
        };
        let mut ids: Vec<&str> = after.qemu.args.iter().map(|a| a.id.as_str()).collect();
        ids.extend(
            before
                .qemu
                .args
                .iter()
                .map(|a| a.id.as_str())
                .filter(|id| after.arg(id).is_none()),
        );
        let args = ids
            .into_iter()
            .filter_map(|id| {
                let (b, a) = (render(before, id), render(after, id));
                (b != a).then(|| ArgDiff {
                    id: id.to_string(),
                    before: b,
                    after: a,
                })
            })
            .collect();

        let mut hids: Vec<&str> = after.host_changes.iter().map(|h| h.id.as_str()).collect();
        hids.extend(
            before
                .host_changes
                .iter()
                .map(|h| h.id.as_str())
                .filter(|id| after.host_change(id).is_none()),
        );
        let host_changes = hids
            .into_iter()
            .filter_map(|id| {
                let (b, a) = (before.host_change(id), after.host_change(id));
                (b != a).then(|| HostChangeDiff {
                    id: id.to_string(),
                    before: b.cloned(),
                    after: a.cloned(),
                })
            })
            .collect();

        let files = after
            .resources
            .iter()
            .filter(|r| before.resource(r.id()).is_none())
            .filter_map(|r| match r {
                Resource::File { id, path } => Some(match &assets {
                    Some(dir) => format!("{id}: {}", path.replace(dir.as_str(), "$ASSETS")),
                    None => format!("{id}: {path}"),
                }),
                _ => None,
            })
            .collect();
        let notes = after
            .notes
            .iter()
            .filter(|n| !before.notes.contains(n) && n.code != "plugin.sandbox")
            .map(|n| {
                let level = match n.level {
                    Level::Info => "info",
                    Level::Warn => "warn",
                    Level::Error => "error",
                };
                format!("{level} {}: {}", n.code, n.message)
            })
            .collect();
        Report {
            error: None,
            files,
            args,
            host_changes,
            notes,
        }
    }
}

/// The outcome of one fixture.
#[derive(Debug)]
pub struct FixtureResult {
    pub name: String,
    /// What the plugin did, or why the fixture could not run at all.
    pub report: Result<Report, String>,
    /// `expect.json`, when there is one.
    pub expected: Option<Report>,
}

impl FixtureResult {
    pub fn passed(&self) -> bool {
        matches!((&self.report, &self.expected), (Ok(r), Some(e)) if r == e)
    }
}

/// Runs `plugin` on the fixture in `case`. With `bless`, writes the report
/// to `expect.json` instead of comparing.
pub fn run_fixture(plugin: &Plugin, case: &Path, sandbox: &Sandbox, bless: bool) -> FixtureResult {
    let name = case
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let report = fixture_report(plugin, case, sandbox);
    let expect_path = case.join("expect.json");
    if bless && let Ok(r) = &report {
        let text = serde_json::to_string_pretty(r).expect("serializable") + "\n";
        if let Err(e) = std::fs::write(&expect_path, text) {
            return FixtureResult {
                name,
                report: Err(format!("写入 expect.json 失败：{e}")),
                expected: None,
            };
        }
    }
    let expected = match std::fs::read_to_string(&expect_path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(e) => Some(e),
            Err(e) => {
                return FixtureResult {
                    name,
                    report: Err(format!("expect.json 格式错误：{e}")),
                    expected: None,
                };
            }
        },
        Err(_) => None,
    };
    FixtureResult {
        name,
        report,
        expected,
    }
}

/// A fixture's inputs: the configuration, host and the plan Kiln makes
/// from them (with the default daemon paths).
#[derive(Debug, Clone)]
pub struct Fixture {
    pub spec: kiln_spec::VmSpec,
    pub host: HostInfo,
    pub plan: Plan,
}

impl Fixture {
    pub fn load(case: &Path) -> Result<Fixture, String> {
        let text =
            std::fs::read_to_string(case.join("vm.toml")).map_err(|e| format!("vm.toml：{e}"))?;
        let spec = kiln_spec::parse(&text).map_err(|e| {
            let issues: Vec<String> = e
                .issues
                .iter()
                .map(|i| format!("{}：{}", i.path, i.message))
                .collect();
            format!("vm.toml 无效：{}", issues.join("；"))
        })?;
        let host: HostInfo = match std::fs::read_to_string(case.join("host.json")) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("host.json：{e}"))?,
            Err(_) => HostInfo::default(),
        };
        let plan = kiln_plan::plan(&spec, &host, &PlanContext::default());
        Ok(Fixture { spec, host, plan })
    }

    /// The `config` this fixture gives `plugin`.
    pub fn config(&self, plugin: &str) -> Option<&serde_json::Value> {
        self.spec
            .plugins
            .iter()
            .find(|p| p.name == plugin)
            .and_then(|p| p.config.as_ref())
    }

    /// What `plugin` reads on stdin for this fixture.
    pub fn input(&self, plugin: &Plugin) -> kiln_plan::PluginInput {
        plugin.input(self.config(plugin.name()), &self.host, &self.plan)
    }
}

/// Runs the plugin twice: a plugin must give the same result for the same
/// input (no clocks, random numbers or outside state).
fn fixture_report(plugin: &Plugin, case: &Path, sandbox: &Sandbox) -> Result<Report, String> {
    let f = Fixture::load(case)?;
    let once = || one_report(plugin, &f, sandbox);
    let first = once();
    if once() != first {
        return Err(
            "同样的输入两次得到不同结果：插件必须是确定的，不能依赖时间、随机数或外部状态".into(),
        );
    }
    Ok(first)
}

fn one_report(plugin: &Plugin, f: &Fixture, sandbox: &Sandbox) -> Report {
    match plugin.apply(f.config(plugin.name()), &f.host, &f.plan, sandbox) {
        Ok(after) => Report::between(&f.plan, &after, plugin.assets.as_deref()),
        Err(e) => Report {
            error: Some(match &plugin.assets {
                Some(dir) => e.replace(&dir.display().to_string(), "$ASSETS"),
                None => e,
            }),
            ..Report::default()
        },
    }
}
