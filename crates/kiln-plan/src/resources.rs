//! What QEMU and its helpers get from the host. The plan lists each with an
//! ID; arguments refer to it as `@{id}`. The executor delivers it — opens
//! it, creates it, hands it to QEMU's user — and puts what it delivered in
//! place of every reference:
//!
//! | kind | delivered as |
//! | :-- | :-- |
//! | `image` | open files in an fd set: `/dev/fdset/<n>` |
//! | `file` | a copy QEMU's user may read: its path |
//! | `tap` | an open tap device: its fd number |
//! | `vfio_group` | `/dev/vfio/<group>` handed to QEMU's user; not a value |
//! | `usb_device` | the device nodes handed to QEMU's user; not a value |
//! | `socket` | a path in the VM's run directory, `unix:` first when `uri` |
//! | `state_file` | a file in the VM's state directory, made from `template` when missing: an fd set |
//! | `state_dir` | a directory in the VM's state directory owned by QEMU's user: its path |

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Plan;

/// The ID of a resource: letters, digits and `.`, `_`, `-`, `:`, not
/// starting with `.`, at most [`ResourceId::MAX_LEN`] bytes. That makes it
/// one plain file name, which the executor uses as it is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
#[schema(value_type = String)]
pub struct ResourceId(String);

/// Why a text is not a resource ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidResourceId(pub String);

impl fmt::Display for InvalidResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "资源 ID「{}」不合规：只能用字母、数字和 . _ - :，不能以 . 开头，最长 {} 个字符",
            self.0,
            ResourceId::MAX_LEN
        )
    }
}

impl std::error::Error for InvalidResourceId {}

impl ResourceId {
    pub const MAX_LEN: usize = 48;

    pub fn new(id: impl Into<String>) -> Result<ResourceId, InvalidResourceId> {
        let id = id.into();
        let ok = !id.is_empty()
            && id.len() <= Self::MAX_LEN
            && !id.starts_with('.')
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'));
        if ok {
            Ok(ResourceId(id))
        } else {
            Err(InvalidResourceId(id))
        }
    }

