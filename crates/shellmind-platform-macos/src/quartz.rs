#![allow(unsafe_code)]

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::Utc;
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::display::{
    CGDisplay, CGPoint, CGRect, CGSize, kCGNullWindowID, kCGWindowImageBoundsIgnoreFraming,
    kCGWindowListExcludeDesktopElements, kCGWindowListOptionIncludingWindow,
    kCGWindowListOptionOnScreenOnly,
};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use shellmind_core::{
    AppInfo, CaptureTransform, CapturedFrame, IdSpace, LogicalPoint, LogicalRect, MonitorInfo,
    Result, VisionError, WindowInfo, sha256_hex,
};
use shellmind_platform::{
    CaptureTarget, ClickKind, ClipboardContent, KeyChord, Modifier, MouseButton,
};

use crate::mapping::{format_cg_window_id, key_name_to_cg_keycode, parse_cg_window_id};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

pub fn has_screen_recording_permission() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn ensure_not_secure_input() -> Result<()> {
    if unsafe { IsSecureEventInputEnabled() } {
        return Err(VisionError::SecureInputActive {
            message: "macOS Secure Event Input is currently enabled by another process".into(),
        });
    }
    Ok(())
}

pub fn list_monitors() -> Result<Vec<MonitorInfo>> {
    let ids = CGDisplay::active_displays()
        .map_err(|e| VisionError::Internal(format!("CGGetActiveDisplayList failed: {e}")))?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let disp = CGDisplay::new(id);
        let bounds = disp.bounds();
        let pw = disp.pixels_wide().max(1) as u32;
        let ph = disp.pixels_high().max(1) as u32;
        let scale = if bounds.size.width > 0.0 {
            (f64::from(pw) / bounds.size.width).max(1.0)
        } else {
            1.0
        };
        out.push(MonitorInfo {
            id: format!("cg-display-{id}"),
            name: format!("Display {id}"),
            primary: disp.is_main(),
            logical_bounds: LogicalRect::new(
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height,
            ),
            physical_width: pw,
            physical_height: ph,
            dpi_scale: scale,
        });
    }
    Ok(out)
}

pub fn list_windows() -> Result<Vec<WindowInfo>> {
    let opts = kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    let Some(arr) = CGDisplay::window_list_info(opts, kCGNullWindowID) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let count = arr.len();
    for idx in 0..count {
        let Some(item_ptr) = arr.get(idx) else {
            continue;
        };
        let dict: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule((*item_ptr).cast()) };

        let layer = dict_i64(&dict, "kCGWindowLayer").unwrap_or(0);
        if layer != 0 {
            continue;
        }
        let wid = dict_i64(&dict, "kCGWindowNumber").unwrap_or(0) as u32;
        let pid = dict_i64(&dict, "kCGWindowOwnerPID").unwrap_or(0) as u32;
        let owner = dict_string(&dict, "kCGWindowOwnerName").unwrap_or_else(|| "unknown".into());
        let title = dict_string(&dict, "kCGWindowName").unwrap_or_default();
        let bounds = dict_bounds(&dict).unwrap_or(LogicalRect::new(0.0, 0.0, 0.0, 0.0));
        if bounds.area() <= 0.0 {
            continue;
        }

        out.push(WindowInfo {
            window_id: format_cg_window_id(wid),
            id_space: IdSpace::NativeWm,
            pid,
            app_id: owner,
            title,
            focused: out.is_empty(),
            minimized: false,
            monitor_id: None,
            bounds,
        });
    }
    Ok(out)
}

