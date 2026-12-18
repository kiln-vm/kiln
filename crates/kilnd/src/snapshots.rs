//! Snapshots of stopped VMs. A snapshot is a qcow2 internal snapshot,
//! named `kiln-<id>`, on every writable disk, plus a copy of the VM's
//! firmware state directory (UEFI variables, TPM). Its record lives in
//! `<state_dir>/snapshots/<vm>/<id>/`. The VM is kept from starting while
//! a snapshot is taken, rolled back or deleted.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_api::Snapshot;
use kiln_spec::{DiskFormat, DiskMedia, VmSpec};
use serde::{Deserialize, Serialize};

use crate::daemon::Daemon;

/// qemu-img may rewrite a large image's tables.
const TIMEOUT: Duration = Duration::from_secs(600);
/// Labels longer than this are cut.
const MAX_LABEL: usize = 80;

#[derive(Debug)]
pub enum SnapshotError {
    NotFound,
    /// The VM is running, starting, or held by another snapshot operation.
    Busy(String),
    /// A disk Kiln cannot snapshot (raw image, block device).
    Unsupported(String),
    Failed(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::NotFound => f.write_str("没有这个快照"),
            SnapshotError::Busy(m) | SnapshotError::Unsupported(m) | SnapshotError::Failed(m) => {
                f.write_str(m)
            }
        }
    }
}

/// What is kept in `meta.json`.
#[derive(Debug, Serialize, Deserialize)]
struct Meta {
    id: String,
    #[serde(default)]
    label: Option<String>,
    created: u64,
    disks: Vec<String>,
}

fn root(d: &Daemon, vm: &str) -> PathBuf {
    PathBuf::from(&d.plan.state_dir).join("snapshots").join(vm)
}

fn vm_state(d: &Daemon, vm: &str) -> PathBuf {
    PathBuf::from(&d.plan.state_dir).join("vms").join(vm)
}

fn tag(id: &str) -> String {
    format!("kiln-{id}")
}

/// The images a snapshot covers: writable disks, all of them qcow2.
fn disks(spec: &VmSpec) -> Result<Vec<String>, SnapshotError> {
    let mut out = Vec::new();
    let mut other = Vec::new();
    for disk in spec
        .disks
        .iter()
        .filter(|x| x.media == DiskMedia::Disk && !x.readonly)
    {
        let format = disk.format.or_else(|| kiln_spec::guess_format(&disk.path));
        if format == Some(DiskFormat::Qcow2) && !disk.path.starts_with("/dev/") {
            out.push(disk.path.clone());
        } else {
            other.push(disk.path.clone());
        }
    }
    if !other.is_empty() {
        return Err(SnapshotError::Unsupported(format!(
            "只有 qcow2 镜像能拍快照，这些磁盘不是：{}",
            other.join("、")
        )));
    }
    if out.is_empty() {
        return Err(SnapshotError::Unsupported(
            "这台虚拟机没有可写的磁盘，没什么可拍".into(),
        ));
    }
    Ok(out)
}

async fn qemu_img(d: &Daemon, args: &[&str]) -> Result<String, SnapshotError> {
    let out = tokio::process::Command::new(&d.qemu_img)
        .args(args)
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(TIMEOUT, out).await {
        Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(Ok(o)) => Err(SnapshotError::Failed(format!(
            "qemu-img 失败：{}",
            String::from_utf8_lossy(&o.stderr).trim()
        ))),
        Ok(Err(e)) => Err(SnapshotError::Failed(format!(
            "运行不了 {}：{e}",
            d.qemu_img.display()
        ))),
        Err(_) => Err(SnapshotError::Failed("qemu-img 10 分钟内没有完成".into())),
    }
}