    /// An ID Kiln makes from parts that are valid by construction (fixed
    /// words, IDs the configuration already checked, PCI addresses).
    pub(crate) fn kiln(id: impl Into<String>) -> ResourceId {
        ResourceId::new(id).expect("Kiln's own resource IDs are valid")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ResourceId {
    type Error = InvalidResourceId;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        ResourceId::new(s)
    }
}

impl From<ResourceId> for String {
    fn from(id: ResourceId) -> String {
        id.0
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::ops::Deref for ResourceId {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for ResourceId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for ResourceId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for ResourceId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Resource {
    /// A disk image, ISO or firmware file.
    Image {
        id: ResourceId,
        path: String,
        format: ImageFormat,
        writable: bool,
        /// The image below this one (a qcow2 backing file), as probed when
        /// planning; the executor refuses to start when it changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backing: Option<ResourceId>,
    },
    /// A file QEMU reads by name: an option ROM, an ACPI table.
    File { id: ResourceId, path: String },
    /// A tap network device: a new one attached to `bridge`, or the
    /// existing `ifname`.
    Tap {
        id: ResourceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bridge: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ifname: Option<String>,
    },
    /// An IOMMU group whose PCI functions are passed through.
    VfioGroup { id: ResourceId, group: u32 },
    /// A host USB device passed through, by vendor and product ID
    /// (`0x258a`).
    UsbDevice {
        id: ResourceId,
        #[schema(value_type = String)]
        vendor: kiln_spec::UsbId,
        #[schema(value_type = String)]
        product: kiln_spec::UsbId,
    },
    /// A Unix socket QEMU or a helper listens on.
    Socket {
        id: ResourceId,
        /// Written `unix:<path>`, as `-qmp` and `-vnc` take it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        uri: bool,
    },
    /// A file kept with the VM across runs, e.g. its UEFI variables.
    StateFile {
        id: ResourceId,
        /// File name in the VM's state directory.
        name: String,
        /// Copied when the file does not exist yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        template: Option<String>,
    },
    /// A directory kept with the VM across runs, e.g. its TPM state.
    StateDir {
        id: ResourceId,
        /// Directory name in the VM's state directory.
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    Raw,
    Qcow2,
}

impl ImageFormat {
    pub fn driver(self) -> &'static str {
        match self {
            ImageFormat::Raw => "raw",
            ImageFormat::Qcow2 => "qcow2",
        }
    }
}

impl Resource {
    pub fn id(&self) -> &ResourceId {
        match self {
            Resource::Image { id, .. }
            | Resource::File { id, .. }
            | Resource::Tap { id, .. }
            | Resource::VfioGroup { id, .. }
            | Resource::UsbDevice { id, .. }
            | Resource::Socket { id, .. }
            | Resource::StateFile { id, .. }
            | Resource::StateDir { id, .. } => id,
        }
    }

    /// Whether an argument can refer to it: devices are handed over, not
    /// named.
    pub fn is_value(&self) -> bool {
        !matches!(
            self,
            Resource::VfioGroup { .. } | Resource::UsbDevice { .. }
        )
    }
}

/// A name inside a VM's state directory: one plain path component.
fn valid_state_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

pub(crate) fn problems(plan: &Plan) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids = BTreeSet::new();
    for r in &plan.resources {
        let id = r.id().as_str();
        if !ids.insert(id) {
            out.push(format!("资源 ID {id} 重复"));
        }
        match r {
            Resource::Image { path, .. } | Resource::File { path, .. }
                if !path.starts_with('/') =>
            {
                out.push(format!("资源 {id} 的路径 {path} 不是绝对路径"));
            }
            Resource::StateFile { name, .. } | Resource::StateDir { name, .. }
                if !valid_state_name(name) =>
            {
                out.push(format!("资源 {id} 的名字 {name} 不是单个文件名"));
            }
            Resource::Tap { bridge, ifname, .. } if bridge.is_some() == ifname.is_some() => {
                out.push(format!(
                    "tap 资源 {id} 要么接网桥（bridge），要么用已有的 tap（ifname）"
                ));
            }
            _ => {}
        }
    }
    for r in &plan.resources {
        if let Resource::Image {
            id,
            backing: Some(b),
            ..
        } = r
            && !matches!(plan.resource(b.as_str()), Some(Resource::Image { .. }))
        {
            out.push(format!("镜像 {id} 的底层盘 {b} 不是计划里的镜像资源"));
        }
    }
    let referred = plan
        .qemu
        .args
        .iter()
        .filter_map(|a| a.value.as_ref())
        .chain(plan.helpers.iter().flat_map(|h| &h.args))
        .flat_map(|o| o.resources());
    for id in referred {
        match plan.resource(id) {
            None => out.push(format!("参数引用了不存在的资源 @{{{id}}}")),
            Some(r) if !r.is_value() => out.push(format!(
                "参数引用了资源 @{{{id}}}，但这种资源（设备）不能写进参数"
            )),
            Some(_) => {}
        }
    }
    let socket = |id: &str| matches!(plan.resource(id), Some(Resource::Socket { .. }));
    if !socket(&plan.qemu.qmp) {
        out.push(format!("QMP 控制通道 {} 不是 socket 资源", plan.qemu.qmp));
    }
    if let Some(vnc) = &plan.qemu.vnc
        && !socket(vnc)
    {
        out.push(format!("VNC 画面通道 {vnc} 不是 socket 资源"));
    }
    for h in &plan.helpers {
        if let Some(ready) = &h.ready
            && !socket(ready)
        {
            out.push(format!(
                "辅助进程 {} 的就绪信号 {ready} 不是 socket 资源",
                h.name
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_ids_are_plain_file_names() {
        for ok in [
            "image:disk0",
            "vfio:group13",
            "a.b_c-d",
            &"x".repeat(ResourceId::MAX_LEN),
        ] {
            assert!(ResourceId::new(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            ".hidden",
            "a/b",
            "a b",
            "a,b",
            "a=b",
            &"x".repeat(ResourceId::MAX_LEN + 1),
        ] {
            assert!(ResourceId::new(bad).is_err(), "{bad}");
        }
        let parsed: Result<ResourceId, _> = serde_json::from_str("\"../x\"");
        assert!(parsed.is_err());
    }
}
