use std::time::Duration;

use shellmind_core::{LogicalPoint, Result, VisionError};
use shellmind_platform::{ClickKind, KeyChord, Modifier, MouseButton};
use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as XTestExt;

use crate::session::LinuxSession;

/// Pure-Rust Linux hardware input injection via X11 XTest (`x11rb`), with screen-lock guard.
pub async fn click(
    session: &LinuxSession,
    point: LogicalPoint,
    button: MouseButton,
    kind: ClickKind,
    _modifiers: &[Modifier],
) -> Result<()> {
    point.validate()?;
    session.ensure_unlocked().await?;

    let display = require_x11_display(session)?;
    let btn_code = mouse_button_code(button);
    let repeat = match kind {
        ClickKind::Single => 1,
        ClickKind::Double => 2,
        ClickKind::Triple => 3,
    };

    tokio::task::spawn_blocking(move || {
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;
        let x = point.x.round() as i16;
        let y = point.y.round() as i16;

        conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)
            .map_err(|e| VisionError::Internal(format!("XTest move failed: {e}")))?;
        for _ in 0..repeat {
            conn.xtest_fake_input(BUTTON_PRESS_EVENT, btn_code, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest press failed: {e}")))?;
            conn.xtest_fake_input(BUTTON_RELEASE_EVENT, btn_code, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest release failed: {e}")))?;
        }
        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest click task failed: {e}")))?
}

pub async fn drag(
    session: &LinuxSession,
    from: LogicalPoint,
    to: LogicalPoint,
    button: MouseButton,
    duration_ms: u64,
) -> Result<()> {
    from.validate()?;
    to.validate()?;
    session.ensure_unlocked().await?;

    let display = require_x11_display(session)?;
    let btn_code = mouse_button_code(button);
    let steps = (duration_ms / 16).clamp(4, 60);
    let step_delay = Duration::from_millis((duration_ms / steps).max(4));

    tokio::task::spawn_blocking(move || {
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

        // Always release button cleanly.
        let _ = conn.xtest_fake_input(BUTTON_RELEASE_EVENT, btn_code, 0, root, 0, 0, 0);
        let _ = conn.flush();
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest drag task failed: {e}")))?
}

pub async fn scroll(
    session: &LinuxSession,
    point: LogicalPoint,
    delta_x: f64,
    delta_y: f64,
) -> Result<()> {
    point.validate()?;
    session.ensure_unlocked().await?;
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

pub async fn type_text(session: &LinuxSession, text: &str) -> Result<()> {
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
    let res = press_key(session, &chord).await;
    if let Some(old) = prev {
        let _ = crate::clipboard::write_text(&old);
    }
    res
}

pub async fn press_key(session: &LinuxSession, chord: &KeyChord) -> Result<()> {
    session.ensure_unlocked().await?;
    let display = require_x11_display(session)?;
    let chord = chord.clone();

    tokio::task::spawn_blocking(move || {
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;

        let mod_codes: Vec<u8> = chord
            .modifiers
            .iter()
            .map(|m| modifier_keycode(*m))
            .collect();
        let key_code = key_name_to_evdev_x11_keycode(&chord.key).ok_or_else(|| {
            VisionError::InvalidInput(format!("unsupported key name '{}'", chord.key))
        })?;

        for &mc in &mod_codes {
            let _ = conn.xtest_fake_input(KEY_PRESS_EVENT, mc, 0, root, 0, 0, 0);
        }
        let _ = conn.xtest_fake_input(KEY_PRESS_EVENT, key_code, 0, root, 0, 0, 0);
        let _ = conn.xtest_fake_input(KEY_RELEASE_EVENT, key_code, 0, root, 0, 0, 0);
        // Always release modifiers in reverse order.
        for &mc in mod_codes.iter().rev() {
            let _ = conn.xtest_fake_input(KEY_RELEASE_EVENT, mc, 0, root, 0, 0, 0);
        }
        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest key task failed: {e}")))?
}

fn require_x11_display(session: &LinuxSession) -> Result<String> {
    session.x11_display.clone().ok_or_else(|| {
        VisionError::UnsupportedCapability(format!(
            "X11 XTest unavailable on pure {} without XWayland/libei RemoteDesktop session",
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

/// Standard X11 evdev keycodes for common modifiers (`evdev + 8`).
const fn modifier_keycode(m: Modifier) -> u8 {
    match m {
        Modifier::Mod | Modifier::Ctrl => 37, // Control_L
        Modifier::Shift => 50,                // Shift_L
        Modifier::Alt => 64,                  // Alt_L
        Modifier::Super => 133,               // Super_L
    }
}

/// Maps common key names (letters, digits, Return, Escape, Tab, BackSpace, arrows)
/// to standard Linux X11 evdev keycodes (`evdev + 8`).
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
        "z" => 52,
        "x" => 53,
        "c" => 54,
        "v" => 55,
        "b" => 56,
        "n" => 57,
        "m" => 58,
        "space" | " " => 65,
        "up" | "arrowup" => 111,
        "left" | "arrowleft" => 113,
        "right" | "arrowright" => 114,
        "down" | "arrowdown" => 116,
        "delete" => 119,
        _ => return None,
    };
    Some(code)
}
