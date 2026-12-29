//! Starting one plugin process in a sandbox and collecting its output.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use nix::sched::CloneFlags;
use nix::sys::signal::{Signal, killpg};
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
use nix::unistd::{Gid, Pid, Uid};

pub const MAX_STDOUT: usize = 1024 * 1024;
pub const MAX_STDERR: usize = 16 * 1024;

/// How plugins are confined.
#[derive(Debug, Clone, Default)]
pub struct Sandbox {
    /// Uid and gid to run as. Required when the caller is root; ignored
    /// otherwise (the plugin then runs as the caller).
    pub user: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Network {
    /// A new, empty network namespace (only a down loopback).
    Isolated,
    /// Same, from inside a new user namespace: for callers that are not root.
    IsolatedUserNs,
    /// The host's network: unprivileged callers where user namespaces are off.
    Shared,
}

#[derive(Debug)]
pub struct Output {
    pub stdout: Vec<u8>,
    /// Problems with the sandbox itself that did not stop the run.
    pub warnings: Vec<String>,
}

/// Runs `exe` with `input` on stdin. Fails on a non-zero exit (with the
/// end of stderr), a timeout or too much output.
pub fn run(
    exe: &Path,
    dir: &Path,
    input: &[u8],
    timeout: Duration,
    sandbox: &Sandbox,
) -> Result<Output, String> {
    let root = nix::unistd::geteuid().is_root();
    let mut warnings = Vec::new();
    let network = if root {
        Network::Isolated
    } else if userns_available() {
        Network::IsolatedUserNs
    } else {
        warnings.push("这台机器不允许普通用户创建用户命名空间，插件这次运行时没有断网（以 root 运行的 kilnd 不受影响）".into());
        Network::Shared
    };
    let user = if root {
        Some(
            sandbox
                .user
                .ok_or("没有可用的插件用户（kilnd 的 --plugin-user）")?,
        )
    } else {
        None
    };

    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("KILN_PLUGIN_DIR", dir)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe system calls run between fork and exec.
    unsafe { cmd.pre_exec(move || confine(network, user)) };
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 {}：{e}", exe.display()))?;
    let pid = Pid::from_raw(child.id() as i32);

    let mut stdin = child.stdin.take().expect("piped");
    let input = input.to_vec();
    std::thread::spawn(move || {
        // A plugin may exit without reading everything; that is its business.
        let _ = stdin.write_all(&input);
    });
    let overflow = Arc::new(AtomicBool::new(false));
    let stdout = reader(
        child.stdout.take().expect("piped"),
        MAX_STDOUT,
        Some(overflow.clone()),
    );
    let stderr = reader(child.stderr.take().expect("piped"), MAX_STDERR, None);

    let deadline = Instant::now() + timeout;
    let result = loop {
        // Notice the exit without reaping, so the process group id cannot be
        // reused before the group is killed below.
        match waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        ) {
            Ok(WaitStatus::StillAlive) => {}
            Ok(_) => break Ok(()),
            Err(e) => break Err(format!("等待插件进程失败：{e}")),
        }
        if overflow.load(Ordering::Relaxed) {
            break Err("输出超过 1 MiB".to_string());
        }
        if Instant::now() >= deadline {
            break Err(format!("{} 毫秒内没有结束", timeout.as_millis()));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // Whatever the plugin started goes with it.
    let _ = killpg(pid, Signal::SIGKILL);
    let status = child.wait().map_err(|e| e.to_string())?;
    result?;
    // A plugin killed by SIGPIPE after the cap still exceeded it.
    if overflow.load(Ordering::Relaxed) {
        return Err("输出超过 1 MiB".into());
    }

    let wait = Duration::from_secs(1);
    let err = stderr.recv_timeout(wait).unwrap_or_default();
    let out = stdout
        .recv_timeout(wait)
        .map_err(|_| "插件退出后仍有进程占用它的输出".to_string())?;
    if !status.success() {
        let text = String::from_utf8_lossy(&err);
        let text = text.trim();
        let how = match status.code() {
            Some(code) => format!("退出码 {code}"),
            None => format!("被信号终止（{status}）"),
        };
        return Err(if text.is_empty() {
            how
        } else {
            format!("{how}：{text}")
        });
    }
    Ok(Output {
        stdout: out,
        warnings,
    })
}

/// Reads up to `limit` bytes; past that, sets `overflow` and stops, or
/// (without `overflow`) keeps draining so the writer never blocks.
fn reader(
    mut from: impl Read + Send + 'static,
    limit: usize,
    overflow: Option<Arc<AtomicBool>>,
) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = limit.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                    if n > room
                        && let Some(flag) = &overflow
                    {
                        flag.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
        let _ = tx.send(kept);
    });
    rx
}

