//! The process logs of a VM's recent runs.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use kiln_api::{ApiError, ErrorCode, LogRun, LogText};

use super::{Answer, Failure, blocking};
use crate::daemon::Daemon;
use crate::vms;

/// The most of a log that is given: its end.
const LOG_TEXT_MAX: u64 = 256 * 1024;

/// VM `name`'s `logs/` directory.
fn logs_dir(d: &Daemon, name: &str) -> Result<std::path::PathBuf, Failure> {
    let id = vms::id_of(d, name)?;
    Ok(d.machines.layout().vm_state(&id).join("logs"))
}

/// The runs whose process logs VM `name` keeps, newest first.
pub fn runs(dir: &std::path::Path) -> Vec<LogRun> {
    let mut by_run: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = n.strip_suffix(".log") else {
                continue;
            };
            let Some((run, process)) = stem.split_once('-') else {
                continue;
            };
            if let Ok(run) = run.parse() {
                by_run.entry(run).or_default().push(process.to_string());
            }
        }
    }
    by_run
        .into_iter()
        .rev()
        .map(|(run, mut processes)| {
            processes.sort();
            LogRun { run, processes }
        })
        .collect()
}

/// The process logs of the VM's recent runs (the newest ten), newest
/// first.
#[utoipa::path(get, path = "/v1/vms/{name}/logs", tag = "machines",
    params(("name" = String, Path, description = "VM name")),
    responses(
        (status = 200, description = "Runs with logs; empty when there are none", body = Vec<LogRun>),
        (status = 404, description = "No such VM", body = ApiError),
    ))]
pub(super) async fn list_logs(
    State(d): State<Arc<Daemon>>,
    Path(name): Path<String>,
) -> Answer<Json<Vec<LogRun>>> {
    Ok(Json(
        blocking(move || logs_dir(&d, &name).map(|dir| runs(&dir))).await?,
    ))
}

/// The end of one process's log of one run (its last 256 KiB).
#[utoipa::path(get, path = "/v1/vms/{name}/logs/{run}/{process}", tag = "machines",
    params(
        ("name" = String, Path, description = "VM name"),
        ("run" = u64, Path, description = "The run, as `GET /v1/vms/{name}/logs` gives it"),
        ("process" = String, Path, description = "`qemu`, `swtpm`, …"),
    ),
    responses(
        (status = 200, description = "The log", body = LogText),
        (status = 404, description = "No such VM, run or process log", body = ApiError),
    ))]
pub(super) async fn read_log(
    State(d): State<Arc<Daemon>>,
    Path((name, run, process)): Path<(String, u64, String)>,
) -> Answer<Json<LogText>> {
    Ok(Json(
        blocking(move || {
            let dir = logs_dir(&d, &name)?;
            let not_found = || {
                Failure::new(
                    ErrorCode::NotFound,
                    format!("这次运行没有进程 {process} 的日志"),
                )
            };
            // Only a log that is there is read: the name asked for is
            // looked up among them, never made into a path.
            let file = runs(&dir)
                .into_iter()
                .find(|r| r.run == run)
                .and_then(|r| r.processes.into_iter().find(|p| *p == process))
                .map(|p| format!("{run}-{p}.log"))
                .ok_or_else(not_found)?;
            let path = dir.join(file);
            let mut f = std::fs::File::open(&path).map_err(|_| not_found())?;
            let len = f.metadata().map_err(|_| not_found())?.len();
            let truncated = len > LOG_TEXT_MAX;
            if truncated {
                f.seek(SeekFrom::Start(len - LOG_TEXT_MAX))
                    .map_err(|_| not_found())?;
            }
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).map_err(|_| not_found())?;
            let mut text = String::from_utf8_lossy(&buf).into_owned();
            if truncated {
                // Start at a whole line.
                if let Some(i) = text.find('\n') {
                    text.drain(..=i);
                }
            }
            Ok::<_, Failure>(LogText {
                run,
                process,
                text,
                truncated,
            })
        })
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_grouped_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        for f in [
            "5-qemu.log",
            "5-swtpm.log",
            "9-qemu.log",
            "x-qemu.log",
            "notes.txt",
        ] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        assert_eq!(
            runs(dir.path()),
            vec![
                LogRun {
                    run: 9,
                    processes: vec!["qemu".into()]
                },
                LogRun {
                    run: 5,
                    processes: vec!["qemu".into(), "swtpm".into()]
                },
            ]
        );
    }
}
