#![allow(unsafe_code)]

use std::collections::HashSet;
use std::ffi::{OsStr, c_void};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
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
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use shellmind_core::{
    AppInfo, CaptureTransform, CapturedFrame, HeldKey, HeldMouseButton, IdSpace, InputGuard,
    InputReleaseCallback, LogicalPoint, LogicalRect, MonitorInfo, Result, VisionError, WindowInfo,
    sha256_hex,
};
use shellmind_platform::{
    CaptureTarget, ClickKind, ClipboardContent, KeyChord, Modifier, MouseButton,
};

use crate::ax::require_accessibility_permission;
use crate::mapping::{format_cg_window_id, key_name_to_cg_keycode, parse_cg_window_id};

/// Apple `CGWindow.h`: `kCGWindowListOptionAll = 0` (includes minimized & other-Space windows).
const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventPost(tap: u32, event: *mut c_void);
}

pub fn has_screen_recording_permission() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn ensure_not_screen_locked() -> Result<()> {
    unsafe {
        let dict_ptr = CGSessionCopyCurrentDictionary();
        if dict_ptr.is_null() {
            return Ok(());
        }
        let dict: CFDictionary<CFString, CFType> =
            CFDictionary::wrap_under_create_rule(dict_ptr.cast());
        let key = CFString::new("CGSSessionScreenIsLocked");
        if let Some(val) = dict.find(&key)
            && val
                .downcast::<CFBoolean>()
                .is_some_and(|b| b == CFBoolean::true_value())
        {
            return Err(VisionError::ScreenLocked {
                message: "macOS session screen is currently locked".into(),
            });
        }
    }
    Ok(())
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
    let monitors = list_monitors().unwrap_or_default();
    // Use kCGWindowListOptionAll so minimized and other-Space windows remain enumerable and
    // restorable via `activate_window`.
    let opts = K_CG_WINDOW_LIST_OPTION_ALL | kCGWindowListExcludeDesktopElements;
    let Some(arr) = CGDisplay::window_list_info(opts, Some(kCGNullWindowID)) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut found_focused = false;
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
        let is_onscreen = dict_bool(&dict, "kCGWindowIsOnscreen").unwrap_or(false);
        let bounds = dict_bounds(&dict).unwrap_or(LogicalRect::new(0.0, 0.0, 0.0, 0.0));
        if bounds.area() <= 0.0 {
            continue;
        }
        let center = bounds.center();
        let monitor_id = monitors
            .iter()
            .find(|m| {
                center.x >= m.logical_bounds.x
                    && center.x < m.logical_bounds.x + m.logical_bounds.width
                    && center.y >= m.logical_bounds.y
                    && center.y < m.logical_bounds.y + m.logical_bounds.height
            })
            .map(|m| m.id.clone());

        let focused = if is_onscreen && !found_focused {
            found_focused = true;
            true
        } else {
            false
        };

        out.push(WindowInfo {
            window_id: format_cg_window_id(wid),
            id_space: IdSpace::NativeWm,
            pid,
            app_id: owner,
            title,
            focused,
            minimized: !is_onscreen,
            monitor_id,
            bounds,
        });
    }
    Ok(out)
}

