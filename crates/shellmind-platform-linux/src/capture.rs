use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use image::GenericImageView;
use shellmind_core::{
    CaptureTransform, CapturedFrame, LogicalRect, Result, VisionError, sha256_hex,
};
use shellmind_platform::CaptureTarget;
use tokio_stream::StreamExt;
use uuid::Uuid;
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{ConnectionExt as XProtoExt, ImageFormat as XImageFormat};
use zbus::MessageStream;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::monitors::list_monitors;
use crate::session::LinuxSession;
use crate::wm::list_windows;

/// Pure-Rust Linux screen & window capture (100% RAM RGBA8 output):
/// 1. On Wayland (GNOME, KDE, Hyprland, Sway, COSMIC): `org.freedesktop.portal.Screenshot`
///    over pure-Rust `zbus` (zero C-ABI linking!), immediately unlinking any portal temp file
///    after loading into RAM and cropping to exact logical bounds with HiDPI scale preservation.
/// 2. On X11 (and X11 fallback): pure-Rust `x11rb` `GetImage`.
pub async fn capture_frame(session: &LinuxSession, target: CaptureTarget) -> Result<CapturedFrame> {
    session.ensure_unlocked().await?;

    let (desktop_bounds, target_region, dpi_scale) =
        resolve_capture_geometry(session, &target).await?;

    // Pure X11 sessions prefer direct zero-prompt X11 GetImage first.
    if session.wayland_display.is_none()
        && let Some(display) = session.x11_display.clone()
    {
        let reg = target_region;
        let res = tokio::task::spawn_blocking(move || capture_x11_region(&display, reg, dpi_scale))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 capture task failed: {e}")))?;
        if let Ok(frame) = res {
            return Ok(frame);
        }
    }

    // Wayland (or X11 portal fallback): XDG Desktop Portal Screenshot over pure-Rust zbus.
    // On Wayland, never silently fall back to XWayland GetImage (which hides PermissionDeniedScreenRecording
    // and returns black/empty frames for native Wayland windows).
    if session.wayland_display.is_some() {
        return capture_via_xdg_portal(session, desktop_bounds, target_region, dpi_scale).await;
    }

    let portal_err =
        match capture_via_xdg_portal(session, desktop_bounds, target_region, dpi_scale).await {
            Ok(frame) => return Ok(frame),
            Err(err) => err,
        };

    // Pure-X11 final fallback if portal failed on X11.
    if let Some(display) = session.x11_display.clone() {
        let reg = target_region;
        let res = tokio::task::spawn_blocking(move || capture_x11_region(&display, reg, dpi_scale))
            .await
            .map_err(|e| VisionError::Internal(format!("X11 capture task failed: {e}")))?;
        if let Ok(frame) = res {
            return Ok(frame);
        }
    }

    Err(portal_err)
}

async fn resolve_capture_geometry(
    session: &LinuxSession,
    target: &CaptureTarget,
) -> Result<(LogicalRect, LogicalRect, f64)> {
    let mons = list_monitors(session).await?;
    let desktop_bounds = union_monitor_bounds(&mons)
        .ok_or_else(|| VisionError::NotFound("no monitors available".into()))?;
    let primary_scale = mons
        .iter()
        .find(|m| m.primary)
        .or_else(|| mons.first())
        .map_or(1.0, |m| m.dpi_scale);

    match target {
        CaptureTarget::Region { rect } => {
            rect.validate()?;
            Ok((desktop_bounds, *rect, primary_scale))
        }
        CaptureTarget::Monitor { monitor_id } => {
            let mon = mons
                .into_iter()
                .find(|m| m.id == *monitor_id)
                .ok_or_else(|| VisionError::NotFound(format!("monitor '{monitor_id}'")))?;
            Ok((desktop_bounds, mon.logical_bounds, mon.dpi_scale))
        }
        CaptureTarget::Window { window_id } => {
            let wins = list_windows(session).await?;
            let win = wins
                .into_iter()
                .find(|w| w.window_id == *window_id)
                .ok_or_else(|| VisionError::WindowNotFound(window_id.clone()))?;
            let scale = mons
                .iter()
                .find(|m| m.logical_bounds.contains_point(win.bounds.center()))
                .map_or(primary_scale, |m| m.dpi_scale);
            Ok((desktop_bounds, win.bounds, scale))
        }
        CaptureTarget::FullDesktop => Ok((desktop_bounds, desktop_bounds, primary_scale)),
    }
}

