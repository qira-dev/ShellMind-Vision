use std::sync::Arc;
use std::time::Duration;

use shellmind_core::{
    HeldKey, HeldMouseButton, InputGuard, InputReleaseCallback, LogicalPoint, Result, VisionError,
};
use shellmind_platform::{ClickKind, KeyChord, Modifier, MouseButton};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as XTestExt;

use crate::portal_input::PortalInputManager;
use crate::session::LinuxSession;

/// RAII release callback ensuring held X11 keys/buttons are always released on error or drop.
struct X11ReleaseCallback {
    display: String,
}

impl InputReleaseCallback for X11ReleaseCallback {
    fn release_mouse(&self, button: HeldMouseButton) {
        let code = match button {
            HeldMouseButton::Left => 1,
            HeldMouseButton::Middle => 2,
            HeldMouseButton::Right => 3,
        };
        if let Ok((conn, screen_num)) = x11rb::connect(Some(&self.display)) {
            let root = conn.setup().roots[screen_num].root;
            let _ = conn.xtest_fake_input(BUTTON_RELEASE_EVENT, code, 0, root, 0, 0, 0);
            let _ = conn.flush();
        }
    }

    fn release_key(&self, key: &HeldKey) {
        if let Ok(keycode) = key.0.parse::<u8>()
            && let Ok((conn, screen_num)) = x11rb::connect(Some(&self.display))
        {
            let root = conn.setup().roots[screen_num].root;
            let _ = conn.xtest_fake_input(KEY_RELEASE_EVENT, keycode, 0, root, 0, 0, 0);
            let _ = conn.flush();
        }
    }
}