/// 100% RAM capture via CoreGraphics (`CGDisplay::screenshot`) with exact Retina `CaptureTransform`.
pub fn capture_frame(target: &CaptureTarget) -> Result<CapturedFrame> {
    ensure_not_screen_locked()?;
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
            // Use the containing display's backing scale so ScreenCaptureKit captures the
            // window at native Retina resolution rather than at 1x point resolution.
            let retina_scale = list_monitors()
                .ok()
                .and_then(|mons| {
                    mons.into_iter()
                        .find(|m| m.logical_bounds.contains_point(win.bounds.center()))
                        .map(|m| m.dpi_scale)
                })
                .unwrap_or(1.0);
            (
                rect,
                kCGWindowListOptionIncludingWindow,
                wid,
                win.bounds,
                retina_scale,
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
            // Union ALL active displays so multi-monitor Macs capture the full virtual desktop.
            let mons = list_monitors()?;
            if mons.is_empty() {
                return Err(VisionError::NotFound("no active macOS display".into()));
            }
            let primary_scale = mons
                .iter()
                .find(|m| m.primary)
                .or_else(|| mons.first())
                .map_or(1.0, |m| m.dpi_scale);
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for m in &mons {
                min_x = min_x.min(m.logical_bounds.x);
                min_y = min_y.min(m.logical_bounds.y);
                max_x = max_x.max(m.logical_bounds.right());
                max_y = max_y.max(m.logical_bounds.bottom());
            }
            let union = LogicalRect::new(
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            );
            let rect = CGRect::new(
                &CGPoint::new(union.x, union.y),
                &CGSize::new(union.width, union.height),
            );
            (
                rect,
                kCGWindowListOptionOnScreenOnly,
                kCGNullWindowID,
                union,
                primary_scale,
            )
        }
    };

    // ScreenCaptureKit (macOS 14+) is the primary capture path: on-screen windows appear
    // even when fully overlapped, and per-display capture avoids cross-display artifacts.
    // CGDisplay::screenshot remains the < macOS 14 fallback and the error-recovery path.
    let sck_image = if crate::screencapturekit::sck_available() {
        match target {
            CaptureTarget::Window { .. } => {
                crate::screencapturekit::capture_window_image(target_wid, dpi_scale.max(1.0))
                    .map(|image| crate::screencapturekit::cgimage_to_rgba(&image))
                    .ok()
            }
            // Monitor / FullDesktop / Region keep the CGDisplay path: monitor ids are
            // logical-index based (no CGDirectDisplayID in MonitorInfo), and FullDesktop
            // composites the cross-display union through CGDisplay::screenshot directly.
            _ => None,
        }
    } else {
        None
    };

    if let Some(Ok((w_px, h_px, rgba))) = sck_image {
        let sha256 = sha256_hex(&rgba);
        let effective_dpi_scale = if logical_region.width > 0.0 && logical_region.height > 0.0 {
            let sx = f64::from(w_px) / logical_region.width;
            let sy = f64::from(h_px) / logical_region.height;
            f64::midpoint(sx, sy).max(1.0)
        } else {
            dpi_scale
        };
        let transform =
            CaptureTransform::from_region(logical_region, w_px, h_px, effective_dpi_scale)?;
        return Ok(CapturedFrame {
            width: w_px,
            height: h_px,
            rgba,
            transform,
            captured_at: Utc::now(),
            sha256,
        });
    }

    let image = CGDisplay::screenshot(
        cg_rect,
        list_opt,
        target_wid,
        kCGWindowImageBoundsIgnoreFraming,
    )
    .ok_or_else(|| VisionError::Internal("CGDisplay::screenshot returned null image".into()))?;

    let w = image.width() as u32;
    let h = image.height() as u32;
    if w == 0 || h == 0 {
        return Err(VisionError::Internal(
            "CGDisplay::screenshot returned a 0x0 image".into(),
        ));
    }
    let bpr = image.bytes_per_row();
    let data = image.data();
    let raw = data.bytes();
    let row_bytes_len = (w as usize)
        .checked_mul(4)
        .ok_or_else(|| VisionError::PayloadTooLarge("CGDisplay row width overflow".into()))?;
    let expected_len = row_bytes_len
        .checked_mul(h as usize)
        .ok_or_else(|| VisionError::PayloadTooLarge("CGDisplay RGBA buffer overflow".into()))?;
    if expected_len > 256 * 1024 * 1024 {
        return Err(VisionError::PayloadTooLarge(format!(
            "CGDisplay RGBA buffer {expected_len} bytes exceeds 256 MiB cap"
        )));
    }

    let mut rgba = Vec::with_capacity(expected_len);
    for row in 0..(h as usize) {
        let start = row
            .checked_mul(bpr)
            .ok_or_else(|| VisionError::Internal("CGDisplay stride overflow".into()))?;
        let end = start
            .checked_add(row_bytes_len)
            .ok_or_else(|| VisionError::Internal("CGDisplay row end overflow".into()))?;
        if end > raw.len() {
            return Err(VisionError::Internal(format!(
                "CGDisplay buffer truncated at row {row}: need {end} bytes, have {}",
                raw.len()
            )));
        }
        for px in raw[start..end].as_chunks::<4>().0 {
            // CoreGraphics returns BGRA8 premultiplied -> RGBA8
            rgba.push(px[2]);
            rgba.push(px[1]);
            rgba.push(px[0]);
            rgba.push(255);
        }
    }
    if rgba.len() != expected_len {
        return Err(VisionError::Internal(format!(
            "CGDisplay RGBA buffer length mismatch: got {}, expected {expected_len}",
            rgba.len()
        )));
    }

    let sha256 = sha256_hex(&rgba);
    // Compute the exact Retina backing scale from the actual captured pixel buffer vs logical points.
    let effective_dpi_scale = if logical_region.width > 0.0 && logical_region.height > 0.0 {
        let sx = f64::from(w) / logical_region.width;
        let sy = f64::from(h) / logical_region.height;
        f64::midpoint(sx, sy).max(1.0)
    } else {
        dpi_scale
    };
    let transform = CaptureTransform::from_region(logical_region, w, h, effective_dpi_scale)?;
    Ok(CapturedFrame {
        width: w,
        height: h,
        rgba,
        transform,
        captured_at: Utc::now(),
        sha256,
    })
}

