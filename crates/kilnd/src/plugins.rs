//! Runs plan plugins: `<config_dir>/plugins/<name>`, one process each,
//! plan JSON on stdin, edits as JSON on stdout (see `kiln_plan::plugin`).
//!
//! A plugin is only run when it and its directory are owned by root (or by
//! the daemon's own user) and writable by no one else. When kilnd is root,
//! plugins run as an unprivileged user with an empty environment, in `/`,
//! with a time limit and a cap on output.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;

use kiln_hostinfo::HostInfo;
use kiln_plan::{Level, Note, PLUGIN_PROTOCOL, Plan, PluginInput, PluginOutput, apply_plugin};
use kiln_spec::VmSpec;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::daemon::Daemon;

const MAX_STDOUT: u64 = 1024 * 1024;
const MAX_STDERR: u64 = 16 * 1024;

/// Runs the plan's pending plugins in order. A failing plugin adds an
/// error note and stops the rest; the plan stays as the earlier plugins
/// left it.
pub async fn run_all(d: &Daemon, spec: &VmSpec, host: &HostInfo, plan: &mut Plan) {
    for name in plan.plugins.clone() {
        let config = spec
            .plugins
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.config.as_ref());
        let result = match run_one(d, &name, config, spec, host, plan).await {
            Ok(out) => apply_plugin(plan, &name, out),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            plan.notes.push(Note {
                level: Level::Error,
                code: "plugin.failed".into(),
                message: format!("插件 {name} 失败：{e}"),
                source: format!("plugin:{name}"),
            });
            plan.ok = false;
            return;
        }
    }
}

async fn run_one(
    d: &Daemon,
    name: &str,
    config: Option<&serde_json::Value>,
    spec: &VmSpec,
    host: &HostInfo,
    plan: &Plan,
) -> Result<PluginOutput, String> {
    let dir = d.plugins_dir();
    let exe = dir.join(name);
    check_trusted(&dir, true)?;
    check_trusted(&exe, false)?;

    let input = serde_json::to_vec(&PluginInput {
        protocol: PLUGIN_PROTOCOL,
        config,
        vm: spec,
        host,
        plan,
    })
    .map_err(|e| e.to_string())?;

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("KILN_PLUGIN_PROTOCOL", PLUGIN_PROTOCOL.to_string())
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if nix::unistd::geteuid().is_root() {
        let (uid, gid) = d
            .plugin_user
            .ok_or("没有配置运行插件的用户（--plugin-user）")?;
        cmd.uid(uid).gid(gid);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 {}：{e}", exe.display()))?;

    let mut stdin = child.stdin.take().expect("piped");
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let work = async {
        let write = async {
            // A plugin may exit without reading everything; that is its business.
            let _ = stdin.write_all(&input).await;
            drop(stdin);
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut limited_out = (&mut stdout).take(MAX_STDOUT + 1);
        let mut limited_err = (&mut stderr).take(MAX_STDERR);
        let read_out = limited_out.read_to_end(&mut out);
        let read_err = limited_err.read_to_end(&mut err);
        let (_, r1, _) = tokio::join!(write, read_out, read_err);
        r1.map_err(|e| e.to_string())?;
        let status = child.wait().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((status, out, err))
    };
    let (status, out, err) = tokio::time::timeout(d.plugin_timeout, work)
        .await
        .map_err(|_| format!("{} 秒内没有结束", d.plugin_timeout.as_secs()))??;

    let stderr_text = String::from_utf8_lossy(&err).trim().to_string();
    if !status.success() {
        return Err(format!(
            "退出状态 {status}{}",
            if stderr_text.is_empty() {
                String::new()
            } else {
                format!("：{stderr_text}")
            }
        ));
    }
    if out.len() as u64 > MAX_STDOUT {
        return Err("输出超过 1 MiB".into());
    }
    serde_json::from_slice(&out).map_err(|e| format!("输出不是有效的插件结果：{e}"))
}

/// Owned by root or by kilnd's own user, not writable by group or others;
/// a regular executable file or a directory.
fn check_trusted(path: &Path, dir: bool) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}：{e}", path.display()))?;
    let me = nix::unistd::geteuid().as_raw();
    if meta.uid() != 0 && meta.uid() != me {
        return Err(format!("{} 的所有者不是 root", path.display()));
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(format!("{} 可被其他用户写入", path.display()));
    }
    let ok_type = if dir {
        meta.is_dir()
    } else {
        meta.is_file() && meta.permissions().mode() & 0o100 != 0
    };
    if !ok_type {
        return Err(format!(
            "{} 不是{}",
            path.display(),
            if dir { "目录" } else { "可执行文件" }
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use super::*;

    const SPEC: &str = "schema = 1\nname = \"p\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n[[plugin]]\nname = \"demo\"\nconfig = { flag = \"x\" }\n";

    fn setup(script: &str, mode: u32) -> (tempfile::TempDir, Daemon) {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon {
            plugin_timeout: Duration::from_secs(2),
            ..Daemon::with_config_dir(dir.path())
        };
        std::fs::create_dir_all(d.plugins_dir()).unwrap();
        std::fs::set_permissions(d.plugins_dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let exe = d.plugins_dir().join("demo");
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(mode)).unwrap();
        (dir, d)
    }

    async fn run(d: &Daemon) -> Plan {
        let spec = kiln_spec::parse(SPEC).unwrap();
        let host = HostInfo::default();
        let mut plan = kiln_plan::plan(&spec, &host, &d.plan);
        run_all(d, &spec, &host, &mut plan).await;
        plan
    }

    fn last_note(p: &Plan) -> &Note {
        p.notes.last().unwrap()
    }

    #[tokio::test]
    async fn applies_plugin_output_and_passes_config() {
        // Reads its input and echoes the config flag back as a CPU option.
        let script = "#!/bin/sh\nflag=$(cat | grep -o '\"flag\":\"[a-z]*\"' | cut -d'\"' -f4 | head -n1)\n\
                      printf '{\"protocol\":1,\"ops\":[{\"op\":\"set_option\",\"arg\":\"cpu\",\"key\":\"flag\",\"value\":\"%s\"}]}' \"$flag\"\n";
        let (_dir, d) = setup(script, 0o755);
        let p = run(&d).await;
        assert!(
            p.plugins.is_empty(),
            "{:#?}",
            p.notes
                .iter()
                .filter(|n| n.source != "kiln")
                .collect::<Vec<_>>()
        );
        assert!(
            p.arg("cpu")
                .unwrap()
                .value
                .as_ref()
                .unwrap()
                .to_string()
                .ends_with("flag=x"),
            "{:?}",
            p.notes
        );
    }

    #[tokio::test]
    async fn failures_become_error_notes() {
        for (script, mode, expect) in [
            ("#!/bin/sh\necho oops >&2\nexit 3\n", 0o755, "oops"),
            ("#!/bin/sh\necho not json\n", 0o755, "不是有效的插件结果"),
            ("#!/bin/sh\nsleep 5\n", 0o755, "秒内没有结束"),
            ("#!/bin/sh\necho '{}'\n", 0o775, "可被其他用户写入"),
            ("#!/bin/sh\n", 0o644, "不是可执行文件"),
        ] {
            let (_dir, d) = setup(script, mode);
            let p = run(&d).await;
            assert!(!p.ok);
            let n = last_note(&p);
            assert_eq!(n.code, "plugin.failed");
            assert!(n.message.contains(expect), "{expect}: {}", n.message);
        }
    }
}
