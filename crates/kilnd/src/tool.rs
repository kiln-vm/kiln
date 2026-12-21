//! Running a host program (qemu-img, `qemu --version`) with a time limit.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Why a host program did not give an answer.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    /// It ran and failed; what it wrote to stderr.
    #[error("{} 失败：{stderr}", .program.display())]
    Failed { program: PathBuf, stderr: String },
    #[error("运行不了 {}：{error}", .program.display())]
    Unrunnable {
        program: PathBuf,
        error: std::io::Error,
    },
    #[error("{} {} 秒内没有完成", .program.display(), .limit.as_secs())]
    TimedOut { program: PathBuf, limit: Duration },
}

/// Runs `program` with `args`; its stdout when it succeeds within `limit`.
/// It is killed when the limit passes.
pub async fn run<I, S>(program: &Path, args: I, limit: Duration) -> Result<Vec<u8>, ToolError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = tokio::process::Command::new(program)
        .args(args)
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(limit, out).await {
        Ok(Ok(o)) if o.status.success() => Ok(o.stdout),
        Ok(Ok(o)) => Err(ToolError::Failed {
            program: program.to_path_buf(),
            stderr: String::from_utf8_lossy(&o.stderr).trim().to_string(),
        }),
        Ok(Err(error)) => Err(ToolError::Unrunnable {
            program: program.to_path_buf(),
            error,
        }),
        Err(_) => Err(ToolError::TimedOut {
            program: program.to_path_buf(),
            limit,
        }),
    }
}

/// Runs `program` synchronously with a deadline. On timeout the child is
/// killed and reaped so it never lingers as a zombie.
pub fn run_sync<I, S>(program: &Path, args: I, limit: Duration) -> Result<Vec<u8>, ToolError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ToolError::Unrunnable {
            program: program.to_path_buf(),
            error,
        })?;
    fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    }
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out.join();
                let _ = err.join();
                return Err(ToolError::TimedOut {
                    program: program.to_path_buf(),
                    limit,
                });
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out.join();
                let _ = err.join();
                return Err(ToolError::Unrunnable {
                    program: program.to_path_buf(),
                    error,
                });
            }
        }
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        Err(ToolError::Failed {
            program: program.to_path_buf(),
            stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
        })
    }
}

/// The first line of `<binary> --version`, waiting at most 5 seconds.
pub async fn version_line(binary: &Path) -> Result<String, ToolError> {
    let out = run(binary, ["--version"], Duration::from_secs(5)).await?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_sync_kills_and_reaps_on_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
        let err = run_sync(
            Path::new("/bin/sh"),
            ["-c", &script],
            Duration::from_millis(150),
        )
        .unwrap_err();
        assert!(matches!(err, ToolError::TimedOut { .. }), "{err}");
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            kiln_hostinfo::runtime::start_time(Path::new("/"), pid).unwrap(),
            None,
            "timed-out child must be gone and reaped"
        );
    }
}
