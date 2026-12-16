//! Plan plugins: separate programs that receive the plan as JSON on stdin
//! and answer with a list of edits on stdout. Kiln runs them (kilnd), this
//! module defines the protocol and applies the edits, tagging everything a
//! plugin adds with `plugin:<name>`.
//!
//! Plugins edit QEMU arguments and add notes. They cannot change host
//! changes, placement or the arguments kilnd needs to manage the VM.

use kiln_hostinfo::HostInfo;
use kiln_spec::VmSpec;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::qemu::{Arg, Opts};
use crate::{Level, Note, Plan};

/// Protocol version sent to and expected from plugins.
pub const PLUGIN_PROTOCOL: u32 = 1;

/// Arguments kilnd relies on: its control socket, paused start, thread
/// names and the absence of default devices.
const PROTECTED_IDS: &[&str] = &["name", "S", "nodefaults", "no-user-config", "qmp"];
/// Flags a plugin may not add: they would take control away from kilnd.
const FORBIDDEN_FLAGS: &[&str] = &[
    "-qmp",
    "-monitor",
    "-mon",
    "-daemonize",
    "-runas",
    "-run-with",
    "-pidfile",
    "-S",
    "-name",
    "-incoming",
];

/// What a plugin reads on stdin.
#[derive(Debug, Serialize, ToSchema)]
pub struct PluginInput<'a> {
    pub protocol: u32,
    /// The plugin's `config` table from the VM configuration.
    #[schema(value_type = Option<Object>)]
    pub config: Option<&'a serde_json::Value>,
    #[schema(value_type = Object)]
    pub vm: &'a VmSpec,
    #[schema(value_type = Object)]
    pub host: &'a HostInfo,
    #[schema(value_type = Object)]
    pub plan: &'a Plan,
}

/// What a plugin writes on stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginOutput {
    pub protocol: u32,
    #[serde(default)]
    pub ops: Vec<PluginOp>,
}

/// One edit. Arguments are referred to by their plan ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginOp {
    /// Set `key=value` in an argument's options, replacing an existing key.
    SetOption {
        arg: String,
        key: String,
        value: String,
    },
    /// Remove `key=` from an argument's options.
    RemoveOption { arg: String, key: String },
    /// Add an argument, at the end or right after `after`.
    AddArg {
        id: String,
        flag: String,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        after: Option<String>,
    },
    /// Remove an argument.
    RemoveArg { arg: String },
    /// Add a note to the plan; `error` stops the VM from starting.
    Note { level: Level, message: String },
}

/// Applies a plugin's edits. All or nothing: on error the plan is unchanged.
pub fn apply_plugin(plan: &mut Plan, plugin: &str, output: PluginOutput) -> Result<(), String> {
    if output.protocol != PLUGIN_PROTOCOL {
        return Err(format!(
            "插件使用协议 {}，Kiln 使用 {PLUGIN_PROTOCOL}",
            output.protocol
        ));
    }
    let source = format!("plugin:{plugin}");
    let mut next = plan.clone();
    for (i, op) in output.ops.into_iter().enumerate() {
        apply_one(&mut next, &source, op).map_err(|e| format!("第 {} 个操作：{e}", i + 1))?;
    }
    next.plugins.retain(|p| p != plugin);
    next.refresh();
    *plan = next;
    Ok(())
}

fn find<'a>(plan: &'a mut Plan, id: &str) -> Result<&'a mut Arg, String> {
    if PROTECTED_IDS.contains(&id) {
        return Err(format!("参数 {id} 由 Kiln 管理，插件不能修改"));
    }
    plan.qemu
        .args
        .iter_mut()
        .find(|a| a.id == id)
        .ok_or_else(|| format!("没有 ID 为 {id} 的参数"))
}

fn apply_one(plan: &mut Plan, source: &str, op: PluginOp) -> Result<(), String> {
    match op {
        PluginOp::SetOption { arg, key, value } => {
            check_key(&key)?;
            let a = find(plan, &arg)?;
            a.value.get_or_insert_with(Opts::empty).set(&key, &value);
            mark(a, source);
        }
        PluginOp::RemoveOption { arg, key } => {
            let a = find(plan, &arg)?;
            if !a.value.as_mut().is_some_and(|v| v.remove(&key)) {
                return Err(format!("参数 {arg} 没有选项 {key}"));
            }
            mark(a, source);
        }
        PluginOp::AddArg {
            id,
            flag,
            value,
            after,
        } => {
            if id.is_empty() || plan.qemu.args.iter().any(|a| a.id == id) {
                return Err(format!("参数 ID「{id}」为空或已存在"));
            }
            if !flag.starts_with('-') || flag.len() < 2 || flag.contains(char::is_whitespace) {
                return Err(format!("「{flag}」不是 QEMU 选项"));
            }
            if FORBIDDEN_FLAGS.contains(&flag.as_str()) {
                return Err(format!("插件不能添加 {flag}"));
            }
            let arg = Arg {
                id,
                flag,
                value: value.map(|v| Opts::parse(&v)),
                source: source.to_string(),
            };
            let at = match after {
                Some(after) => {
                    plan.qemu
                        .args
                        .iter()
                        .position(|a| a.id == after)
                        .ok_or_else(|| format!("没有 ID 为 {after} 的参数"))?
                        + 1
                }
                None => plan.qemu.args.len(),
            };
            plan.qemu.args.insert(at, arg);
        }
        PluginOp::RemoveArg { arg } => {
            find(plan, &arg)?;
            plan.qemu.args.retain(|a| a.id != arg);
        }
        PluginOp::Note { level, message } => {
            plan.notes.push(Note {
                level,
                code: "plugin.note".into(),
                message,
                source: source.to_string(),
            });
        }
    }
    Ok(())
}

fn check_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.contains([',', '=']) {
        Err(format!("选项名「{key}」无效"))
    } else {
        Ok(())
    }
}

/// Records that a plugin changed an argument Kiln made.
fn mark(a: &mut Arg, source: &str) {
    if !a.source.split('+').any(|s| s == source) {
        a.source = format!("{}+{source}", a.source);
    }
}
