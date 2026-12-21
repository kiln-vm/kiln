//! Delivering a plan's resources: what QEMU and its helpers get from the
//! host, so they can run as an unprivileged user that may open nothing by
//! itself.
//!
//! | kind | delivered as |
//! | :-- | :-- |
//! | image, state file | open files in an fd set (`-add-fd`): `/dev/fdset/<n>` |
//! | file | a copy in the instance's `files/`, readable by QEMU's user |
//! | tap | an open tap device: its fd number |
//! | VFIO group, USB device | the device files handed to QEMU's user ([`Grant`]) |
//! | socket | a path in the instance's `qemu/`, which QEMU's user owns |
//! | state directory | a directory in the VM's state directory, owned by QEMU's user |
//!
//! Each resource is delivered in plan order; when one fails, what was
//! delivered is given back in reverse and the start stops with a typed
//! [`DeliveryError`]. Nothing is left to QEMU to open by a path.

mod device;
mod file;
mod image;
mod socket;
mod state;
mod tap;

use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use kiln_plan::qemu::{Arg, Opts, render, render_opts};
use kiln_plan::{Plan, RenderError, Resource, ResourceId};

pub(in crate::machines) use device::{
    Grant, HostUsb, UsbMatch, find_usb, grant, restore_all, usb_places,
};
pub(in crate::machines) use socket::remove_stale;

use super::*;

/// One run of a VM: where its files go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::machines) struct Instance {
    /// The VM's storage directory, kept across runs: UEFI variables, TPM
    /// state, `logs/`.
    pub(in crate::machines) state: PathBuf,
    /// This run only: the runtime record, copies of files, and `qemu/` for
    /// sockets.
    pub(in crate::machines) run: PathBuf,
    /// When this run started (milliseconds since the epoch); names its
    /// logs.
    pub(in crate::machines) started: u64,
}

/// Runs whose logs a VM keeps.
pub const LOGS_KEPT: usize = 10;

impl Instance {
    /// Where QEMU and its helpers create their sockets; QEMU's user owns it.
    pub(in crate::machines) fn sockets(&self) -> PathBuf {
        self.run.join("qemu")
    }

    /// Copies of the files QEMU reads by name.
    fn files(&self) -> PathBuf {
        self.run.join("files")
    }

    pub(in crate::machines) fn record(&self) -> PathBuf {
        self.run.join(RECORD)
    }

    /// Where process `name` of this run logs: `logs/<started>-<name>.log`
    /// in the storage directory.
    pub(in crate::machines) fn log(&self, name: &str) -> PathBuf {
        self.state
            .join("logs")
            .join(format!("{}-{name}.log", self.started))
    }

    /// Makes the directories, the run's own ones fresh: nothing a previous
    /// run left in them is used. Refuses while a runtime record is there:
    /// the run it describes may still use them.
    fn prepare(&self, run_as: &RunAs) -> Result<(), DeliveryError> {
        let record = self.record();
        if fs::symlink_metadata(&record).is_ok() {
            return Err(DeliveryError::InstanceInUse { record });
        }
        let dir = |path: &Path, mode: u32| {
            fs::create_dir_all(path)
                .and_then(|_| fs::set_permissions(path, fs::Permissions::from_mode(mode)))
                .map_err(|e| DeliveryError::Directory {
                    path: path.to_owned(),
                    error: e.to_string(),
                })
        };
        // QEMU passes through both to what is its own, but may not list them.
        dir(&self.state, 0o711)?;
        dir(&self.run, 0o711)?;
        let logs = self.state.join("logs");
        dir(&logs, 0o700)?;
        prune_logs(&logs, LOGS_KEPT - 1);
        for fresh in [self.sockets(), self.files()] {
            match fs::remove_dir_all(&fresh) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(DeliveryError::Directory {
                        path: fresh,
                        error: e.to_string(),
                    });
                }
            }
        }
        dir(&self.sockets(), 0o700)?;
        state::give(&self.sockets(), run_as).map_err(|error| DeliveryError::Directory {
            path: self.sockets(),
            error,
        })?;
        dir(&self.files(), 0o711)
    }
}

