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
//! - Resources: a plugin may add `file` resources, each a file in its own
//!   `assets/` directory (the caller resolves and checks the path); the
//!   resources it was given come back unchanged.
//! - Arguments name no file: a value at a key or flag that takes a path
//!   ([`PATH_KEYS`], [`PATH_FLAGS`]) is a reference to a `file` resource,
//!   `@{id}`, and no new value is an absolute path.
//! - Every other part of the plan (placement, identity, helpers, the QEMU
//!   binary, environment and control sockets) must come back unchanged.
//!   Notes are kilnd's: the plugin's warnings are added to them, edits to
//!   them are ignored.
//!
//! Whatever a plugin added or changed gets `plugin:<name>` in its source.

use std::collections::{BTreeMap, BTreeSet};

use kiln_hostinfo::HostInfo;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::qemu::{Arg, Opt, OptValue, Opts};
use crate::{HostChangeEntry, Level, Note, PLAN_VERSION, Plan, Resource, ResourceId};

// The rules below check plugin output. Of a user's own arguments, those in
// `[[qemu.arg]]` and `[qemu] extra_args` are checked against
// `FORBIDDEN_FLAGS` (what takes control of QEMU away from kilnd), not
// against the path rules: paths are the user's to write. docs/PLUGINS.md,
// section 「插件限制与如何修改」, explains each one and how to lift it.

// The ID of each Kiln-owned argument is its flag without the dash.
// Generate both views from the same declaration, including /qemu/locks.
macro_rules! exclusive {
    (owned: [$(($id:literal, $why:literal)),* $(,)?],
     forbidden: [$(($flag:literal, $reason:literal)),* $(,)?]) => {
        pub const PROTECTED_ARGS: &[(&str,&str)] = &[$(($id,$why)),*];
        pub const FORBIDDEN_FLAGS: &[(&str,&str)] = &[
            $((concat!("-", $id),$why),)* $(($flag,$reason)),*
        ];
    };
}

exclusive! {
    owned: [
    ("name", "线程命名依赖它，kilnd 按线程名绑核"),
    ("S", "kilnd 要在 vCPU 运行前绑核，必须暂停启动"),
    ("nodefaults", "去掉 QEMU 默认设备，设备布局才可预测"),
    ("no-user-config", "不读取宿主机上的 QEMU 默认配置文件"),
    ("action", "客户机关机或崩溃时暂停，让 kilnd 读取原因"),
    ("qmp", "kilnd 控制虚拟机的唯一通道"),
    ("vnc", "kilnd 和网页控制台使用的画面通道"),
    ("sandbox", "QEMU 的 seccomp 沙箱只能在 host.toml 里关"),
    ],
    forbidden: [
    ("-monitor", "会多开一条控制通道，绕过 kilnd"),
    ("-mon", "会多开一条控制通道，绕过 kilnd"),
    ("-daemonize", "QEMU 会脱离 kilnd 的跟踪，停止时无法还原宿主机改动"),
    ("-pidfile", "能让 QEMU 写任意文件"),
    ("-runas", "会改变 QEMU 的运行身份"),
    ("-run-with", "会改变 QEMU 的运行身份或根目录"),
    ("-chroot", "会改变 QEMU 的根目录"),
    ("-plugin", "能让 QEMU 加载任意代码"),
    ("-readconfig", "能从文件读入参数，绕过这里的检查"),
    ("-writeconfig", "能让 QEMU 写任意文件"),
    ("-set", "能改写任何已有参数（包括受保护的），绕过这里的检查"),
    ("-incoming", "会让虚拟机等待迁移数据而不是正常启动"),
    ]
}

/// Only these flags can be introduced or edited by a plugin.
const PLUGIN_FLAGS: &[&str] = &[
    "-smbios",
    "-acpitable",
    "-fw_cfg",
    "-device",
    "-global",
    "-cpu",
    "-machine",
    "-smp",
    "-m",
    "-rtc",
    "-msg",
    "-uuid",
    "-boot",
];

