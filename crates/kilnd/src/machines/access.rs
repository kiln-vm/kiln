//! Who QEMU runs as.
//!
//! QEMU and its helpers run as a dedicated user (`--qemu-user`, default
//! `kiln-qemu`) when kilnd is root. kilnd delivers what needs more than
//! that (see `resources`); QEMU's own seccomp sandbox (`-sandbox`, in the
//! plan) then keeps it from changing its identity, starting programs or
//! setting its own scheduling.

use std::ffi::CString;

use super::*;

/// Who QEMU and its helpers run as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RunAs {
    /// As kilnd itself: kilnd is not root, or `--qemu-user root`.
    #[default]
    Kilnd,
    /// Switch to this user before starting.
    User {
        name: String,
        uid: u32,
        gid: u32,
        groups: Vec<u32>,
    },
    /// kilnd is root but the user does not exist: VMs do not start.
    Missing(String),
}

impl RunAs {
    /// The user named `name`, when kilnd is root.
    pub fn resolve(name: &str) -> Result<RunAs, String> {
        if !nix::unistd::geteuid().is_root() || name == "root" {
            return Ok(RunAs::Kilnd);
        }
        let user =
            nix::unistd::User::from_name(name).map_err(|e| format!("查找用户 {name}：{e}"))?;
        let Some(u) = user else {
            return Ok(RunAs::Missing(name.to_string()));
        };
        if u.uid.is_root() {
            return Ok(RunAs::Kilnd);
        }
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let groups = nix::unistd::getgrouplist(&cname, u.gid)
            .map_err(|e| format!("查找用户 {name} 所在的组：{e}"))?
            .into_iter()
            .map(|g| g.as_raw())
            .collect();
        Ok(RunAs::User {
            name: name.to_string(),
            uid: u.uid.as_raw(),
            gid: u.gid.as_raw(),
            groups,
        })
    }

    /// The uid and gid to give files and devices to; `None` when QEMU runs
    /// as kilnd.
    pub fn ids(&self) -> Option<(u32, u32)> {
        match self {
            RunAs::User { uid, gid, .. } => Some((*uid, *gid)),
            _ => None,
        }
    }

    /// Refuses to start anything when the user is missing.
    pub fn check(&self) -> Result<(), super::StartError> {
        match self {
            RunAs::Missing(name) => Err(super::StartError::NoQemuUser(name.clone())),
            _ => Ok(()),
        }
    }

    /// What runs in the child between fork and exec: drop to the user,
    /// keep `keep` open across exec. Everything it needs is computed here,
    /// before the fork.
    pub(super) fn child_setup(
        &self,
        keep: Vec<RawFd>,
    ) -> impl FnMut() -> io::Result<()> + Send + Sync + 'static {
        let root = nix::unistd::geteuid().is_root();
        let user = match self {
            RunAs::User {
                uid, gid, groups, ..
            } => Some((
                nix::unistd::Uid::from_raw(*uid),
                nix::unistd::Gid::from_raw(*gid),
                groups
                    .iter()
                    .map(|g| nix::unistd::Gid::from_raw(*g))
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        };
        move || {
            let io = |e: nix::Error| io::Error::from_raw_os_error(e as i32);
            nix::unistd::setsid().map_err(io)?;
            for fd in &keep {
                // SAFETY: fcntl on a descriptor number; no memory involved.
                if unsafe { libc::fcntl(*fd, libc::F_SETFD, 0) } == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            if root {
                // VFIO pins all guest memory, which counts as locked memory.
                use nix::sys::resource::{RLIM_INFINITY, Resource, setrlimit};
                setrlimit(Resource::RLIMIT_MEMLOCK, RLIM_INFINITY, RLIM_INFINITY).map_err(io)?;
            }
            if let Some((uid, gid, groups)) = &user {
                nix::unistd::setgroups(groups).map_err(io)?;
                nix::unistd::setgid(*gid).map_err(io)?;
                nix::unistd::setuid(*uid).map_err(io)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_user_stops_the_start() {
        let e = RunAs::Missing("kiln-qemu".into())
            .check()
            .unwrap_err()
            .to_string();
        assert!(e.contains("kiln-qemu") && e.contains("--qemu-user root"));
        assert!(RunAs::Kilnd.check().is_ok());
    }
}