/// The runs that have logs in `dir`, newest first: the `<started>` of
/// each `<started>-<process>.log`.
pub fn log_runs(dir: &Path) -> Vec<u64> {
    let mut runs: Vec<u64> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.split_once('-')?.0.parse().ok()
                })
                .collect()
        })
        .unwrap_or_default();
    runs.sort_unstable_by(|a, b| b.cmp(a));
    runs.dedup();
    runs
}

/// Removes the logs of all but the newest `keep` runs in `dir`.
fn prune_logs(dir: &Path, keep: usize) {
    for old in log_runs(dir).into_iter().skip(keep) {
        let prefix = format!("{old}-");
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with(&prefix) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }
}

/// Why a resource could not be delivered. What was delivered before it
/// has been given back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeliveryError {
    #[error("无法准备目录 {}：{error}", .path.display())]
    Directory { path: PathBuf, error: String },
    /// A previous run left its record; it may still run.
    #[error("实例目录里还有运行记录 {}：上一次运行可能还没结束，查明之前不能启动", .record.display())]
    InstanceInUse { record: PathBuf },
    #[error("打不开 {path}（资源 {id}）：{error}")]
    OpenImage {
        id: ResourceId,
        path: String,
        error: String,
    },
    /// The image below another changed since the plan was made.
    #[error(
        "{path} 的底层盘变了：生成计划时是 {}，现在是 {}。请重新生成计划后再启动",
        shown(.planned),
        shown(.found)
    )]
    ImageChanged {
        id: ResourceId,
        path: String,
        planned: Option<String>,
        found: Option<String>,
    },
    #[error("无法把 {path} 复制给 QEMU（资源 {id}）：{error}")]
    CopyFile {
        id: ResourceId,
        path: String,
        error: String,
    },
    /// Delivering it needs root and kilnd is not.
    #[error("{what}要 kilnd 以 root 运行（资源 {id}）。请用 systemd 的 kilnd.service 启动 kilnd")]
    NeedsRoot { id: ResourceId, what: &'static str },
    #[error(
        "/etc/qemu/bridge.conf 不允许虚拟机接到网桥 {bridge}（需要一行 allow {bridge}，且没有被 deny）"
    )]
    BridgeNotAllowed { id: ResourceId, bridge: String },
    #[error("无法打开 tap {name}：{error}")]
    Tap {
        id: ResourceId,
        name: String,
        error: String,
    },
    #[error("无法把 {tap} 接到网桥 {bridge}：{error}")]
    Bridge {
        id: ResourceId,
        tap: String,
        bridge: String,
        error: String,
    },
    #[error("无法把 {path} 交给 QEMU 的用户：{error}")]
    Grant { path: String, error: String },
    #[error("无法准备 {}（资源 {id}）：{error}", .path.display())]
    State {
        id: ResourceId,
        path: PathBuf,
        error: String,
    },
    #[error("无法准备 socket {}（资源 {id}）：{error}", .path.display())]
    Socket {
        id: ResourceId,
        path: PathBuf,
        error: String,
    },
}

fn shown(path: &Option<String>) -> &str {
    path.as_deref().unwrap_or("没有底层盘")
}

/// What was delivered, by resource ID.
#[derive(Debug, Default)]
pub(in crate::machines) struct Delivered {
    /// What each reference becomes.
    values: HashMap<ResourceId, String>,
    /// Socket paths.
    sockets: HashMap<ResourceId, PathBuf>,
    /// `-add-fd` arguments for the fd sets, first on QEMU's command line.
    add_fd: Vec<Arg>,
    /// Open files QEMU inherits; dropped once it runs.
    fds: Vec<OwnedFd>,
    pub(in crate::machines) grants: Vec<Grant>,
    /// For the event log, e.g. which tap a bridge got.
    pub(in crate::machines) notes: Vec<String>,
    /// fd sets made so far.
    sets: u32,
}

impl Delivered {
    /// The open files QEMU inherits.
    pub(in crate::machines) fn keep(&self) -> Vec<RawFd> {
        self.fds.iter().map(AsRawFd::as_raw_fd).collect()
    }

