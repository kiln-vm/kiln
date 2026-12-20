//! Running a host program (qemu-img, `qemu --version`) with a time limit.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
