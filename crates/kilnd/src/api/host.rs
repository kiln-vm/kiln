//! The host: facts, advice, CPU use, status, settings (`host.toml`), QEMU
//! checks, timer measurements and the host changes in effect.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use kiln_api::{
    ApiError, CpuAllocation, EditRequest, ErrorCode, HostChangeGroup, HostConfigDocument,
    HostConfigEdited, HostInfo, HostStatus, QemuCheck, VmCpus,
};

use super::{Answer, Failure, OptionalJson, blocking, host_config, off_thread, probe};
use crate::daemon::Daemon;
use crate::tool::ToolError;

/// What kilnd knows about the host: CPU topology, memory, KVM, IOMMU,
/// PCI and USB devices, firmware.
#[utoipa::path(get, path = "/v1/host", tag = "host",
    responses((status = 200, description = "Host facts", body = HostInfo)))]
pub(super) async fn host(State(d): State<Arc<Daemon>>) -> Json<HostInfo> {
    Json(probe(&d).await)
}

/// The host's kernel and BIOS settings checked against what VMs need,
/// with suggested kernel command-line options. Changes nothing.
#[utoipa::path(get, path = "/v1/host/advice", tag = "host",
    responses(
        (status = 200, description = "Findings and suggestions", body = kiln_plan::HostAdvice),
        (status = 422, description = "host.toml is not valid", body = ApiError),
    ))]
pub(super) async fn host_advice(
    State(d): State<Arc<Daemon>>,
) -> Answer<Json<kiln_plan::HostAdvice>> {
    let config = host_config(&d).await?;
    let host = probe(&d).await;
    Ok(Json(kiln_plan::advise(&host, &config)))
}

/// Who uses which host CPU now: the host's reserved CPUs and, for every VM
/// that is up, where its vCPUs and other threads run.
#[utoipa::path(get, path = "/v1/host/cpus", tag = "host",
    responses(
        (status = 200, description = "The allocation", body = CpuAllocation),
        (status = 422, description = "host.toml is not valid", body = ApiError),
    ))]
pub(super) async fn host_cpus(State(d): State<Arc<Daemon>>) -> Answer<Json<CpuAllocation>> {
    let config = host_config(&d).await?;
    let host = probe(&d).await;
    let vms = d
        .machines
        .up()
        .into_iter()
        .map(|m| VmCpus {
            vm: m.name.clone(),
            threads: m.spec().map(|s| s.cpu.threads).unwrap_or(1),
            placement: m.placement(),
        })
        .collect();
    Ok(Json(CpuAllocation {
        reserved: kiln_plan::host_reserved(&host, &config).to_string(),
        vms,
    }))
}

/// Who the host is and how it is doing now: names, uptime, load, memory,
/// QEMU version. Changes from moment to moment; plans do not use it.
#[utoipa::path(get, path = "/v1/host/status", tag = "host",
    responses((status = 200, description = "Host status", body = HostStatus)))]
pub(super) async fn host_status(State(d): State<Arc<Daemon>>) -> Json<HostStatus> {
    let (d2, root) = (d.clone(), d.host_root.clone());
    let (mut status, qemu) =
        off_thread(move || (kiln_hostinfo::probe_status(&root), d2.default_qemu())).await;
    status.qemu = qemu_version(&d, Path::new(&qemu)).await;
    Json(status)
}

/// First line of `<qemu> --version`; asked again when the binary changes,
/// or when it did not answer before.
async fn qemu_version(d: &Daemon, binary: &Path) -> Option<String> {
    let path = binary.to_path_buf();
    let modified = off_thread(move || std::fs::metadata(path).and_then(|m| m.modified()))
        .await
        .ok()?;
    let key = (binary.to_path_buf(), modified);
    if let Some(v) = d.qemu_versions.lock().unwrap().get(&key) {
        return Some(v.clone());
    }
    let version = crate::tool::version_line(binary)
        .await
        .ok()
        .filter(|l| !l.is_empty())?;
    d.qemu_versions.lock().unwrap().insert(key, version.clone());
    Some(version)
}

