//! Starting a plan: delivering its resources, starting the helpers and
//! QEMU, connecting to QMP.

use super::*;

/// Refuses plans that cannot be started.
pub(super) fn startable(plan: &Plan) -> Result<(), StartError> {
    if !plan.ok {
        return Err(StartError::PlanErrors(
            plan.notes
                .iter()
                .filter(|n| n.level == Level::Error)
                .map(|n| n.message.clone())
                .collect(),
        ));
    }
    if plan.vm_id.is_none() {
        return Err(StartError::PlanErrors(vec![
            "配置还没有虚拟机 ID：保存一次配置就会生成".into(),
        ]));
    }
    // On the plan as it starts: plugins, edits and one-off options applied.
    let problems = plan.resource_problems();
    if !problems.is_empty() {
        return Err(StartError::PlanErrors(problems));
    }
    Ok(())
}

/// A reference with no delivered value: the plan check rules it out, so
/// this is a bug in Kiln.
fn unreferable(e: &kiln_plan::RenderError) -> StartError {
    StartError::Internal(format!("计划通过了检查，但{e}"))
}

pub(super) struct Launched {
    pub(super) qmp: Qmp,
    pub(super) events: Events,
    pub(super) qemu: Proc,
    pub(super) helpers: Vec<Proc>,
    /// QEMU's command line as started.
    pub(super) argv: Vec<String>,
    pub(super) sockets: Sockets,
    /// Device files handed to the QEMU user, to give back when it stops.
    pub(super) grants: Vec<Grant>,
    pub(super) notes: Vec<String>,
}

/// Where a running VM's control and screen sockets are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Sockets {
    pub(super) qmp: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) vnc: Option<PathBuf>,
}

pub(super) async fn launch(
    plan: &Plan,
    instance: &Instance,
    host: &Arc<HostChanges>,
    run_as: &RunAs,
    host_root: &Path,
) -> Result<Launched, StartError> {
    let delivered = {
        let (p, i, r, root) = (
            plan.clone(),
            instance.clone(),
            run_as.clone(),
            host_root.to_owned(),
        );
        tokio::task::spawn_blocking(move || deliver(&p, &i, &r, &root))
            .await
            .map_err(|e| StartError::LaunchFailed(e.to_string()))??
    };
    let fail = async |mut helpers: Vec<Proc>, delivered: Delivered, e: StartError| {
        kill_all(&mut helpers).await;
        for w in delivered.release() {
            tracing::warn!(vm = %plan.vm, warning = %w, "giving back resources");
        }
        Err(e)
    };
    let socket = |id: &str| delivered.socket(id).map(Path::to_path_buf);
    let (Some(qmp), vnc) = (
        socket(&plan.qemu.qmp),
        plan.qemu.vnc.as_deref().and_then(socket),
    ) else {
        return fail(Vec::new(), delivered, StartError::NoQmp).await;
    };
    let sockets = Sockets { qmp, vnc };

    let mut helpers = Vec::new();
    for h in &plan.helpers {
        let started = match delivered.helper_argv(&h.binary, &h.args) {
            Ok(argv) => {
                let ready = h.ready.as_deref().and_then(socket);
                start_helper(&h.name, &argv, ready.as_deref(), instance, run_as)
                    .await
                    .map_err(StartError::LaunchFailed)
            }
            Err(e) => Err(unreferable(&e)),
        };
        match started {
            Ok(p) => helpers.push(p),
            Err(e) => return fail(helpers, delivered, e).await,
        }
    }

    let argv = match delivered.qemu_argv(plan) {
        Ok(argv) => argv,
        Err(e) => return fail(helpers, delivered, unreferable(&e)).await,
    };
    let spawned = spawn(
        "QEMU",
        &argv,
        &instance.log("qemu"),
        run_as,
        delivered.keep(),
        &plan.qemu.env.vars(),
    );
    let mut delivered = delivered;
    // QEMU has its own copies now; a new tap lives as long as QEMU does.
    delivered.close_files();
    let mut qemu = match spawned {
        Ok(p) => p,
        Err(e) => return fail(helpers, delivered, StartError::LaunchFailed(e)).await,
    };

    let pids: Vec<u32> = std::iter::once(&qemu)
        .chain(&helpers)
        .filter_map(|p| p.pid())
        .map(|p| p.as_raw() as u32)
        .collect();
    let (hc, p) = (host.clone(), plan.clone());
    let scoped = tokio::task::spawn_blocking(move || hc.into_scope(&p, &pids))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    if let Err(e) = scoped {
        // A process that exits at once never enters the scope; then its
        // own error is the one to tell.
        let exited = match timeout(Duration::from_millis(500), qemu.child.wait()).await {
            Ok(Ok(status)) if !status.success() => Some(qemu.failure(status)),
            _ => helpers.iter_mut().find_map(|h| match h.child.try_wait() {
                Ok(Some(status)) => Some(h.failure(status)),
                _ => None,
            }),
        };
        qemu.kill().await;
        let e = match exited {
            Some(why) => StartError::LaunchFailed(why),
            None => StartError::HostChangeFailed(e),
        };
        return fail(helpers, delivered, e).await;
    }

    match connect_and_run(plan, &sockets.qmp, &mut qemu, &mut helpers).await {
        Ok((qmp, events)) => Ok(Launched {
            qmp,
            events,
            qemu,
            helpers,
            argv,
            sockets,
            grants: std::mem::take(&mut delivered.grants),
            notes: std::mem::take(&mut delivered.notes),
        }),
        Err(e) => {
            // A QEMU that died while kilnd talked to it explains itself in
            // its log.
            let e = match timeout(Duration::from_millis(500), qemu.child.wait()).await {
                Ok(Ok(status)) if !status.success() => qemu.failure(status),
                _ => e,
            };
            qemu.kill().await;
            fail(helpers, delivered, StartError::LaunchFailed(e)).await
        }
    }
}

