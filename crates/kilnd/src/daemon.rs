//! Daemon settings shared by the request handlers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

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
        }
    }
}

impl Daemon {
    /// Settings rooted in `config_dir`, otherwise defaults.
    /// The state directory (history, UEFI variables) is `state/` inside
    /// it; tests that start VMs set their own.
    pub fn with_config_dir(config_dir: impl Into<PathBuf>) -> Self {
        let config_dir: PathBuf = config_dir.into();
        let mut d = Daemon {
            config_dir: config_dir.clone(),
            ..Daemon::default()
        };
        d.plan.state_dir = config_dir.join("state").display().to_string();
        d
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
    pub fn host_config(&self) -> Result<kiln_spec::HostConfig, String> {
        read_host_config(&self.config_dir)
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
pub fn read_host_config(config_dir: &Path) -> Result<kiln_spec::HostConfig, String> {
    let path = config_dir.join("host.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => kiln_spec::parse_host(&text).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(kiln_spec::HostConfig::default()),
        Err(e) => Err(format!("无法读取 {}：{e}", path.display())),
    }
}