/// Option keys whose values are file paths; a plugin sets them to a
/// resource reference.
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

/// Flags whose bare value is a file path; a plugin sets it to a resource
/// reference.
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
/// `resolve_path` is called for the path of every `file` resource the
/// plugin added; it returns the path to use (normally the canonical one)
/// or why the path is not allowed.
pub fn merge_plugin_output(
    before: &Plan,
    output: PluginOutput,
    plugin: &str,
    resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Plan, String> {
    let source = crate::ArgSource::Plugin(plugin.into());
    let mut after = output.plan;
    if after.plan_version != PLAN_VERSION {
        return Err(format!(
            "返回的计划格式是 v{}，Kiln 使用 v{PLAN_VERSION}",
            after.plan_version
        ));
    }

    // Parts that are not the plugin's to change.
    let fixed: [(&str, bool); 11] = [
        ("vm", after.vm == before.vm),
        ("vm_id", after.vm_id == before.vm_id),
        ("placement", after.placement == before.placement),
        ("identity", after.identity == before.identity),
        ("helpers", after.helpers == before.helpers),
        ("plugins", after.plugins == before.plugins),
        ("qemu.binary", after.qemu.binary == before.qemu.binary),
        ("qemu.env", after.qemu.env == before.qemu.env),
        ("qemu.qmp", after.qemu.qmp == before.qemu.qmp),
        ("qemu.vnc", after.qemu.vnc == before.qemu.vnc),
        ("plan_version", after.plan_version == before.plan_version),
    ];
    if let Some((field, _)) = fixed.iter().find(|(_, same)| !same) {
        return Err(format!("插件不能修改 {field}"));
    }

    after.resources = merge_resources(&before.resources, after.resources, resolve_path)?;
    let files: BTreeSet<ResourceId> = after
        .resources
        .iter()
        .skip(before.resources.len())
        .filter(|r| matches!(r, Resource::File { .. }))
        .map(|r| r.id().clone())
        .collect();
    let mut removed = Vec::new();
    let mut overrode = Vec::new();
    after.qemu.args = merge_args(
        &before.qemu.args,
        after.qemu.args,
        &source,
        &files,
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
            source: source.to_string(),
        });
    }
    // The user's edits come before plugins; say when a plugin undid one.
    for message in overrode {
        notes.push(Note {
            level: Level::Warn,
            code: "plugin.overrode_edit".into(),
            message: format!("插件 {plugin} {message}"),
            source: source.to_string(),
        });
    }
    if !removed.is_empty() {
        notes.push(Note {
            level: Level::Info,
            code: "plugin.removed".into(),
            message: format!("插件 {plugin} 删除了：{}", removed.join("、")),
            source: source.to_string(),
        });
    }
    after.notes = notes;
    after.refresh();
    Ok(after)
}

