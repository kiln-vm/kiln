//! Kiln plan plugins: loading, checking, running and testing them.
//!
//! A plugin is a directory, installed as `/usr/lib/kiln/plugins/<name>/`:
//!
//! ```text
//! plugin.toml     name, version, plan_version, entry, timeout_ms
//! <entry>         the executable, any language
//! assets/         optional read-only files the plan may point QEMU at
//! tests/<case>/   vm.toml, optional host.json, expect.json
//! ```
//!
//! The protocol itself (what goes in and out, what may change) is in
//! `kiln_plan::plugin`. This crate adds the parts that touch the system:
//! trust checks on the files, the sandbox, asset paths, installation and
//! fixture tests. It is synchronous; kilnd calls it from a blocking thread.

mod manifest;
mod report;
mod run;
mod trust;

use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_hostinfo::HostInfo;
use kiln_plan::{
    Level, Note, PLAN_VERSION, Plan, PluginInfo, PluginInput, PluginOutput, merge_plugin_output,
};
use kiln_spec::VmSpec;

pub use manifest::{DEFAULT_TIMEOUT_MS, MANIFEST_FILE, MAX_TIMEOUT_MS, Manifest};
pub use report::{ArgDiff, Fixture, FixtureResult, HostChangeDiff, Report, run_fixture};
pub use run::{MAX_STDERR, MAX_STDOUT, Sandbox};

/// Where installed plugins live.
pub const DEFAULT_PLUGINS_DIR: &str = "/usr/lib/kiln/plugins";
pub const ASSETS_DIR: &str = "assets";

/// Error notes of a plan whose plugins did not all do their part.
pub const PLUGIN_FAILED: &str = "plugin.failed";
/// No plugin of the VM offers the brand in `[identity] brand`.
pub const UNKNOWN_BRAND: &str = "identity.brand_unknown";

/// How much to trust a plugin directory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trust {
    /// Installed: every file must be owned by root (or the current user)
    /// and writable by no one else, with no symlinks.
    Installed,
    /// A checkout being developed or tested by the current user: only the
    /// manifest and entry are checked.
    Development,
}

/// A plugin directory that passed its checks.
#[derive(Debug, Clone)]
pub struct Plugin {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub entry: PathBuf,
    /// Canonical `assets/` directory, when the plugin has one.
    pub assets: Option<PathBuf>,
}

impl Plugin {
    pub fn open(dir: &Path, trust: Trust) -> Result<Plugin, String> {
        if trust == Trust::Installed {
            trust::check_tree(dir)?;
        }
        let dir = dir
            .canonicalize()
            .map_err(|e| format!("{}：{e}", dir.display()))?;
        let text = read_small(&dir.join(MANIFEST_FILE), 64 * 1024)?;
        let manifest = Manifest::parse(&text)?;
        if dir.file_name().and_then(|n| n.to_str()) != Some(manifest.name.as_str()) {
            return Err(format!("插件目录名必须与 name（{}）相同", manifest.name));
        }
        let entry = dir.join(&manifest.entry);
        let meta = std::fs::symlink_metadata(&entry)
            .map_err(|e| format!("entry {}：{e}", entry.display()))?;
        use std::os::unix::fs::PermissionsExt;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            return Err(format!("entry {} 不是可执行文件", entry.display()));
        }
        let assets = dir.join(ASSETS_DIR);
        let assets = match std::fs::symlink_metadata(&assets) {
            Ok(m) if m.is_dir() => Some(assets),
            Ok(_) => return Err(format!("{} 必须是目录", assets.display())),
            Err(_) => None,
        };
        Ok(Plugin {
            dir,
            manifest,
            entry,
            assets,
        })
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// The path to hand QEMU for `path`, which must name a file or
    /// directory inside this plugin's `assets/`, after following `..` and
    /// symlinks.
    pub fn resolve_asset(&self, path: &str) -> Result<String, String> {
        let assets = self
            .assets
            .as_ref()
            .ok_or("插件没有 assets 目录，只能引用自己 assets/ 里的文件")?;
        if !path.starts_with('/') {
            return Err("必须是绝对路径，且在插件自己的 assets/ 里".into());
        }
        let real = Path::new(path)
            .canonicalize()
            .map_err(|e| format!("无法访问（{e}）"))?;
        if !real.starts_with(assets) {
            return Err(format!("不在插件自己的 assets/（{}）里", assets.display()));
        }
        real.into_os_string()
            .into_string()
            .map_err(|_| "路径不是有效的 UTF-8".into())
    }

