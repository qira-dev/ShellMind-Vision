use chrono::Utc;
use shellmind_core::{
    CaptureTransform, CapturedFrame, LogicalRect, Result, VisionError, sha256_hex,
};
use shellmind_platform::CaptureTarget;
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{ConnectionExt as XProtoExt, ImageFormat as XImageFormat};

use crate::monitors::list_monitors;
use crate::session::LinuxSession;
use crate::wm::list_windows;

/// Pure-Rust Linux screen & window capture (100% RAM RGBA8 frame):
/// 1. X11 `GetImage` (`x11rb`) for X11 sessions and XWayland windows.
/// 2. Explicit `PERMISSION_DENIED_SCREEN_RECORDING` / `UNSUPPORTED_CAPABILITY` with actionable
///    Wayland Portal guidance when pure Wayland blocks X11 root capture.
pub async fn capture_frame(session: &LinuxSession, target: CaptureTarget) -> Result<CapturedFrame> {
    session.ensure_unlocked().await?;

    let region = resolve_region(session, &target).await?;

    if let Some(display) = session.x11_display.clone() {
        let reg = region;
        let res = tokio::task::spawn_blocking(move || capture_x11_region(&display, reg))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 capture task failed: {e}")))?;
        if let Ok(frame) = res {
            return Ok(frame);
        }
    }

    Err(VisionError::PermissionDeniedScreenRecording {
        message: format!(
            "unable to capture screen on {} without active Wayland ScreenCast Portal session",
            session.display_server_label()
        ),
        hint: Some(
            "On GNOME/Wayland, grant XDG Desktop Portal ScreenCast permission or run inside an X11/Xvfb session.".into(),
        ),
    })
}

async fn resolve_region(session: &LinuxSession, target: &CaptureTarget) -> Result<LogicalRect> {
    match target {
        CaptureTarget::Region { rect } => {
            rect.validate()?;
            Ok(*rect)
        }
        CaptureTarget::Monitor { monitor_id } => {
            let mons = list_monitors(session).await?;
            mons.into_iter()
                .find(|m| m.id == *monitor_id)
                .map(|m| m.logical_bounds)
                .ok_or_else(|| VisionError::NotFound(format!("monitor '{monitor_id}'")))
        }
        CaptureTarget::Window { window_id } => {
            let wins = list_windows(session).await?;
            wins.into_iter()
                .find(|w| w.window_id == *window_id)
                .map(|w| w.bounds)
                .ok_or_else(|| VisionError::WindowNotFound(window_id.clone()))
        }
        CaptureTarget::FullDesktop => {
            let mons = list_monitors(session).await?;
            let primary = mons
                .iter()
                .find(|m| m.primary)
                .or_else(|| mons.first())
                .ok_or_else(|| VisionError::NotFound("no monitors available".into()))?;
            Ok(primary.logical_bounds)
        }
    }
}

fn capture_x11_region(display: &str, region: LogicalRect) -> Result<CapturedFrame> {
    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect({display}) failed: {e}")))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let x = region.x.round().max(0.0) as i16;
    let y = region.y.round().max(0.0) as i16;
    let w = (region.width.round() as u32).clamp(1, u32::from(screen.width_in_pixels)) as u16;
    let h = (region.height.round() as u32).clamp(1, u32::from(screen.height_in_pixels)) as u16;

    let reply = conn
        .get_image(XImageFormat::Z_PIXMAP, root, x, y, w, h, u32::MAX)
        .map_err(|e| VisionError::Internal(format!("X11 GetImage failed: {e}")))?
        .reply()
        .map_err(|e| VisionError::Internal(format!("X11 GetImage reply failed: {e}")))?;

    // X11 ZPixmap (24/32-bit depth) returns BGRA bytes -> convert in RAM to RGBA8.
    let width = u32::from(w);
    let height = u32::from(h);
    let expected = (width as usize) * (height as usize) * 4;
    if reply.data.len() < expected {
        return Err(VisionError::Internal(format!(
            "unexpected X11 pixel buffer size {} (expected >= {expected})",
            reply.data.len()
        )));
    }

    let mut rgba = Vec::with_capacity(expected);
    for px in reply.data[..expected].chunks_exact(4) {
        rgba.push(px[2]); // R
        rgba.push(px[1]); // G
        rgba.push(px[0]); // B
        rgba.push(255); // A
    }

    let sha256 = sha256_hex(&rgba);
    let clamped = LogicalRect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
    let transform = CaptureTransform::from_region(clamped, width, height, 1.0)?;

    Ok(CapturedFrame {
        width,
        height,
        rgba,
        transform,
        captured_at: Utc::now(),
        sha256,
    })
}