    /// Closes kilnd's copies of the open files: QEMU has its own.
    pub(in crate::machines) fn close_files(&mut self) {
        self.fds.clear();
    }

    pub(in crate::machines) fn socket(&self, id: &str) -> Option<&Path> {
        self.sockets.get(id).map(PathBuf::as_path)
    }

    /// QEMU's command line with every reference delivered. Fails with a
    /// reference that has no value, which the plan check rules out.
    pub(in crate::machines) fn qemu_argv(&self, plan: &Plan) -> Result<Vec<String>, RenderError> {
        let args: Vec<Arg> = self.add_fd.iter().chain(&plan.qemu.args).cloned().collect();
        render(&plan.qemu.binary, &args, &|id| self.values.get(id).cloned())
    }

    /// A helper's command line with every reference delivered; fails as
    /// [`Delivered::qemu_argv`] does.
    pub(in crate::machines) fn helper_argv(
        &self,
        binary: &str,
        args: &[Opts],
    ) -> Result<Vec<String>, RenderError> {
        let mut argv = vec![binary.to_string()];
        for a in args {
            argv.push(render_opts(a, &|id| self.values.get(id).cloned())?);
        }
        Ok(argv)
    }

    /// Gives back what was delivered, last first; returns what could not
    /// be given back.
    pub(in crate::machines) fn release(self) -> Vec<String> {
        drop(self.fds);
        restore_all(&self.grants)
    }

    /// Opens `path` the ways QEMU may ask for it as a new fd set.
    fn fd_set(&mut self, id: &ResourceId, path: &str, writable: bool) -> Result<(), DeliveryError> {
        let fds = image::open(path, writable).map_err(|error| DeliveryError::OpenImage {
            id: id.clone(),
            path: path.to_string(),
            error,
        })?;
        self.sets += 1;
        let set = self.sets;
        for fd in fds {
            self.add_fd.push(Arg::new(
                format!("add-fd:{set}:{}", fd.as_raw_fd()),
                "-add-fd",
                Some(
                    Opts::empty()
                        .kv("fd", fd.as_raw_fd())
                        .kv("set", set)
                        .kv("opaque", id),
                ),
            ));
            self.fds.push(fd);
        }
        self.values.insert(id.clone(), format!("/dev/fdset/{set}"));
        Ok(())
    }
}

/// Delivers every resource of `plan` for `instance`, QEMU running as
/// `run_as`. On error, what was delivered is given back.
pub(in crate::machines) fn deliver(
    plan: &Plan,
    instance: &Instance,
    run_as: &RunAs,
    host_root: &Path,
) -> Result<Delivered, DeliveryError> {
    instance.prepare(run_as)?;
    let mut d = Delivered::default();
    for r in &plan.resources {
        if let Err(e) = deliver_one(plan, r, instance, run_as, host_root, &mut d) {
            for w in d.release() {
                tracing::warn!(vm = %plan.vm, warning = %w, "giving back resources");
            }
            return Err(e);
        }
    }
    Ok(d)
}

