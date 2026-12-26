//! Pure-Rust Linux stream-capture adapter contract, DMA-BUF modifier guard,
//! explicit-sync / color-management capability probing, and strict Wayland safety rules (M6).

#![forbid(unsafe_code)]

use shellmind_core::{ColorSpace, PixelFormat};

/// Linux DRM linear modifier (`DRM_FORMAT_MOD_LINEAR`). Only linear buffers may be `mmap`'d
/// directly by CPU readers; tiled/compressed modifiers (Intel CCS, AMD DCC, NVIDIA block-linear)
/// must be blitted to a linear staging surface or fall back to MemFd/SHM.
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// Selected Linux stream capture route honoring Wayland isolation and zero-copy safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxStreamRoute {
    PipeWireDmaBuf,
    PipeWireMemFd,
    XShm,
    PortalScreenshotFallback,
}

/// Returns `true` only when a DMA-BUF modifier is safe for direct CPU linear `mmap`.
#[must_use]
pub const fn can_linear_mmap_modifier(modifier: u64) -> bool {
    modifier == DRM_FORMAT_MOD_LINEAR
}

/// Wayland must **never** silently fall back to XWayland `GetImage` (produces black frames).
#[must_use]
pub const fn wayland_xwayland_fallback_allowed() -> bool {
    false
}

/// Returns the preferred native pixel format and color space for Linux capture.
#[must_use]
pub const fn linux_native_surface_format(has_color_mgmt_v1: bool) -> (PixelFormat, ColorSpace) {
    if has_color_mgmt_v1 {
        (PixelFormat::Bgra8Unorm, ColorSpace::Bt2100Pq)
    } else {
        (PixelFormat::Bgra8Unorm, ColorSpace::Srgb)
    }
}

/// Selects the safest Linux stream capture route for the active compositor environment.
#[must_use]
pub fn select_linux_stream_route(
    is_wayland: bool,
    has_pipewire: bool,
    dmabuf_modifier: Option<u64>,
    has_xshm: bool,
) -> LinuxStreamRoute {
    if std::env::var("SHELLMIND_CAPTURE_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("legacy")) {
        return if is_wayland {
            LinuxStreamRoute::PortalScreenshotFallback
        } else if has_xshm {
            LinuxStreamRoute::XShm
        } else {
            LinuxStreamRoute::PortalScreenshotFallback
        };
    }

    if has_pipewire {
        if let Some(mod_id) = dmabuf_modifier
            && can_linear_mmap_modifier(mod_id)
        {
            return LinuxStreamRoute::PipeWireDmaBuf;
        }
        return LinuxStreamRoute::PipeWireMemFd;
    }

    if !is_wayland && has_xshm {
        LinuxStreamRoute::XShm
    } else {
        LinuxStreamRoute::PortalScreenshotFallback
    }
}

/// Builds honest [`shellmind_platform::StreamCapabilities`] for Linux.
#[cfg(target_os = "linux")]
#[must_use]
pub fn linux_stream_capabilities(
    has_dmabuf_linear: bool,
    has_color_mgmt_v1: bool,
    has_syncobj: bool,
) -> shellmind_platform::StreamCapabilities {
    let active_backend = if has_dmabuf_linear {
        "pipewire-dmabuf"
    } else {
        "portal-or-xshm"
    };
    shellmind_platform::StreamCapabilities {
        active_backend: active_backend.into(),
        supports_hdr: has_color_mgmt_v1,
        supports_move_rects: false,
        supports_dirty_rects: has_dmabuf_linear,
        supports_zero_copy: has_dmabuf_linear && has_syncobj,
        supports_explicit_sync: has_syncobj,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_linear_mmap_for_tiled_dmabuf_modifiers() {
        assert!(can_linear_mmap_modifier(DRM_FORMAT_MOD_LINEAR));
        assert!(!can_linear_mmap_modifier(0x0100_0000_0000_0001));
        assert!(!wayland_xwayland_fallback_allowed());
    }

    #[test]
    fn selects_memfd_when_dmabuf_modifier_is_compressed() {
        assert_eq!(
            select_linux_stream_route(true, true, Some(42), true),
            LinuxStreamRoute::PipeWireMemFd
        );
        assert_eq!(
            select_linux_stream_route(true, true, Some(DRM_FORMAT_MOD_LINEAR), false),
            LinuxStreamRoute::PipeWireDmaBuf
        );
        assert_eq!(
            select_linux_stream_route(true, false, None, true),
            LinuxStreamRoute::PortalScreenshotFallback
        );
    }

    #[test]
    fn linux_surface_format_reports_honest_color_space() {
        assert_eq!(
            linux_native_surface_format(false),
            (PixelFormat::Bgra8Unorm, ColorSpace::Srgb)
        );
        assert_eq!(
            linux_native_surface_format(true),
            (PixelFormat::Bgra8Unorm, ColorSpace::Bt2100Pq)
        );
    }
}
