//! The plugin protocol and the rules for accepting a plugin's result.
//!
//! A plugin reads a [`PluginInput`] on stdin and writes a [`PluginOutput`]
//! on stdout: the whole plan, edited, plus warnings. Kilnd runs it (see the
//! `kiln-plugin` crate); [`merge_plugin_output`] decides what of the edited
//! plan is accepted. It compares the result with the plan the plugin was
//! given, so plugins never have to tag what they changed:
//!
//! - QEMU arguments may be added, changed and removed, except the ones
//!   kilnd needs to manage the VM ([`PROTECTED_ARGS`], [`FORBIDDEN_FLAGS`]).
//! - Host changes may be added, changed and removed; their kinds are the
//!   ones Kiln knows, which deserialization already enforces.
//! - Every other part of the plan (placement, identity, files to prepare,
//!   helpers, the QEMU binary) must come back unchanged. Notes are kilnd's:
//!   the plugin's warnings are added to them, edits to them are ignored.
//! - A file path a plugin puts into an argument must point into that
//!   plugin's own `assets/` directory; the caller resolves and checks it.
//!
//! Whatever a plugin added or changed gets `plugin:<name>` in its source.

use std::collections::{BTreeMap, BTreeSet};

use kiln_hostinfo::HostInfo;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::qemu::{Arg, Opt, Opts};
use crate::{HostChangeEntry, Level, Note, PLAN_VERSION, Plan};

// The rules below are the defaults for plugin output only; arguments a user
// writes in `[qemu] extra_args` are not checked. docs/PLUGINS.md, section
// 「插件限制与如何修改」, explains each one and how to lift it.

/// Arguments kilnd relies on, with why. A plugin must return them unchanged.
pub const PROTECTED_ARGS: &[(&str, &str)] = &[
    ("name", "线程命名依赖它，kilnd 按线程名绑核"),
    ("S", "kilnd 要在 vCPU 运行前绑核，必须暂停启动"),
    ("nodefaults", "去掉 QEMU 默认设备，设备布局才可预测"),
    ("no-user-config", "不读取宿主机上的 QEMU 默认配置文件"),
    ("qmp", "kilnd 控制虚拟机的唯一通道"),
    ("vnc", "kilnd 和网页控制台使用的画面通道"),
    (
        "sandbox",
        "QEMU 的 seccomp 沙箱；要关只能在 host.toml 里关（[qemu] sandbox = false）",
    ),
];

/// Flags a plugin may not use, with why.
pub const FORBIDDEN_FLAGS: &[(&str, &str)] = &[
    ("-qmp", "会多开一条控制通道，绕过 kilnd"),
    ("-monitor", "会多开一条控制通道，绕过 kilnd"),
    ("-mon", "会多开一条控制通道，绕过 kilnd"),
    (
        "-daemonize",
        "QEMU 会脱离 kilnd 的跟踪，停止时无法还原宿主机改动",
    ),
    ("-pidfile", "能让 QEMU 写任意文件"),
    ("-runas", "会改变 QEMU 的运行身份"),
    ("-run-with", "会改变 QEMU 的运行身份或根目录"),
    ("-chroot", "会改变 QEMU 的根目录"),
    ("-sandbox", "能关闭 QEMU 的 seccomp 沙箱"),
    ("-plugin", "能让 QEMU 加载任意代码"),
    ("-readconfig", "能从文件读入参数，绕过这里的检查"),
    ("-writeconfig", "能让 QEMU 写任意文件"),
    ("-set", "能改写任何已有参数（包括受保护的），绕过这里的检查"),
    ("-S", "启动流程依赖它，由 kilnd 管理"),
    ("-name", "启动流程依赖它，由 kilnd 管理"),
    ("-incoming", "会让虚拟机等待迁移数据而不是正常启动"),
];

/// Option keys whose values are file paths.
pub const PATH_KEYS: &[&str] = &[
    "file",
    "filename",
    "romfile",
    "path",
    "dir",
    "mem-path",
    "kernel",
    "initrd",
    "dtb",
    "logfile",
    "script",
    "downscript",
    "helper",
    "events",
    "smb",
    "tftp",
    "bootfile",
];

