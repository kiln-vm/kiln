//! Snapshots of stopped VMs. A snapshot is a qcow2 internal snapshot,
//! named `kiln-<id>`, on every writable disk, plus a copy of the guest's
//! state (UEFI variables, TPM). Its record lives in the VM's storage
//! directory, under `snapshots/<id>/`. The VM is kept from starting while
//! a snapshot is taken, rolled back or deleted.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kiln_api::Snapshot;
use kiln_plan::GUEST_STATE;
use kiln_spec::{DiskFormat, DiskMedia, VmSpec};
use serde::{Deserialize, Serialize};

use crate::daemon::Daemon;
use crate::tool::ToolError;

/// qemu-img may rewrite a large image's tables.
const TIMEOUT: Duration = Duration::from_secs(600);
/// Labels longer than this are cut.
const MAX_LABEL: usize = 80;

/// Why a snapshot operation failed.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("没有这个快照")]
    NotFound,
    /// The VM runs, starts, or another snapshot operation holds it.
    #[error("虚拟机 {0} 没有停止，或者正在做别的快照操作；快照只能在关机时拍、回滚和删除")]
    Busy(String),
    /// Writable disks that are not qcow2 images.
    #[error("只有 qcow2 镜像能拍快照，这些磁盘不是：{}", .0.join("、"))]
    NotQcow2(Vec<String>),
    #[error("这台虚拟机没有可写的磁盘，没什么可拍")]
    NoWritableDisk,
    #[error(transparent)]
    QemuImg(#[from] ToolError),
    #[error("读不懂 qemu-img 的输出：{0}")]
    QemuImgOutput(serde_json::Error),
    #[error("保存固件状态失败：{0}")]
    SaveState(std::io::Error),
    /// The image lost the snapshot; nothing was rolled back.
    #[error("{0} 里已经没有这个快照，没有回滚任何东西")]
    MissingIn(String),
    #[error("磁盘已回滚，但固件状态没能恢复（保留了原来的）：{0}")]
    RestoreState(std::io::Error),
    #[error("删不掉记录：{0}")]
    RemoveRecord(std::io::Error),
    /// The VM's configuration could not give its ID.
    #[error(transparent)]
    Config(crate::vms::StoreError),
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

/// VM `vm`'s storage directory.
fn vm_dir(d: &Daemon, vm: &str) -> Result<PathBuf, SnapshotError> {
    let id = crate::vms::id_of(d, vm).map_err(SnapshotError::Config)?;
    Ok(d.machines.layout().vm_state(&id))
}

fn root(d: &Daemon, vm: &str) -> Result<PathBuf, SnapshotError> {
    Ok(vm_dir(d, vm)?.join("snapshots"))
}

/// Copies the guest's state (UEFI variables, TPM) from storage directory
/// `vm` into `to`.
fn save_state(vm: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for name in GUEST_STATE {
        let from = vm.join(name);
        match std::fs::symlink_metadata(&from) {
            Ok(m) if m.is_dir() => copy_dir(&from, &to.join(name))?,
            Ok(m) if m.is_file() => {
                std::fs::copy(&from, to.join(name))?;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Puts the guest's state saved in `from` back into storage directory
/// `vm`: all of it, or, on an error, none of it.
fn restore_state(from: &Path, vm: &Path) -> std::io::Result<()> {
    let aside = |name: &str| vm.join(format!("{name}.before-revert"));
    let remove = |p: &Path| match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    };
    let mut moved = Vec::new();
    let result = (|| {
        for name in GUEST_STATE {
            remove(&aside(name))?;
            if std::fs::symlink_metadata(vm.join(name)).is_ok() {
                std::fs::rename(vm.join(name), aside(name))?;
                moved.push(name);
            }
            let saved = from.join(name);
            if saved.is_dir() {
                copy_dir(&saved, &vm.join(name))?;
            } else if saved.is_file() {
                std::fs::copy(&saved, vm.join(name))?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            for name in moved {
                let _ = remove(&aside(name));
            }
            Ok(())
        }
        Err(e) => {
            for name in GUEST_STATE {
                let _ = remove(&vm.join(name));
            }
            for name in moved {
                let _ = std::fs::rename(aside(name), vm.join(name));
            }
            Err(e)
        }
    }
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
        let format = disk.effective_format();
        if format == Some(DiskFormat::Qcow2) && !disk.is_block_device() {
            out.push(disk.path.clone());
        } else {
            other.push(disk.path.clone());
        }
    }
    if !other.is_empty() {
        return Err(SnapshotError::NotQcow2(other));
    }
    if out.is_empty() {
        return Err(SnapshotError::NoWritableDisk);
    }
    Ok(out)
}

async fn qemu_img(d: &Daemon, args: &[&str]) -> Result<String, SnapshotError> {
    let out = crate::tool::run(&d.qemu_img, args, TIMEOUT).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The internal snapshot names in an image.
async fn tags_in(d: &Daemon, image: &str) -> Result<Vec<String>, SnapshotError> {
    let json = qemu_img(d, &["info", "--output=json", image]).await?;
    let v: serde_json::Value = serde_json::from_str(&json).map_err(SnapshotError::QemuImgOutput)?;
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

fn shown(label: Option<&str>, otherwise: &str) -> String {
    label.map_or_else(|| otherwise.to_string(), |l| format!("「{l}」"))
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
pub async fn list(d: &Arc<Daemon>, vm: &str) -> Result<Vec<Snapshot>, SnapshotError> {
    let (dd, name) = (d.clone(), vm.to_string());
    let mut metas: Vec<Meta> = crate::start::off_thread(move || {
        let dir = root(&dd, &name)?;
        Ok::<_, SnapshotError>(match std::fs::read_dir(dir) {
            Ok(rd) => rd.filter_map(|e| read_meta(&e.ok()?.path())).collect(),
            Err(_) => Vec::new(),
        })
    })
    .await?;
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
    d: &Arc<Daemon>,
    vm: &str,
    spec: &VmSpec,
    label: Option<String>,
) -> Result<Snapshot, SnapshotError> {
    let images = disks(spec)?;
    let (dd, name) = (d.clone(), vm.to_string());
    let vm_id = crate::start::off_thread(move || crate::vms::id_of(&dd, &name))
        .await
        .map_err(SnapshotError::Config)?;
    let _held = d
        .machines
        .hold_stopped(&vm_id)
        .ok_or_else(|| SnapshotError::Busy(vm.to_string()))?;
    if spec.id.as_ref() != Some(&vm_id) {
        return Err(SnapshotError::Config(crate::vms::StoreError::Changed));
    }
    let vm_dir = d.machines.layout().vm_state(&vm_id);
    let base = vm_dir.join("snapshots");
    let base_for_id = base.clone();
    let (created, id, dir) = crate::start::off_thread(move || {
        let mut created = crate::vms::now_ms();
        while base_for_id.join(created.to_string()).exists() {
            created += 1;
        }
        let id = created.to_string();
        let dir = base_for_id.join(&id);
        (created, id, dir)
    })
    .await;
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
    let (dir_for_save, id_for_meta, label_for_meta, images_for_meta) =
        (dir.clone(), id.clone(), label.clone(), images.clone());
    let kept = crate::start::off_thread(move || {
        save_state(&vm_dir, &dir_for_save.join("state")).and_then(|()| {
            let meta = Meta {
                id: id_for_meta,
                label: label_for_meta,
                created,
                disks: images_for_meta,
            };
            let tmp = dir_for_save.join("meta.json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&meta).unwrap_or_default())?;
            std::fs::rename(&tmp, dir_for_save.join("meta.json"))
        })
    })
    .await;
    if let Err(e) = kept {
        undo(&done).await;
        let _ = crate::start::off_thread(move || std::fs::remove_dir_all(&dir)).await;
        return Err(SnapshotError::SaveState(e));
    }
    d.machines.log().info(
        Some((&vm_id, vm)),
        format!(
            "快照：已拍{}（{} 块磁盘）",
            shown(label.as_deref(), ""),
            images.len()
        ),
    );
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
pub async fn revert(d: &Arc<Daemon>, vm: &str, id: &str) -> Result<Snapshot, SnapshotError> {
    let (dd, name) = (d.clone(), vm.to_string());
    let vm_id = crate::start::off_thread(move || crate::vms::id_of(&dd, &name))
        .await
        .map_err(SnapshotError::Config)?;
    let _held = d
        .machines
        .hold_stopped(&vm_id)
        .ok_or_else(|| SnapshotError::Busy(vm.to_string()))?;
    let vm_dir = d.machines.layout().vm_state(&vm_id);
    let dir = vm_dir.join("snapshots").join(id);
    let dir_for_meta = dir.clone();
    let meta = crate::start::off_thread(move || read_meta(&dir_for_meta))
        .await
        .ok_or(SnapshotError::NotFound)?;
    // Check every image first, so a rollback is not left half done.
    for image in &meta.disks {
        if !tags_in(d, image).await?.contains(&tag(id)) {
            return Err(SnapshotError::MissingIn(image.clone()));
        }
    }
    for image in &meta.disks {
        qemu_img(d, &["snapshot", "-a", &tag(id), image]).await?;
    }
    crate::start::off_thread(move || restore_state(&dir.join("state"), &vm_dir))
        .await
        .map_err(SnapshotError::RestoreState)?;
    d.machines.log().warn(
        Some((&vm_id, vm)),
        format!("快照：已回滚到{}", shown(meta.label.as_deref(), "快照")),
    );
    Ok(to_api(meta, Vec::new()))
}

/// Deletes snapshot `id` from the images and its record.
pub async fn delete(d: &Arc<Daemon>, vm: &str, id: &str) -> Result<(), SnapshotError> {
    let (dd, name) = (d.clone(), vm.to_string());
    let vm_id = crate::start::off_thread(move || crate::vms::id_of(&dd, &name))
        .await
        .map_err(SnapshotError::Config)?;
    let _held = d
        .machines
        .hold_stopped(&vm_id)
        .ok_or_else(|| SnapshotError::Busy(vm.to_string()))?;
    let dir = d
        .machines
        .layout()
        .vm_state(&vm_id)
        .join("snapshots")
        .join(id);
    let dir_for_meta = dir.clone();
    let meta = crate::start::off_thread(move || read_meta(&dir_for_meta))
        .await
        .ok_or(SnapshotError::NotFound)?;
    for image in &meta.disks {
        let img = image.clone();
        if !crate::start::off_thread(move || std::fs::metadata(img).is_ok()).await {
            continue;
        }
        if tags_in(d, image).await?.contains(&tag(id)) {
            qemu_img(d, &["snapshot", "-d", &tag(id), image]).await?;
        }
    }
    crate::start::off_thread(move || std::fs::remove_dir_all(&dir))
        .await
        .map_err(SnapshotError::RemoveRecord)?;
    d.machines
        .log()
        .info(Some((&vm_id, vm)), "快照：已删除一个");
    Ok(())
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
            Err(SnapshotError::NoWritableDisk)
        ));
    }

    #[tokio::test]
    async fn take_revert_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let d = Arc::new(Daemon::with_config_dir(dir.path().join("etc")).with_layout(
            crate::machines::Layout {
                state: dir.path().join("state"),
                run: dir.path().join("run"),
            },
        ));
        if !d.qemu_img.exists() {
            eprintln!("skipped: no qemu-img here");
            return;
        }
        let image = dir.path().join("a.qcow2");
        let image_s = image.display().to_string();
        qemu_img(&d, &["create", "-q", "-f", "qcow2", &image_s, "16M"])
            .await
            .unwrap();
        let s = spec(&format!("[[disk]]\npath = \"{image_s}\"\n"));
        let s = crate::vms::write(&d, "s", &kiln_spec::to_toml(&s))
            .unwrap()
            .spec
            .unwrap();
        let state = vm_dir(&d, "s").unwrap();
        let nvram = state.join(kiln_plan::NVRAM_FILE);
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(&nvram, "before").unwrap();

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
        std::fs::write(&nvram, "after").unwrap();
        std::fs::create_dir_all(state.join("logs")).unwrap();
        std::fs::write(state.join("logs/kept"), "x").unwrap();
        std::fs::create_dir_all(state.join("tpm")).unwrap();
        std::fs::write(state.join("tpm/new"), "x").unwrap();
        revert(&d, "s", &snap.id).await.unwrap();
        if have_io {
            assert!(!pattern(false), "the rollback removed what was written");
        }
        assert_eq!(std::fs::read_to_string(&nvram).unwrap(), "before");
        assert!(!state.join("tpm").exists(), "the TPM was not there then");
        assert!(
            state.join("logs/kept").exists(),
            "only the guest state is put back"
        );

        // Held off: a second operation at the same time is refused.
        let held = d
            .machines
            .hold_stopped(&crate::vms::id_of(&d, "s").unwrap())
            .unwrap();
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
