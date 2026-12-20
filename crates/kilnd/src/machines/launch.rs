//! Starting a plan: preparing files, starting the helpers and QEMU, connecting to QMP.

use super::*;

/// Refuses plans that cannot be started.
pub(super) fn startable(plan: &Plan) -> Result<(), String> {
    if !plan.ok {
        let errors: Vec<_> = plan
            .notes
            .iter()
            .filter(|n| n.level == Level::Error)
            .map(|n| n.message.as_str())
            .collect();
        return Err(format!("计划有错误，不能启动：{}", errors.join("；")));
    }
    if qmp_socket(plan).is_none() {
        return Err("计划里没有 QMP 控制通道（参数 qmp）".into());
    }
    Ok(())
}

/// The VM's run directory, where kilnd keeps its own files: the one above
/// QEMU's socket directory `qemu/` (VMs started by Kiln 0.6 had their
/// sockets directly in it).
pub(super) fn run_dir_of(qmp: &Path) -> PathBuf {
    let sockets = qmp.parent().unwrap_or(Path::new("/"));
    match sockets.file_name() {
        Some(n) if n == "qemu" => sockets.parent().unwrap_or(sockets).to_path_buf(),
        _ => sockets.to_path_buf(),
    }
}

/// The path of the QMP socket, from the `qmp` argument.
pub(super) fn qmp_socket(plan: &Plan) -> Option<PathBuf> {
    let head = plan.arg("qmp")?.value.as_ref()?.0.first()?;
    if head.key.is_some() {
        return None;
    }
    head.value.strip_prefix("unix:").map(PathBuf::from)
}

pub(super) struct Launched {
    pub(super) qmp: Qmp,
    pub(super) events: Events,
    pub(super) qemu: Proc,
    pub(super) helpers: Vec<Proc>,
    /// Device files handed to the QEMU user, to give back when it stops.
    pub(super) grants: Vec<Grant>,
    pub(super) notes: Vec<String>,
}

pub(super) async fn launch(
    plan: &Plan,
    host: &Arc<HostChanges>,
    run_as: &RunAs,
) -> Result<Launched, String> {
    for p in &plan.prepare {
        prepare(p, run_as)?;
    }
    let qmp_path = qmp_socket(plan).expect("checked by startable");
    let run_dir = run_dir_of(&qmp_path);

    let mut helpers = Vec::new();
    for h in &plan.helpers {
        match start_helper(h, &run_dir, run_as).await {
            Ok(p) => helpers.push(p),
            Err(e) => {
                kill_all(&mut helpers).await;
                return Err(e);
            }
        }
    }

    if let Err(e) = remove_stale(&qmp_path) {
        kill_all(&mut helpers).await;
        return Err(e);
    }
    let prepared = {
        let (binary, args, dir, ra) = (
            plan.qemu.binary.clone(),
            plan.qemu.args.clone(),
            run_dir.clone(),
            run_as.clone(),
        );
        tokio::task::spawn_blocking(move || prepare_qemu(&binary, &args, &dir, &ra))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };
    let prepared = match prepared {
        Ok(p) => p,
        Err(e) => {
            kill_all(&mut helpers).await;
            return Err(e);
        }
    };
    let log = run_dir.join("qemu.log");
    let tz = plan.qemu.timezone.as_deref().map(|tz| ("TZ", tz));
    let spawned = spawn_with(
        "QEMU",
        &prepared.argv,
        &log,
        run_as,
        prepared.keep(),
        tz.as_slice(),
    );
    // QEMU has its own copies now; a new tap lives as long as QEMU does.
    let Prepared { grants, notes, .. } = prepared;
    let fail = async |mut helpers: Vec<Proc>, e: String| {
        kill_all(&mut helpers).await;
        restore_all(&grants);
        Err(e)
    };
    let mut qemu = match spawned {
        Ok(p) => p,
        Err(e) => return fail(helpers, e).await,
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
        qemu.kill().await;
        return fail(helpers, e).await;
    }

    match connect_and_run(plan, &qmp_path, &mut qemu, &mut helpers).await {
        Ok((qmp, events)) => Ok(Launched {
            qmp,
            events,
            qemu,
            helpers,
            grants,
            notes,
        }),
        Err(e) => {
            // A QEMU that died while kilnd talked to it explains itself in
            // its log.
            let e = match timeout(Duration::from_millis(500), qemu.child.wait()).await {
                Ok(Ok(status)) if !status.success() => qemu.failure(status),
                _ => e,
            };
            qemu.kill().await;
            fail(helpers, e).await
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

pub(super) fn prepare(p: &Prepare, run_as: &RunAs) -> Result<(), String> {
    match p {
        Prepare::Dir { path, mode, qemu } => {
            let mode =
                u32::from_str_radix(mode, 8).map_err(|_| format!("{path}：权限 {mode} 无效"))?;
            fs::create_dir_all(path).map_err(|e| format!("无法创建目录 {path}：{e}"))?;
            fs::set_permissions(path, fs::Permissions::from_mode(mode))
                .map_err(|e| format!("无法设置 {path} 的权限：{e}"))?;
            if *qemu {
                own_dir(path, run_as)?;
            }
            Ok(())
        }
        Prepare::CopyIfMissing { from, to } => {
            if Path::new(to).exists() {
                return Ok(());
            }
            // Copy under a temporary name, so a failed copy leaves nothing
            // that looks complete.
            let tmp = format!("{to}.kiln-tmp");
            fs::copy(from, &tmp)
                .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)))
                .and_then(|_| fs::rename(&tmp, to))
                .map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("无法把 {from} 复制到 {to}：{e}")
                })
        }
    }
}

/// Removes a socket left over from an earlier run. Anything else at that
/// path is an error: kilnd never deletes what it did not create.
pub(super) fn remove_stale(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}：{e}", path.display())),
        Ok(m) if m.file_type().is_socket() => {
            fs::remove_file(path).map_err(|e| format!("无法删除旧的 {}：{e}", path.display()))
        }
        Ok(_) => Err(format!("{} 已存在，但不是 socket", path.display())),
    }
}

pub(super) async fn start_helper(
    h: &Helper,
    run_dir: &Path,
    run_as: &RunAs,
) -> Result<Proc, String> {
    if let Some(sock) = &h.socket {
        remove_stale(Path::new(sock))?;
    }
    let log = run_dir.join(format!("{}.log", h.name));
    let mut p = spawn(&h.name, &h.argv, &log, run_as, Vec::new())?;
    let Some(sock) = &h.socket else {
        return Ok(p);
    };
    let deadline = Instant::now() + STARTUP;
    while !Path::new(sock).exists() {
        if let Some(status) = p.child.try_wait().map_err(|e| e.to_string())? {
            return Err(p.failure(status));
        }
        if Instant::now() >= deadline {
            p.kill().await;
            return Err(format!("{} 在 {} 秒内没有就绪", h.name, STARTUP.as_secs()));
        }
        sleep(Duration::from_millis(20)).await;
    }
    Ok(p)
}

/// Starts `argv` as `run_as` in a new session with output to `log`, with
/// the open files `keep`. The new session keeps the process alive when
/// kilnd exits or restarts, and gives it its own process group to kill.
pub(super) fn spawn(
    name: &str,
    argv: &[String],
    log: &Path,
    run_as: &RunAs,
    keep: Vec<RawFd>,
) -> Result<Proc, String> {
    spawn_with(name, argv, log, run_as, keep, &[])
}

/// [`spawn`] with extra environment variables.
pub(super) fn spawn_with(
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
