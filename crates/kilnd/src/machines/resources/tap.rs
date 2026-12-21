//! Tap network devices: opened by kilnd, handed to QEMU as open files.

use std::os::fd::{AsRawFd, OwnedFd};

use kiln_plan::ResourceId;

use super::*;

/// Opens the tap of resource `id`: a new one attached to `bridge`, or the
/// existing `ifname`. A new tap lives as long as the file is open.
pub(super) fn deliver(
    id: &ResourceId,
    bridge: Option<&str>,
    ifname: Option<&str>,
) -> Result<(OwnedFd, String), DeliveryError> {
    if let Some(br) = bridge {
        if !nix::unistd::geteuid().is_root() {
            return Err(DeliveryError::NeedsRoot {
                id: id.clone(),
                what: "把虚拟机接到网桥",
            });
        }
        let (allow, deny, _) = kiln_hostinfo::bridge_acl(Path::new("/"));
        if !kiln_hostinfo::acl_allows(&allow, &deny, br) {
            return Err(DeliveryError::BridgeNotAllowed {
                id: id.clone(),
                bridge: br.to_string(),
            });
        }
    }
    let want = ifname.unwrap_or("kiln%d");
    let (fd, name) = open(want).map_err(|error| DeliveryError::Tap {
        id: id.clone(),
        name: want.to_string(),
        error,
    })?;
    if let Some(br) = bridge {
        attach(&name, br).map_err(|error| DeliveryError::Bridge {
            id: id.clone(),
            tap: name.clone(),
            bridge: br.to_string(),
            error,
        })?;
    }
    Ok((fd, name))
}

#[repr(C)]
struct IfReq {
    name: [libc::c_char; libc::IFNAMSIZ],
    flags: libc::c_short,
    _pad: [u8; 22],
}

/// Opens tap `want` (`kiln%d` for a new one); returns it and its name.
fn open(want: &str) -> Result<(OwnedFd, String), String> {
    if want.len() >= libc::IFNAMSIZ {
        return Err("网卡名太长".into());
    }
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/net/tun")
        .map_err(|e| format!("/dev/net/tun：{e}"))?;
    let mut req = IfReq {
        name: [0; libc::IFNAMSIZ],
        flags: (libc::IFF_TAP | libc::IFF_NO_PI | libc::IFF_VNET_HDR) as libc::c_short,
        _pad: [0; 22],
    };
    for (d, s) in req.name.iter_mut().zip(want.bytes()) {
        *d = s as libc::c_char;
    }
    // SAFETY: TUNSETIFF reads and writes one struct ifreq, which IfReq
    // lays out (name, flags, padding to the union's size).
    if unsafe { libc::ioctl(f.as_raw_fd(), libc::TUNSETIFF, &mut req) } == -1 {
        return Err(io::Error::last_os_error().to_string());
    }
    let got: Vec<u8> = req
        .name
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    Ok((OwnedFd::from(f), String::from_utf8_lossy(&got).into_owned()))
}

const IP_TIMEOUT: Duration = Duration::from_secs(10);

fn attach(tap: &str, bridge: &str) -> Result<(), String> {
    crate::tool::run_sync(
        Path::new("ip"),
        ["link", "set", "dev", tap, "master", bridge, "up"],
        IP_TIMEOUT,
    )
    .map(|_| ())
    .map_err(|e| match e {
        crate::tool::ToolError::Failed { stderr, .. } => stderr,
        other => other.to_string(),
    })
}