struct QuartzReleaseCallback {
    release_point: Mutex<Option<CGPoint>>,
}

impl QuartzReleaseCallback {
    fn new(point: Option<CGPoint>) -> Self {
        Self {
            release_point: Mutex::new(point),
        }
    }

    fn set_point(&self, pt: CGPoint) {
        if let Ok(mut guard) = self.release_point.lock() {
            *guard = Some(pt);
        }
    }
}

impl InputReleaseCallback for QuartzReleaseCallback {
    fn release_mouse(&self, button: HeldMouseButton) {
        let Ok(src) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else {
            return;
        };
        let loc = self
            .release_point
            .lock()
            .ok()
            .and_then(|g| *g)
            .unwrap_or_else(|| {
                CGEvent::new(src.clone()).map_or_else(|()| CGPoint::new(0.0, 0.0), |e| e.location())
            });
        let (up_ty, cg_btn) = match button {
            HeldMouseButton::Left => (CGEventType::LeftMouseUp, CGMouseButton::Left),
            HeldMouseButton::Right => (CGEventType::RightMouseUp, CGMouseButton::Right),
            HeldMouseButton::Middle => (CGEventType::OtherMouseUp, CGMouseButton::Center),
        };
        if let Ok(up) = CGEvent::new_mouse_event(src, up_ty, loc, cg_btn) {
            up.post(CGEventTapLocation::HID);
        }
    }

    fn release_key(&self, key: &HeldKey) {
        let Ok(src) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else {
            return;
        };
        if let Some(kc) = key_name_to_cg_keycode(&key.0)
            && let Ok(up) = CGEvent::new_keyboard_event(src, kc, false)
        {
            up.post(CGEventTapLocation::HID);
        }
    }
}

fn modifier_to_key_and_flag(m: Modifier) -> (&'static str, u16, CGEventFlags) {
    match m {
        Modifier::Mod | Modifier::Super => ("command", 55, CGEventFlags::CGEventFlagCommand),
        Modifier::Ctrl => ("ctrl", 59, CGEventFlags::CGEventFlagControl),
        Modifier::Shift => ("shift", 56, CGEventFlags::CGEventFlagShift),
        Modifier::Alt => ("alt", 58, CGEventFlags::CGEventFlagAlternate),
    }
}

fn to_held_mouse_button(button: MouseButton) -> HeldMouseButton {
    match button {
        MouseButton::Left => HeldMouseButton::Left,
        MouseButton::Right => HeldMouseButton::Right,
        MouseButton::Middle => HeldMouseButton::Middle,
    }
}

pub fn click(
    point: LogicalPoint,
    button: MouseButton,
    kind: ClickKind,
    modifiers: &[Modifier],
) -> Result<()> {
    point.validate()?;
    ensure_not_screen_locked()?;
    require_accessibility_permission()?;
    if !modifiers.is_empty() {
        ensure_not_secure_input()?;
    }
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

    let guard = InputGuard::new(Arc::new(QuartzReleaseCallback::new(Some(pt))));
    let mut flags = CGEventFlags::CGEventFlagNull;
    for &m in modifiers {
        let (key_name, kc, flag) = modifier_to_key_and_flag(m);
        flags |= flag;
        let mod_down = CGEvent::new_keyboard_event(src.clone(), kc, true)
            .map_err(|()| VisionError::Internal("CGEvent modifier down failed".into()))?;
        mod_down.set_flags(flags);
        mod_down.post(CGEventTapLocation::HID);
        guard.track_key_down(key_name);
    }

    let held_btn = to_held_mouse_button(button);
    for n in 1..=clicks {
        let down = CGEvent::new_mouse_event(src.clone(), down_ty, pt, cg_btn)
            .map_err(|()| VisionError::Internal("CGEvent mouse down failed".into()))?;
        down.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, n);
        if !modifiers.is_empty() {
            down.set_flags(flags);
        }
        down.post(CGEventTapLocation::HID);
        guard.track_mouse_down(held_btn);

        let up = CGEvent::new_mouse_event(src.clone(), up_ty, pt, cg_btn)
            .map_err(|()| VisionError::Internal("CGEvent mouse up failed".into()))?;
        up.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, n);
        if !modifiers.is_empty() {
            up.set_flags(flags);
        }
        up.post(CGEventTapLocation::HID);
        guard.track_mouse_up(held_btn);
    }

    guard.release_all();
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
    ensure_not_screen_locked()?;
    require_accessibility_permission()?;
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

    let release_cb = Arc::new(QuartzReleaseCallback::new(Some(CGPoint::new(
        from.x, from.y,
    ))));
    let guard = InputGuard::new(release_cb.clone());
    let held_btn = to_held_mouse_button(button);
    let down = CGEvent::new_mouse_event(src.clone(), down_ty, CGPoint::new(from.x, from.y), cg_btn)
        .map_err(|()| VisionError::Internal("CGEvent drag down failed".into()))?;
    down.post(CGEventTapLocation::HID);
    guard.track_mouse_down(held_btn);

    let clamped_ms = duration_ms.min(10_000);
    let steps = (clamped_ms / 16).clamp(4, 60);
    let delay = Duration::from_millis((clamped_ms / steps).max(4));
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        let cx = from.x + (to.x - from.x) * t;
        let cy = from.y + (to.y - from.y) * t;
        let cur = CGPoint::new(cx, cy);
        release_cb.set_point(cur);
        if let Ok(ev) = CGEvent::new_mouse_event(src.clone(), drag_ty, cur, cg_btn) {
            ev.post(CGEventTapLocation::HID);
        }
        std::thread::sleep(delay);
    }

    if let Ok(up) = CGEvent::new_mouse_event(src, up_ty, CGPoint::new(to.x, to.y), cg_btn) {
        up.post(CGEventTapLocation::HID);
        guard.track_mouse_up(held_btn);
    }
    guard.release_all();
    Ok(())
}

