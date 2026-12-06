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
