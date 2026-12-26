//! Pure-Rust Windows DXGI `DuplicateOutput1` / `WGC` / `PrintWindow` stream-adapter
//! contract, build-version gates, and device-loss recovery rules (M6).

#![forbid(unsafe_code)]

use shellmind_core::{ColorSpace, PixelFormat};

/// Minimum Windows build number allowing `GraphicsCaptureSession::IsBorderRequired = false`.
pub const WGC_BORDERLESS_MIN_BUILD: u32 = 20_348;

/// Default DXGI staging texture pool size (double-buffered; locked `os_09`).
pub const DXGI_STAGING_POOL_SIZE: usize = 2;

/// Recoverable DXGI duplication errors requiring clean adapter/output re-initialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DxgiRecoveryAction {
    RecreateDuplication,
    RecreateD3dDevice,
    WaitForSessionReconnect,
    FallbackToWgc,
}

/// Selected Windows capture route preserving `PrintWindow(PW_RENDERFULLCONTENT)`
/// for occluded background windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsCaptureRoute {
    DuplicateOutput1,
    WgcFallback,
    PrintWindowOccluded,
    GdiBitBlt,
}

/// Selects the optimal Windows capture route without breaking occluded window capture.
#[must_use]
pub fn select_windows_capture_route(
    is_occluded_window: bool,
    is_cross_gpu_hybrid: bool,
    has_dxgi_1_5: bool,
) -> WindowsCaptureRoute {
    if is_occluded_window {
        return WindowsCaptureRoute::PrintWindowOccluded;
    }
    if std::env::var("SHELLMIND_CAPTURE_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("legacy")) {
        return WindowsCaptureRoute::GdiBitBlt;
    }
    if is_cross_gpu_hybrid {
        WindowsCaptureRoute::WgcFallback
    } else if has_dxgi_1_5 {
        WindowsCaptureRoute::DuplicateOutput1
    } else {
        WindowsCaptureRoute::GdiBitBlt
    }
}

/// Returns `true` when the running Windows build supports borderless WGC capture.
#[must_use]
pub const fn wgc_borderless_supported(windows_build: u32) -> bool {
    windows_build >= WGC_BORDERLESS_MIN_BUILD
}

/// Returns the preferred native pixel format and color space for Windows capture.
#[must_use]
pub const fn windows_native_surface_format(has_hdr_fp16: bool) -> (PixelFormat, ColorSpace) {
    if has_hdr_fp16 {
        (PixelFormat::Rgba16FloatScRgb, ColorSpace::ScRgbLinear)
    } else {
        (PixelFormat::Bgra8Unorm, ColorSpace::Srgb)
    }
}

/// Maps well-known DXGI HRESULT codes to deterministic recovery actions.
#[must_use]
pub const fn classify_dxgi_hresult(hresult: u32) -> Option<DxgiRecoveryAction> {
    match hresult {
        0x887A_0026 => Some(DxgiRecoveryAction::RecreateDuplication), // DXGI_ERROR_ACCESS_LOST
        // DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET
        0x887A_0005 | 0x887A_0007 => Some(DxgiRecoveryAction::RecreateD3dDevice),
        0x887A_0028 => Some(DxgiRecoveryAction::WaitForSessionReconnect), // DXGI_ERROR_SESSION_DISCONNECTED
        0x887A_0004 => Some(DxgiRecoveryAction::FallbackToWgc),           // DXGI_ERROR_UNSUPPORTED
        _ => None,
    }
}

/// Builds honest [`shellmind_platform::StreamCapabilities`] for Windows DXGI `DuplicateOutput1`.
#[cfg(target_os = "windows")]
#[must_use]
pub fn windows_stream_capabilities(
    has_dxgi_1_5: bool,
    has_hdr_fp16: bool,
) -> shellmind_platform::StreamCapabilities {
    let active_backend = if has_dxgi_1_5 {
        "dxgi-duplicate-output1"
    } else {
        "gdi-bitblt"
    };
    shellmind_platform::StreamCapabilities {
        active_backend: active_backend.into(),
        supports_hdr: has_hdr_fp16,
        supports_move_rects: has_dxgi_1_5,
        supports_dirty_rects: has_dxgi_1_5,
        supports_zero_copy: has_dxgi_1_5,
        supports_explicit_sync: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_print_window_for_occluded_windows_and_wgc_for_hybrid_gpu() {
        assert_eq!(
            select_windows_capture_route(true, false, true),
            WindowsCaptureRoute::PrintWindowOccluded
        );
        assert_eq!(
            select_windows_capture_route(false, true, true),
            WindowsCaptureRoute::WgcFallback
        );
        assert_eq!(
            select_windows_capture_route(false, false, true),
            WindowsCaptureRoute::DuplicateOutput1
        );
        assert!(!wgc_borderless_supported(19_045));
        assert!(wgc_borderless_supported(22_631));
    }

    #[test]
    fn classifies_dxgi_recovery_hresults_and_hdr_format() {
        assert_eq!(
            classify_dxgi_hresult(0x887A_0026),
            Some(DxgiRecoveryAction::RecreateDuplication)
        );
        assert_eq!(
            classify_dxgi_hresult(0x887A_0005),
            Some(DxgiRecoveryAction::RecreateD3dDevice)
        );
        assert_eq!(
            classify_dxgi_hresult(0x887A_0004),
            Some(DxgiRecoveryAction::FallbackToWgc)
        );
        assert_eq!(
            windows_native_surface_format(true),
            (PixelFormat::Rgba16FloatScRgb, ColorSpace::ScRgbLinear)
        );
        assert_eq!(
            windows_native_surface_format(false),
            (PixelFormat::Bgra8Unorm, ColorSpace::Srgb)
        );
    }
}
