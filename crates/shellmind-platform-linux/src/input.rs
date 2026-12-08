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

/// RAII release callback ensuring held Wayland Portal keys/buttons are released on error,
/// timeout, or future cancellation/drop.
struct PortalReleaseCallback {
    portal: PortalInputManager,
}

impl InputReleaseCallback for PortalReleaseCallback {
    fn release_mouse(&self, button: HeldMouseButton) {
        let evdev = match button {
            HeldMouseButton::Left => 0x110,
            HeldMouseButton::Right => 0x111,
            HeldMouseButton::Middle => 0x112,
        };
        self.portal.spawn_best_effort_release_button(evdev);
    }

    fn release_key(&self, key: &HeldKey) {
        if let Ok(evdev) = key.0.parse::<i32>() {
            self.portal.spawn_best_effort_release_key(evdev);
        }
    }
}

/// RAII release callback for the Wayland keysym typing path (`NotifyKeyboardKeysym`), where
/// `HeldKey` stores the XKB keysym instead of an evdev keycode.
struct PortalKeysymReleaseCallback {
    portal: PortalInputManager,
}

impl InputReleaseCallback for PortalKeysymReleaseCallback {
    fn release_mouse(&self, button: HeldMouseButton) {
        let evdev = match button {
            HeldMouseButton::Left => 0x110,
            HeldMouseButton::Right => 0x111,
            HeldMouseButton::Middle => 0x112,
        };
        self.portal.spawn_best_effort_release_button(evdev);
    }

    fn release_key(&self, key: &HeldKey) {
        if let Ok(keysym) = key.0.parse::<i32>() {
            self.portal.spawn_best_effort_release_keysym(keysym);
        }
    }
}

