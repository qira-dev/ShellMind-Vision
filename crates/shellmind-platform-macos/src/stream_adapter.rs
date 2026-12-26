//! Pure-Rust macOS ScreenCaptureKit `SCStream` + `IOSurface` stream-adapter contract,
//! Retina pixel scaling helper, and HDR `DisplayP3_PQ` capability descriptors (M6).

#![forbid(unsafe_code)]

use shellmind_core::{ColorSpace, PixelFormat};

/// Default `SCStream` frame rate cap (locked `os_25`).
pub const MACOS_SCSTREAM_DEFAULT_FPS: u32 = 30;

/// Default `SCStream` `queueDepth` (locked `os_26`).
pub const MACOS_SCSTREAM_QUEUE_DEPTH: usize = 3;

/// `IOSurface`-backed `CVPixelBuffer` handles must be drained/copied inside the stream
/// callback rather than retained across async queues (prevents pool freeze).
#[must_use]
pub const fn must_release_iosurface_in_callback() -> bool {
    true
}

/// Converts logical AppKit/CoreGraphics points to Retina backing physical pixels using
/// fixed-point milli-scale (`2000` = `2.0x`), avoiding the `SCStreamConfiguration` points trap.
#[must_use]
pub fn scale_points_to_retina_pixels(
    width_pt: u32,
    height_pt: u32,
    backing_scale_milli: u32,
) -> (u32, u32) {
    let scale = u64::from(backing_scale_milli.max(1000));
    let px_w = ((u64::from(width_pt) * scale + 500) / 1000).min(u64::from(u32::MAX)) as u32;
    let px_h = ((u64::from(height_pt) * scale + 500) / 1000).min(u64::from(u32::MAX)) as u32;
    (px_w, px_h)
}

/// Returns the preferred native pixel format and color space for macOS `SCStream`.
#[must_use]
pub const fn macos_native_surface_format(has_hdr_display: bool) -> (PixelFormat, ColorSpace) {
    if has_hdr_display {
        (PixelFormat::YCbCr444P10BiPlanar, ColorSpace::DisplayP3Pq)
    } else {
        (PixelFormat::Bgra8Unorm, ColorSpace::DisplayP3)
    }
}

/// Builds honest [`shellmind_platform::StreamCapabilities`] for macOS `SCStream` capture.
#[cfg(target_os = "macos")]
#[must_use]
pub fn macos_scstream_capabilities(
    has_hdr_display: bool,
) -> shellmind_platform::StreamCapabilities {
    shellmind_platform::StreamCapabilities {
        active_backend: "screencapturekit-scstream".into(),
        supports_hdr: has_hdr_display,
        supports_move_rects: false,
        supports_dirty_rects: true,
        supports_zero_copy: true,
        supports_explicit_sync: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_logical_points_to_retina_physical_pixels() {
        assert_eq!(scale_points_to_retina_pixels(1440, 900, 2000), (2880, 1800));
        assert_eq!(scale_points_to_retina_pixels(1280, 720, 1500), (1920, 1080));
        assert!(must_release_iosurface_in_callback());
    }

    #[test]
    fn macos_hdr_surface_uses_display_p3_pq() {
        assert_eq!(
            macos_native_surface_format(false),
            (PixelFormat::Bgra8Unorm, ColorSpace::DisplayP3)
        );
        assert_eq!(
            macos_native_surface_format(true),
            (PixelFormat::YCbCr444P10BiPlanar, ColorSpace::DisplayP3Pq)
        );
    }
}
