//! Who may talk to the daemon.
//!
//! The socket file's mode and group (0660 root:kiln) are the first gate. This
//! is the second: every connection's peer credentials are checked again, so a
//! socket left with loose permissions still does not let strangers in.

use kiln_api::AuthReason;

/// Credentials of a connected peer, as the kernel reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCred {
    pub uid: u32,
    pub gid: u32,
    pub pid: Option<i32>,
    /// Supplementary groups, read from `/proc/<pid>/status` when available.
    pub groups: Vec<u32>,
}

impl PeerCred {
    /// Builds the credentials of a peer, filling in its supplementary groups.
    pub fn with_proc_groups(uid: u32, gid: u32, pid: Option<i32>) -> Self {
        let groups = pid.map(read_proc_groups).unwrap_or_default();
        Self {
            uid,
            gid,
            pid,
            groups,
        }
    }
}

/// The rules the daemon applies to each connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPolicy {
    /// The uid the daemon itself runs as.
    pub daemon_uid: u32,
    /// Members of this group are allowed (the socket's group).
    pub group: Option<u32>,
    /// Extra uids allowed by name.
    pub allowed_uids: Vec<u32>,
}

impl AccessPolicy {
    /// Returns why `peer` is allowed, or `None` if it is not.
    pub fn authorize(&self, peer: &PeerCred) -> Option<AuthReason> {
        if peer.uid == 0 {
            return Some(AuthReason::Root);
        }
        if peer.uid == self.daemon_uid {
            return Some(AuthReason::DaemonUser);
        }
        if self.allowed_uids.contains(&peer.uid) {
            return Some(AuthReason::AllowedUser);
        }
        match self.group {
            Some(g) if peer.gid == g || peer.groups.contains(&g) => Some(AuthReason::Group),
            _ => None,
        }
    }
}

fn read_proc_groups(pid: i32) -> Vec<u32> {
    kiln_hostinfo::runtime::process_status(std::path::Path::new("/"), pid)
        .map(|s| parse_groups_line(&s))
        .unwrap_or_default()
}

/// Parses the `Groups:` line of a `/proc/<pid>/status` file.
fn parse_groups_line(status: &str) -> Vec<u32> {
    status
        .lines()
        .find_map(|l| l.strip_prefix("Groups:"))
        .map(|rest| {
            rest.split_whitespace()
                .filter_map(|g| g.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(uid: u32, gid: u32, groups: &[u32]) -> PeerCred {
        PeerCred {
            uid,
            gid,
            pid: None,
            groups: groups.to_vec(),
        }
    }

    fn policy() -> AccessPolicy {
        AccessPolicy {
            daemon_uid: 0,
            group: Some(970),
            allowed_uids: vec![1500],
        }
    }

    #[test]
    fn root_is_always_allowed() {
        assert_eq!(policy().authorize(&peer(0, 0, &[])), Some(AuthReason::Root));
    }

    #[test]
    fn group_membership_counts_primary_and_supplementary() {
        let p = policy();
        assert_eq!(p.authorize(&peer(1000, 970, &[])), Some(AuthReason::Group));
        assert_eq!(
            p.authorize(&peer(1000, 1000, &[10, 970])),
            Some(AuthReason::Group)
        );
    }

    #[test]
    fn allowed_uid_and_daemon_user() {
        assert_eq!(
            policy().authorize(&peer(1500, 1500, &[])),
            Some(AuthReason::AllowedUser)
        );
        let dev = AccessPolicy {
            daemon_uid: 1000,
            group: None,
            allowed_uids: vec![],
        };
        assert_eq!(
            dev.authorize(&peer(1000, 1000, &[])),
            Some(AuthReason::DaemonUser)
        );
    }

    #[test]
    fn strangers_are_refused() {
        assert_eq!(policy().authorize(&peer(1001, 1001, &[10, 998])), None);
        let no_group = AccessPolicy {
            group: None,
            ..policy()
        };
        assert_eq!(no_group.authorize(&peer(1001, 970, &[])), None);
    }

    #[test]
    fn parses_proc_status_groups() {
        let status =
            "Name:\tbash\nUid:\t1000\t1000\t1000\t1000\nGroups:\t3 90 998 1000 \nNgid:\t0\n";
        assert_eq!(parse_groups_line(status), vec![3, 90, 998, 1000]);
        assert!(parse_groups_line("Name:\tx\n").is_empty());
    }
}
