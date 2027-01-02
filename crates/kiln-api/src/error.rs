//! The error format shared by kilnd and the gateway: one closed set of
//! codes, each with the HTTP status it is always sent with.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Issue;

/// What went wrong, machine-readable. Every code has one HTTP status
/// ([`ErrorCode::status`]); clients branch on the code, never on the
/// message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    // --- requests in general ---
    /// A path segment, query parameter or body that cannot be read.
    BadRequest,
    /// The body has the wrong Content-Type.
    UnsupportedMediaType,
    /// The body is JSON of the wrong shape.
    InvalidBody,
    BodyTooLarge,
    MethodNotAllowed,
    /// No such route.
    NotFound,
    /// The caller is not allowed.
    Forbidden,
    /// An answer with a status kilnd does not otherwise use.
    Internal,

    // --- configurations ---
    VmNotFound,
    /// The configuration (or a submitted one) is not valid; see `issues`.
    InvalidConfig,
    /// Creating, and a VM of that name exists.
    VmExists,
    /// The file changed since the given revision.
    ConfigChanged,
    /// The VM must be stopped for this.
    VmRunning,
    /// A configuration file could not be read or written.
    IoError,
    /// `host.toml` is not valid.
    HostConfigInvalid,
    /// Running-VM changes took effect but could not be written back.
    SaveFailed,

    // --- identities ---
    /// The VM has no identity of this number.
    IdentityNotFound,

    // --- snapshots ---
    SnapshotNotFound,
    /// The VM runs, starts, or another snapshot operation holds it.
    VmBusy,
    /// A disk Kiln cannot snapshot.
    SnapshotUnsupported,
    SnapshotFailed,

    // --- host files ---
    /// Not an absolute path, or not a directory.
    NotADirectory,
    /// A directory that could not be read.
    Unreadable,
    /// A disk request Kiln does not make: path or size.
    BadDisk,
    DiskExists,
    DiskCreateFailed,

    // --- starting and changing VMs ---
    InvalidStartOptions,
    AlreadyRunning,
    /// The planned CPUs were taken meanwhile, again and again.
    CpuClash,
    /// The plan has errors, or the host cannot give what it needs.
    NotStartable,
    /// The host changed since the plan was made (an image's backing file);
    /// plan again.
    PlanStale,
    /// kilnd cannot manage the VM it found running (`lost`); it does not
    /// start until that is sorted out.
    VmLost,
    /// The VM was taken over without a plan this kilnd can read; it can be
    /// shut down and stopped, not adjusted.
    VmDegraded,
    /// Another running VM wants a different value for a host-wide setting.
    HostChangeClash,
    /// QEMU or a helper failed to start.
    StartFailed,
    VmNotRunning,
    /// QEMU did not do what it was asked.
    QmpError,
    /// QEMU accepted pause/resume but did not confirm the state.
    StateTimeout,
    /// The changes need a restart.
    RestartNeeded,
    AdjustFailed,
    /// QEMU did not exit even when killed.
    StopFailed,

    // --- USB ---
    BadUsbRequest,
    UsbNotFound,
    UsbAmbiguous,
    UsbAttached,
    /// The VM has no USB controller.
    NoUsbController,
    /// Plugging or unplugging did not finish.
    UsbFailed,

    // --- remote screen ---
    UpgradeRequired,
    NoDisplay,
    InputDisabled,
    VncUnavailable,

    // --- host measurements and logs ---
    InvalidBench,
    BenchRunning,
    AuditUnreadable,

    // --- the web gateway ---
    Unauthorized,
    InvalidToken,
    HostMissing,
    HostNotAllowed,
    CrossSite,
    OriginNotAllowed,
    BadPath,
    BadName,
    DaemonUnavailable,

    /// A code this client does not know (a newer daemon).
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// The HTTP status this code is sent with.
    pub fn status(self) -> u16 {
        use ErrorCode::*;
        match self {
            BadRequest | BadUsbRequest | UpgradeRequired | HostMissing | BadPath | BadName => 400,
            Unauthorized | InvalidToken => 401,
            Forbidden | InputDisabled | HostNotAllowed | CrossSite | OriginNotAllowed => 403,
            NotFound | VmNotFound | IdentityNotFound | SnapshotNotFound | UsbNotFound => 404,
            MethodNotAllowed => 405,
            VmExists | ConfigChanged | VmRunning | VmBusy | DiskExists | AlreadyRunning
            | CpuClash | HostChangeClash | VmNotRunning | RestartNeeded | UsbAmbiguous
            | UsbAttached | NoUsbController | NoDisplay | BenchRunning | PlanStale | VmLost
            | VmDegraded => 409,
            BodyTooLarge => 413,
            UnsupportedMediaType => 415,
            InvalidBody | InvalidConfig | HostConfigInvalid | SnapshotUnsupported
            | NotADirectory | BadDisk | InvalidStartOptions | NotStartable | InvalidBench => 422,
            Internal | Unknown | IoError | SaveFailed | SnapshotFailed | Unreadable
            | DiskCreateFailed | StartFailed | QmpError | AdjustFailed | StopFailed | UsbFailed
            | AuditUnreadable => 500,
            VncUnavailable | DaemonUnavailable => 502,
            StateTimeout => 504,
        }
    }
}

/// The code as sent, e.g. `vm_not_found`.
impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::String(s)) => f.write_str(&s),
            _ => f.write_str("unknown"),
        }
    }
}

/// Body of every error response, from the daemon and the gateway alike.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    pub code: ErrorCode,
    /// Human-readable explanation.
    pub message: String,
    /// Problems in a submitted configuration, field by field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<Issue>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            issues: Vec::new(),
        }
    }

    pub fn with_issues(mut self, issues: Vec<Issue>) -> Self {
        self.issues = issues;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_snake_case_and_unknown_ones_are_kept_apart() {
        assert_eq!(ErrorCode::VmNotFound.to_string(), "vm_not_found");
        let e: ErrorCode = serde_json::from_str("\"something_new\"").unwrap();
        assert_eq!(e, ErrorCode::Unknown);
        assert_eq!(ErrorCode::UsbAttached.status(), 409);
    }
}
