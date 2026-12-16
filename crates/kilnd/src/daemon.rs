//! Daemon settings shared by the request handlers.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_plan::PlanContext;

/// Where kilnd keeps things and how it runs plans and plugins.
#[derive(Debug, Clone)]
pub struct Daemon {
    /// Holds `vms/` (one TOML file per VM) and `plugins/`.
    pub config_dir: PathBuf,
    /// Root of the host tree to probe; `/` except in tests.
    pub host_root: PathBuf,
    pub plan: PlanContext,
    /// Uid and gid plugins run as when kilnd is root.
    pub plugin_user: Option<(u32, u32)>,
    pub plugin_timeout: Duration,
}

impl Default for Daemon {
    fn default() -> Self {
        Daemon {
            config_dir: PathBuf::from("/etc/kiln"),
            host_root: PathBuf::from("/"),
            plan: PlanContext::default(),
            plugin_user: None,
            plugin_timeout: Duration::from_secs(10),
        }
    }
}

impl Daemon {
    /// Settings rooted in `config_dir`, otherwise defaults.
    pub fn with_config_dir(config_dir: impl Into<PathBuf>) -> Self {
        Daemon {
            config_dir: config_dir.into(),
            ..Daemon::default()
        }
    }

    pub fn vms_dir(&self) -> PathBuf {
        self.config_dir.join("vms")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.config_dir.join("plugins")
    }

    pub fn vm_path(&self, name: &str) -> PathBuf {
        self.vms_dir().join(format!("{name}.toml"))
    }

    pub fn host_root(&self) -> &Path {
        &self.host_root
    }
}
