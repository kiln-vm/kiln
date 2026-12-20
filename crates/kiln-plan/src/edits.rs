//! The user's edits to the QEMU command line: `[[qemu.arg]]` in the
//! configuration, and edits and skipped plugins for one start only.
//!
//! Edits apply to the plan Kiln built (`extra_args` included) and before
//! plugins, so plugins see them. The arguments kilnd relies on are locked
//! with the same lists that bind plugins. An edit whose argument or option
//! is no longer in the plan is reported as unused and does not stop the VM.

use kiln_spec::ArgEdit;

use crate::plugin::{FORBIDDEN_FLAGS, PROTECTED_ARGS};
use crate::qemu::{Arg, BadReference, OptValue, Opts};
use crate::{Level, Note, Plan};

/// Source of edits saved in the configuration.
pub const SOURCE_CONFIG: &str = "config";
/// Source of edits made for one start.
pub const SOURCE_ONCE: &str = "once";

/// Whether `source` says the user set or changed the argument.
pub(crate) fn user_touched(source: &str) -> bool {
    source
        .split('+')
        .any(|s| s == SOURCE_CONFIG || s == SOURCE_ONCE)
}

/// Applies `edits` to the plan's arguments, tagging what they touch with
/// `source` ([`SOURCE_CONFIG`] or [`SOURCE_ONCE`]).
pub fn apply_arg_edits(plan: &mut Plan, edits: &[ArgEdit], source: &str) {
    let mut notes = Vec::new();
    let mut note = |level, code: &str, message: String| {
        notes.push(Note {
            level,
            code: code.into(),
            message,
            source: source.into(),
        })
    };
    let mut done = 0;
    for (n, e) in edits.iter().enumerate() {
        let args = &mut plan.qemu.args;
        let (new_value, set) = match read_values(e) {
            Ok(v) => v,
            Err(err) => {
                let what = e.id.as_deref().or(e.flag.as_deref()).unwrap_or("?");
                note(
                    Level::Error,
                    "qemu.arg_bad_value",
                    format!("对参数 {what} 的改动：{err}"),
                );
                continue;
            }
        };
        if let Some(flag) = &e.flag {
            if let Some((_, why)) = FORBIDDEN_FLAGS.iter().find(|(f, _)| flag == *f) {
                note(
                    Level::Error,
                    "qemu.arg_locked",
                    format!("不能加 {flag}：{why}"),
                );
                continue;
            }
            let id = e.id.clone().unwrap_or_else(|| format!("user:{n}"));
            if args.iter().any(|a| a.id == id) {
                note(
                    Level::Error,
                    "qemu.arg_duplicate",
                    format!("新加的参数 ID「{id}」已经有了，换一个"),
                );
                continue;
            }
            let mut a = Arg::with_flag(id, flag.clone(), new_value);
            a.source = source.into();
            args.push(a);
            done += 1;
            continue;
        }
        let Some(id) = e.id.as_deref() else { continue };
        if let Some((_, why)) = PROTECTED_ARGS.iter().find(|(p, _)| *p == id) {
            note(
                Level::Error,
                "qemu.arg_locked",
                format!("参数 {id} 由 Kiln 管理，不能改（{why}）"),
            );
            continue;
        }
        let Some(pos) = args.iter().position(|a| a.id == id) else {
            note(
                Level::Warn,
                "qemu.arg_unused",
                format!("对参数 {id} 的改动没用上：计划里没有这个参数"),
            );
            continue;
        };
        if e.remove {
            args.remove(pos);
            done += 1;
            continue;
        }
        let a = &mut args[pos];
        let mut value = match new_value {
            Some(v) => v,
            None => a.value.clone().unwrap_or_else(Opts::empty),
        };
        for k in &e.unset {
            if !value.remove(k) {
                note(
                    Level::Warn,
                    "qemu.arg_unused",
                    format!("参数 {id} 里没有 {k}，去掉它的改动没用上"),
                );
            }
        }
        for (k, v) in set {
            value.set(&k, v);
        }
        a.value = (!value.0.is_empty()).then_some(value);
        a.source = tag(&a.source, source);
        done += 1;
    }
    if done > 0 {
        let what = if source == SOURCE_ONCE {
            "这次启动临时"
        } else {
            "按配置"
        };
        note(
            Level::Info,
            "qemu.arg_edits",
            format!("{what}改了 {done} 处 QEMU 参数"),
        );
    }
    plan.notes.extend(notes);
    plan.refresh();
}

/// Leaves `names` out of the plugins this plan runs, for one start.
pub fn skip_plugins(plan: &mut Plan, names: &[String]) {
    for name in names {
        let (level, message) = if plan.plugins.contains(name) {
            plan.plugins.retain(|p| p != name);
            (Level::Info, format!("这次启动不跑插件 {name}"))
        } else {
            (
                Level::Warn,
                format!("插件 {name} 本来就不在这台虚拟机的配置里，跳过它没用上"),
            )
        };
        plan.notes.push(Note {
            level,
            code: "plugin.skipped".into(),
            message,
            source: SOURCE_ONCE.into(),
        });
    }
    plan.refresh();
}

/// An edit's whole value, if it has one, and its `set` values.
type ReadEdit = (Option<Opts>, Vec<(String, OptValue)>);

/// The edit's whole value and `set` values, read; an empty value means
/// no options at all.
fn read_values(e: &ArgEdit) -> Result<ReadEdit, BadReference> {
    let value = match e.value.as_deref() {
        None => None,
        Some("") => Some(Opts::empty()),
        Some(v) => Some(Opts::parse(v)?),
    };
    let set = e
        .set
        .iter()
        .map(|(k, v)| Ok((k.clone(), OptValue::parse(v)?)))
        .collect::<Result<_, BadReference>>()?;
    Ok((value, set))
}

fn tag(prev: &str, source: &str) -> String {
    if prev.split('+').any(|s| s == source) {
        prev.to_string()
    } else {
        format!("{prev}+{source}")
    }
}