fn union_monitor_bounds(mons: &[shellmind_core::MonitorInfo]) -> Option<LogicalRect> {
    if mons.is_empty() {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for m in mons {
        min_x = min_x.min(m.logical_bounds.x);
        min_y = min_y.min(m.logical_bounds.y);
        max_x = max_x.max(m.logical_bounds.right());
        max_y = max_y.max(m.logical_bounds.bottom());
    }
    Some(LogicalRect::new(
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    ))
}

async fn capture_via_xdg_portal(
    session: &LinuxSession,
    desktop_bounds: LogicalRect,
    target_region: LogicalRect,
    fallback_dpi: f64,
) -> Result<CapturedFrame> {
    let conn = session.session_dbus().await?;
    let unique_name = conn
        .unique_name()
        .ok_or_else(|| VisionError::Internal("session D-Bus connection has no unique name".into()))?
        .as_str()
        .to_string();
    let sender_token = unique_name.trim_start_matches(':').replace('.', "_");
    let handle_token = format!("shellmind_shot_{}", Uuid::new_v4().simple());
    let expected_req_path =
        format!("/org/freedesktop/portal/desktop/request/{sender_token}/{handle_token}");

    let match_rule = format!(
        "type='signal',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.portal.Request',member='Response',path='{expected_req_path}'"
    );
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "AddMatch",
        &(&match_rule,),
    )
    .await
    .map_err(|e| VisionError::Internal(format!("D-Bus AddMatch for portal failed: {e}")))?;

    let mut stream = MessageStream::from(&conn);

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));
    options.insert("modal", Value::from(false));
    options.insert("interactive", Value::from(false));

    let uri_res = async {
        let reply = tokio::time::timeout(
            Duration::from_secs(5),
            conn.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Screenshot"),
                "Screenshot",
                &("", options),
            ),
        )
        .await
        .map_err(|_| VisionError::Timeout("XDG Portal Screenshot call timed out".into()))?
        .map_err(|e| VisionError::PermissionDeniedScreenRecording {
            message: format!("XDG Desktop Portal Screenshot call failed: {e}"),
            hint: Some(
                "Ensure xdg-desktop-portal and compositor portal backend (e.g. xdg-desktop-portal-gnome/kde/hyprland) are running."
                    .into(),
            ),
        })?;

        let actual_req_path: OwnedObjectPath = reply.body().deserialize().map_err(|e| {
            VisionError::Internal(format!("portal Screenshot handle decode failed: {e}"))
        })?;
        let actual_path_str = actual_req_path.as_str().to_string();

        tokio::time::timeout(Duration::from_secs(12), async {
            while let Some(msg_res) = stream.next().await {
                let Ok(msg) = msg_res else {
                    continue;
                };
                let header = msg.header();
                let is_match = header.path().is_some_and(|p| {
                    p.as_str() == actual_path_str || p.as_str() == expected_req_path
                }) && header
                    .interface()
                    .is_some_and(|i| i.as_str() == "org.freedesktop.portal.Request")
                    && header.member().is_some_and(|m| m.as_str() == "Response");
                if !is_match {
                    continue;
                }
                let (code, results): (u32, HashMap<String, OwnedValue>) =
                    msg.body().deserialize().map_err(|e| {
                        VisionError::Internal(format!("portal Response decode failed: {e}"))
                    })?;
                if code != 0 {
                    return Err(VisionError::PermissionDeniedScreenRecording {
                        message: format!("XDG Portal Screenshot denied or cancelled (code={code})"),
                        hint: Some(
                            "Approve the desktop screenshot permission prompt on Wayland.".into(),
                        ),
                    });
                }
                let uri = results
                    .get("uri")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .ok_or_else(|| {
                        VisionError::Internal("portal Screenshot response missing 'uri'".into())
                    })?;
                return Ok(uri);
            }
            Err(VisionError::Internal(
                "D-Bus stream closed before portal Screenshot Response arrived".into(),
            ))
        })
        .await
        .map_err(|_| {
            VisionError::Timeout("timed out waiting for XDG Portal Screenshot response".into())
        })?
    }
    .await;

    // Always clean up D-Bus match rule on every path (success, timeout, or error).
    let _ = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RemoveMatch",
            &(&match_rule,),
        )
        .await;

    let uri = uri_res?;
    let file_path = file_uri_to_path(&uri)?;

    // Read PNG into RAM and IMMEDIATELY unlink the portal temp file (zero disk residue).
    let raw_bytes = tokio::task::spawn_blocking(move || {
        let bytes = fs::read(&file_path).map_err(|e| {
            VisionError::Internal(format!(
                "failed reading portal screenshot '{}': {e}",
                file_path.display()
            ))
        });
        let _ = fs::remove_file(&file_path);
        bytes
    })
    .await
    .map_err(|e| VisionError::Internal(format!("portal file read task failed: {e}")))??;

    tokio::task::spawn_blocking(move || {
        decode_and_crop_portal_png(&raw_bytes, desktop_bounds, target_region, fallback_dpi)
    })
    .await
    .map_err(|e| VisionError::Internal(format!("portal PNG decode task failed: {e}")))?
}

