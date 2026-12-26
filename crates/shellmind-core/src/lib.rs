//! Core domain types, HiDPI coordinate algebra, `@eN` element reference registry,
//! UI delta diffing, RAII input-release guard, safety policies, and bounded caching
//! for ShellMind Vision.

pub mod audit;
pub mod cache;
pub mod coords;
pub mod diff;
pub mod error;
pub mod input_guard;
pub mod model;
pub mod paths;
pub mod policy;
pub mod refs;
pub mod v5;

pub use audit::{AuditEvent, AuditLogger};
pub use cache::{CacheKey, FileOcrCache, FrameCache, sha256_hex};
pub use coords::{
    CaptureTransform, LogicalPoint, LogicalRect, MonitorInfo, NormalizedPoint, PhysicalPoint,
    PhysicalRect, WindowPoint, WindowRect,
};
pub use diff::{ElementChange, UiDiff, compute_ui_diff};
pub use error::{ActionState, ErrorCode, ErrorPayload, Result, VisionError};
pub use input_guard::{HeldKey, HeldMouseButton, InputGuard, InputReleaseCallback};
pub use model::{
    A11yNode, A11yRole, A11yState, AppInfo, CapturedFrame, CheckStatus, CompactFormat,
    CompactSnapshot, DoctorCheck, DoctorReport, ElementSource, FrameThumbnail, IdSpace,
    ImageFormat, NativeHandle, OcrBlock, OcrEngineKind, OcrWord, UiElement, UiSnapshot, VisualBox,
    WindowInfo,
};
pub use paths::AppPaths;
pub use policy::{
    MAX_HTTP_BODY_BYTES, MAX_IMAGE_BYTES, MAX_SVG_BYTES, PASSWORD_MASK, SafetyPolicy,
    normalize_chord_str, read_regular_file_bounded, validate_regular_file,
};
pub use refs::{ElementFingerprint, RefEntry, RefRegistry};
pub use v5::{
    ActionOutcome, ActionProof, AlphaMode, ColorSpace, ConflictRecord,
    DEFAULT_CLICKABLE_VISIBLE_RATIO, DEFAULT_TOCTOU_TOLERANCE_RATIO, ElementSourceV5, EvidenceCrop,
    FrameMeta, FrameView, MAX_SINGLE_FRAME_BYTES, MotionVector, OcclusionEdge, OcrCandidate,
    PixelBuffer, PixelFormat, StabilityState, TemporalEvent, VerificationVerdict, ZOrderConfidence,
    is_valid_sha256_hex,
};
