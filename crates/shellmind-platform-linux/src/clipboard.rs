use shellmind_core::{Result, VisionError};
use shellmind_platform::ClipboardContent;

pub fn read_clipboard(max_bytes: usize) -> Result<ClipboardContent> {
    let text = read_text(max_bytes)?;
    if text.is_empty() {
        Ok(ClipboardContent::Empty)
    } else {
        Ok(ClipboardContent::Text { text })
    }
}

pub fn read_text(max_bytes: usize) -> Result<String> {
    let mut cb = arboard::Clipboard::new()
        .map_err(|e| VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}")))?;
    match cb.get_text() {
        Ok(text) => {
            if text.len() > max_bytes {
                return Err(VisionError::PayloadTooLarge(format!(
                    "clipboard text {} bytes exceeds max {} bytes",
                    text.len(),
                    max_bytes
                )));
            }
            Ok(text)
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
        Err(e) => Err(VisionError::Internal(format!("clipboard read failed: {e}"))),
    }
}

pub fn write_text(text: &str) -> Result<()> {
    let mut cb = arboard::Clipboard::new()
        .map_err(|e| VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}")))?;
    cb.set_text(text.to_string())
        .map_err(|e| VisionError::Internal(format!("clipboard write failed: {e}")))
}
