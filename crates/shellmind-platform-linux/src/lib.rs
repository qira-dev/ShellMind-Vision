//! Pure-Rust Linux native backend (`Wayland` + `XDG Portal` + `X11` + `AT-SPI2` + `libei`).
//!
//! Full driver implementation is scheduled for Phase 3 (`IMPLEMENTATION_PLAN.md`).

/// Returns true when compiled for Linux.
pub const fn is_supported_target() -> bool {
    cfg!(target_os = "linux")
}