/// 100% RAM capture via CoreGraphics (`CGDisplay::screenshot`) with exact Retina `CaptureTransform`.
pub fn capture_frame(target: &CaptureTarget) -> Result<CapturedFrame> {
    if !has_screen_recording_permission() {
        return Err(VisionError::PermissionDeniedScreenRecording {
            message: "macOS Screen Recording permission not granted".into(),
            hint: Some(
                "Enable this terminal/binary in System Settings -> Privacy & Security -> Screen & System Audio Recording.".into(),
            ),
        });
    }

    let (cg_rect, list_opt, target_wid, logical_region, dpi_scale) = match target {
        CaptureTarget::Window { window_id } => {
            let wid = parse_cg_window_id(window_id)
                .ok_or_else(|| VisionError::WindowNotFound(window_id.clone()))?;
            let win = list_windows()?
                .into_iter()
                .find(|w| w.window_id == *window_id)
                .ok_or_else(|| VisionError::WindowNotFound(window_id.clone()))?;
            let rect = CGRect::new(
                &CGPoint::new(win.bounds.x, win.bounds.y),
                &CGSize::new(win.bounds.width, win.bounds.height),
            );
            (
                rect,
                kCGWindowListOptionIncludingWindow,
                wid,
                win.bounds,
                1.0,
            )
        }
        CaptureTarget::Monitor { monitor_id } => {
            let mon = list_monitors()?
                .into_iter()
                .find(|m| m.id == *monitor_id)
                .ok_or_else(|| VisionError::NotFound(format!("monitor '{monitor_id}'")))?;
            let rect = CGRect::new(
                &CGPoint::new(mon.logical_bounds.x, mon.logical_bounds.y),
                &CGSize::new(mon.logical_bounds.width, mon.logical_bounds.height),
            );
            (
                rect,
                kCGWindowListOptionOnScreenOnly,
                kCGNullWindowID,
                mon.logical_bounds,
                mon.dpi_scale,
            )
        }
        CaptureTarget::Region { rect } => {
            rect.validate()?;
            let cg = CGRect::new(
                &CGPoint::new(rect.x, rect.y),
                &CGSize::new(rect.width, rect.height),
            );
            (
                cg,
                kCGWindowListOptionOnScreenOnly,
                kCGNullWindowID,
                *rect,
                1.0,
            )
        }
        CaptureTarget::FullDesktop => {
            let mon = list_monitors()?
                .into_iter()
                .find(|m| m.primary)
                .ok_or_else(|| VisionError::NotFound("no primary display".into()))?;
            let rect = CGRect::new(
                &CGPoint::new(mon.logical_bounds.x, mon.logical_bounds.y),
                &CGSize::new(mon.logical_bounds.width, mon.logical_bounds.height),
            );
            (
                rect,
                kCGWindowListOptionOnScreenOnly,
                kCGNullWindowID,
                mon.logical_bounds,
                mon.dpi_scale,
            )
        }
    };

    let image = CGDisplay::screenshot(
        cg_rect,
        list_opt,
        target_wid,
        kCGWindowImageBoundsIgnoreFraming,
    )
    .ok_or_else(|| VisionError::Internal("CGDisplay::screenshot returned null image".into()))?;

    let w = image.width() as u32;
    let h = image.height() as u32;
    let bpr = image.bytes_per_row();
    let data = image.data();
    let raw = data.bytes();

    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for row in 0..(h as usize) {
        let start = row * bpr;
        let end = start + (w as usize) * 4;
        if end > raw.len() {
            break;
        }
        for px in raw[start..end].chunks_exact(4) {
            // CoreGraphics returns BGRA8 premultiplied -> RGBA8
            rgba.push(px[2]);
            rgba.push(px[1]);
            rgba.push(px[0]);
            rgba.push(255);
        }
    }

    let sha256 = sha256_hex(&rgba);
    let transform = CaptureTransform::from_region(logical_region, w, h, dpi_scale)?;
    Ok(CapturedFrame {
        width: w,
        height: h,
        rgba,
        transform,
        captured_at: Utc::now(),
        sha256,
    })
}

pub fn click(
    point: LogicalPoint,
    button: MouseButton,
    kind: ClickKind,
    _modifiers: &[Modifier],
) -> Result<()> {
    point.validate()?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;
    let pt = CGPoint::new(point.x, point.y);
    let (down_ty, up_ty, cg_btn) = match button {
        MouseButton::Left => (
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGMouseButton::Left,
        ),
        MouseButton::Right => (
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGMouseButton::Right,
        ),
        MouseButton::Middle => (
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGMouseButton::Center,
        ),
    };
    let clicks = match kind {
        ClickKind::Single => 1_i64,
        ClickKind::Double => 2_i64,
        ClickKind::Triple => 3_i64,
    };

    for n in 1..=clicks {
        let down = CGEvent::new_mouse_event(src.clone(), down_ty, pt, cg_btn)
            .map_err(|()| VisionError::Internal("CGEvent mouse down failed".into()))?;
        down.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, n);
        down.post(CGEventTapLocation::HID);

        let up = CGEvent::new_mouse_event(src.clone(), up_ty, pt, cg_btn)
            .map_err(|()| VisionError::Internal("CGEvent mouse up failed".into()))?;
        up.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, n);
        up.post(CGEventTapLocation::HID);
    }
    Ok(())
}