/// Connects to QEMU's QMP socket, pins its threads and resumes the guest.
pub(super) async fn connect_and_run(
    plan: &Plan,
    qmp_path: &Path,
    qemu: &mut Proc,
    helpers: &mut [Proc],
) -> Result<(Qmp, Events), String> {
    let deadline = Instant::now() + STARTUP;
    let (qmp, events) = loop {
        if let Some(status) = qemu.child.try_wait().map_err(|e| e.to_string())? {
            return Err(qemu.failure(status));
        }
        for h in helpers.iter_mut() {
            if let Some(status) = h.child.try_wait().map_err(|e| e.to_string())? {
                return Err(h.failure(status));
            }
        }
        if qmp_path.exists() {
            match timeout(Duration::from_secs(5), Qmp::connect(qmp_path)).await {
                Ok(Ok(c)) => break c,
                Ok(Err(kiln_qmp::Error::Io(_))) | Err(_) => {}
                Ok(Err(e)) => return Err(e.to_string()),
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "QEMU 在 {} 秒内没有打开 QMP 控制通道",
                STARTUP.as_secs()
            ));
        }
        sleep(Duration::from_millis(50)).await;
    };

    let pid = qemu.pid().ok_or("QEMU 已经退出")?;
    place_threads(&qmp, pid, &plan.placement).await?;
    qmp.cont().await.map_err(|e| e.to_string())?;
    Ok((qmp, events))
}

pub(super) async fn kill_all(procs: &mut [Proc]) {
    for p in procs.iter_mut().rev() {
        p.kill().await;
    }
}

/// Starts helper `name` and waits until it has made its `ready` socket.
pub(super) async fn start_helper(
    name: &str,
    argv: &[String],
    ready: Option<&Path>,
    instance: &Instance,
    run_as: &RunAs,
) -> Result<Proc, String> {
    let mut p = spawn(name, argv, &instance.log(name), run_as, Vec::new(), &[])?;
    let Some(sock) = ready else {
        return Ok(p);
    };
    let deadline = Instant::now() + STARTUP;
    while !sock.exists() {
        if let Some(status) = p.child.try_wait().map_err(|e| e.to_string())? {
            return Err(p.failure(status));
        }
        if Instant::now() >= deadline {
            p.kill().await;
            return Err(format!("{name} 在 {} 秒内没有就绪", STARTUP.as_secs()));
        }
        sleep(Duration::from_millis(20)).await;
    }
    Ok(p)
}

/// Starts `argv` as `run_as` in a new session with output to `log`, with
/// the open files `keep` and the environment `env`. The new session keeps
/// the process alive when kilnd exits or restarts, and gives it its own
/// process group to kill.
pub(super) fn spawn(
    name: &str,
    argv: &[String],
    log: &Path,
    run_as: &RunAs,
    keep: Vec<RawFd>,
    env: &[(&str, &str)],
) -> Result<Proc, String> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| format!("{name} 没有命令"))?;
    let out = fs::File::create(log).map_err(|e| format!("无法创建 {}：{e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .envs(env.iter().copied())
        .kill_on_drop(false);
    // SAFETY: the setup only makes system calls (setsid, fcntl, setrlimit,
    // setgroups, setgid, setuid) with what was prepared before the fork.
    unsafe {
        cmd.pre_exec(run_as.child_setup(keep));
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 {name}（{program}）：{e}"))?;
    Ok(Proc {
        name: name.to_owned(),
        child,
        log: log.to_owned(),
    })
}

/// The last few KiB of a log, as one line.
pub(super) fn log_tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}
