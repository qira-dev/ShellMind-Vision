use std::sync::Mutex;

use shellmind_core::{Result, VisionError};
use shellmind_platform::ClipboardContent;

/// Process-lifetime clipboard owner so Wayland/X11 selection contents remain served
/// after `write_text` returns (dropping `arboard::Clipboard` immediately clears the
/// Wayland/X11 clipboard on compositors without a clipboard manager).
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

fn with_clipboard<T>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<T>) -> Result<T> {
    let mut guard = CLIPBOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        let cb = arboard::Clipboard::new().map_err(|e| {
            VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}"))
        })?;
        *guard = Some(cb);
    }
    let res = f(guard.as_mut().expect("clipboard initialized"));
    if res.is_err() {
        // Re-initialize on next call if the display connection went stale.
        *guard = None;
    }
    res
}

pub fn read_clipboard(max_bytes: usize) -> Result<ClipboardContent> {
    match read_text_opt(max_bytes)? {
        Some(text) if !text.is_empty() => Ok(ClipboardContent::Text { text }),
        _ => Ok(ClipboardContent::Empty),
    }
}

/// Reads plain text from the clipboard, returning `Ok(None)` when the clipboard is empty
/// or holds non-text data (such as an image), so callers do not destroy non-text contents.
pub fn read_text_opt(max_bytes: usize) -> Result<Option<String>> {
    with_clipboard(|cb| match cb.get_text() {
        Ok(text) => {
            if text.len() > max_bytes {
                return Err(VisionError::PayloadTooLarge(format!(
                    "clipboard text {} bytes exceeds max {} bytes",
                    text.len(),
                    max_bytes
                )));
            }
            Ok(Some(text))
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(e) => Err(VisionError::Internal(format!("clipboard read failed: {e}"))),
    })
}

pub fn read_text(max_bytes: usize) -> Result<String> {
    Ok(read_text_opt(max_bytes)?.unwrap_or_default())
}

pub fn write_text(text: &str) -> Result<()> {
    let owned = text.to_string();
    with_clipboard(|cb| {
        cb.set_text(owned)
            .map_err(|e| VisionError::Internal(format!("clipboard write failed: {e}")))
    })
}

/// X11 selection atom for the KDE password-manager concealment hint.
const KDE_CONCEALED_HINT: &str = "x-kde-passwordManagerHint";

/// Probes the X11 (or XWayland) clipboard selection for the `x-kde-passwordManagerHint`
/// MIME target, which password managers set to signal "do not read/record this content".
/// Pure Wayland sessions without an X11 connection cannot be probed from this process, so
/// the check conservatively reports `false` there. Any probe failure also reports `false`:
/// concealment detection must never break a normal clipboard read.
pub fn clipboard_has_concealed_marker(x11_display: Option<&str>) -> bool {
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection as X11Connection;
    use x11rb::protocol::xproto::{
        ConnectionExt as XProtoExt, CreateWindowAux, EventMask, WindowClass,
    };

    let Some(display) = x11_display else {
        return false;
    };
    let probe = || -> std::result::Result<bool, Box<dyn std::error::Error>> {
        let (conn, screen_num) = x11rb::connect(Some(display))?;
        let screen = &conn.setup().roots[screen_num];
        let clipboards = conn
            .intern_atom(false, b"CLIPBOARD".as_slice())?
            .reply()?
            .atom;
        let target = conn
            .intern_atom(false, KDE_CONCEALED_HINT.as_bytes())?
            .reply()?
            .atom;
        if clipboards == x11rb::NONE || target == x11rb::NONE {
            return Ok(false);
        }
        let owner = conn.get_selection_owner(clipboards)?.reply()?.owner;
        if owner == x11rb::NONE {
            return Ok(false);
        }

        let win = conn.generate_id()?;
        conn.create_window(
            0,
            win,
            screen.root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;

        // Ask the clipboard owner to convert the selection to the hint MIME target; a
        // non-empty conversion property means the content is concealed from readers.
        conn.convert_selection(win, clipboards, target, target, x11rb::CURRENT_TIME)?;
        conn.flush()?;

        let deadline = Instant::now() + Duration::from_millis(250);
        let mut present = false;
        loop {
            if Instant::now() >= deadline {
                break;
            }
            match conn.poll_for_event()? {
                Some(event) => {
                    let x11rb::protocol::Event::SelectionNotify(notify) = event else {
                        continue;
                    };
                    if notify.property != x11rb::NONE {
                        let reply = conn
                            .get_property(
                                false,
                                win,
                                notify.property,
                                x11rb::protocol::xproto::AtomEnum::ANY,
                                0,
                                8,
                            )?
                            .reply()?;
                        present = !reply.value.is_empty();
                    }
                    break;
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }

        let _ = conn.destroy_window(win);
        let _ = conn.flush();
        Ok(present)
    };

    probe().unwrap_or(false)
}
