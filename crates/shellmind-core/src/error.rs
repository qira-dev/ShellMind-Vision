use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical machine-readable error codes shared across Linux, Windows, and macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    PermissionDeniedAccessibility,
    PermissionDeniedScreenRecording,
    ElevationRequiredUipi,
    SecureInputActive,
    ScreenLocked,
    WindowNotFound,
    WindowOccluded,
    RequestCancelled,
    StaleElementRef,
    OcrEngineFailed,
    ActionTimeoutUnknownState,
    LaunchRefusedNotAllowlisted,
    LaunchTimeout,
    PayloadTooLarge,
    InvalidCoordinates,
    InvalidInput,
    PolicyDenied,
    UnsupportedCapability,
    NotFound,
    Timeout,
    IoError,
    InternalError,
}

/// Execution state hint for mutating actions when timeouts occur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionState {
    NotExecuted,
    UnknownMayHaveExecuted,
}

/// Structured error response serialized into MCP tool errors (`isError: true`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorPayload {
    pub ok: bool,
    pub error_code: ErrorCode,
    pub message: String,
    pub recoverable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ActionState>,
}

/// Core error type for ShellMind Vision.
#[derive(Debug, Error)]
pub enum VisionError {
    #[error("accessibility permission denied: {message}")]
    PermissionDeniedAccessibility {
        message: String,
        hint: Option<String>,
    },

    #[error("screen recording permission denied: {message}")]
    PermissionDeniedScreenRecording {
        message: String,
        hint: Option<String>,
    },

    #[error("Windows UIPI elevation required to control target window: {message}")]
    ElevationRequiredUipi { message: String },

    #[error("macOS Secure Event Input is active; keyboard injection blocked: {message}")]
    SecureInputActive { message: String },

    #[error("desktop session is currently locked: {message}")]
    ScreenLocked { message: String },

    #[error("window not found: {0}")]
    WindowNotFound(String),

    #[error("window is minimized or occluded: {0}")]
    WindowOccluded(String),

    #[error("stale or unknown element reference: {0}")]
    StaleElementRef(String),

    #[error("request cancelled by client: {0}")]
    Cancelled(String),

    #[error("OCR engine failed: {0}")]
    OcrEngineFailed(String),

    #[error("mutating action timed out; state is unknown and may have executed: {0}")]
    ActionTimeoutUnknownState(String),

    #[error("application launch refused (not allowlisted): {0}")]
    LaunchRefusedNotAllowlisted(String),

    #[error("application launched but no window appeared within timeout: {0}")]
    LaunchTimeout(String),

    #[error("payload exceeds maximum size limit: {0}")]
    PayloadTooLarge(String),

    #[error("invalid coordinates: {0}")]
    InvalidCoordinates(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("blocked by safety policy: {0}")]
    PolicyDenied(String),

    #[error("capability unsupported on this platform/session: {0}")]
    UnsupportedCapability(String),

    #[error("resource not found: {0}")]
    NotFound(String),

    #[error("operation timed out: {0}")]
    Timeout(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, VisionError>;

impl VisionError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::PermissionDeniedAccessibility { .. } => ErrorCode::PermissionDeniedAccessibility,
            Self::PermissionDeniedScreenRecording { .. } => {
                ErrorCode::PermissionDeniedScreenRecording
            }
            Self::ElevationRequiredUipi { .. } => ErrorCode::ElevationRequiredUipi,
            Self::SecureInputActive { .. } => ErrorCode::SecureInputActive,
            Self::ScreenLocked { .. } => ErrorCode::ScreenLocked,
            Self::WindowNotFound(_) => ErrorCode::WindowNotFound,
            Self::WindowOccluded(_) => ErrorCode::WindowOccluded,
            Self::Cancelled(_) => ErrorCode::RequestCancelled,
            Self::StaleElementRef(_) => ErrorCode::StaleElementRef,
            Self::OcrEngineFailed(_) => ErrorCode::OcrEngineFailed,
            Self::ActionTimeoutUnknownState(_) => ErrorCode::ActionTimeoutUnknownState,
            Self::LaunchRefusedNotAllowlisted(_) => ErrorCode::LaunchRefusedNotAllowlisted,
            Self::LaunchTimeout(_) => ErrorCode::LaunchTimeout,
            Self::PayloadTooLarge(_) => ErrorCode::PayloadTooLarge,
            Self::InvalidCoordinates(_) => ErrorCode::InvalidCoordinates,
            Self::InvalidInput(_) => ErrorCode::InvalidInput,
            Self::PolicyDenied(_) => ErrorCode::PolicyDenied,
            Self::UnsupportedCapability(_) => ErrorCode::UnsupportedCapability,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Timeout(_) => ErrorCode::Timeout,
            Self::Io(_) => ErrorCode::IoError,
            Self::Internal(_) => ErrorCode::InternalError,
        }
    }

    pub fn recoverable(&self) -> bool {
        matches!(
            self,
            Self::WindowNotFound(_)
                | Self::WindowOccluded(_)
                | Self::StaleElementRef(_)
                | Self::Timeout(_)
                | Self::ActionTimeoutUnknownState(_)
                | Self::ScreenLocked { .. }
                | Self::SecureInputActive { .. }
                | Self::LaunchTimeout(_)
        )
    }

    pub fn hint(&self) -> Option<String> {
        match self {
            Self::PermissionDeniedAccessibility { hint, .. }
            | Self::PermissionDeniedScreenRecording { hint, .. } => hint.clone(),
            Self::ElevationRequiredUipi { .. } => Some(
                "Target window runs elevated; either target a non-elevated window or run daemon elevated.".to_string(),
            ),
            Self::SecureInputActive { .. } => Some(
                "Focus left a password/secure terminal prompt before typing, or disable Secure Keyboard Entry.".to_string(),
            ),
            Self::ScreenLocked { .. } => Some("Unlock the desktop session before retrying.".to_string()),
            Self::WindowOccluded(_) => Some(
                "Target window is minimized or occluded on this compositor; pass auto_focus: true or activate_window first."
                    .to_string(),
            ),
            Self::StaleElementRef(_) => {
                Some("Call observe_ui to refresh @eN element references.".to_string())
            }
            Self::ActionTimeoutUnknownState(_) => {
                Some("Call observe_ui or get_ui_diff to verify desktop state before retrying.".to_string())
            }
            _ => None,
        }
    }

    pub fn to_payload(&self) -> ErrorPayload {
        let state = match self {
            Self::ActionTimeoutUnknownState(_) => Some(ActionState::UnknownMayHaveExecuted),
            _ => None,
        };
        ErrorPayload {
            ok: false,
            error_code: self.code(),
            message: self.to_string(),
            recoverable: self.recoverable(),
            hint: self.hint(),
            state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_payload_serializes_screaming_snake_case() {
        let err = VisionError::ActionTimeoutUnknownState("click @e4".into());
        let payload = err.to_payload();
        assert!(!payload.ok);
        assert_eq!(payload.error_code, ErrorCode::ActionTimeoutUnknownState);
        assert_eq!(payload.state, Some(ActionState::UnknownMayHaveExecuted));
        assert!(payload.recoverable);
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["error_code"], "ACTION_TIMEOUT_UNKNOWN_STATE");
        assert_eq!(json["state"], "unknown_may_have_executed");
    }
}