fn decode_and_crop_portal_png(
    png_bytes: &[u8],
    desktop_bounds: LogicalRect,
    target_region: LogicalRect,
    fallback_dpi: f64,
) -> Result<CapturedFrame> {
    let img = image::load_from_memory(png_bytes)
        .map_err(|e| VisionError::Internal(format!("failed decoding portal PNG: {e}")))?;
    let (full_w, full_h) = img.dimensions();
    if full_w == 0 || full_h == 0 {
        return Err(VisionError::Internal(
            "portal returned empty 0x0 image".into(),
        ));
    }

    let scale_x = if desktop_bounds.width > 0.0 {
        f64::from(full_w) / desktop_bounds.width
    } else {
        fallback_dpi
    };
    let scale_y = if desktop_bounds.height > 0.0 {
        f64::from(full_h) / desktop_bounds.height
    } else {
        fallback_dpi
    };

    let full_capture = (target_region.x - desktop_bounds.x).abs() < 1.0
        && (target_region.y - desktop_bounds.y).abs() < 1.0
        && (target_region.width - desktop_bounds.width).abs() < 1.0
        && (target_region.height - desktop_bounds.height).abs() < 1.0;

    let (rgba_img, actual_logical) = if full_capture {
        (img.to_rgba8(), desktop_bounds)
    } else {
        let rel_x = ((target_region.x - desktop_bounds.x) * scale_x)
            .round()
            .clamp(0.0, f64::from(full_w.saturating_sub(1))) as u32;
        let rel_y = ((target_region.y - desktop_bounds.y) * scale_y)
            .round()
            .clamp(0.0, f64::from(full_h.saturating_sub(1))) as u32;
        let crop_w = (target_region.width * scale_x)
            .round()
            .clamp(1.0, f64::from(full_w - rel_x)) as u32;
        let crop_h = (target_region.height * scale_y)
            .round()
            .clamp(1.0, f64::from(full_h - rel_y)) as u32;

        let cropped = img.crop_imm(rel_x, rel_y, crop_w, crop_h).to_rgba8();
        let cropped_logical = LogicalRect::new(
            desktop_bounds.x + f64::from(rel_x) / scale_x,
            desktop_bounds.y + f64::from(rel_y) / scale_y,
            f64::from(crop_w) / scale_x,
            f64::from(crop_h) / scale_y,
        );
        (cropped, cropped_logical)
    };

    let width = rgba_img.width();
    let height = rgba_img.height();
    let rgba = rgba_img.into_raw();
    let sha256 = sha256_hex(&rgba);
    let effective_dpi = f64::midpoint(scale_x, scale_y).max(0.5);
    let transform = CaptureTransform::from_region(actual_logical, width, height, effective_dpi)?;

    Ok(CapturedFrame {
        width,
        height,
        rgba,
        transform,
        captured_at: Utc::now(),
        sha256,
    })
}

fn file_uri_to_path(uri: &str) -> Result<PathBuf> {
    let raw = uri
        .strip_prefix("file://")
        .ok_or_else(|| VisionError::Internal(format!("unsupported portal URI '{uri}'")))?;
    let mut decoded = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            decoded.push(val);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let path_str = String::from_utf8(decoded)
        .map_err(|e| VisionError::Internal(format!("invalid UTF-8 in portal file URI: {e}")))?;
    Ok(PathBuf::from(path_str))
}

fn capture_x11_region(display: &str, region: LogicalRect, dpi_scale: f64) -> Result<CapturedFrame> {
    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|e| VisionError::Internal(format!("X11 connect({display}) failed: {e}")))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let root_rect = LogicalRect::new(
        0.0,
        0.0,
        f64::from(screen.width_in_pixels),
        f64::from(screen.height_in_pixels),
    );

    // Intersect target region with X11 root bounds so partially off-screen or negative-origin
    // windows capture their exact visible area without failing with X11 `BadMatch`.
    let visible = region.intersection(root_rect).ok_or_else(|| {
        VisionError::InvalidCoordinates(format!(
            "requested X11 capture region ({:.0},{:.0} {}x{}) lies completely outside root {}x{}",
            region.x,
            region.y,
            region.width,
            region.height,
            screen.width_in_pixels,
            screen.height_in_pixels
        ))
    })?;

    let x = visible.x.floor().max(0.0) as i16;
    let y = visible.y.floor().max(0.0) as i16;
    let max_w = screen.width_in_pixels.saturating_sub(x as u16).max(1);
    let max_h = screen.height_in_pixels.saturating_sub(y as u16).max(1);
    let w = (visible.width.ceil() as u32).clamp(1, u32::from(max_w)) as u16;
    let h = (visible.height.ceil() as u32).clamp(1, u32::from(max_h)) as u16;

    let reply = conn
        .get_image(XImageFormat::Z_PIXMAP, root, x, y, w, h, u32::MAX)
        .map_err(|e| VisionError::Internal(format!("X11 GetImage failed: {e}")))?
        .reply()
        .map_err(|e| VisionError::Internal(format!("X11 GetImage reply failed: {e}")))?;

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
    for px in reply.data[..expected].as_chunks::<4>().0 {
        rgba.push(px[2]); // R
        rgba.push(px[1]); // G
        rgba.push(px[0]); // B
        rgba.push(255); // A
    }

    let sha256 = sha256_hex(&rgba);
    let clamped = LogicalRect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h));
    let transform = CaptureTransform::from_region(clamped, width, height, dpi_scale)?;

    Ok(CapturedFrame {
        width,
        height,
        rgba,
        transform,
        captured_at: Utc::now(),
        sha256,
    })
}