/// The internal snapshot names in an image.
async fn tags_in(d: &Daemon, image: &str) -> Result<Vec<String>, SnapshotError> {
    let json = qemu_img(d, &["info", "--output=json", image]).await?;
    let v: serde_json::Value = serde_json::from_str(&json)
        .map_err(|e| SnapshotError::Failed(format!("读不懂 qemu-img 的输出：{e}")))?;
    Ok(v["snapshots"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

fn read_meta(dir: &Path) -> Option<Meta> {
    serde_json::from_slice(&std::fs::read(dir.join("meta.json")).ok()?).ok()
}

fn hold<'a>(d: &'a Daemon, vm: &str) -> Result<crate::machines::HeldOff<'a>, SnapshotError> {
    d.machines.hold_stopped(vm).ok_or_else(|| {
        SnapshotError::Busy(format!(
            "虚拟机 {vm} 没有停止，或者正在做别的快照操作；快照只能在关机时拍、回滚和删除"
        ))
    })
}

/// Copies directory `from` into `to` (which must not exist), files only.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    if !from.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

fn to_api(meta: Meta, missing: Vec<String>) -> Snapshot {
    Snapshot {
        id: meta.id,
        label: meta.label,
        created: meta.created,
        disks: meta.disks,
        missing,
    }
}

/// The VM's snapshots, newest first.
pub async fn list(d: &Daemon, vm: &str) -> Result<Vec<Snapshot>, SnapshotError> {
    let mut metas: Vec<Meta> = match std::fs::read_dir(root(d, vm)) {
        Ok(rd) => rd.filter_map(|e| read_meta(&e.ok()?.path())).collect(),
        Err(_) => Vec::new(),
    };
    metas.sort_by_key(|m| std::cmp::Reverse(m.created));
    let mut out = Vec::new();
    for meta in metas {
        let mut missing = Vec::new();
        for disk in &meta.disks {
            // A busy image (running VM) still answers with --force-share.
            let has = match qemu_img(d, &["info", "--force-share", "--output=json", disk]).await {
                Ok(json) => json.contains(&format!("\"{}\"", tag(&meta.id))),
                Err(_) => false,
            };
            if !has {
                missing.push(disk.clone());
            }
        }
        out.push(to_api(meta, missing));
    }
    Ok(out)
}

/// Takes a snapshot of stopped VM `vm` whose configuration is `spec`.
pub async fn take(
    d: &Daemon,
    vm: &str,
    spec: &VmSpec,
    label: Option<String>,
) -> Result<Snapshot, SnapshotError> {
    let images = disks(spec)?;
    let _held = hold(d, vm)?;
    let mut created = crate::vms::now_ms();
    let base = root(d, vm);
    while base.join(created.to_string()).exists() {
        created += 1;
    }
    let id = created.to_string();
    let dir = base.join(&id);
    let label = label
        .map(|l| l.trim().chars().take(MAX_LABEL).collect::<String>())
        .filter(|l| !l.is_empty());

    let mut done: Vec<&String> = Vec::new();
    let undo = |done: &[&String]| {
        let done: Vec<String> = done.iter().map(|s| s.to_string()).collect();
        let id = id.clone();
        async move {
            for image in done {
                let _ = qemu_img(d, &["snapshot", "-d", &tag(&id), &image]).await;
            }
        }
    };
    for image in &images {
        if let Err(e) = qemu_img(d, &["snapshot", "-c", &tag(&id), image]).await {
            undo(&done).await;
            return Err(e);
        }
        done.push(image);
    }
    let kept = copy_dir(&vm_state(d, vm), &dir.join("state")).and_then(|()| {
        let meta = Meta {
            id: id.clone(),
            label: label.clone(),
            created,
            disks: images.clone(),
        };
        let tmp = dir.join("meta.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&meta).unwrap_or_default())?;
        std::fs::rename(&tmp, dir.join("meta.json"))
    });
    if let Err(e) = kept {
        undo(&done).await;
        let _ = std::fs::remove_dir_all(&dir);
        return Err(SnapshotError::Failed(format!("保存固件状态失败：{e}")));
    }
    Ok(Snapshot {
        id,
        label,
        created,
        disks: images,
        missing: Vec::new(),
    })
}

/// Puts the disks and firmware state back as they were in snapshot `id`.
/// Everything written since is lost; the snapshot itself stays.
pub async fn revert(d: &Daemon, vm: &str, id: &str) -> Result<Snapshot, SnapshotError> {
    let dir = root(d, vm).join(id);
    let meta = read_meta(&dir).ok_or(SnapshotError::NotFound)?;
    let _held = hold(d, vm)?;
    // Check every image first, so a rollback is not left half done.
    for image in &meta.disks {
        if !tags_in(d, image).await?.contains(&tag(id)) {
            return Err(SnapshotError::Failed(format!(
                "{image} 里已经没有这个快照，没有回滚任何东西"
            )));
        }
    }
    for image in &meta.disks {
        qemu_img(d, &["snapshot", "-a", &tag(id), image]).await?;
    }
    let state = vm_state(d, vm);
    let old = state.with_extension("before-revert");
    let _ = std::fs::remove_dir_all(&old);
    let swapped = (|| {
        if state.exists() {
            std::fs::rename(&state, &old)?;
        }
        copy_dir(&dir.join("state"), &state)
    })();
    match swapped {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&old);
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&state);
            let _ = std::fs::rename(&old, &state);
            return Err(SnapshotError::Failed(format!(
                "磁盘已回滚，但固件状态没能恢复（保留了原来的）：{e}"
            )));
        }
    }
    Ok(to_api(meta, Vec::new()))
}

