//! Pure-Rust macOS native backend (`ScreenCaptureKit` + `AXUIElement` + `CGEvent` + `Apple Vision`).
//!
//! Full driver implementation is scheduled for Phase 5 (`IMPLEMENTATION_PLAN.md`).

/// Returns true when compiled for macOS.
pub const fn is_supported_target() -> bool {
    cfg!(target_os = "macos")
}