/// Pure-Rust Linux hardware input injection:
/// 1. On Wayland: persistent `org.freedesktop.portal.RemoteDesktop` D-Bus session (with X11 XTest fallback).
/// 2. On X11: pure-Rust `x11rb` XTest with RAII [`InputGuard`] modifier/button release protection.
pub async fn click(
    session: &LinuxSession,
    portal: &PortalInputManager,
    point: LogicalPoint,
    button: MouseButton,
    kind: ClickKind,
    modifiers: &[Modifier],
) -> Result<()> {
    point.validate()?;
    session.ensure_unlocked().await?;

    let repeat = match kind {
        ClickKind::Single => 1,
        ClickKind::Double => 2,
        ClickKind::Triple => 3,
    };

    // Pure Wayland (or Wayland where RemoteDesktop is active): try Portal first.
    if session.wayland_display.is_some()
        && portal_click(session, portal, point, button, repeat, modifiers)
            .await
            .is_ok()
    {
        return Ok(());
    }

    let display = require_x11_display(session)?;
    let btn_code = mouse_button_code(button);
    let held_btn = to_held_button(button);
    let mod_codes: Vec<u8> = modifiers.iter().map(|m| modifier_keycode(*m)).collect();

    tokio::task::spawn_blocking(move || {
        let guard = InputGuard::new(Arc::new(X11ReleaseCallback {
            display: display.clone(),
        }));
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;
        let x = point.x.round() as i16;
        let y = point.y.round() as i16;

        conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)
            .map_err(|e| VisionError::Internal(format!("XTest move failed: {e}")))?;

        for &mc in &mod_codes {
            conn.xtest_fake_input(KEY_PRESS_EVENT, mc, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest modifier press failed: {e}")))?;
            guard.track_key_down(mc.to_string());
        }

        for _ in 0..repeat {
            conn.xtest_fake_input(BUTTON_PRESS_EVENT, btn_code, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest press failed: {e}")))?;
            guard.track_mouse_down(held_btn);
            conn.xtest_fake_input(BUTTON_RELEASE_EVENT, btn_code, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest release failed: {e}")))?;
            guard.track_mouse_up(held_btn);
        }

        for &mc in mod_codes.iter().rev() {
            conn.xtest_fake_input(KEY_RELEASE_EVENT, mc, 0, root, 0, 0, 0)
                .map_err(|e| {
                    VisionError::Internal(format!("XTest modifier release failed: {e}"))
                })?;
            guard.track_key_up(&mc.to_string());
        }

        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest click task failed: {e}")))?
}

async fn portal_click(
    session: &LinuxSession,
    portal: &PortalInputManager,
    point: LogicalPoint,
    button: MouseButton,
    repeat: u32,
    modifiers: &[Modifier],
) -> Result<()> {
    portal.move_pointer(session, point).await?;
    let evdev_btn = mouse_button_evdev(button);
    let mod_evdev: Vec<i32> = modifiers
        .iter()
        .map(|m| i32::from(modifier_keycode(*m)) - 8)
        .collect();

    let mut held_mods = Vec::new();
    for &kc in &mod_evdev {
        if let Err(e) = portal.keyboard_keycode(session, kc, true).await {
            for &h in held_mods.iter().rev() {
                let _ = portal.keyboard_keycode(session, h, false).await;
            }
            return Err(e);
        }
        held_mods.push(kc);
    }

    let mut click_res = Ok(());
    for _ in 0..repeat {
        if let Err(e) = portal.pointer_button(session, evdev_btn, true).await {
            click_res = Err(e);
            break;
        }
        let release_res = portal.pointer_button(session, evdev_btn, false).await;
        if let Err(e) = release_res {
            click_res = Err(e);
            break;
        }
    }

    for &h in held_mods.iter().rev() {
        let _ = portal.keyboard_keycode(session, h, false).await;
    }
    click_res
}

pub async fn drag(
    session: &LinuxSession,
    portal: &PortalInputManager,
    from: LogicalPoint,
    to: LogicalPoint,
    button: MouseButton,
    duration_ms: u64,
) -> Result<()> {
    from.validate()?;
    to.validate()?;
    session.ensure_unlocked().await?;

    let steps = (duration_ms / 16).clamp(4, 60);
    let step_delay = Duration::from_millis((duration_ms / steps).max(4));

    if session.wayland_display.is_some()
        && portal_drag(session, portal, from, to, button, steps, step_delay)
            .await
            .is_ok()
    {
        return Ok(());
    }

    let display = require_x11_display(session)?;
    let btn_code = mouse_button_code(button);
    let held_btn = to_held_button(button);

    tokio::task::spawn_blocking(move || {
        let guard = InputGuard::new(Arc::new(X11ReleaseCallback {
            display: display.clone(),
        }));
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;

        conn.xtest_fake_input(
            MOTION_NOTIFY_EVENT,
            0,
            0,
            root,
            from.x.round() as i16,
            from.y.round() as i16,
            0,
        )
        .map_err(|e| VisionError::Internal(format!("XTest move failed: {e}")))?;
        conn.xtest_fake_input(BUTTON_PRESS_EVENT, btn_code, 0, root, 0, 0, 0)
            .map_err(|e| VisionError::Internal(format!("XTest press failed: {e}")))?;
        guard.track_mouse_down(held_btn);
        let _ = conn.flush();

        for i in 1..=steps {
            let t = (i as f64) / (steps as f64);
            let cx = from.x + (to.x - from.x) * t;
            let cy = from.y + (to.y - from.y) * t;
            let _ = conn.xtest_fake_input(
                MOTION_NOTIFY_EVENT,
                0,
                0,
                root,
                cx.round() as i16,
                cy.round() as i16,
                0,
            );
            let _ = conn.flush();
            std::thread::sleep(step_delay);
        }

        let _ = conn.xtest_fake_input(BUTTON_RELEASE_EVENT, btn_code, 0, root, 0, 0, 0);
        guard.track_mouse_up(held_btn);
        let _ = conn.flush();
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest drag task failed: {e}")))?
}

async fn portal_drag(
    session: &LinuxSession,
    portal: &PortalInputManager,
    from: LogicalPoint,
    to: LogicalPoint,
    button: MouseButton,
    steps: u64,
    step_delay: Duration,
) -> Result<()> {
    let evdev_btn = mouse_button_evdev(button);
    portal.move_pointer(session, from).await?;
    portal.pointer_button(session, evdev_btn, true).await?;

    let mut res = Ok(());
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        let cur = LogicalPoint::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
        if let Err(e) = portal.move_pointer(session, cur).await {
            res = Err(e);
            break;
        }
        tokio::time::sleep(step_delay).await;
    }

    let _ = portal.pointer_button(session, evdev_btn, false).await;
    res
}

pub async fn scroll(
    session: &LinuxSession,
    portal: &PortalInputManager,
    point: LogicalPoint,
    delta_x: f64,
    delta_y: f64,
) -> Result<()> {
    point.validate()?;
    session.ensure_unlocked().await?;

    if session.wayland_display.is_some() && portal.move_pointer(session, point).await.is_ok() {
        let vy = delta_y.round().clamp(-30.0, 30.0) as i32;
        let hx = delta_x.round().clamp(-30.0, 30.0) as i32;
        let mut ok = true;
        if vy != 0 && portal.pointer_axis_discrete(session, 0, vy).await.is_err() {
            ok = false;
        }
        if hx != 0 && portal.pointer_axis_discrete(session, 1, hx).await.is_err() {
            ok = false;
        }
        if ok {
            return Ok(());
        }
    }

    let display = require_x11_display(session)?;

    tokio::task::spawn_blocking(move || {
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;

        conn.xtest_fake_input(
            MOTION_NOTIFY_EVENT,
            0,
            0,
            root,
            point.x.round() as i16,
            point.y.round() as i16,
            0,
        )
        .map_err(|e| VisionError::Internal(format!("XTest move failed: {e}")))?;

        let v_steps = delta_y.abs().round().min(30.0) as u32;
        let v_btn = if delta_y >= 0.0 { 5_u8 } else { 4_u8 };
        for _ in 0..v_steps {
            let _ = conn.xtest_fake_input(BUTTON_PRESS_EVENT, v_btn, 0, root, 0, 0, 0);
            let _ = conn.xtest_fake_input(BUTTON_RELEASE_EVENT, v_btn, 0, root, 0, 0, 0);
        }

        let h_steps = delta_x.abs().round().min(30.0) as u32;
        let h_btn = if delta_x >= 0.0 { 7_u8 } else { 6_u8 };
        for _ in 0..h_steps {
            let _ = conn.xtest_fake_input(BUTTON_PRESS_EVENT, h_btn, 0, root, 0, 0, 0);
            let _ = conn.xtest_fake_input(BUTTON_RELEASE_EVENT, h_btn, 0, root, 0, 0, 0);
        }

        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest scroll task failed: {e}")))?
}

pub async fn type_text(
    session: &LinuxSession,
    portal: &PortalInputManager,
    text: &str,
) -> Result<()> {
    session.ensure_unlocked().await?;
    if text.is_empty() {
        return Ok(());
    }
    // Safe clipboard-paste path preserves 100% lossless Unicode (Bengali/CJK/Emoji)
    // and restores previous clipboard contents afterwards.
    let prev = crate::clipboard::read_text(64 * 1024).ok();
    crate::clipboard::write_text(text)?;
    let chord = KeyChord {
        modifiers: vec![Modifier::Ctrl],
        key: "v".into(),
    };
    let res = press_key(session, portal, &chord).await;
    if let Some(old) = prev {
        let _ = crate::clipboard::write_text(&old);
    }
    res
}

pub async fn press_key(
    session: &LinuxSession,
    portal: &PortalInputManager,
    chord: &KeyChord,
) -> Result<()> {
    session.ensure_unlocked().await?;
    let key_code = key_name_to_evdev_x11_keycode(&chord.key).ok_or_else(|| {
        VisionError::InvalidInput(format!("unsupported key name '{}'", chord.key))
    })?;
    let mod_codes: Vec<u8> = chord
        .modifiers
        .iter()
        .map(|m| modifier_keycode(*m))
        .collect();

    if session.wayland_display.is_some()
        && portal_press_key(session, portal, &mod_codes, key_code)
            .await
            .is_ok()
    {
        return Ok(());
    }

    let display = require_x11_display(session)?;
    tokio::task::spawn_blocking(move || {
        let guard = InputGuard::new(Arc::new(X11ReleaseCallback {
            display: display.clone(),
        }));
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;

        for &mc in &mod_codes {
            let _ = conn.xtest_fake_input(KEY_PRESS_EVENT, mc, 0, root, 0, 0, 0);
            guard.track_key_down(mc.to_string());
        }
        let _ = conn.xtest_fake_input(KEY_PRESS_EVENT, key_code, 0, root, 0, 0, 0);
        guard.track_key_down(key_code.to_string());
        let _ = conn.xtest_fake_input(KEY_RELEASE_EVENT, key_code, 0, root, 0, 0, 0);
        guard.track_key_up(&key_code.to_string());
        for &mc in mod_codes.iter().rev() {
            let _ = conn.xtest_fake_input(KEY_RELEASE_EVENT, mc, 0, root, 0, 0, 0);
            guard.track_key_up(&mc.to_string());
        }
        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest key task failed: {e}")))?
}

async fn portal_press_key(
    session: &LinuxSession,
    portal: &PortalInputManager,
    x11_mod_codes: &[u8],
    x11_key_code: u8,
) -> Result<()> {
    let mut held = Vec::new();
    for &mc in x11_mod_codes {
        let evdev = i32::from(mc) - 8;
        if let Err(e) = portal.keyboard_keycode(session, evdev, true).await {
            for &h in held.iter().rev() {
                let _ = portal.keyboard_keycode(session, h, false).await;
            }
            return Err(e);
        }
        held.push(evdev);
    }

    let key_evdev = i32::from(x11_key_code) - 8;
    let press_res = portal.keyboard_keycode(session, key_evdev, true).await;
    let rel_res = if press_res.is_ok() {
        portal.keyboard_keycode(session, key_evdev, false).await
    } else {
        Ok(())
    };

    for &h in held.iter().rev() {
        let _ = portal.keyboard_keycode(session, h, false).await;
    }

    press_res.and(rel_res)
}

fn require_x11_display(session: &LinuxSession) -> Result<String> {
    session.x11_display.clone().ok_or_else(|| {
        VisionError::UnsupportedCapability(format!(
            "X11 XTest unavailable on pure {} without active RemoteDesktop Portal session",
            session.display_server_label()
        ))
    })
}

const fn mouse_button_code(btn: MouseButton) -> u8 {
    match btn {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
    }
}

const fn mouse_button_evdev(btn: MouseButton) -> i32 {
    match btn {
        MouseButton::Left => 0x110,   // BTN_LEFT
        MouseButton::Right => 0x111,  // BTN_RIGHT
        MouseButton::Middle => 0x112, // BTN_MIDDLE
    }
}

const fn to_held_button(btn: MouseButton) -> HeldMouseButton {
    match btn {
        MouseButton::Left => HeldMouseButton::Left,
        MouseButton::Right => HeldMouseButton::Right,
        MouseButton::Middle => HeldMouseButton::Middle,
    }
}

/// Standard X11 evdev keycodes for common modifiers (`evdev + 8`).
const fn modifier_keycode(m: Modifier) -> u8 {
    match m {
        Modifier::Mod | Modifier::Ctrl => 37, // Control_L
        Modifier::Shift => 50,                // Shift_L
        Modifier::Alt => 64,                  // Alt_L
        Modifier::Super => 133,               // Super_L
    }
}

/// Maps key names (letters, digits, function keys, nav keys, punctuation) to Linux X11 evdev keycodes (`evdev + 8`).
fn key_name_to_evdev_x11_keycode(key: &str) -> Option<u8> {
    let lower = key.trim().to_ascii_lowercase();
    let code = match lower.as_str() {
        "escape" | "esc" => 9,
        "1" => 10,
        "2" => 11,
        "3" => 12,
        "4" => 13,
        "5" => 14,
        "6" => 15,
        "7" => 16,
        "8" => 17,
        "9" => 18,
        "0" => 19,
        "minus" | "-" => 20,
        "equal" | "=" => 21,
        "backspace" => 22,
        "tab" => 23,
        "q" => 24,
        "w" => 25,
        "e" => 26,
        "r" => 27,
        "t" => 28,
        "y" => 29,
        "u" => 30,
        "i" => 31,
        "o" => 32,
        "p" => 33,
        "bracketleft" | "[" => 34,
        "bracketright" | "]" => 35,
        "return" | "enter" => 36,
        "a" => 38,
        "s" => 39,
        "d" => 40,
        "f" => 41,
        "g" => 42,
        "h" => 43,
        "j" => 44,
        "k" => 45,
        "l" => 46,
        "semicolon" | ";" => 47,
        "apostrophe" | "'" => 48,
        "grave" | "`" => 49,
        "backslash" | "\\" => 51,
        "z" => 52,
        "x" => 53,
        "c" => 54,
        "v" => 55,
        "b" => 56,
        "n" => 57,
        "m" => 58,
        "comma" | "," => 59,
        "period" | "." => 60,
        "slash" | "/" => 61,
        "space" | " " => 65,
        "f1" => 67,
        "f2" => 68,
        "f3" => 69,
        "f4" => 70,
        "f5" => 71,
        "f6" => 72,
        "f7" => 73,
        "f8" => 74,
        "f9" => 75,
        "f10" => 76,
        "f11" => 95,
        "f12" => 96,
        "home" => 110,
        "up" | "arrowup" => 111,
        "pageup" | "prior" => 112,
        "left" | "arrowleft" => 113,
        "right" | "arrowright" => 114,
        "end" => 115,
        "down" | "arrowdown" => 116,
        "pagedown" | "next" => 117,
        "insert" => 118,
        "delete" => 119,
        _ => return None,
    };
    Some(code)
}