pub fn move_cursor(point: LogicalPoint) -> Result<()> {
    point.validate()?;
    ensure_not_screen_locked()?;
    require_accessibility_permission()?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;
    let mv = CGEvent::new_mouse_event(
        src,
        CGEventType::MouseMoved,
        CGPoint::new(point.x, point.y),
        CGMouseButton::Left,
    )
    .map_err(|()| VisionError::Internal("CGEvent move failed".into()))?;
    mv.post(CGEventTapLocation::HID);
    Ok(())
}

pub fn scroll(point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
    point.validate()?;
    ensure_not_screen_locked()?;
    require_accessibility_permission()?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;
    let mv = CGEvent::new_mouse_event(
        src,
        CGEventType::MouseMoved,
        CGPoint::new(point.x, point.y),
        CGMouseButton::Left,
    )
    .map_err(|()| VisionError::Internal("CGEvent move failed".into()))?;
    mv.post(CGEventTapLocation::HID);

    // kCGScrollEventUnitPixel = 0, kCGHIDEventTap = 0
    let dy = (-delta_y * 10.0).round() as i32;
    let dx = (-delta_x * 10.0).round() as i32;
    let ev = unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 2, dy, dx, 0) };
    if ev.is_null() {
        return Err(VisionError::Internal(
            "CGEvent scroll creation failed".into(),
        ));
    }
    unsafe {
        CGEventPost(0, ev);
        CFRelease(ev.cast_const());
    }
    Ok(())
}

/// Lossless Unicode text typing via `CGEvent::set_string` (supports Bengali, CJK, Emoji).
pub fn type_text(text: &str) -> Result<()> {
    ensure_not_screen_locked()?;
    require_accessibility_permission()?;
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

/// Sends a normalized key chord (`Mod+` automatically maps to `Cmd+` on macOS) with RAII [`InputGuard`].
pub fn press_key(chord: &KeyChord) -> Result<()> {
    ensure_not_screen_locked()?;
    require_accessibility_permission()?;
    ensure_not_secure_input()?;
    let keycode = key_name_to_cg_keycode(&chord.key)
        .ok_or_else(|| VisionError::InvalidInput(format!("unsupported key '{}'", chord.key)))?;
    let src = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| VisionError::Internal("CGEventSource init failed".into()))?;

    let guard = InputGuard::new(Arc::new(QuartzReleaseCallback::new(None)));
    let mut flags = CGEventFlags::CGEventFlagNull;
    for &m in &chord.modifiers {
        let (mod_name, mod_kc, flag) = modifier_to_key_and_flag(m);
        flags |= flag;
        let mod_down = CGEvent::new_keyboard_event(src.clone(), mod_kc, true)
            .map_err(|()| VisionError::Internal("CGEvent modifier down failed".into()))?;
        mod_down.set_flags(flags);
        mod_down.post(CGEventTapLocation::HID);
        guard.track_key_down(mod_name);
    }

    let down = CGEvent::new_keyboard_event(src.clone(), keycode, true)
        .map_err(|()| VisionError::Internal("CGEvent key down failed".into()))?;
    down.set_flags(flags);
    down.post(CGEventTapLocation::HID);
    guard.track_key_down(&chord.key);

    let up = CGEvent::new_keyboard_event(src, keycode, false)
        .map_err(|()| VisionError::Internal("CGEvent key up failed".into()))?;
    up.set_flags(flags);
    up.post(CGEventTapLocation::HID);
    guard.track_key_up(&chord.key);

    guard.release_all();
    Ok(())
}

