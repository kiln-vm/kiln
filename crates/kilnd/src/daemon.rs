//! Daemon settings shared by the request handlers.

use std::path::{Path, PathBuf};

use kiln_plan::PlanContext;
use kiln_plugin::{DEFAULT_PLUGINS_DIR, Runner, Sandbox};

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
    /// Uid and gid plugins run as when kilnd is root.
    pub plugin_user: Option<(u32, u32)>,
}

impl Default for Daemon {
    fn default() -> Self {
        Daemon {
            config_dir: PathBuf::from("/etc/kiln"),
            plugins_dir: PathBuf::from(DEFAULT_PLUGINS_DIR),
            host_root: PathBuf::from("/"),
            plan: PlanContext::default(),
            plugin_user: None,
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

    pub fn plugin_runner(&self) -> Runner {
        Runner {
            plugins_dir: self.plugins_dir.clone(),
            sandbox: Sandbox {
                user: self.plugin_user,
            },
        }
    }

    pub fn vm_path(&self, name: &str) -> PathBuf {
        self.vms_dir().join(format!("{name}.toml"))
    }

    pub fn host_root(&self) -> &Path {
        &self.host_root
    }
}
