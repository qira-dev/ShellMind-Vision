//! Pure-Rust Windows native backend (`WGC/DXGI` + `COM UIA` + `SendInput` + `WinRT OCR`).
//!
//! Full driver implementation is scheduled for Phase 4 (`IMPLEMENTATION_PLAN.md`).

/// Returns true when compiled for Windows.
pub const fn is_supported_target() -> bool {
    cfg!(target_os = "windows")
}
