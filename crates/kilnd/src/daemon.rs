//! Daemon settings shared by the request handlers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use kiln_plan::PlanContext;
use kiln_plugin::{DEFAULT_PLUGINS_DIR, Runner, Sandbox};

use crate::machines::Machines;

/// Where kilnd keeps things and how it runs plans and plugins.
#[derive(Debug, Clone)]
pub struct Daemon {
    /// Holds `vms/`, one TOML file per VM.
    pub config_dir: PathBuf,
    /// Installed plan plugins, one directory each.
    pub plugins_dir: PathBuf,
    /// Root of the host tree to probe; `/` except in tests.
    pub host_root: PathBuf,
    pub plan: PlanContext,
    /// `qemu-img`, for creating disk images.
    pub qemu_img: PathBuf,
    /// Uid and gid plugins run as when kilnd is root.
    pub plugin_user: Option<(u32, u32)>,
    /// The VMs kilnd runs; shared by every copy of these settings.
    pub machines: Arc<Machines>,
    /// What the monitoring sampler measured.
    pub stats: Arc<crate::stats::Stats>,
    /// Where requests are recorded; off unless a path is given.
    pub audit: Arc<crate::audit::Audit>,
    /// Held while `kiln bench` measures, so only one runs at a time.
    pub bench: Arc<tokio::sync::Mutex<()>>,
    /// `host.toml` as last read.
    pub host_config_cache: HostConfigCache,
    /// VM index, locked during refresh and configuration writes (including `host.toml`).
    pub config_writes: Arc<Mutex<crate::vms::Index>>,
    /// Serialize lifecycle decisions per VM.
    pub transitions: crate::lifecycle::Transitions,
    /// First line of `<qemu> --version`, per binary and its modification
    /// time; only answers that came.
    pub qemu_versions: Arc<Mutex<HashMap<(PathBuf, SystemTime), String>>>,
}

type HostConfigResult = Result<kiln_spec::HostConfig, HostConfigError>;

/// `host.toml` as last read, with the file's identity then; shared by every
/// copy of the settings.
#[derive(Debug, Clone, Default)]
pub struct HostConfigCache(Arc<Mutex<Option<(FileStamp, HostConfigResult)>>>);

/// Why `host.toml` gives no settings.
#[derive(Debug, Clone, thiserror::Error)]
pub enum HostConfigError {
    #[error("无法读取 {}：{error}", .path.display())]
    Unreadable { path: PathBuf, error: String },
    #[error("host.toml 有错误：{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("；"))]
    Invalid(Vec<kiln_spec::Issue>),
}

/// What tells two versions of a file apart without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    changed: (i64, i64),
    modified: Option<SystemTime>,
    len: u64,
    inode: u64,
}

impl FileStamp {
    /// `None` when there is no file.
    pub(crate) fn of(path: &Path) -> std::io::Result<Option<FileStamp>> {
        use std::os::unix::fs::MetadataExt;
        match std::fs::metadata(path) {
            Ok(m) => Ok(Some(FileStamp {
                changed: (m.ctime(), m.ctime_nsec()),
                modified: m.modified().ok(),
                len: m.len(),
                inode: m.ino(),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// When the content last changed; now, where the filesystem does not say.
    pub(crate) fn modified(&self) -> SystemTime {
        self.modified.unwrap_or_else(SystemTime::now)
    }
}

impl Default for Daemon {
    fn default() -> Self {
        Daemon {
            config_dir: PathBuf::from("/etc/kiln"),
            plugins_dir: PathBuf::from(DEFAULT_PLUGINS_DIR),
            host_root: PathBuf::from("/"),
            plan: PlanContext::default(),
            qemu_img: PathBuf::from("/usr/bin/qemu-img"),
            plugin_user: None,
            machines: Arc::default(),
            stats: Arc::default(),
            audit: Arc::default(),
            bench: Arc::default(),
            host_config_cache: HostConfigCache::default(),
            config_writes: Arc::default(),
            transitions: Default::default(),
            qemu_versions: Arc::default(),
        }
    }
}

impl Daemon {
    /// Settings rooted in `config_dir`, otherwise defaults.
    /// The state directory (history, UEFI variables) is `state/` inside
    /// it; tests that start VMs set their own layout.
    pub fn with_config_dir(config_dir: impl Into<PathBuf>) -> Self {
        let config_dir: PathBuf = config_dir.into();
        Daemon {
            config_dir: config_dir.clone(),
            ..Daemon::default()
        }
        .with_layout(crate::machines::Layout {
            state: config_dir.join("state"),
            ..Default::default()
        })
    }

    /// Keeps VMs' files in `layout`, with a fresh set of machines whose
    /// host changes are journaled there.
    pub fn with_layout(mut self, layout: crate::machines::Layout) -> Self {
        self.machines = Arc::new(
            Machines::with_host_changes(crate::machines::HostChanges::new(
                kiln_exec::Host::system(),
                layout.state.join("journal"),
            ))
            .with_layout(layout),
        );
        self
    }

    /// Where VMs' files are kept across reboots.
    pub fn state_dir(&self) -> &Path {
        &self.machines.layout().state
    }

    pub fn vms_dir(&self) -> PathBuf {
        self.config_dir.join("vms")
    }

    pub fn plugin_runner(&self) -> Runner {
        Runner {
            plugins_dir: self.plugins_dir.clone(),
            sandbox: Sandbox {
                user: self.plugin_user,
            },
        }
    }

    /// `host.toml` in the config directory; defaults when it is missing.
    /// Read again only when the file changed.
    pub fn host_config(&self) -> Result<kiln_spec::HostConfig, HostConfigError> {
        let path = self.host_config_path();
        let stamp = match FileStamp::of(&path) {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(kiln_spec::HostConfig::default()),
            Err(e) => {
                return Err(HostConfigError::Unreadable {
                    path,
                    error: e.to_string(),
                });
            }
        };
        let mut cache = self.host_config_cache.0.lock().unwrap();
        if let Some((s, r)) = cache.as_ref()
            && *s == stamp
        {
            return r.clone();
        }
        let read = read_host_config(&self.config_dir);
        *cache = Some((stamp, read.clone()));
        read
    }

    /// The QEMU a VM runs when its configuration names none: host.toml's,
    /// else `--qemu`.
    pub fn default_qemu(&self) -> String {
        self.host_config()
            .ok()
            .and_then(|c| c.qemu.binary)
            .unwrap_or_else(|| self.plan.qemu_binary.clone())
    }

    pub fn host_config_path(&self) -> PathBuf {
        self.config_dir.join("host.toml")
    }

    pub fn vm_path(&self, name: &str) -> PathBuf {
        self.vms_dir().join(format!("{name}.toml"))
    }

    pub fn host_root(&self) -> &Path {
        &self.host_root
    }
}

/// `host.toml` in `config_dir`; defaults when it is missing.
pub fn read_host_config(config_dir: &Path) -> Result<kiln_spec::HostConfig, HostConfigError> {
    let path = config_dir.join("host.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => kiln_spec::parse_host(&text).map_err(|e| HostConfigError::Invalid(e.issues)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(kiln_spec::HostConfig::default()),
        Err(e) => Err(HostConfigError::Unreadable {
            path,
            error: e.to_string(),
        }),
    }
}