/// Pure-Rust Linux hardware input injection:
/// 1. On Wayland: persistent `org.freedesktop.portal.RemoteDesktop` D-Bus session (never silently
///    swallows permission/lock errors by falling back to XWayland XTest).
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

    if session.wayland_display.is_some() {
        return portal_click(session, portal, point, button, repeat, modifiers).await;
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

/// Moves the hardware pointer to `point` (for `act(action="hover")`) without clicking.
pub async fn move_cursor(
    session: &LinuxSession,
    portal: &PortalInputManager,
    point: LogicalPoint,
) -> Result<()> {
    point.validate()?;
    session.ensure_unlocked().await?;

    if session.wayland_display.is_some() {
        return portal.move_pointer(session, point).await;
    }

    let display = require_x11_display(session)?;
    tokio::task::spawn_blocking(move || {
        let (conn, screen_num) = x11rb::connect(Some(&display))
            .map_err(|e| VisionError::Internal(format!("X11 connect failed: {e}")))?;
        let root = conn.setup().roots[screen_num].root;
        let x = point.x.round() as i16;
        let y = point.y.round() as i16;
        conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)
            .map_err(|e| VisionError::Internal(format!("XTest move failed: {e}")))?;
        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest move task failed: {e}")))?
}

async fn portal_click(
    session: &LinuxSession,
    portal: &PortalInputManager,
    point: LogicalPoint,
    button: MouseButton,
    repeat: u32,
    modifiers: &[Modifier],
) -> Result<()> {
    let guard = InputGuard::new(Arc::new(PortalReleaseCallback {
        portal: portal.clone(),
    }));
    portal.move_pointer(session, point).await?;
    let evdev_btn = mouse_button_evdev(button);
    let held_btn = to_held_button(button);
    let mod_evdev: Vec<i32> = modifiers
        .iter()
        .map(|m| i32::from(modifier_keycode(*m)) - 8)
        .collect();

    let mut held_mods = Vec::new();
    for &kc in &mod_evdev {
        if let Err(e) = portal.keyboard_keycode(session, kc, true).await {
            for &h in held_mods.iter().rev() {
                let _ = portal.keyboard_keycode(session, h, false).await;
                guard.track_key_up(&h.to_string());
            }
            return Err(e);
        }
        guard.track_key_down(kc.to_string());
        held_mods.push(kc);
    }

    let mut click_res = Ok(());
    for _ in 0..repeat {
        if let Err(e) = portal.pointer_button(session, evdev_btn, true).await {
            click_res = Err(e);
            break;
        }
        guard.track_mouse_down(held_btn);
        let release_res = portal.pointer_button(session, evdev_btn, false).await;
        if release_res.is_ok() {
            guard.track_mouse_up(held_btn);
        }
        if let Err(e) = release_res {
            click_res = Err(e);
            break;
        }
    }

    for &h in held_mods.iter().rev() {
        if portal.keyboard_keycode(session, h, false).await.is_ok() {
            guard.track_key_up(&h.to_string());
        }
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

    let clamped_ms = duration_ms.min(10_000);
    let steps = (clamped_ms / 16).clamp(4, 60);
    let step_delay = Duration::from_millis((clamped_ms / steps).max(4));

    if session.wayland_display.is_some() {
        return portal_drag(session, portal, from, to, button, steps, step_delay).await;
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
            conn.xtest_fake_input(
                MOTION_NOTIFY_EVENT,
                0,
                0,
                root,
                cx.round() as i16,
                cy.round() as i16,
                0,
            )
            .map_err(|e| VisionError::Internal(format!("XTest drag motion failed: {e}")))?;
            let _ = conn.flush();
            std::thread::sleep(step_delay);
        }

        conn.xtest_fake_input(BUTTON_RELEASE_EVENT, btn_code, 0, root, 0, 0, 0)
            .map_err(|e| VisionError::Internal(format!("XTest drag release failed: {e}")))?;
        guard.track_mouse_up(held_btn);
        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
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
    let guard = InputGuard::new(Arc::new(PortalReleaseCallback {
        portal: portal.clone(),
    }));
    let evdev_btn = mouse_button_evdev(button);
    let held_btn = to_held_button(button);
    portal.move_pointer(session, from).await?;
    portal.pointer_button(session, evdev_btn, true).await?;
    guard.track_mouse_down(held_btn);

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

    if portal
        .pointer_button(session, evdev_btn, false)
        .await
        .is_ok()
    {
        guard.track_mouse_up(held_btn);
    }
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

    if session.wayland_display.is_some() {
        portal.move_pointer(session, point).await?;
        let vy = delta_y.round().clamp(-30.0, 30.0) as i32;
        let hx = delta_x.round().clamp(-30.0, 30.0) as i32;
        if vy != 0 {
            portal.pointer_axis_discrete(session, 0, vy).await?;
        }
        if hx != 0 {
            portal.pointer_axis_discrete(session, 1, hx).await?;
        }
        return Ok(());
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
            conn.xtest_fake_input(BUTTON_PRESS_EVENT, v_btn, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest scroll failed: {e}")))?;
            conn.xtest_fake_input(BUTTON_RELEASE_EVENT, v_btn, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest scroll failed: {e}")))?;
        }

        let h_steps = delta_x.abs().round().min(30.0) as u32;
        let h_btn = if delta_x >= 0.0 { 7_u8 } else { 6_u8 };
        for _ in 0..h_steps {
            conn.xtest_fake_input(BUTTON_PRESS_EVENT, h_btn, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest scroll failed: {e}")))?;
            conn.xtest_fake_input(BUTTON_RELEASE_EVENT, h_btn, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest scroll failed: {e}")))?;
        }

        conn.flush()
            .map_err(|e| VisionError::Internal(format!("X11 flush failed: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| VisionError::Internal(format!("XTest scroll task failed: {e}")))?
}

fn is_terminal_app_id(app_id: &str) -> bool {
    let lc = app_id.to_ascii_lowercase();
    [
        "terminal",
        "gnome-terminal",
        "alacritty",
        "kitty",
        "wezterm",
        "foot",
        "konsole",
        "tilix",
        "terminator",
        "xterm",
        "urxvt",
        "ghostty",
        "ptyxis",
    ]
    .iter()
    .any(|t| lc.contains(t))
}

/// How one character of `type_text` is delivered on Wayland.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaylandTextRoute {
    /// Send an XKB keysym via `NotifyKeyboardKeysym` (ASCII printable, `\n`, `\t`).
    Keysym(i32),
    /// Batch the whole string through the clipboard + paste path (non-ASCII Unicode).
    ClipboardPaste,
}

/// Maps a character to its XKB keysym: `Return`/`Tab` for control whitespace, the Latin-1 code
/// point for ASCII printable characters, and the `0x0100_0000 | code point` Unicode keysym
/// encoding for everything else.
pub fn xkb_keysym_for_char(ch: char) -> i32 {
    match ch {
        '\n' => 0xFF0D, // XKB_KEY_Return
        '\t' => 0xFF09, // XKB_KEY_Tab
        ' '..='~' => ch as i32,
        _ => 0x0100_0000 | (ch as u32 as i32),
    }
}

/// Routes one character for Wayland injection: pure ASCII printable characters plus newline/tab
/// use layout-aware keysyms; any non-ASCII Unicode code point uses the clipboard paste path.
pub fn classify_wayland_text_char(ch: char) -> WaylandTextRoute {
    match ch {
        '\n' | '\t' | ' '..='~' => WaylandTextRoute::Keysym(xkb_keysym_for_char(ch)),
        _ => WaylandTextRoute::ClipboardPaste,
    }
}

/// Returns true when every character can be typed losslessly through keysyms, so the clipboard
/// must never be touched (fastest, zero side effects).
pub fn is_ascii_keysym_text(text: &str) -> bool {
    text.chars()
        .all(|ch| matches!(classify_wayland_text_char(ch), WaylandTextRoute::Keysym(_)))
}

/// Wayland lossless text injection:
/// - ASCII printable characters and `\n`/`\t` are typed with layout-aware keysyms (exactly like
///   a physical keyboard, zero clipboard access).
/// - Any non-ASCII Unicode (Bengali, Hindi, Arabic, CJK, Emoji, combining marks) is written to
///   the clipboard, pasted with `Ctrl+V` inside the RAII `InputGuard`, and the prior clipboard
///   text is restored after 60 ms.
async fn wayland_type_text(
    session: &LinuxSession,
    portal: &PortalInputManager,
    text: &str,
) -> Result<()> {
    if is_ascii_keysym_text(text) {
        // Track every pressed keysym so a mid-string error or future cancellation always
        // releases the held key instead of leaving the target keyboard wedged.
        let guard = InputGuard::new(Arc::new(PortalKeysymReleaseCallback {
            portal: portal.clone(),
        }));
        for ch in text.chars() {
            let keysym = xkb_keysym_for_char(ch);
            let held = keysym.to_string();
            portal.keyboard_keysym(session, keysym, true).await?;
            guard.track_key_down(held.clone());
            portal.keyboard_keysym(session, keysym, false).await?;
            guard.track_key_up(&held);
        }
        return Ok(());
    }

    let display_for_probe = session.x11_display.clone();
    let prev = tokio::task::spawn_blocking(move || {
        if crate::clipboard::clipboard_has_concealed_marker(display_for_probe.as_deref()) {
            return None;
        }
        crate::clipboard::read_text_opt(1024 * 1024).ok().flatten()
    })
    .await
    .ok()
    .flatten();

    let owned = text.to_string();
    tokio::task::spawn_blocking(move || crate::clipboard::write_text(&owned))
        .await
        .map_err(|e| VisionError::Internal(format!("clipboard write join failed: {e}")))??;

    // Terminal emulators bind paste to Ctrl+Shift+V rather than Ctrl+V.
    let use_shift = crate::wm::focused_window(session)
        .await
        .ok()
        .flatten()
        .is_some_and(|w| is_terminal_app_id(&w.app_id));
    let chord = KeyChord {
        modifiers: if use_shift {
            vec![Modifier::Ctrl, Modifier::Shift]
        } else {
            vec![Modifier::Ctrl]
        },
        key: "v".into(),
    };
    let res = press_key(session, portal, &chord).await;

    // Give Wayland/Electron/GTK apps time to consume the selection before restoring or clearing.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let restore = prev.unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || crate::clipboard::write_text(&restore)).await;
    res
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
    if session.wayland_display.is_some() {
        return wayland_type_text(session, portal, text).await;
    }

    // X11: safe clipboard-paste path preserves 100% lossless Unicode (Bengali/CJK/Emoji) via a
    // process-lifetime clipboard handle, avoids stripping password-manager concealment markers,
    // and clears or restores clipboard contents after target paste completion.
    let display_for_probe = session.x11_display.clone();
    let prev = tokio::task::spawn_blocking(move || {
        if crate::clipboard::clipboard_has_concealed_marker(display_for_probe.as_deref()) {
            return None;
        }
        crate::clipboard::read_text_opt(256 * 1024).ok().flatten()
    })
    .await
    .ok()
    .flatten();

    let owned = text.to_string();
    tokio::task::spawn_blocking(move || crate::clipboard::write_text(&owned))
        .await
        .map_err(|e| VisionError::Internal(format!("clipboard write join failed: {e}")))??;

    // Terminal emulators bind paste to Ctrl+Shift+V rather than Ctrl+V.
    let use_shift = crate::wm::focused_window(session)
        .await
        .ok()
        .flatten()
        .is_some_and(|w| is_terminal_app_id(&w.app_id));

    let chord = KeyChord {
        modifiers: if use_shift {
            vec![Modifier::Ctrl, Modifier::Shift]
        } else {
            vec![Modifier::Ctrl]
        },
        key: "v".into(),
    };
    let res = press_key(session, portal, &chord).await;

    // Give Wayland/Electron/GTK apps time to finish reading the selection before restoring/clearing.
    tokio::time::sleep(Duration::from_millis(180)).await;
    let restore = prev.unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || crate::clipboard::write_text(&restore)).await;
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

    if session.wayland_display.is_some() {
        return portal_press_key(session, portal, &mod_codes, key_code).await;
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
            conn.xtest_fake_input(KEY_PRESS_EVENT, mc, 0, root, 0, 0, 0)
                .map_err(|e| VisionError::Internal(format!("XTest modifier press failed: {e}")))?;
            guard.track_key_down(mc.to_string());
        }
        conn.xtest_fake_input(KEY_PRESS_EVENT, key_code, 0, root, 0, 0, 0)
            .map_err(|e| VisionError::Internal(format!("XTest key press failed: {e}")))?;
        guard.track_key_down(key_code.to_string());
        conn.xtest_fake_input(KEY_RELEASE_EVENT, key_code, 0, root, 0, 0, 0)
            .map_err(|e| VisionError::Internal(format!("XTest key release failed: {e}")))?;
        guard.track_key_up(&key_code.to_string());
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
    .map_err(|e| VisionError::Internal(format!("XTest key task failed: {e}")))?
}

async fn portal_press_key(
    session: &LinuxSession,
    portal: &PortalInputManager,
    x11_mod_codes: &[u8],
    x11_key_code: u8,
) -> Result<()> {
    let guard = InputGuard::new(Arc::new(PortalReleaseCallback {
        portal: portal.clone(),
    }));
    let mut held = Vec::new();
    for &mc in x11_mod_codes {
        let evdev = i32::from(mc) - 8;
        if let Err(e) = portal.keyboard_keycode(session, evdev, true).await {
            for &h in held.iter().rev() {
                if portal.keyboard_keycode(session, h, false).await.is_ok() {
                    guard.track_key_up(&h.to_string());
                }
            }
            return Err(e);
        }
        guard.track_key_down(evdev.to_string());
        held.push(evdev);
    }

    let key_evdev = i32::from(x11_key_code) - 8;
    let press_res = portal.keyboard_keycode(session, key_evdev, true).await;
    if press_res.is_ok() {
        guard.track_key_down(key_evdev.to_string());
    }
    let rel_res = if press_res.is_ok() {
        let r = portal.keyboard_keycode(session, key_evdev, false).await;
        if r.is_ok() {
            guard.track_key_up(&key_evdev.to_string());
        }
        r
    } else {
        Ok(())
    };

    for &h in held.iter().rev() {
        if portal.keyboard_keycode(session, h, false).await.is_ok() {
            guard.track_key_up(&h.to_string());
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_type_text_routing_splits_ascii_vs_unicode_clusters() {
        // Pure ASCII (printable + newline/tab) must never touch the clipboard.
        assert!(is_ascii_keysym_text("Hello, World! 123"));
        assert!(is_ascii_keysym_text("line one\nline two\tend"));
        assert!(is_ascii_keysym_text(""));
        // Any non-ASCII code point routes the whole string through clipboard paste.
        assert!(!is_ascii_keysym_text("বাংলা"));
        assert!(!is_ascii_keysym_text("Hello বাংলা"));
        assert!(!is_ascii_keysym_text("হিন্দি"));
        assert!(!is_ascii_keysym_text("العربية"));
        assert!(!is_ascii_keysym_text("日本語"));
        assert!(!is_ascii_keysym_text("🎉"));
        // Combining marks (NFC/NFD) are still non-ASCII and must use paste.
        assert!(!is_ascii_keysym_text("e\u{0301}"));

        // ASCII printable characters map 1:1 to Latin-1 keysyms.
        assert_eq!(
            classify_wayland_text_char('A'),
            WaylandTextRoute::Keysym(0x41)
        );
        assert_eq!(
            classify_wayland_text_char(' '),
            WaylandTextRoute::Keysym(0x20)
        );
        assert_eq!(
            classify_wayland_text_char('~'),
            WaylandTextRoute::Keysym(0x7E)
        );
        // Newline and tab use XKB control keysyms.
        assert_eq!(
            classify_wayland_text_char('\n'),
            WaylandTextRoute::Keysym(0xFF0D)
        );
        assert_eq!(
            classify_wayland_text_char('\t'),
            WaylandTextRoute::Keysym(0xFF09)
        );
        // Non-ASCII characters are classified for the paste path.
        assert_eq!(
            classify_wayland_text_char('ব'),
            WaylandTextRoute::ClipboardPaste
        );
        assert_eq!(
            classify_wayland_text_char('🎉'),
            WaylandTextRoute::ClipboardPaste
        );

        // Unicode keysyms follow the XKB `0x0100_0000 | code point` encoding.
        assert_eq!(xkb_keysym_for_char('v'), 0x76);
        assert_eq!(xkb_keysym_for_char('0'), 0x30);
        assert_eq!(xkb_keysym_for_char('ব'), 0x0100_0000 | 0x09AC);
        assert_eq!(xkb_keysym_for_char('জ'), 0x0100_0000 | 0x099C);
        assert_eq!(xkb_keysym_for_char('語'), 0x0100_0000 | 0x8A9E);
        assert_eq!(xkb_keysym_for_char('🎉'), 0x0100_0000 | 0x1F389);
        assert_eq!(xkb_keysym_for_char('\n'), 0xFF0D);
        assert_eq!(xkb_keysym_for_char('\t'), 0xFF09);
    }
}
