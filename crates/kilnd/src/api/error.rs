//! Turning domain errors into API errors. Every mapping matches every
//! variant: a new variant does not compile until it has a code.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kiln_api::{ApiError, ErrorCode, Issue};

use crate::browse::BrowseError;
use crate::daemon::HostConfigError;
use crate::disks::DiskError;
use crate::identities::IdentityError;
use crate::machines::{AdjustError, DeliveryError, MachineError, StartError, UsbError};
use crate::snapshots::SnapshotError;
use crate::vms::StoreError;

/// An error answer: a code, a message and maybe the issues of a submitted
/// configuration. The HTTP status follows from the code.
#[derive(Debug)]
pub struct Failure(ApiError);

/// What a handler returns.
pub type Answer<T = Response> = Result<T, Failure>;

impl Failure {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Failure(ApiError::new(code, message))
    }

    pub fn with_issues(code: ErrorCode, message: impl Into<String>, issues: Vec<Issue>) -> Self {
        Failure(ApiError::new(code, message).with_issues(issues))
    }

    pub fn code(&self) -> ErrorCode {
        self.0.code
    }

    pub fn message(&self) -> &str {
        &self.0.message
    }

    /// An error from something kilnd did, logged, as `code`.
    fn internal(code: ErrorCode, e: &dyn std::fmt::Display) -> Self {
        tracing::error!(error = %e, code = %code, "request failed");
        Failure::new(code, e.to_string())
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.status())
            .expect("every error code has a valid status");
        (status, Json(self.0)).into_response()
    }
}

impl From<StoreError> for Failure {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound => Failure::new(ErrorCode::VmNotFound, e.to_string()),
            StoreError::Invalid(issues) => Failure::with_issues(
                ErrorCode::InvalidConfig,
                "the configuration is not valid",
                issues,
            ),
            StoreError::Io(_) => Failure::internal(ErrorCode::IoError, &e),
            StoreError::Exists => Failure::new(ErrorCode::VmExists, e.to_string()),
            StoreError::Changed => Failure::new(ErrorCode::ConfigChanged, e.to_string()),
            StoreError::Running => Failure::new(ErrorCode::VmRunning, e.to_string()),
        }
    }
}

impl From<HostConfigError> for Failure {
    fn from(e: HostConfigError) -> Self {
        match e {
            HostConfigError::Invalid(ref issues) => {
                Failure::with_issues(ErrorCode::HostConfigInvalid, e.to_string(), issues.clone())
            }
            HostConfigError::Unreadable { .. } => Failure::internal(ErrorCode::IoError, &e),
        }
    }
}

impl From<crate::migrate::MigrateError> for Failure {
    fn from(e: crate::migrate::MigrateError) -> Self {
        use crate::migrate::MigrateError;
        match &e {
            MigrateError::Busy => Failure::new(ErrorCode::VmBusy, e.to_string()),
            MigrateError::Both { .. } | MigrateError::Move { .. } => {
                Failure::internal(ErrorCode::StartFailed, &e)
            }
        }
    }
}

impl From<IdentityError> for Failure {
    fn from(e: IdentityError) -> Self {
        let message = e.to_string();
        match e {
            IdentityError::NotFound(_) => Failure::new(ErrorCode::IdentityNotFound, message),
            IdentityError::UnknownBrand(why) => {
                StoreError::Invalid(vec![Issue::new("identity.brand", why)]).into()
            }
            IdentityError::Plugin(_) => Failure::new(ErrorCode::NotStartable, message),
            IdentityError::Config(e) => e.into(),
        }
    }
}

impl From<SnapshotError> for Failure {
    fn from(e: SnapshotError) -> Self {
        let e = match e {
            SnapshotError::Config(store) => return store.into(),
            e => e,
        };
        let code = match &e {
            SnapshotError::Config(_) => unreachable!("handled above"),
            SnapshotError::NotFound => ErrorCode::SnapshotNotFound,
            SnapshotError::Busy(_) => ErrorCode::VmBusy,
            SnapshotError::NotQcow2(_) | SnapshotError::NoWritableDisk => {
                ErrorCode::SnapshotUnsupported
            }
            SnapshotError::QemuImg(_)
            | SnapshotError::QemuImgOutput(_)
            | SnapshotError::SaveState(_)
            | SnapshotError::MissingIn(_)
            | SnapshotError::RestoreState(_)
            | SnapshotError::RemoveRecord(_) => {
                return Failure::internal(ErrorCode::SnapshotFailed, &e);
            }
        };
        Failure::new(code, e.to_string())
    }
}

impl From<DiskError> for Failure {
    fn from(e: DiskError) -> Self {
        let code = match &e {
            DiskError::NotAbsolute
            | DiskError::ParentDir
            | DiskError::NotQcow2
            | DiskError::BadSize(_)
            | DiskError::SizeOutOfRange
            | DiskError::NoDirectory(_) => ErrorCode::BadDisk,
            DiskError::Exists(_) => ErrorCode::DiskExists,
            DiskError::MakeDirectory { .. } | DiskError::QemuImg(_) | DiskError::Permissions(_) => {
                return Failure::internal(ErrorCode::DiskCreateFailed, &e);
            }
        };
        Failure::new(code, e.to_string())
    }
}

impl From<BrowseError> for Failure {
    fn from(e: BrowseError) -> Self {
        let code = match &e {
            BrowseError::NotFound(_) => ErrorCode::NotFound,
            BrowseError::NotAbsolute(_) | BrowseError::NotDir(_) => ErrorCode::NotADirectory,
            BrowseError::Unreadable(..) => ErrorCode::Unreadable,
        };
        Failure::new(code, e.to_string())
    }
}