    /// Exactly what the plugin reads on stdin for `plan`.
    pub fn input(
        &self,
        config: Option<&serde_json::Value>,
        host: &HostInfo,
        plan: &Plan,
    ) -> PluginInput {
        PluginInput {
            plan_version: PLAN_VERSION,
            plugin: PluginInfo {
                name: self.manifest.name.clone(),
                version: self.manifest.version.clone(),
            },
            config: config.cloned(),
            host: host.clone(),
            plan: plan.clone(),
            assets_dir: self.assets.as_ref().map(|a| a.display().to_string()),
        }
    }

    /// Runs the plugin on `input` and parses what it wrote, without
    /// checking it against the rules. Also returns problems with the sandbox
    /// that did not stop the run.
    pub fn exec(
        &self,
        input: &PluginInput,
        sandbox: &Sandbox,
    ) -> Result<(PluginOutput, Vec<String>), String> {
        let input = serde_json::to_vec(input).map_err(|e| e.to_string())?;
        let timeout = Duration::from_millis(self.manifest.timeout_ms);
        let out = run::run(&self.entry, &self.dir, &input, timeout, sandbox)?;
        let output = serde_json::from_slice(&out.stdout)
            .map_err(|e| format!("输出不是有效的插件结果：{e}"))?;
        Ok((output, out.warnings))
    }

    /// Runs the plugin once on `plan` and returns the accepted result, or
    /// why it was refused. `plan` itself is never changed.
    pub fn apply(
        &self,
        config: Option<&serde_json::Value>,
        host: &HostInfo,
        plan: &Plan,
        sandbox: &Sandbox,
    ) -> Result<Plan, String> {
        let (output, sandbox_warnings) = self.exec(&self.input(config, host, plan), sandbox)?;
        let mut merged =
            merge_plugin_output(plan, output, self.name(), &mut |p| self.resolve_asset(p))?;
        for w in sandbox_warnings {
            merged.notes.push(Note {
                level: Level::Warn,
                code: "plugin.sandbox".into(),
                message: w,
                source: format!("plugin:{}", self.name()),
            });
        }
        Ok(merged)
    }
}

/// Runs a VM's plugins in order from an install directory.
#[derive(Debug, Clone)]
pub struct Runner {
    pub plugins_dir: PathBuf,
    pub sandbox: Sandbox,
}

impl Runner {
    /// Applies every plugin the plan lists. The first failure adds an
    /// error note (`plugin.failed`) and stops; the plan keeps what the
    /// earlier plugins did. None runs when the configuration asks for a
    /// brand they do not offer ([`UNKNOWN_BRAND`]).
    pub fn apply_all(&self, spec: &VmSpec, host: &HostInfo, plan: &mut Plan) {
        if let Err(message) = self.check_brand(spec, plan) {
            plan.reject(UNKNOWN_BRAND, message);
            return;
        }
        for name in plan.plugins.clone() {
            let config = spec
                .plugins
                .iter()
                .find(|p| p.name == name)
                .and_then(|p| p.config.as_ref());
            let result = self
                .open(&name)
                .and_then(|p| p.apply(config, host, plan, &self.sandbox));
            match result {
                Ok(next) => *plan = next,
                Err(e) => {
                    plan.notes.push(Note {
                        level: Level::Error,
                        code: PLUGIN_FAILED.into(),
                        message: format!("插件 {name} 失败：{e}"),
                        source: format!("plugin:{name}"),
                    });
                    plan.ok = false;
                    return;
                }
            }
        }
    }