/// Deletes snapshot `id` from the images and its record.
pub async fn delete(d: &Daemon, vm: &str, id: &str) -> Result<(), SnapshotError> {
    let dir = root(d, vm).join(id);
    let meta = read_meta(&dir).ok_or(SnapshotError::NotFound)?;
    let _held = hold(d, vm)?;
    for image in &meta.disks {
        if std::fs::metadata(image).is_err() {
            continue;
        }
        if tags_in(d, image).await?.contains(&tag(id)) {
            qemu_img(d, &["snapshot", "-d", &tag(id), image]).await?;
        }
    }
    std::fs::remove_dir_all(&dir).map_err(|e| SnapshotError::Failed(format!("删不掉记录：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(disks: &str) -> VmSpec {
        kiln_spec::parse(&format!(
            "schema = 2\nname = \"s\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n{disks}"
        ))
        .unwrap()
    }

    #[test]
    fn only_qcow2_disks_are_covered() {
        let s = spec(
            "[[disk]]\npath = \"/v/a.qcow2\"\n[[disk]]\npath = \"/v/win.iso\"\nmedia = \"cdrom\"\n",
        );
        assert_eq!(disks(&s).unwrap(), ["/v/a.qcow2"]);
        let s = spec("[[disk]]\npath = \"/v/a.qcow2\"\n[[disk]]\npath = \"/v/b.raw\"\n");
        assert!(disks(&s).unwrap_err().to_string().contains("/v/b.raw"));
        assert!(matches!(
            disks(&spec("")),
            Err(SnapshotError::Unsupported(_))
        ));
    }

    #[tokio::test]
    async fn take_revert_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Daemon::with_config_dir(dir.path().join("etc"));
        d.plan.state_dir = dir.path().join("state").display().to_string();
        if !d.qemu_img.exists() {
            eprintln!("skipped: no qemu-img here");
            return;
        }
        let image = dir.path().join("a.qcow2");
        let image_s = image.display().to_string();
        qemu_img(&d, &["create", "-q", "-f", "qcow2", &image_s, "16M"])
            .await
            .unwrap();
        let state = vm_state(&d, "s");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("OVMF_VARS.fd"), "before").unwrap();
        let s = spec(&format!("[[disk]]\npath = \"{image_s}\"\n"));

        let snap = take(&d, "s", &s, Some("  装好系统  ".into()))
            .await
            .unwrap();
        assert_eq!(snap.label.as_deref(), Some("装好系统"));
        assert!(
            tags_in(&d, &image_s)
                .await
                .unwrap()
                .contains(&tag(&snap.id))
        );

        // Write into the image (with qemu-io, when there is one) and the
        // firmware state, then roll back.
        let qemu_io = d.qemu_img.with_file_name("qemu-io");
        let pattern = |write: bool| {
            let o = std::process::Command::new(&qemu_io)
                .args(["-f", "qcow2", "-c"])
                .arg(if write {
                    "write -P 0x5a 0 64k"
                } else {
                    "read -P 0x5a 0 64k"
                })
                .arg(&image_s)
                .output()
                .unwrap();
            o.status.success()
                && !String::from_utf8_lossy(&o.stdout).contains("verification failed")
        };
        let have_io = qemu_io.exists();
        if have_io {
            assert!(pattern(true));
            assert!(pattern(false), "the pattern is there before the rollback");
        }
        std::fs::write(state.join("OVMF_VARS.fd"), "after").unwrap();
        std::fs::write(state.join("new"), "x").unwrap();
        revert(&d, "s", &snap.id).await.unwrap();
        if have_io {
            assert!(!pattern(false), "the rollback removed what was written");
        }
        assert_eq!(
            std::fs::read_to_string(state.join("OVMF_VARS.fd")).unwrap(),
            "before"
        );
        assert!(!state.join("new").exists());

        // Held off: a second operation at the same time is refused.
        let held = d.machines.hold_stopped("s").unwrap();
        assert!(matches!(
            delete(&d, "s", &snap.id).await,
            Err(SnapshotError::Busy(_))
        ));
        drop(held);

        let listed = list(&d, "s").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].missing.is_empty());
        delete(&d, "s", &snap.id).await.unwrap();
        assert!(list(&d, "s").await.unwrap().is_empty());
        assert!(
            !tags_in(&d, &image_s)
                .await
                .unwrap()
                .contains(&tag(&snap.id))
        );
        assert!(matches!(
            delete(&d, "s", &snap.id).await,
            Err(SnapshotError::NotFound)
        ));
    }
}