/// Flags whose bare value is a file path.
pub const PATH_FLAGS: &[&str] = &[
    "-kernel",
    "-initrd",
    "-dtb",
    "-bios",
    "-L",
    "-D",
    "-mem-path",
    "-option-rom",
    "-hda",
    "-hdb",
    "-hdc",
    "-hdd",
    "-cdrom",
    "-fda",
    "-fdb",
    "-pflash",
    "-mtdblock",
    "-sd",
];

/// Identifies the plugin to itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
}

/// What a plugin reads on stdin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginInput {
    /// Format version of `plan`.
    pub plan_version: u32,
    pub plugin: PluginInfo,
    /// The plugin's `config` table from the VM configuration, if any.
    #[schema(value_type = Option<Object>)]
    pub config: Option<serde_json::Value>,
    /// Facts about the host, read-only.
    pub host: HostInfo,
    /// The plan so far, as Kiln and earlier plugins left it.
    pub plan: Plan,
    /// Absolute path of the plugin's `assets/` directory, if it has one.
    pub assets_dir: Option<String>,
}

/// What a plugin writes on stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginOutput {
    /// The whole plan, edited.
    pub plan: Plan,
    /// Shown to the user as warnings; they do not stop the VM.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Checks a plugin's result against the plan it was given and returns the