pub fn drag(
    from: LogicalPoint,
    to: LogicalPoint,
    button: MouseButton,
    duration_ms: u64,
) -> Result<()> {
    from.validate()?;
    to.validate()?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;
    let (down_ty, drag_ty, up_ty, cg_btn) = match button {
        MouseButton::Left => (
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseDragged,
            CGEventType::LeftMouseUp,
            CGMouseButton::Left,
        ),
        MouseButton::Right => (
            CGEventType::RightMouseDown,
            CGEventType::RightMouseDragged,
            CGEventType::RightMouseUp,
            CGMouseButton::Right,
        ),
        MouseButton::Middle => (
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseDragged,
            CGEventType::OtherMouseUp,
            CGMouseButton::Center,
        ),
    };

    let down = CGEvent::new_mouse_event(src.clone(), down_ty, CGPoint::new(from.x, from.y), cg_btn)
        .map_err(|()| VisionError::Internal("CGEvent drag down failed".into()))?;
    down.post(CGEventTapLocation::HID);

    let steps = (duration_ms / 16).clamp(4, 60);
    let delay = Duration::from_millis((duration_ms / steps).max(4));
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        let cx = from.x + (to.x - from.x) * t;
        let cy = from.y + (to.y - from.y) * t;
        if let Ok(ev) = CGEvent::new_mouse_event(src.clone(), drag_ty, CGPoint::new(cx, cy), cg_btn)
        {
            ev.post(CGEventTapLocation::HID);
        }
        std::thread::sleep(delay);
    }

    if let Ok(up) = CGEvent::new_mouse_event(src, up_ty, CGPoint::new(to.x, to.y), cg_btn) {
        up.post(CGEventTapLocation::HID);
    }
    Ok(())
}

pub fn scroll(point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
    point.validate()?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;
    let mv = CGEvent::new_mouse_event(
        src.clone(),
        CGEventType::MouseMoved,
        CGPoint::new(point.x, point.y),
        CGMouseButton::Left,
    )
    .map_err(|()| VisionError::Internal("CGEvent move failed".into()))?;
    mv.post(CGEventTapLocation::HID);

    let ev = CGEvent::new_scroll_event(
        src,
        ScrollEventUnit::PIXEL,
        2,
        (-delta_y * 10.0).round() as i32,
        (-delta_x * 10.0).round() as i32,
        0,
    )
    .map_err(|()| VisionError::Internal("CGEvent scroll failed".into()))?;
    ev.post(CGEventTapLocation::HID);
    Ok(())
}

/// Lossless Unicode text typing via `CGEvent::set_string` (supports Bengali, CJK, Emoji).
pub fn type_text(text: &str) -> Result<()> {
    ensure_not_secure_input()?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;
    for ch in text.chars() {
        let mut s = [0_u8; 4];
        let slice = ch.encode_utf8(&mut s);
        let down = CGEvent::new_keyboard_event(src.clone(), 0, true)
            .map_err(|()| VisionError::Internal("CGEvent key down failed".into()))?;
        down.set_string(slice);
        down.post(CGEventTapLocation::HID);

        let up = CGEvent::new_keyboard_event(src.clone(), 0, false)
            .map_err(|()| VisionError::Internal("CGEvent key up failed".into()))?;
        up.post(CGEventTapLocation::HID);
    }
    Ok(())
}

