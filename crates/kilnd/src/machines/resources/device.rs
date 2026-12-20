//! Host devices passed through: their device files are handed to QEMU's
//! user while the VM runs ([`Grant`]) and given back after.

use std::os::unix::fs::MetadataExt;

use super::*;

/// A file or device handed to the QEMU user, with what it was before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::machines) struct Grant {
    pub(in crate::machines) path: String,
    pub(in crate::machines) uid: u32,
    pub(in crate::machines) gid: u32,
    pub(in crate::machines) mode: u32,
    /// The user it was given to.
    pub(in crate::machines) to: u32,
    /// The QEMU device it is for, when it was plugged in while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::machines) device: Option<String>,
}

/// Gives `path` to `to` (uid, gid) with mode 0600; `None` when it is
/// already theirs.
pub(in crate::machines) fn grant(path: &str, to: (u32, u32)) -> Result<Option<Grant>, String> {
    let m = fs::metadata(path).map_err(|e| e.to_string())?;
    if m.uid() == to.0 {
        return Ok(None);
    }
    let g = Grant {
        path: path.to_string(),
        uid: m.uid(),
        gid: m.gid(),
        mode: m.mode() & 0o7777,
        to: to.0,
        device: None,
    };
    nix::unistd::chown(
        path,
        Some(nix::unistd::Uid::from_raw(to.0)),
        Some(nix::unistd::Gid::from_raw(to.1)),
    )
    .map_err(io::Error::from)
    .and_then(|_| fs::set_permissions(path, fs::Permissions::from_mode(0o600)))
    .map_err(|e| e.to_string())?;
    Ok(Some(g))
}

/// Gives a granted file back, unless it is gone or someone else changed it
/// meanwhile (a device node that came back is a new one). Returns what went
/// wrong.
fn restore(g: &Grant) -> Option<String> {
    let m = fs::metadata(&g.path).ok()?;
    if m.uid() != g.to {
        return None;
    }
    nix::unistd::chown(
        g.path.as_str(),
        Some(nix::unistd::Uid::from_raw(g.uid)),
        Some(nix::unistd::Gid::from_raw(g.gid)),
    )
    .map_err(io::Error::from)
    .and_then(|_| fs::set_permissions(&g.path, fs::Permissions::from_mode(g.mode)))
    .err()
    .map(|e| format!("{} 没能还原权限：{e}", g.path))
}

/// Gives every grant back, last first.
pub(in crate::machines) fn restore_all(grants: &[Grant]) -> Vec<String> {
    grants.iter().rev().filter_map(restore).collect()
}

/// `0x258a` → 0x258a.
pub(super) fn hex_id(s: &str) -> Option<u16> {
    u16::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).ok()
}

/// The device files of the host USB devices `target` matches now.
pub(in crate::machines) fn usb_nodes(target: &UsbTarget) -> Vec<String> {
    let mut out: Vec<String> = kiln_hostinfo::usb_devices(Path::new("/"))
        .into_iter()
        .filter(|d| match target {
            UsbTarget::Address { bus, addr } => d.bus == *bus && d.device == *addr,
            UsbTarget::Ids { vendor, product } => {
                hex_id(&d.vendor) == Some(*vendor) && hex_id(&d.product) == Some(*product)
            }
        })
        .map(|d| format!("/dev/bus/usb/{:03}/{:03}", d.bus, d.device))
        .collect();
    out.sort();
    out
}