/// Runs in the child between fork and exec.
fn confine(network: Network, user: Option<(u32, u32)>) -> std::io::Result<()> {
    let io = |e: nix::Error| std::io::Error::from_raw_os_error(e as i32);
    nix::unistd::setsid().map_err(io)?;
    match network {
        Network::Isolated => nix::sched::unshare(CloneFlags::CLONE_NEWNET).map_err(io)?,
        Network::IsolatedUserNs => {
            nix::sched::unshare(CloneFlags::CLONE_NEWUSER | CloneFlags::CLONE_NEWNET).map_err(io)?
        }
        Network::Shared => {}
    }
    if let Some((uid, gid)) = user {
        nix::unistd::setgroups(&[]).map_err(io)?;
        nix::unistd::setgid(Gid::from_raw(gid)).map_err(io)?;
        nix::unistd::setuid(Uid::from_raw(uid)).map_err(io)?;
    }
    nix::sys::prctl::set_no_new_privs().map_err(io)?;
    Ok(())
}

/// Whether an unprivileged process may create a user and network namespace
/// here (some distributions turn this off). Checked once.
fn userns_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: as in `run`.
        unsafe { cmd.pre_exec(|| confine(Network::IsolatedUserNs, None)) };
        cmd.status().is_ok_and(|s| s.success())
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn script(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("run");
        std::fs::write(&exe, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, exe)
    }

    /// Time limit for tests that only check what a plugin prints: generous,
    /// so a busy machine (the whole workspace testing at once) cannot make
    /// them time out.
    const SLOW_OK: u64 = 30_000;

    fn go(body: &str, timeout_ms: u64) -> Result<Output, String> {
        let (dir, exe) = script(body);
        run(
            &exe,
            dir.path(),
            b"hello",
            Duration::from_millis(timeout_ms),
            &Sandbox::default(),
        )
    }

    /// Tests run without the service's restrictions, so what `confine`
    /// needs of them is only seen here.
    #[test]
    fn the_packaged_service_allows_the_sandbox() {
        let unit = include_str!("../../../packaging/systemd/kilnd.service");
        let value = |key: &str| {
            let mut lines = unit.lines().filter_map(|l| l.strip_prefix(key));
            let value = lines.next().and_then(|v| v.strip_prefix('=')).unwrap();
            assert_eq!(lines.next(), None, "{key} is set twice");
            value
        };
        let capabilities: Vec<&str> = value("CapabilityBoundingSet").split(' ').collect();
        for needed in ["CAP_SYS_ADMIN", "CAP_SETUID", "CAP_SETGID"] {
            assert!(capabilities.contains(&needed), "{needed} is missing");
        }
        assert_eq!(value("RestrictNamespaces"), "net");
    }

    #[test]
    fn passes_stdin_and_a_clean_environment() {
        let out = go("cat; echo; env | sort | tr '\\n' ' '; pwd", SLOW_OK).unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with("hello\n"), "{text}");
        assert!(text.contains("KILN_PLUGIN_DIR="), "{text}");
        assert!(!text.contains("HOME="), "{text}");
    }

    #[test]
    fn has_no_network_when_namespaces_are_available() {
        if !userns_available() {
            eprintln!("skipped: user namespaces are off here");
            return;
        }
        // Only the loopback device exists in a fresh network namespace.
        // (/sys/class/net would show the namespace sysfs was mounted in.)
        let out = go(
            "tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' '",
            SLOW_OK,
        )
        .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "lo");
        assert!(out.warnings.is_empty());
    }

    #[test]
    fn failures() {
        for (body, expect) in [
            ("echo broken >&2; exit 3", "broken"),
            ("sleep 5", "毫秒内没有结束"),
            ("head -c 2000000 /dev/zero", "超过 1 MiB"),
        ] {
            let e = go(body, 1000).unwrap_err();
            assert!(e.contains(expect), "{expect}: {e}");
        }
    }

    #[test]
    fn background_children_are_killed() {
        // The child keeps stdout open; killing the group closes it.
        let started = Instant::now();
        let out = go("(sleep 30; echo late) & echo done", 5000).unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "done");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
