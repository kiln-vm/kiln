//! Images: checked against the plan, then opened for QEMU.

use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;

use kiln_plan::{ImageFormat, ResourceId};

use super::*;

/// Refuses to start when the image below `path` is not the one the plan
/// was made with: QEMU would otherwise run on a chain nobody checked.
pub(super) fn verify(
    id: &ResourceId,
    path: &str,
    format: ImageFormat,
    planned: Option<String>,
) -> Result<(), DeliveryError> {
    if format != ImageFormat::Qcow2 {
        return Ok(());
    }
    let found = kiln_hostinfo::read_image(Path::new("/"), path);
    if let Some(p) = found.problem {
        return Err(DeliveryError::OpenImage {
            id: id.clone(),
            path: path.to_string(),
            error: p.to_string(),
        });
    }
    let found = found.backing.map(|b| b.path.unwrap_or(b.name));
    if found != planned {
        return Err(DeliveryError::ImageChanged {
            id: id.clone(),
            path: path.to_string(),
            planned,
            found,
        });
    }
    Ok(())
}

/// Opens an image the ways QEMU may ask for it: QEMU picks the open file
/// whose access mode and O_DIRECT match what it wants.
pub(super) fn open(path: &str, writable: bool) -> Result<Vec<OwnedFd>, String> {
    let mut fds = Vec::new();
    let modes: &[bool] = if writable { &[true, false] } else { &[false] };
    for &write in modes {
        for direct in [false, true] {
            let mut o = fs::OpenOptions::new();
            o.read(true).write(write);
            if direct {
                o.custom_flags(libc::O_DIRECT);
            }
            match o.open(path) {
                Ok(f) => fds.push(OwnedFd::from(f)),
                // Some file systems (tmpfs) have no O_DIRECT.
                Err(e) if direct && e.raw_os_error() == Some(libc::EINVAL) => {}
                Err(e) if !write || fds.is_empty() => {
                    return Err(format!("{e}{}", if write { "（读写）" } else { "" }));
                }
                Err(_) => {}
            }
        }
    }
    Ok(fds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_backing_file_makes_the_plan_stale() {
        let Some(qemu_img) = ["/usr/bin/qemu-img"]
            .into_iter()
            .find(|p| Path::new(p).exists())
        else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.img");
        let other = dir.path().join("other.img");
        let top = dir.path().join("top.qcow2");
        fs::write(&base, [0u8; 65536]).unwrap();
        fs::write(&other, [0u8; 65536]).unwrap();
        let create = |backing: &Path| {
            let _ = fs::remove_file(&top);
            assert!(
                std::process::Command::new(qemu_img)
                    .args(["create", "-q", "-f", "qcow2", "-F", "raw", "-b"])
                    .arg(backing)
                    .arg(&top)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        create(&base);
        let top_s = top.display().to_string();
        let planned = Some(base.display().to_string());
        verify(
            &ResourceId::new("image:d").unwrap(),
            &top_s,
            ImageFormat::Qcow2,
            planned.clone(),
        )
        .unwrap();
        create(&other);
        let e = verify(
            &ResourceId::new("image:d").unwrap(),
            &top_s,
            ImageFormat::Qcow2,
            planned,
        )
        .unwrap_err();
        assert!(matches!(e, DeliveryError::ImageChanged { .. }), "{e}");
        assert!(e.to_string().contains("重新生成计划"));
        // Raw images have no chain to check.
        verify(
            &ResourceId::new("image:d").unwrap(),
            &top_s,
            ImageFormat::Raw,
            None,
        )
        .unwrap();
    }
}