/// The resources the plugin was given, unchanged and in order, then the
/// `file` resources it added, their paths resolved.
fn merge_resources(
    before: &[Resource],
    after: Vec<Resource>,
    resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Vec<Resource>, String> {
    let mut out = Vec::with_capacity(after.len());
    for r in after {
        match before.iter().find(|b| b.id() == r.id()) {
            Some(b) if *b == r => out.push(r),
            Some(_) => return Err(format!("插件不能修改资源 {}", r.id())),
            None => match r {
                Resource::File { id, path } => {
                    let path =
                        resolve_path(&path).map_err(|e| format!("资源 {id} 的路径 {path}：{e}"))?;
                    out.push(Resource::File { id, path });
                }
                other => {
                    return Err(format!(
                        "插件只能添加 file 资源（自己 assets/ 里的文件），不能添加 {}",
                        other.id()
                    ));
                }
            },
        }
    }
    if let Some(gone) = before
        .iter()
        .find(|b| !out.iter().any(|r| r.id() == b.id()))
    {
        return Err(format!("插件不能删除资源 {}", gone.id()));
    }
    let kept: Vec<&ResourceId> = out.iter().take(before.len()).map(Resource::id).collect();
    if kept != before.iter().map(Resource::id).collect::<Vec<_>>() {
        return Err("插件添加的资源要放在已有资源之后".into());
    }
    Ok(out)
}

fn merge_args(
    before: &[Arg],
    after: Vec<Arg>,
    source: &crate::ArgSource,
    files: &BTreeSet<ResourceId>,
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
                check_flag(&a.flag)?;
                let known: BTreeSet<(Option<String>, OptValue)> = normalized(&prev.value)
                    .filter(|_| a.flag == prev.flag)
                    .into_iter()
                    .flat_map(|v| v.0)
                    .map(|o| (o.key, o.value))
                    .collect();
                check_new_values(&a.flag, &a.value, &known, files)?;
                if prev.source.user_touched() {
                    overrode.push(format!(
                        "把你改的参数 {} 从「{}」改成了「{}」",
                        a.id,
                        shown(prev),
                        shown(&a)
                    ));
                }
                a.source = prev.source.clone();
                a.source.add(source);
            }
            None => {
                check_json(&a)?;
                check_new_values(&a.flag, &a.value, &BTreeSet::new(), files)?;
                check_flag(&a.flag)?;
                a.source = source.clone().into();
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
        if a.source.user_touched() {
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
        None => a.flag.to_string(),
    }
}

fn merge_host_changes(
    before: &[HostChangeEntry],
    after: Vec<HostChangeEntry>,
    source: &crate::ArgSource,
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
            Some(prev) => {
                let mut sources = prev.source.clone();
                sources.add(source);
                sources
            }
            None => source.clone().into(),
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
    // The written form of a value always reads back.
    v.as_ref()
        .map(|o| Opts::parse(&o.to_string()).expect("written values read back"))
}

fn check_flag(flag: &str) -> Result<(), String> {
    match FORBIDDEN_FLAGS.iter().find(|(f, _)| *f == flag) {
        Some((_, why)) => Err(format!("插件不能使用 {flag}（{why}）")),
        None if PLUGIN_FLAGS.contains(&flag) => Ok(()),
        None => Err(format!("插件不能使用 {flag}（不在允许的选项清单内）")),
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

/// Checks every option in `value` that was not in `known` (the argument's
/// options before the plugin ran): a reference names a `file` resource; a
/// path key or flag holds a reference; no text is an absolute path, also
/// not after a `:` (`file:/x`, `unix:/x`).
fn check_new_values(
    flag: &str,
    value: &Option<Opts>,
    known: &BTreeSet<(Option<String>, OptValue)>,
    files: &BTreeSet<ResourceId>,
) -> Result<(), String> {
    let Some(opts) = value else { return Ok(()) };
    for (i, Opt { key, value }) in opts.0.iter().enumerate() {
        if known.contains(&(key.clone(), value.clone())) {
            continue;
        }
        let shown = match key {
            Some(k) => format!("{k}={value}"),
            None => value.to_string(),
        };
        match value {
            OptValue::Resource(id) if files.contains(id) => {}
            OptValue::Resource(id) => {
                return Err(format!(
                    "{flag} 里的 {shown}：插件只能引用 file 资源，{id} 不在本次新增的文件中"
                ));
            }
            OptValue::Text(t) => {
                let path_like = match key.as_deref() {
                    Some(k) => {
                        PATH_KEYS.contains(&k)
                            && !(matches!(k, "script" | "downscript") && t == "no")
                    }
                    None => i == 0 && PATH_FLAGS.contains(&flag),
                };
                if path_like || t.starts_with('/') || t.contains(":/") {
                    return Err(format!(
                        "{flag} 里的 {shown}：插件不能在参数里写文件路径。把文件放进插件的 assets/，在 resources 里声明为 file 资源，再用 @{{资源 ID}} 引用"
                    ));
                }
            }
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