pub fn scan_installed_apps() -> Vec<AppInfo> {
    let mut dirs = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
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

    if let Ok(windows) = list_windows() {
        for app in &mut apps {
            if let Some(win) = windows
                .iter()
                .find(|w| w.app_id.eq_ignore_ascii_case(&app.app_id))
            {
                app.running = true;
                if win.pid > 0 {
                    app.pid = Some(win.pid);
                }
            }
        }
    }
    apps
}

pub async fn launch_allowlisted_app(app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
    let apps = tokio::task::spawn_blocking(scan_installed_apps)
        .await
        .map_err(|e| VisionError::Internal(format!("scan_installed_apps join: {e}")))?;
    let entry = apps
        .into_iter()
        .find(|a| a.app_id.eq_ignore_ascii_case(app_id))
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;
    let bundle_path = entry
        .executable
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;

    let existing: HashSet<String> = tokio::task::spawn_blocking(list_windows)
        .await
        .ok()
        .and_then(std::result::Result::ok)
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.window_id)
        .collect();

    let mut child = tokio::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg(&bundle_path)
        .spawn()
        .map_err(|e| VisionError::Internal(format!("failed launching '{}': {e}", entry.app_id)))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.clamp(500, 60_000));
    while start.elapsed() < deadline {
        if let Ok(Ok(wins)) = tokio::task::spawn_blocking(list_windows).await {
            if let Some(new_win) = wins
                .iter()
                .find(|w| !existing.contains(&w.window_id))
                .cloned()
            {
                return Ok(new_win);
            }
            // Handle single-instance macOS apps where `open -a` activates an existing window.
            if start.elapsed() >= Duration::from_millis(600)
                && let Some(active) = wins
                    .into_iter()
                    .find(|w| w.focused && w.app_id.eq_ignore_ascii_case(&entry.app_id))
            {
                return Ok(active);
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    Err(VisionError::LaunchTimeout(format!(
        "launched '{}' but no new window appeared within {}ms",
        entry.app_id, timeout_ms
    )))
}

/// Returns true when the general pasteboard carries a password-manager concealment marker
/// (`org.nspasteboard.ConcealedType` / `org.nspasteboard.TransientType`). Only marker
/// presence is reported; pasteboard contents are never read or copied.
pub fn clipboard_has_concealed_marker() -> bool {
    use objc2::class;
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    objc2::rc::autoreleasepool(|_| unsafe {
        let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pasteboard.is_null() {
            return false;
        }
        let types: *mut AnyObject = msg_send![pasteboard, types];
        if types.is_null() {
            return false;
        }
        let count: usize = msg_send![types, count];
        if count == 0 {
            return false;
        }
        let concealed = NSString::from_str("org.nspasteboard.ConcealedType");
        let transient = NSString::from_str("org.nspasteboard.TransientType");
        (0..count).any(|i| {
            let element: *mut NSString = msg_send![types, objectAtIndex: i];
            if element.is_null() {
                return false;
            }
            let is_concealed: bool = msg_send![element, isEqualToString: &*concealed];
            let is_transient: bool = msg_send![element, isEqualToString: &*transient];
            is_concealed || is_transient
        })
    })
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

fn dict_bool(dict: &CFDictionary<CFString, CFType>, key: &str) -> Option<bool> {
    let k = CFString::new(key);
    let val = dict.find(&k)?;
    if let Some(b) = val.downcast::<CFBoolean>() {
        return Some(b == CFBoolean::true_value());
    }
    val.downcast::<CFNumber>()
        .and_then(|n| n.to_i64())
        .map(|n| n != 0)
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
    let bounds_key = CFString::new("kCGWindowBounds");
    let val = dict.find(&bounds_key)?;
    let bdict: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_get_rule(val.as_CFTypeRef().cast()) };
    let origin_x = dict_f64(&bdict, "X")?;
    let origin_y = dict_f64(&bdict, "Y")?;
    let width = dict_f64(&bdict, "Width")?;
    let height = dict_f64(&bdict, "Height")?;
    Some(LogicalRect::new(origin_x, origin_y, width, height))
}