/// Measures how late timers fire on host CPUs (like `cyclictest`), from
/// the host side: one SCHED_FIFO thread per CPU wakes every `interval_us`
/// for `seconds` and records how late it ran, and the interrupts each CPU
/// took meanwhile are counted. CPUs a running VM's vCPUs may use are
/// skipped, so guests are not disturbed. Answers when done; one
/// measurement at a time.
#[utoipa::path(post, path = "/v1/host/bench", tag = "host",
    request_body(content = kiln_api::BenchRequest, description = "What to measure; every field may be left out"),
    responses(
        (status = 200, description = "The measurement", body = kiln_api::BenchResult),
        (status = 409, description = "Another measurement is running (`bench_running`)", body = ApiError),
        (status = 422, description = "Bad settings or no CPU left to measure (`invalid_bench`)", body = ApiError),
    ))]
pub(super) async fn host_bench(
    State(d): State<Arc<Daemon>>,
    OptionalJson(req): OptionalJson<kiln_api::BenchRequest>,
) -> Answer<Json<kiln_api::BenchResult>> {
    let req = req.unwrap_or_default();
    let Ok(_running) = d.bench.clone().try_lock_owned() else {
        return Err(Failure::new(
            ErrorCode::BenchRunning,
            "已经有一次测量在进行，等它结束再测",
        ));
    };
    let host = probe(&d).await;
    let online: Vec<u32> = host
        .cpu
        .cpus
        .iter()
        .filter(|c| c.online)
        .map(|c| c.id)
        .collect();
    let mut busy = std::collections::BTreeMap::new();
    for m in d.machines.up() {
        let p = m.placement();
        let cpus: Vec<u32> = match p.mode {
            kiln_plan::PinMode::None => online.clone(),
            kiln_plan::PinMode::Shared => p
                .pool
                .map(|c| c.cpus().to_vec())
                .unwrap_or_else(|| online.clone()),
            _ if !p.vcpus.is_empty() => p.vcpus.clone(),
            _ => p
                .held
                .map(|c| c.cpus().to_vec())
                .unwrap_or_else(|| online.clone()),
        };
        for cpu in cpus {
            busy.entry(cpu)
                .or_insert_with(|| format!("虚拟机 {} 的 vCPU 可以跑在这个核上", m.name));
        }
    }
    let (settings, skipped) = crate::bench::settings(&req, &online, &busy)
        .map_err(|e| Failure::new(ErrorCode::InvalidBench, e.to_string()))?;
    let root = d.host_root.clone();
    let result = off_thread(move || crate::bench::run(&settings, &root, skipped)).await;
    Ok(Json(result))
}

/// The host changes in effect for running VMs, from their undo journals:
/// what was changed and what stopping the VMs puts back.
#[utoipa::path(get, path = "/v1/host/changes", tag = "host",
    responses((status = 200, description = "Changes in effect, by owner", body = Vec<HostChangeGroup>)))]
pub(super) async fn host_changes(State(d): State<Arc<Daemon>>) -> Json<Vec<HostChangeGroup>> {
    let machines = d.machines.clone();
    Json(off_thread(move || machines.host_changes()).await)
}

/// `host.toml`: its text, the parsed settings and kilnd's own `--qemu`.
#[utoipa::path(get, path = "/v1/host/config", tag = "host",
    responses((status = 200, description = "The file, or a minimal one when it does not exist", body = HostConfigDocument)))]
pub(super) async fn get_host_config(
    State(d): State<Arc<Daemon>>,
) -> Answer<Json<HostConfigDocument>> {
    Ok(Json(blocking(move || crate::hostconf::read(&d)).await?))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct HostConfigParams {
    /// Only replace this revision: refuse with 409 `config_changed` when
    /// the file changed since.
    revision: Option<String>,
}

/// Saves `host.toml` as written, after checking it. Running VMs keep their
/// plans; the settings apply to plans made from now on.
#[utoipa::path(put, path = "/v1/host/config", tag = "host",
    params(HostConfigParams),
    request_body(content = String, content_type = "application/toml"),
    responses(
        (status = 200, description = "Stored", body = HostConfigDocument),
        (status = 409, description = "Changed since `revision`; nothing stored", body = ApiError),
        (status = 422, description = "Not valid; nothing stored", body = ApiError),
    ))]
