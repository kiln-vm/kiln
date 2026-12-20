//! Processes kilnd started or took over: waiting for them and killing them.

use super::*;

/// When process `pid` started, or `None` when there is no such process or
/// it has already exited (a zombie waiting to be reaped).
pub(super) fn start_time(pid: Pid) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name, in parentheses, may contain spaces.
    let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

/// How many seconds process `pid` has been running.
pub(crate) fn running_secs(pid: Pid) -> Option<u64> {
    let ticks = nix::unistd::sysconf(nix::unistd::SysconfVar::CLK_TCK).ok()??;
    let up: f64 = fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let started = start_time(pid)? as f64 / ticks as f64;
    Some((up - started).max(0.0) as u64)
}

/// A process kilnd watches: one it started, or one it took over.
pub(super) enum Process {
    Own(Box<Proc>),
    Adopted {
        pid: Pid,
        /// Becomes readable when the process exits.
        exit: AsyncFd<OwnedFd>,
    },
}

impl Process {
    /// Takes over process `pid`, which is not kilnd's child.
    pub(super) fn adopt(rec: &RecordedProc) -> io::Result<Process> {
        let pid = Pid::from_raw(rec.pid);
        // SAFETY: pidfd_open takes plain integers and returns a new fd.
        let fd = unsafe { nix::libc::syscall(nix::libc::SYS_pidfd_open, rec.pid, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the fd was just created and is owned by nobody else.
        let fd = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
        // The PID may have been reused between the check and pidfd_open.
        if !rec.alive() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "进程已经退出"));
        }
        Ok(Process::Adopted {
            pid,
            // SAFETY: the AsyncFd owns the pidfd; nothing else closes or
            // replaces it while it is registered.
            exit: unsafe { AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE)? },
        })
    }

    pub(super) fn pid(&self) -> Option<Pid> {
        match self {
            Process::Own(p) => p.pid(),
            Process::Adopted { pid, .. } => Some(*pid),
        }
    }

    /// Waits for it to exit; its exit status when kilnd started it (a
    /// process taken over is not kilnd's child, so its status is not
    /// known).
    pub(super) async fn wait(&mut self) -> Option<ExitStatus> {
        match self {
            Process::Own(p) => p.child.wait().await.ok(),
            Process::Adopted { exit, .. } => {
                drop(exit.readable().await);
                None
            }
        }
    }

    /// Kills the process and its group and waits for it.
    pub(super) async fn kill(&mut self) {
        if let Some(pid) = self.pid() {
            let _ = killpg(pid, Signal::SIGKILL);
        }
        self.wait().await;
    }
}

/// A process kilnd started, with the log its output goes to.
pub(super) struct Proc {
    pub(super) name: String,
    pub(super) child: Child,
    pub(super) log: PathBuf,
}

impl Proc {
    pub(super) fn pid(&self) -> Option<Pid> {
        self.child.id().map(|id| Pid::from_raw(id as i32))
    }

    /// Kills the process and its group and waits for it.
    pub(super) async fn kill(&mut self) {
        if let Some(pid) = self.pid() {
            let _ = killpg(pid, Signal::SIGKILL);
        }
        let _ = self.child.wait().await;
    }

    /// Why the process exited, with the end of its log.
    pub(super) fn failure(&self, status: ExitStatus) -> String {
        let tail = log_tail(&self.log);
        if tail.is_empty() {
            format!("{} 退出了（{status}）", self.name)
        } else {
            format!("{} 退出了（{status}）：{tail}", self.name)
        }
    }
}
