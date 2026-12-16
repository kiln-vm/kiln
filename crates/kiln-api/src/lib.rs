//! Wire types shared by `kilnd`, `kiln-gateway` and the `kiln` CLI.
//!
//! Everything here is plain data: serde for the JSON encoding and utoipa for
//! the OpenAPI schema that the web UI's TypeScript types are generated from.

use serde::{Deserialize, Serialize};

pub use kiln_hostinfo::HostInfo;
pub use kiln_plan::Plan;
pub use kiln_spec::{Issue, VmSpec, valid_name as valid_vm_name};
use utoipa::ToSchema;

/// Version segment of every daemon route (`/v1/...`).
pub const API_VERSION: &str = "v1";

/// Where `kilnd` listens unless told otherwise.
pub const DEFAULT_SOCKET: &str = "/run/kiln/kilnd.sock";

/// Answer of `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Health {
    pub status: HealthStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
}

/// Answer of `GET /v1/version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VersionInfo {
    /// Always `kilnd`.
    pub name: String,
    /// The daemon's crate version.
    pub version: String,
    /// The API version segment, e.g. `v1`.
    pub api_version: String,
}

/// Answer of `GET /v1/whoami`: who the daemon believes is calling, read from
/// the socket's peer credentials (`SO_PEERCRED`), never from the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Peer {
    pub uid: u32,
    pub gid: u32,
    pub pid: Option<i32>,
    pub authorized_by: AuthReason,
}

/// Why the daemon accepted a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthReason {
    /// The caller runs as root.
    Root,
    /// The caller runs as the same user as the daemon (development setups).
    DaemonUser,
    /// The caller's uid is listed with `--allow-uid`.
    AllowedUser,
    /// The caller is a member of the daemon's socket group (`kiln` by default).
    Group,
}

/// Body of every error response, from the daemon and the gateway alike.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    /// Stable, machine-readable code such as `forbidden` or `not_found`.
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
    /// Problems in a submitted configuration, field by field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            issues: Vec::new(),
        }
    }

    pub fn with_issues(mut self, issues: Vec<Issue>) -> Self {
        self.issues = issues;
        self
    }
}

/// One VM configuration file, as listed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The file parses and validates.
    pub valid: bool,
}

/// One VM configuration file with its parsed form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VmDocument {
    pub name: String,
    /// The file as stored, comments included.
    pub text: String,
    /// The parsed configuration, when valid.
    pub spec: Option<VmSpec>,
    /// Why it is not valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_use_snake_case_on_the_wire() {
        let peer = Peer {
            uid: 1000,
            gid: 1000,
            pid: Some(42),
            authorized_by: AuthReason::DaemonUser,
        };
        let json = serde_json::to_value(&peer).unwrap();
        assert_eq!(json["authorized_by"], "daemon_user");
        let health = serde_json::to_value(Health {
            status: HealthStatus::Ok,
        })
        .unwrap();
        assert_eq!(health, serde_json::json!({"status": "ok"}));
    }
}