impl From<crate::start::Error> for Failure {
    fn from(e: crate::start::Error) -> Self {
        use crate::start::Error;
        match e {
            Error::Config(e) => e.into(),
            Error::Migrate(e) => e.into(),
            Error::Start(e) => e.into(),
            Error::Options(issues) => Failure::with_issues(
                ErrorCode::InvalidStartOptions,
                "the one-time changes are not valid",
                issues,
            ),
        }
    }
}

impl From<crate::start::ControlError> for Failure {
    fn from(e: crate::start::ControlError) -> Self {
        use crate::start::ControlError;
        match e {
            ControlError::Config(e) => e.into(),
            ControlError::Lost(_) => Failure::new(ErrorCode::VmLost, e.to_string()),
            ControlError::NotRunning(_) => Failure::new(ErrorCode::VmNotRunning, e.to_string()),
            ControlError::Machine(e) => e.into(),
        }
    }
}

impl From<crate::start::AdjustCallError> for Failure {
    fn from(e: crate::start::AdjustCallError) -> Self {
        use crate::start::AdjustCallError;
        match e {
            AdjustCallError::Control(e) => e.into(),
            AdjustCallError::Config(e) => e.into(),
            AdjustCallError::Invalid(e) => Failure::with_issues(
                ErrorCode::InvalidConfig,
                "the configuration is not valid",
                e.issues,
            ),
            AdjustCallError::Adjust(e) => e.into(),
            AdjustCallError::SaveFailed(_) => Failure::new(ErrorCode::SaveFailed, e.to_string()),
        }
    }
}

impl From<StartError> for Failure {
    fn from(e: StartError) -> Self {
        let code = match &e {
            StartError::PlanErrors(_)
            | StartError::NoQmp
            | StartError::NoQemuUser(_)
            | StartError::NeedsRoot { .. } => ErrorCode::NotStartable,
            StartError::AlreadyRunning(_) => ErrorCode::AlreadyRunning,
            StartError::Lost { .. } => ErrorCode::VmLost,
            StartError::HeldOff(_) => ErrorCode::VmBusy,
            StartError::CpuClash { .. } => ErrorCode::CpuClash,
            StartError::HostClash(_) => ErrorCode::HostChangeClash,
            StartError::Delivery(d) => match d {
                DeliveryError::ImageChanged { .. } => ErrorCode::PlanStale,
                DeliveryError::NeedsRoot { .. } | DeliveryError::BridgeNotAllowed { .. } => {
                    ErrorCode::NotStartable
                }
                DeliveryError::InstanceInUse { .. } => ErrorCode::VmLost,
                DeliveryError::Directory { .. }
                | DeliveryError::OpenImage { .. }
                | DeliveryError::CopyFile { .. }
                | DeliveryError::Tap { .. }
                | DeliveryError::Bridge { .. }
                | DeliveryError::Grant { .. }
                | DeliveryError::State { .. }
                | DeliveryError::Socket { .. } => ErrorCode::StartFailed,
            },
            StartError::HostChangeFailed(_) | StartError::LaunchFailed(_) => ErrorCode::StartFailed,
            StartError::Internal(_) => ErrorCode::Internal,
        };
        Failure::new(code, e.to_string())
    }
}

impl From<AdjustError> for Failure {
    fn from(e: AdjustError) -> Self {
        let code = match &e {
            AdjustError::NotRunning(_) => ErrorCode::VmNotRunning,
            AdjustError::Degraded(_) => ErrorCode::VmDegraded,
            AdjustError::NeedsRestart(_) => ErrorCode::RestartNeeded,
            AdjustError::NotStartable(_) => ErrorCode::NotStartable,
            AdjustError::CpuClash { .. } => ErrorCode::CpuClash,
            AdjustError::HostClash(_) => ErrorCode::HostChangeClash,
            AdjustError::HostChangeFailed(_) | AdjustError::MoveFailed(_) => {
                ErrorCode::AdjustFailed
            }
        };
        Failure::new(code, e.to_string())
    }
}

impl From<MachineError> for Failure {
    fn from(e: MachineError) -> Self {
        let code = match &e {
            MachineError::Qmp(_) => ErrorCode::QmpError,
            MachineError::StateTimeout { .. } => ErrorCode::StateTimeout,
            MachineError::Unkillable(_) => ErrorCode::StopFailed,
            MachineError::Unidentified(_) => {
                return Failure::new(ErrorCode::VmLost, e.to_string());
            }
            MachineError::NotLost(_) => {
                return Failure::new(ErrorCode::VmNotRunning, e.to_string());
            }
        };
        Failure::internal(code, &e)
    }
}

impl From<kiln_qmp::Error> for Failure {
    fn from(e: kiln_qmp::Error) -> Self {
        MachineError::Qmp(e).into()
    }
}

impl From<UsbError> for Failure {
    fn from(e: UsbError) -> Self {
        let code = match &e {
            UsbError::AlreadyAttached(_) => ErrorCode::UsbAttached,
            UsbError::NotAttached(_) | UsbError::NotFound(_) => ErrorCode::UsbNotFound,
            UsbError::Ambiguous { .. } => ErrorCode::UsbAmbiguous,
            UsbError::NoController => ErrorCode::NoUsbController,
            UsbError::Stopped => ErrorCode::VmNotRunning,
            UsbError::Grant(_) | UsbError::NotRemoved { .. } => ErrorCode::UsbFailed,
            UsbError::Qmp(_) => ErrorCode::QmpError,
        };
        Failure::new(code, e.to_string())
    }
}