pub(super) async fn put_host_config(
    State(d): State<Arc<Daemon>>,
    Query(p): Query<HostConfigParams>,
    body: String,
) -> Answer<Json<HostConfigDocument>> {
    let d2 = d.clone();
    let doc = blocking(move || crate::hostconf::write(&d2, &body, p.revision.as_deref())).await?;
    d.machines.log().info(None, "设置：已保存 host.toml");
    Ok(Json(doc))
}

/// Applies field edits to a `host.toml` text, keeping comments, and parses
/// the result; for the settings form. Nothing is stored.
#[utoipa::path(post, path = "/v1/host/config/edit", tag = "host",
    request_body = EditRequest,
    responses(
        (status = 200, description = "The edited text; `issues` when it is not valid", body = HostConfigEdited),
        (status = 422, description = "The starting text is not TOML, or a path does not fit it", body = ApiError),
    ))]
pub(super) async fn edit_host_config(
    Json(req): Json<EditRequest>,
) -> Answer<Json<HostConfigEdited>> {
    let text = kiln_spec::edit_raw(&req.text, &req.edits).map_err(|e| {
        Failure::with_issues(
            ErrorCode::InvalidConfig,
            "the edits do not fit the text",
            e.issues,
        )
    })?;
    let (config, issues) = crate::hostconf::parse(&text);
    Ok(Json(HostConfigEdited {
        text,
        config,
        issues,
    }))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct QemuParams {
    /// The path to check; without it, the QEMU VMs use by default
    /// (host.toml's, else kilnd's `--qemu`).
    binary: Option<String>,
}

/// Whether a path is a QEMU that can be used: an absolute path to an
/// executable file whose `--version` says QEMU. Runs it with `--version`
/// only.
#[utoipa::path(get, path = "/v1/qemu", tag = "host",
    params(QemuParams),
    responses((status = 200, description = "The version, or why it cannot be used", body = QemuCheck)))]
pub(super) async fn check_qemu(
    State(d): State<Arc<Daemon>>,
    Query(p): Query<QemuParams>,
) -> Json<QemuCheck> {
    let given = p
        .binary
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    let binary = match given {
        Some(b) => b,
        None => {
            let d = d.clone();
            off_thread(move || d.default_qemu()).await
        }
    };
    let (version, problem) = match qemu_problem(&binary).await {
        Some(problem) => (None, Some(problem)),
        None => match crate::tool::version_line(Path::new(&binary)).await {
            Ok(first) if first.contains("QEMU emulator version") => (Some(first), None),
            Ok(first) => (None, Some(format!("--version 的输出不像 QEMU：{first}"))),
            Err(ToolError::Failed { stderr, .. }) => {
                (None, Some(format!("--version 失败：{stderr}")))
            }
            Err(ToolError::Unrunnable { error, .. }) => (None, Some(format!("运行不了：{error}"))),
            Err(ToolError::TimedOut { .. }) => (None, Some("--version 5 秒内没有结束".into())),
        },
    };
    Json(QemuCheck {
        binary,
        version,
        problem,
    })
}

/// Why `binary` cannot be a QEMU, before running it.
async fn qemu_problem(binary: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    if !binary.starts_with('/') {
        return Some("要写完整路径，从 / 开始".into());
    }
    let path = PathBuf::from(binary);
    let meta = blocking(move || std::fs::metadata(path)).await;
    match meta {
        Err(_) => Some("这个路径上没有文件".into()),
        Ok(m) if !m.is_file() => Some("这不是一个文件".into()),
        Ok(m) if m.permissions().mode() & 0o111 == 0 => Some("文件不能执行（没有 x 权限）".into()),
        Ok(_) => None,
    }
}
