//! The user's edits to the QEMU command line: `[[qemu.arg]]` in the
//! configuration, and edits and skipped plugins for one start only.
//!
//! Edits apply to the plan Kiln built (`extra_args` included) and before
//! plugins, so plugins see them. The arguments kilnd relies on are locked
//! with the same lists that bind plugins. An edit whose argument or option
//! is no longer in the plan is reported as unused and does not stop the VM.
//! Entries of an argument set the start did not ask for (`with` still set)
//! are left out, and the plan says so.

use std::collections::BTreeSet;

use kiln_spec::checked::ArgEdit;

use crate::plugin::{FORBIDDEN_FLAGS, PROTECTED_ARGS};
use crate::qemu::{Arg, BadReference, OptValue, Opts};
use crate::{Level, Note, Plan};

use crate::ArgSource;
pub const SOURCE_CONFIG: ArgSource = ArgSource::Config;
pub const SOURCE_ONCE: ArgSource = ArgSource::Once;

/// Applies `edits` to the plan's arguments, tagging what they touch with
/// `source` ([`SOURCE_CONFIG`] or [`SOURCE_ONCE`]).
pub fn apply_arg_edits(plan: &mut Plan, edits: &[kiln_spec::ArgEdit], source: ArgSource) {
    let mut notes = Vec::new();
    let mut note = |level, code: &str, message: String| {
        notes.push(Note {
            level,
            code: code.into(),
            message,
            source: source.to_string(),
        })
    };
    let mut done = 0;
    let mut left_out = BTreeSet::new();
    for (n, e) in edits.iter().enumerate() {
        if let Some(set) = &e.with {
            left_out.insert(set.as_str());
            continue;
        }
        let args = &mut plan.qemu.args;
        let (id, change) = match e.checked() {
            Err(msg) => {
                note(Level::Error, "qemu.arg_bad_value", msg.into());
                continue;
            }
            Ok(ArgEdit::Remove { id }) => (id, None),
            Ok(ArgEdit::Change {
                id,
                value,
                set,
                unset,
            }) => {
                let parsed = set
                    .iter()
                    .map(|(k, v)| Ok((k, OptValue::parse(v)?)))
                    .collect::<Result<Vec<_>, BadReference>>();
                match read_value(value).and_then(|v| Ok((v, parsed?, unset))) {
                    Ok(change) => (id, Some(change)),
                    Err(err) => {
                        note(
                            Level::Error,
                            "qemu.arg_bad_value",
                            format!("对参数 {id} 的改动：{err}"),
                        );
                        continue;
                    }
                }
            }
            Ok(ArgEdit::Add { flag, id, value }) => {
                let new_value = match read_value(value) {
                    Ok(v) => v,
                    Err(err) => {
                        let what = id.unwrap_or(flag.as_str());
                        note(
                            Level::Error,
                            "qemu.arg_bad_value",
                            format!("对参数 {what} 的改动：{err}"),
                        );
                        continue;
                    }
                };
                if let Some((_, why)) = FORBIDDEN_FLAGS.iter().find(|(f, _)| flag == *f) {
                    note(
                        Level::Error,
                        "qemu.arg_locked",
                        format!("不能加 {flag}：{why}"),
                    );
                    continue;
                }
                let id = id.map(str::to_owned).unwrap_or_else(|| format!("user:{n}"));
                if args.iter().any(|a| a.id == id) {
                    note(
                        Level::Error,
                        "qemu.arg_duplicate",
                        format!("新加的参数 ID「{id}」已经有了，换一个"),
                    );
                    continue;
                }
                let mut a = Arg::with_flag(id, flag.clone(), new_value);
                a.source = source.clone().into();
                args.push(a);
                done += 1;
                continue;
            }
        };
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
        let Some((new_value, set, unset)) = change else {
            args.remove(pos);
            done += 1;
            continue;
        };
        let a = &mut args[pos];
        let mut value = match new_value {
            Some(v) => v,
            None => a.value.clone().unwrap_or_else(Opts::empty),
        };
        for k in unset {
            if !value.remove(k) {
                note(
                    Level::Warn,
                    "qemu.arg_unused",
                    format!("参数 {id} 里没有 {k}，去掉它的改动没用上"),
                );
            }
        }
        for (k, v) in set {
            value.set(k, v);
        }
        a.value = (!value.0.is_empty()).then_some(value);
        a.source.add(&source);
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
    if !left_out.is_empty() {
        let names: Vec<&str> = left_out.into_iter().collect();
        note(
            Level::Info,
            "qemu.arg_sets_left_out",
            format!(
                "没带参数组 {}（启动时加 --with <名称> 才带上）",
                names.join("、")
            ),
        );
    }
    plan.notes.extend(notes);
    plan.refresh();
}

/// Says in the plan which argument sets one start asked for. Their entries
/// are in the plan already ([`kiln_spec::VmSpec::with_arg_sets`]).
pub fn note_arg_sets(plan: &mut Plan, names: &[String]) {
    if names.is_empty() {
        return;
    }
    plan.notes.push(Note {
        level: Level::Info,
        code: "qemu.arg_sets".into(),
        message: format!("这次带上参数组 {}", names.join("、")),
        source: SOURCE_ONCE.to_string(),
    });
    plan.refresh();
}

/// Leaves `names` out of the plugins this plan runs, for one start.
pub fn skip_plugins(plan: &mut Plan, names: &[String]) {
    for name in names {
        let (level, code, message) = if plan.plugins.contains(name) {
            plan.plugins.retain(|p| p != name);
            (
                Level::Info,
                "plugin.skipped",
                format!("这次启动不跑插件 {name}"),
            )
        } else {
            (
                Level::Warn,
                "plugin.skip_unused",
                format!("插件 {name} 本来就不在这台虚拟机的配置里，跳过它没用上"),
            )
        };
        plan.notes.push(Note {
            level,
            code: code.into(),
            message,
            source: SOURCE_ONCE.to_string(),
        });
    }
    plan.refresh();
}

fn read_value(value: Option<&str>) -> Result<Option<Opts>, BadReference> {
    match value {
        None => Ok(None),
        Some("") => Ok(Some(Opts::empty())),
        Some(v) => Opts::parse(v).map(Some),
    }
}