fn deliver_one(
    plan: &Plan,
    r: &Resource,
    instance: &Instance,
    run_as: &RunAs,
    host_root: &Path,
    d: &mut Delivered,
) -> Result<(), DeliveryError> {
    match r {
        Resource::Image {
            id,
            path,
            format,
            writable,
            backing,
        } => {
            let planned = backing.as_deref().and_then(|b| match plan.resource(b) {
                Some(Resource::Image { path, .. }) => Some(path.clone()),
                _ => None,
            });
            image::verify(id, path, *format, planned)?;
            d.fd_set(id, path, *writable)
        }
        Resource::StateFile { id, name, template } => {
            let path = instance.state.join(name);
            state::file(&path, template.as_deref()).map_err(|error| DeliveryError::State {
                id: id.clone(),
                path: path.clone(),
                error,
            })?;
            d.fd_set(id, &path.display().to_string(), true)
        }
        Resource::StateDir { id, name } => {
            let path = instance.state.join(name);
            state::dir(&path, run_as).map_err(|error| DeliveryError::State {
                id: id.clone(),
                path: path.clone(),
                error,
            })?;
            d.values.insert(id.clone(), path.display().to_string());
            Ok(())
        }
        Resource::File { id, path } => {
            let copy =
                file::copy_for_qemu(path, &instance.files(), id, run_as).map_err(|error| {
                    DeliveryError::CopyFile {
                        id: id.clone(),
                        path: path.clone(),
                        error,
                    }
                })?;
            d.values.insert(id.clone(), copy.display().to_string());
            Ok(())
        }
        Resource::Socket { id, uri } => {
            let path =
                socket::path(&instance.sockets(), id).map_err(|error| DeliveryError::Socket {
                    id: id.clone(),
                    path: instance.sockets(),
                    error,
                })?;
            remove_stale(&path).map_err(|error| DeliveryError::Socket {
                id: id.clone(),
                path: path.clone(),
                error,
            })?;
            let text = path.display().to_string();
            d.values
                .insert(id.clone(), if *uri { format!("unix:{text}") } else { text });
            d.sockets.insert(id.clone(), path);
            Ok(())
        }
        Resource::Tap { id, bridge, ifname } => {
            let (fd, name) = tap::deliver(id, bridge.as_deref(), ifname.as_deref())?;
            if let Some(br) = bridge {
                d.notes.push(format!("tap {name} 已接到网桥 {br}（{id}）"));
            }
            d.values.insert(id.clone(), fd.as_raw_fd().to_string());
            d.fds.push(fd);
            Ok(())
        }
        Resource::VfioGroup { group, .. } => {
            if let Some(ids) = run_as.ids() {
                let node = format!("/dev/vfio/{group}");
                d.grants
                    .extend(grant(&node, ids).map_err(|error| DeliveryError::Grant {
                        path: node.clone(),
                        error,
                    })?);
            }
            Ok(())
        }
        Resource::UsbDevice {
            vendor, product, ..
        } => {
            let Some(ids) = run_as.ids() else {
                return Ok(());
            };
            let target = UsbTarget::Ids {
                vendor: *vendor,
                product: *product,
            };
            // An absent device is fine: it is handed over once plugged in
            // (see `uevent`). Several alike are not handed over; the plan
            // says so.
            if let UsbMatch::One(u) = find_usb(host_root, &target) {
                d.grants
                    .extend(grant(&u.node, ids).map_err(|error| DeliveryError::Grant {
                        path: u.node.clone(),
                        error,
                    })?);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_plan::ImageFormat;

    fn instance(dir: &Path) -> Instance {
        Instance {
            state: dir.join("state/vms/t"),
            run: dir.join("run/instances/t"),
            started: 1,
        }
    }

    #[test]
    fn logs_of_the_newest_runs_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).unwrap();
        for run in 1..=12u64 {
            fs::write(logs.join(format!("{run}-qemu.log")), "").unwrap();
            fs::write(logs.join(format!("{run}-swtpm.log")), "").unwrap();
        }
        prune_logs(&logs, LOGS_KEPT - 1);
        assert_eq!(log_runs(&logs), (4..=12).rev().collect::<Vec<u64>>());
        assert_eq!(fs::read_dir(&logs).unwrap().count(), 18);
    }

    fn rid(id: &str) -> ResourceId {
        ResourceId::new(id).unwrap()
    }

    fn plan_with(resources: Vec<Resource>, args: Vec<Arg>) -> Plan {
        Plan {
            plan_version: kiln_plan::PLAN_VERSION,
            vm: "t".into(),
            vm_id: Some(kiln_spec::VmId::from_random([1; 16])),
            ok: true,
            resources,
            qemu: kiln_plan::QemuCommand {
                binary: "/q".into(),
                args,
                env: kiln_plan::QemuEnv::default(),
                qmp: rid("socket:qmp"),
                vnc: None,
            },
            helpers: Vec::new(),
            host_changes: Vec::new(),
            placement: Placement::default(),
            identity: kiln_plan::ResolvedIdentity::default(),
            plugins: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn image(id: &str, path: &Path, writable: bool) -> Resource {
        Resource::Image {
            id: rid(id),
            path: path.display().to_string(),
            format: ImageFormat::Raw,
            writable,
            backing: None,
        }
    }

    #[test]
    fn images_become_fd_sets_and_sockets_paths() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("a.img");
        fs::write(&img, [0u8; 4096]).unwrap();
        let iso = dir.path().join("b.iso");
        fs::write(&iso, [0u8; 4096]).unwrap();
        let plan = plan_with(
            vec![
                image("image:a", &img, true),
                image("image:b", &iso, false),
                Resource::Socket {
                    id: rid("socket:qmp"),
                    uri: true,
                },
            ],
            vec![
                Arg::new("S", "-S", None),
                Arg::new(
                    "a",
                    "-blockdev",
                    Some(
                        Opts::empty()
                            .kv("driver", "file")
                            .kv_ref("filename", rid("image:a")),
                    ),
                ),
                Arg::new(
                    "b",
                    "-blockdev",
                    Some(
                        Opts::empty()
                            .kv("driver", "file")
                            .kv_ref("filename", rid("image:b")),
                    ),
                ),
                Arg::new(
                    "qmp",
                    "-qmp",
                    Some(Opts::head_ref(rid("socket:qmp")).kv("server", "on")),
                ),
            ],
        );
        let inst = instance(dir.path());
        let d = deliver(&plan, &inst, &RunAs::Kilnd, Path::new("/")).unwrap();
        let argv = d.qemu_argv(&plan).unwrap();
        let line = argv.join(" ");
        assert!(line.contains("filename=/dev/fdset/1"), "{line}");
        assert!(line.contains("filename=/dev/fdset/2"), "{line}");
        assert!(!line.contains("a.img") && !line.contains("b.iso"), "{line}");
        let qmp = inst.sockets().join("socket:qmp.sock");
        assert!(line.contains(&format!("unix:{},server=on", qmp.display())));
        assert_eq!(d.socket("socket:qmp"), Some(qmp.as_path()));
        assert_eq!(argv[1], "-add-fd", "fd sets come first");
        // Read-write and read-only, each with and without O_DIRECT where
        // the file system has it; the ISO read-only only.
        let sets: Vec<&str> = argv
            .iter()
            .filter(|a| a.starts_with("fd="))
            .map(|a| a.rsplit_once("set=").unwrap().1.split(',').next().unwrap())
            .collect();
        assert!(sets.iter().filter(|s| **s == "1").count() >= 2, "{sets:?}");
        assert!((1..=2).contains(&sets.iter().filter(|s| **s == "2").count()));
        assert_eq!(d.keep().len(), sets.len());
    }

    #[test]
    fn state_files_start_from_their_template_and_stay() {
        let dir = tempfile::tempdir().unwrap();
        let template = dir.path().join("VARS.fd");
        fs::write(&template, b"blank").unwrap();
        let plan = plan_with(
            vec![Resource::StateFile {
                id: rid("state:vars"),
                name: "VARS.fd".into(),
                template: Some(template.display().to_string()),
            }],
            Vec::new(),
        );
        let inst = instance(dir.path());
        drop(deliver(&plan, &inst, &RunAs::Kilnd, Path::new("/")).unwrap());
        let vars = inst.state.join("VARS.fd");
        assert_eq!(fs::read(&vars).unwrap(), b"blank");
        fs::write(&vars, b"saved").unwrap();
        drop(deliver(&plan, &inst, &RunAs::Kilnd, Path::new("/")).unwrap());
        assert_eq!(fs::read(&vars).unwrap(), b"saved");
    }

    #[test]
    fn failures_are_typed_and_nothing_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan_with(
            vec![image("image:gone", Path::new("/nonexistent/x.img"), true)],
            Vec::new(),
        );
        let e = deliver(&plan, &instance(dir.path()), &RunAs::Kilnd, Path::new("/")).unwrap_err();
        assert!(
            matches!(&e, DeliveryError::OpenImage { id, .. } if id == "image:gone"),
            "{e}"
        );
        assert!(e.to_string().contains("/nonexistent/x.img"));
    }
}