/// accepted plan.
///
/// `resolve_path` is called for every file path the plugin added or
/// changed; it returns the path to use (normally the canonical one) or why
/// the path is not allowed.
pub fn merge_plugin_output(
    before: &Plan,
    output: PluginOutput,
    plugin: &str,
    resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Plan, String> {
    let source = format!("plugin:{plugin}");
    let mut after = output.plan;
    if after.plan_version != PLAN_VERSION {
        return Err(format!(
            "返回的计划格式是 v{}，Kiln 使用 v{PLAN_VERSION}",
            after.plan_version
        ));
    }

    // Parts that are not the plugin's to change.
    let fixed: [(&str, bool); 8] = [
        ("vm", after.vm == before.vm),
        ("placement", after.placement == before.placement),
        ("identity", after.identity == before.identity),
        ("prepare", after.prepare == before.prepare),
        ("helpers", after.helpers == before.helpers),
        ("plugins", after.plugins == before.plugins),
        ("qemu.binary", after.qemu.binary == before.qemu.binary),
        ("qemu.timezone", after.qemu.timezone == before.qemu.timezone),
    ];
    if let Some((field, _)) = fixed.iter().find(|(_, same)| !same) {
        return Err(format!("插件不能修改 {field}"));
    }

    let mut removed = Vec::new();
    let mut overrode = Vec::new();
    after.qemu.args = merge_args(
        &before.qemu.args,
        after.qemu.args,
        &source,
        resolve_path,
        &mut removed,
        &mut overrode,
    )?;
    after.host_changes = merge_host_changes(
        &before.host_changes,
        after.host_changes,
        &source,
        &mut removed,
    )?;

    let mut notes = before.notes.clone();
    for w in output.warnings {
        notes.push(Note {
            level: Level::Warn,
            code: "plugin.warning".into(),
            message: w,
            source: source.clone(),
        });
    }
    // The user's edits come before plugins; say when a plugin undid one.
    for message in overrode {
        notes.push(Note {
            level: Level::Warn,
            code: "plugin.overrode_edit".into(),
            message: format!("插件 {plugin} {message}"),
            source: source.clone(),
        });
    }
    if !removed.is_empty() {
        notes.push(Note {
            level: Level::Info,
            code: "plugin.removed".into(),
            message: format!("插件 {plugin} 删除了：{}", removed.join("、")),
            source: source.clone(),
        });
    }
    after.notes = notes;
    after.refresh();
    Ok(after)
}

fn merge_args(
    before: &[Arg],
    after: Vec<Arg>,
    source: &str,
    resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
    removed: &mut Vec<String>,
    overrode: &mut Vec<String>,
) -> Result<Vec<Arg>, String> {
    let old: BTreeMap<&str, &Arg> = before.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(after.len());
    for mut a in after {
        if a.id.is_empty() || !seen.insert(a.id.clone()) {
            return Err(format!("参数 ID「{}」为空或重复", a.id));
        }
        if !a.flag.starts_with('-') || a.flag.len() < 2 || a.flag.contains(char::is_whitespace) {
            return Err(format!("「{}」不是 QEMU 选项", a.flag));
        }
        match old.get(a.id.as_str()) {
            // Compared as QEMU reads them: Kiln may build an option list
            // differently from how its text parses back, with the same meaning.
            Some(prev)
                if prev.flag == a.flag && normalized(&prev.value) == normalized(&a.value) =>
            {
                a.value = prev.value.clone();
                a.source = prev.source.clone();
            }
            Some(prev) => {
                if let Some((_, why)) = PROTECTED_ARGS.iter().find(|(id, _)| *id == a.id) {
                    return Err(format!("参数 {} 由 Kiln 管理，插件不能修改（{why}）", a.id));
                }
                check_json(&a)?;
                if prev.flag != a.flag {
                    check_flag(&a.flag)?;
                }
                let known: BTreeSet<(Option<String>, String)> = normalized(&prev.value)
                    .into_iter()
                    .flat_map(|v| v.0)
                    .map(|o| (o.key, o.value))
                    .collect();
                resolve_new_paths(&a.flag, &mut a.value, &known, resolve_path)?;
                if crate::edits::user_touched(&prev.source) {
                    overrode.push(format!(
                        "把你改的参数 {} 从「{}」改成了「{}」",
                        a.id,
                        shown(prev),
                        shown(&a)
                    ));
                }
                a.source = tagged(&prev.source, source);
            }
            None => {
                check_flag(&a.flag)?;
                check_json(&a)?;
                resolve_new_paths(&a.flag, &mut a.value, &BTreeSet::new(), resolve_path)?;
                a.source = source.to_string();
            }
        }
        out.push(a);
    }
    for (id, why) in PROTECTED_ARGS {
        if old.contains_key(id) && !seen.contains(*id) {
            return Err(format!("参数 {id} 由 Kiln 管理，插件不能删除（{why}）"));
        }
    }
    for a in before.iter().filter(|a| !seen.contains(&a.id)) {
        if crate::edits::user_touched(&a.source) {
            overrode.push(format!("删掉了你改过的参数 {}（{}）", a.id, shown(a)));
        }
        removed.push(format!("参数 {}", a.id));
    }
    Ok(out)
}

/// An argument as on the command line, e.g. `-cpu host,…`.
fn shown(a: &Arg) -> String {
    match &a.value {
        Some(v) => format!("{} {v}", a.flag),
        None => a.flag.clone(),
    }
}

fn merge_host_changes(
    before: &[HostChangeEntry],
    after: Vec<HostChangeEntry>,
    source: &str,
    removed: &mut Vec<String>,
) -> Result<Vec<HostChangeEntry>, String> {
    let old: BTreeMap<&str, &HostChangeEntry> = before.iter().map(|h| (h.id.as_str(), h)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(after.len());
    for mut h in after {
        if h.id.is_empty() || !seen.insert(h.id.clone()) {
            return Err(format!("宿主机改动 ID「{}」为空或重复", h.id));
        }
        h.source = match old.get(h.id.as_str()) {
            Some(prev) if prev.change == h.change => prev.source.clone(),
            Some(prev) => tagged(&prev.source, source),
            None => source.to_string(),
        };
        out.push(h);
    }
    removed.extend(
        before
            .iter()
            .filter(|h| !seen.contains(&h.id))
            .map(|h| format!("宿主机改动 {}", h.id)),
    );
    Ok(out)
}

/// The option list as QEMU would read its rendered text.
fn normalized(v: &Option<Opts>) -> Option<Opts> {
    v.as_ref().map(|o| Opts::parse(&o.to_string()))
}

fn check_flag(flag: &str) -> Result<(), String> {
    match FORBIDDEN_FLAGS.iter().find(|(f, _)| *f == flag) {
        Some((_, why)) => Err(format!("插件不能使用 {flag}（{why}）")),
        None => Ok(()),
    }
}

/// QEMU also takes `-device {...}` style JSON, which the path checks below
/// cannot see into.
fn check_json(a: &Arg) -> Result<(), String> {
    match &a.value {
        Some(v) if v.to_string().trim_start().starts_with('{') => Err(format!(
            "参数 {} 用了 JSON 形式，插件只能用 key=value 形式",
            a.id
        )),
        _ => Ok(()),
    }
}

/// `kiln` + `plugin:a` → `kiln+plugin:a`; never the same plugin twice.
fn tagged(prev: &str, source: &str) -> String {
    if prev.split('+').any(|s| s == source) {
        prev.to_string()
    } else {
        format!("{prev}+{source}")
    }
}

/// Resolves every option in `value` that is a file path and was not in
/// `known` (the argument's options before the plugin ran). A value is a
/// path when it starts with `/`, contains one after a `:` (`file:/x`,
/// `cmd:/bin/sh`, `unix:/x`), or belongs to a [`PATH_KEYS`] key or a
/// [`PATH_FLAGS`] flag.
fn resolve_new_paths(
    flag: &str,
    value: &mut Option<Opts>,
    known: &BTreeSet<(Option<String>, String)>,
    resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<(), String> {
    let Some(opts) = value else { return Ok(()) };
    for (i, Opt { key, value }) in opts.0.iter_mut().enumerate() {
        if known.contains(&(key.clone(), value.clone())) {
            continue;
        }
        let at = if value.starts_with('/') {
            Some(0)
        } else if let Some(p) = value.find(":/") {
            Some(p + 1)
        } else {
            let path_like = match key.as_deref() {
                Some(k) => {
                    PATH_KEYS.contains(&k)
                        && !(matches!(k, "script" | "downscript") && value == "no")
                }
                None => i == 0 && PATH_FLAGS.contains(&flag),
            };
            path_like.then_some(0)
        };
        if let Some(at) = at {
            let resolved =
                resolve_path(&value[at..]).map_err(|e| format!("{flag} 里的路径 {value}：{e}"))?;
            value.replace_range(at.., &resolved);
        }
    }
    Ok(())
}

/// Which side of the protocol a schema describes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SchemaSide {
    /// What a plugin reads ([`PluginInput`]).
    Input,
    /// What a plugin writes ([`PluginOutput`]).
    Output,
}

/// A standalone JSON Schema (draft 2020-12) for one side of the plugin
/// protocol, for plugin authors to validate against. Generated into
/// `api/plugin-{input,output}.v<N>.schema.json` by `cargo xtask codegen`.
pub fn plugin_json_schema(side: SchemaSide) -> String {
    use utoipa::OpenApi;

    #[derive(OpenApi)]
    #[openapi(components(schemas(PluginInput, PluginOutput)))]
    struct Doc;

    let schemas = Doc::openapi().components.expect("components").schemas;
    let mut defs = serde_json::to_value(schemas).expect("serializable");
    rewrite_refs(&mut defs);
    let (root, title) = match side {
        SchemaSide::Input => ("PluginInput", "Kiln plan plugin input (stdin)"),
        SchemaSide::Output => ("PluginOutput", "Kiln plan plugin output (stdout)"),
    };
    let doc = serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": format!("{title}, plan_version {PLAN_VERSION}"),
        "$ref": format!("#/$defs/{root}"),
        "$defs": defs,
    });
    serde_json::to_string_pretty(&doc).expect("serializable") + "\n"
}

/// `#/components/schemas/X` (OpenAPI) → `#/$defs/X` (JSON Schema).
fn rewrite_refs(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if k == "$ref"
                    && let Some(s) = val.as_str()
                    && let Some(name) = s.strip_prefix("#/components/schemas/")
                {
                    *val = serde_json::Value::String(format!("#/$defs/{name}"));
                } else {
                    rewrite_refs(val);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(rewrite_refs),
        _ => {}
    }
}