    /// The brands the VM's plugins offer; `Err` when one of them cannot be
    /// opened.
    pub fn brands(&self, spec: &VmSpec) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for p in &spec.plugins {
            for brand in self.open(&p.name)?.manifest.brands {
                if !out.contains(&brand) {
                    out.push(brand);
                }
            }
        }
        Ok(out)
    }

    /// Whether one of the VM's plugins offers the brand asked for. A plugin
    /// left out of this start, or one that cannot be opened (the plan says
    /// so when its turn comes), may be the one that does.
    fn check_brand(&self, spec: &VmSpec, plan: &Plan) -> Result<(), String> {
        let Some(brand) = &plan.identity.brand else {
            return Ok(());
        };
        if spec.plugins.iter().any(|p| !plan.plugins.contains(&p.name)) {
            return Ok(());
        }
        let Ok(offered) = self.brands(spec) else {
            return Ok(());
        };
        if offered.contains(brand) {
            Ok(())
        } else if offered.is_empty() {
            Err(format!(
                "不能把品牌设成「{brand}」：这台虚拟机没有提供品牌的插件"
            ))
        } else {
            Err(format!(
                "没有「{brand}」这个品牌，可以选：{}",
                offered.join("、")
            ))
        }
    }

    pub fn open(&self, name: &str) -> Result<Plugin, String> {
        if !kiln_spec::valid_name(name) {
            return Err(format!("插件名「{name}」无效"));
        }
        let meta = std::fs::symlink_metadata(&self.plugins_dir)
            .map_err(|e| format!("插件目录 {}：{e}", self.plugins_dir.display()))?;
        trust::check_owner(&self.plugins_dir, &meta)?;
        let dir = self.plugins_dir.join(name);
        if !dir.exists() {
            return Err(format!("没有安装（{} 不存在）", dir.display()));
        }
        Plugin::open(&dir, Trust::Installed)
    }

    /// Installed plugins and, for each, its manifest or what is wrong.
    pub fn list(&self) -> Vec<(String, Result<Manifest, String>)> {
        let Ok(entries) = std::fs::read_dir(&self.plugins_dir) else {
            return Vec::new();
        };
        let mut out: Vec<_> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .map(|n| {
                let r = self.open(&n).map(|p| p.manifest);
                (n, r)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Copies the plugin at `src` into the install directory, replacing an
    /// older version. Files get mode 0755 (executable) or 0644, directories
    /// 0755, owned by the caller (root in a real installation).
    pub fn install(&self, src: &Path) -> Result<Plugin, String> {
        let plugin = Plugin::open(src, Trust::Development)?;
        let name = plugin.name().to_string();
        std::fs::create_dir_all(&self.plugins_dir)
            .map_err(|e| format!("{}：{e}", self.plugins_dir.display()))?;
        let pid = std::process::id();
        let tmp = self.plugins_dir.join(format!(".{name}.new-{pid}"));
        let old = self.plugins_dir.join(format!(".{name}.old-{pid}"));
        let target = self.plugins_dir.join(&name);
        let _ = std::fs::remove_dir_all(&tmp);
        let result = copy_tree(&plugin.dir, &tmp).and_then(|()| {
            let had_old = target.exists();
            if had_old {
                std::fs::rename(&target, &old).map_err(|e| e.to_string())?;
            }
            std::fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
            if had_old {
                let _ = std::fs::remove_dir_all(&old);
            }
            Ok(())
        });
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("安装失败：{e}"));
        }
        self.open(&name)
    }
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .mode(0o755)
        .create(to)
        .map_err(|e| format!("{}：{e}", to.display()))?;
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("{}：{e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|n| n == ".git" || n == "target") {
            continue;
        }
        let src = entry.path();
        let dst = to.join(&name);
        let meta = std::fs::symlink_metadata(&src).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            copy_tree(&src, &dst)?;
        } else if meta.is_file() {
            std::fs::copy(&src, &dst).map_err(|e| format!("{}：{e}", src.display()))?;
            let mode = if meta.permissions().mode() & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(mode))
                .map_err(|e| e.to_string())?;
        } else {
            return Err(format!(
                "{} 不是普通文件或目录（不支持符号链接）",
                src.display()
            ));
        }
    }
    Ok(())
}

fn read_small(path: &Path, limit: u64) -> Result<String, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| format!("{}：{e}", path.display()))?;
    let mut text = String::new();
    f.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}：{e}", path.display()))?;
    if text.len() as u64 > limit {
        return Err(format!("{} 太大", path.display()));
    }
    Ok(text)
}