/// Sends a normalized key chord (`Mod+` automatically maps to `Cmd+` on macOS).
pub fn press_key(chord: &KeyChord) -> Result<()> {
    ensure_not_secure_input()?;
    let keycode = key_name_to_cg_keycode(&chord.key)
        .ok_or_else(|| VisionError::InvalidInput(format!("unsupported key '{}'", chord.key)))?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;

    let mut flags = CGEventFlags::CGEventFlagNull;
    for m in &chord.modifiers {
        match m {
            Modifier::Mod | Modifier::Super => flags |= CGEventFlags::CGEventFlagCommand,
            Modifier::Ctrl => flags |= CGEventFlags::CGEventFlagControl,
            Modifier::Shift => flags |= CGEventFlags::CGEventFlagShift,
            Modifier::Alt => flags |= CGEventFlags::CGEventFlagAlternate,
        }
    }

    let down = CGEvent::new_keyboard_event(src.clone(), keycode, true)
        .map_err(|()| VisionError::Internal("CGEvent key down failed".into()))?;
    down.set_flags(flags);
    down.post(CGEventTapLocation::HID);

    let up = CGEvent::new_keyboard_event(src, keycode, false)
        .map_err(|()| VisionError::Internal("CGEvent key up failed".into()))?;
    up.set_flags(flags);
    up.post(CGEventTapLocation::HID);
    Ok(())
}

pub fn scan_installed_apps() -> Vec<AppInfo> {
    let mut dirs = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Applications"));
    }
    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(OsStr::to_str) == Some("app")
                && let Some(stem) = p.file_stem().and_then(OsStr::to_str)
            {
                apps.push(AppInfo {
                    app_id: stem.to_string(),
                    name: stem.to_string(),
                    running: false,
                    pid: None,
                    executable: Some(p.display().to_string()),
                });
            }
        }
    }
    apps.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    apps.dedup_by(|a, b| a.app_id == b.app_id);
    apps
}

pub async fn launch_allowlisted_app(app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
    let apps = scan_installed_apps();
    let entry = apps
        .into_iter()
        .find(|a| a.app_id.eq_ignore_ascii_case(app_id))
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;
    let bundle_path = entry
        .executable
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;

    let existing: HashSet<String> = list_windows()
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.window_id)
        .collect();

    tokio::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg(&bundle_path)
        .spawn()
        .map_err(|e| VisionError::Internal(format!("failed launching '{}': {e}", entry.app_id)))?;

    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.max(500));
    while start.elapsed() < deadline {
        if let Ok(wins) = list_windows()
            && let Some(new_win) = wins.into_iter().find(|w| !existing.contains(&w.window_id))
        {
            return Ok(new_win);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    Err(VisionError::LaunchTimeout(format!(
        "launched '{}' but no new window appeared within {}ms",
        entry.app_id, timeout_ms
    )))
}

pub fn read_clipboard(max_bytes: usize) -> Result<ClipboardContent> {
    let mut cb = arboard::Clipboard::new()
        .map_err(|e| VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}")))?;
    match cb.get_text() {
        Ok(text) => {
            if text.is_empty() {
                Ok(ClipboardContent::Empty)
            } else if text.len() > max_bytes {
                Err(VisionError::PayloadTooLarge(format!(
                    "clipboard {} bytes exceeds max {}",
                    text.len(),
                    max_bytes
                )))
            } else {
                Ok(ClipboardContent::Text { text })
            }
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(ClipboardContent::Empty),
        Err(e) => Err(VisionError::Internal(format!("clipboard read failed: {e}"))),
    }
}

pub fn write_clipboard(text: &str) -> Result<()> {
    let mut cb = arboard::Clipboard::new()
        .map_err(|e| VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}")))?;
    cb.set_text(text.to_string())
        .map_err(|e| VisionError::Internal(format!("clipboard write failed: {e}")))
}

fn dict_string(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<String> {
    let k = CFString::new(key);
    let val = dict.find(&k)?;
    val.downcast::<CFString>().map(|s| s.to_string())
}

fn dict_i64(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<i64> {
    let k = CFString::new(key);
    let val = dict.find(&k)?;
    val.downcast::<CFNumber>().and_then(|n| n.to_i64())
}

fn dict_f64(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<f64> {
    let k = CFString::new(key);
    let val = dict.find(&k)?;
    val.downcast::<CFNumber>().and_then(|n| n.to_f64())
}

fn dict_bounds(dict: &CFDictionary<CFString, CFType>) -> Option<LogicalRect> {
    let k = CFString::new("kCGWindowBounds");
    let val = dict.find(&k)?;
    let bdict: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_get_rule(val.as_CFTypeRef().cast()) };
    let x = dict_f64(&bdict, "X")?;
    let y = dict_f64(&bdict, "Y")?;
    let w = dict_f64(&bdict, "Width")?;
    let h = dict_f64(&bdict, "Height")?;
    Some(LogicalRect::new(x, y, w, h))
}
