//! Pure-Rust macOS `CGWindowID`, `AXRole`, `AXPath`, Apple Vision coordinate/locale,
//! and `CGKeyCode` mappings (compiled and unit-tested on every host OS, including Linux & Windows CI).

use shellmind_core::{A11yRole, PhysicalRect};

/// Parsed macOS AX element path (`ax://<pid>/0/1` or `ax://<pid>/win/<win_idx>/0/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxPath {
    pub pid: u32,
    pub window_index: Option<usize>,
    pub child_indices: Vec<usize>,
}

/// Parses a canonical macOS `window_id` (`"cg:12345"` or `"12345"`) into `u32`.
pub fn parse_cg_window_id(raw: &str) -> Option<u32> {
    let s = raw.trim().strip_prefix("cg:").unwrap_or(raw.trim());
    s.parse::<u32>().ok()
}

pub fn format_cg_window_id(wid: u32) -> String {
    format!("cg:{wid}")
}

/// Parses an `ax://` element path produced by `walk_ax_tree`.
pub fn parse_ax_path(raw: &str) -> Option<AxPath> {
    let rest = raw.strip_prefix("ax://")?;
    let mut parts = rest.split('/').peekable();
    let pid = parts.next()?.parse::<u32>().ok()?;
    let window_index = if parts.peek() == Some(&"win") {
        let _ = parts.next();
        Some(parts.next()?.parse::<usize>().ok()?)
    } else {
        None
    };
    let mut child_indices = Vec::new();
    for seg in parts {
        if seg.is_empty() {
            continue;
        }
        child_indices.push(seg.parse::<usize>().ok()?);
    }
    Some(AxPath {
        pid,
        window_index,
        child_indices,
    })
}

/// Maps macOS `AXRole` / `AXSubrole` strings to normalized [`A11yRole`].
pub fn map_ax_role(role: &str, subrole: Option<&str>) -> A11yRole {
    if subrole == Some("AXSecureTextField") {
        return A11yRole::PasswordInput;
    }
    match role {
        "AXWindow" => A11yRole::Window,
        "AXApplication" => A11yRole::Application,
        "AXButton" => A11yRole::Button,
        "AXTextField" | "AXTextArea" | "AXSearchField" => A11yRole::TextInput,
        "AXCheckBox" => A11yRole::CheckBox,
        "AXRadioButton" => A11yRole::RadioButton,
        "AXComboBox" | "AXPopUpButton" => A11yRole::ComboBox,
        "AXMenuItem" => A11yRole::MenuItem,
        "AXMenu" | "AXMenuBar" => A11yRole::Menu,
        "AXTabGroup" => A11yRole::TabList,
        "AXRadioGroup" | "AXGroup" | "AXScrollArea" | "AXSplitGroup" => A11yRole::Panel,
        "AXLink" => A11yRole::Link,
        "AXStaticText" => A11yRole::Label,
        "AXHeading" => A11yRole::Heading,
        "AXList" => A11yRole::List,
        "AXRow" => A11yRole::ListItem,
        "AXOutline" => A11yRole::Tree,
        "AXTable" => A11yRole::Table,
        "AXCell" => A11yRole::Cell,
        "AXScrollBar" => A11yRole::ScrollBar,
        "AXSlider" => A11yRole::Slider,
        "AXImage" => A11yRole::Image,
        "AXWebArea" => A11yRole::Document,
        "AXToolbar" => A11yRole::Toolbar,
        "AXSheet" | "AXDialog" => A11yRole::Dialog,
        _ => A11yRole::Unknown,
    }
}

/// Converts an Apple Vision normalized bounding box (origin at bottom-left, `[0.0, 1.0]`)
/// into top-left origin pixel coordinates [`PhysicalRect`].
pub fn vision_norm_bbox_to_physical(
    norm_x: f64,
    norm_y: f64,
    norm_w: f64,
    norm_h: f64,
    img_w: u32,
    img_h: u32,
) -> PhysicalRect {
    let fw = f64::from(img_w);
    let fh = f64::from(img_h);
    let x = (norm_x * fw).clamp(0.0, fw);
    let y = ((1.0 - norm_y - norm_h) * fh).clamp(0.0, fh);
    let w = (norm_w * fw).clamp(1.0, (fw - x).max(1.0));
    let h = (norm_h * fh).clamp(1.0, (fh - y).max(1.0));
    PhysicalRect::new(
        x.round() as i32,
        y.round() as i32,
        w.round().max(1.0) as u32,
        h.round().max(1.0) as u32,
    )
}

/// Splits text into whitespace-delimited words with exact UTF-16 `(start, length)` ranges
/// suitable for `NSRange` in `VNRecognizedText::boundingBoxForRange_error`.
pub fn utf16_word_ranges(text: &str) -> Vec<(&str, usize, usize)> {
    let mut out = Vec::new();
    let mut utf16_pos = 0_usize;
    let mut word_byte_start: Option<usize> = None;
    let mut word_utf16_start = 0_usize;

    for (byte_idx, ch) in text.char_indices() {
        let u16_len = ch.len_utf16();
        if ch.is_whitespace() {
            if let Some(bs) = word_byte_start.take() {
                let slice = &text[bs..byte_idx];
                out.push((slice, word_utf16_start, utf16_pos - word_utf16_start));
            }
        } else if word_byte_start.is_none() {
            word_byte_start = Some(byte_idx);
            word_utf16_start = utf16_pos;
        }
        utf16_pos += u16_len;
    }

    if let Some(bs) = word_byte_start {
        let slice = &text[bs..];
        out.push((slice, word_utf16_start, utf16_pos - word_utf16_start));
    }
    out
}

/// Maps ISO-639-2 / Tesseract codes or BCP-47 hints to Apple Vision locale tags.
pub fn map_iso_to_apple_vision_locale(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.contains('-') {
        return trimmed.to_string();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "eng" | "en" => "en-US".into(),
        "fra" | "fre" | "fr" => "fr-FR".into(),
        "deu" | "ger" | "de" => "de-DE".into(),
        "spa" | "es" => "es-ES".into(),
        "ita" | "it" => "it-IT".into(),
        "por" | "pt" => "pt-BR".into(),
        "chi_sim" | "zho" | "zh" => "zh-Hans".into(),
        "chi_tra" => "zh-Hant".into(),
        "jpn" | "ja" => "ja-JP".into(),
        "kor" | "ko" => "ko-KR".into(),
        "rus" | "ru" => "ru-RU".into(),
        "ukr" | "uk" => "uk-UA".into(),
        "tha" | "th" => "th-TH".into(),
        "vie" | "vi" => "vi-VN".into(),
        "ara" | "ar" => "ar-SA".into(),
        "nld" | "nl" => "nl-NL".into(),
        "pol" | "pl" => "pl-PL".into(),
        "tur" | "tr" => "tr-TR".into(),
        "swe" | "sv" => "sv-SE".into(),
        "nor" | "nb" | "no" => "nb-NO".into(),
        "dan" | "da" => "da-DK".into(),
        "fin" | "fi" => "fi-FI".into(),
        "ces" | "cs" => "cs-CZ".into(),
        "ron" | "ro" => "ro-RO".into(),
        "ind" | "id" => "id-ID".into(),
        "msa" | "ms" => "ms-MY".into(),
        "ben" | "bn" => "bn".into(),
        "hin" | "hi" => "hi".into(),
        "urd" | "ur" => "ur".into(),
        "tam" | "ta" => "ta".into(),
        "tel" | "te" => "te".into(),
        "mar" | "mr" => "mr".into(),
        "guj" | "gu" => "gu".into(),
        "kan" | "kn" => "kn".into(),
        "mal" | "ml" => "ml".into(),
        "pan" | "pa" => "pa".into(),
        "heb" | "he" => "he-IL".into(),
        "ell" | "el" => "el-GR".into(),
        "fas" | "fa" => "fa-IR".into(),
        "hun" | "hu" => "hu-HU".into(),
        "cat" | "ca" => "ca-ES".into(),
        "hrv" | "hr" => "hr-HR".into(),
        "slk" | "sk" => "sk-SK".into(),
        "slv" | "sl" => "sl-SI".into(),
        "bul" | "bg" => "bg-BG".into(),
        "srp" | "sr" => "sr-RS".into(),
        other => other.to_string(),
    }
}

/// Maps common cross-OS key names to macOS Carbon/Quartz `CGKeyCode` (`u16`).
pub fn key_name_to_cg_keycode(key: &str) -> Option<u16> {
    let lower = key.trim().to_ascii_lowercase();
    let code = match lower.as_str() {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" | "equal" => 24,
        "9" => 25,
        "7" => 26,
        "-" | "minus" => 27,
        "8" => 28,
        "0" => 29,
        "]" | "bracketright" => 30,
        "o" => 31,
        "u" => 32,
        "[" | "bracketleft" => 33,
        "i" => 34,
        "p" => 35,
        "return" | "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" | "quote" => 39,
        "k" => 40,
        ";" | "semicolon" => 41,
        "\\" | "backslash" => 42,
        "," | "comma" => 43,
        "/" | "slash" => 44,
        "n" => 45,
        "m" => 46,
        "." | "period" => 47,
        "tab" => 48,
        "space" | " " => 49,
        "`" | "grave" => 50,
        "backspace" => 51,
        "escape" | "esc" => 53,
        "command" | "cmd" | "super" | "meta" => 55,
        "shift" => 56,
        "alt" | "option" => 58,
        "ctrl" | "control" => 59,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f3" => 99,
        "f8" => 100,
        "f9" => 101,
        "f11" => 103,
        "f10" => 109,
        "f12" => 111,
        "home" => 115,
        "pageup" | "page_up" => 116,
        "delete" => 117,
        "f4" => 118,
        "end" => 119,
        "f2" => 120,
        "pagedown" | "page_down" => 121,
        "f1" => 122,
        "left" | "arrowleft" => 123,
        "right" | "arrowright" => 124,
        "down" | "arrowdown" => 125,
        "up" | "arrowup" => 126,
        _ => return None,
    };
    Some(code)
}

/// Computes the bounding union of all active display logical bounds. Handles negative
/// secondary display origins (left-of-primary monitors) exactly like the FullDesktop
/// capture path, returning `None` when the display list is empty.
pub fn union_display_bounds(
    displays: &[(f64, f64, f64, f64)],
) -> Option<shellmind_core::LogicalRect> {
    use shellmind_core::LogicalRect;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (x, y, w, h) in displays {
        if !w.is_finite() || !h.is_finite() || *w <= 0.0 || *h <= 0.0 {
            continue;
        }
        min_x = min_x.min(*x);
        min_y = min_y.min(*y);
        max_x = max_x.max(*x + *w);
        max_y = max_y.max(*y + *h);
    }
    (displays
        .iter()
        .any(|(_, _, w, h)| *w > 0.0 && *h > 0.0 && min_x.is_finite()))
    .then(|| {
        LogicalRect::new(
            min_x,
            min_y,
            (max_x - min_x).max(1.0),
            (max_y - min_y).max(1.0),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cg_ids_ax_roles_and_keycodes() {
        assert_eq!(parse_cg_window_id("cg:4201"), Some(4201));
        assert_eq!(format_cg_window_id(4201), "cg:4201");
        assert_eq!(
            map_ax_role("AXTextField", Some("AXSecureTextField")),
            A11yRole::PasswordInput
        );
        assert_eq!(map_ax_role("AXButton", None), A11yRole::Button);
        assert_eq!(key_name_to_cg_keycode("Return"), Some(36));
        assert_eq!(key_name_to_cg_keycode("c"), Some(8));
        assert_eq!(key_name_to_cg_keycode("F12"), Some(111));
        assert_eq!(key_name_to_cg_keycode("PageDown"), Some(121));
    }

    #[test]
    fn parses_ax_paths_with_and_without_window_index() {
        assert_eq!(
            parse_ax_path("ax://512/0/3"),
            Some(AxPath {
                pid: 512,
                window_index: None,
                child_indices: vec![0, 3],
            })
        );
        assert_eq!(
            parse_ax_path("ax://512/win/2/1/4"),
            Some(AxPath {
                pid: 512,
                window_index: Some(2),
                child_indices: vec![1, 4],
            })
        );
        assert_eq!(
            parse_ax_path("ax://512/win/0"),
            Some(AxPath {
                pid: 512,
                window_index: Some(0),
                child_indices: vec![],
            })
        );
        assert_eq!(parse_ax_path("invalid"), None);
    }

    #[test]
    fn flips_apple_vision_bottom_left_bbox_to_top_left_pixels() {
        // Top-left quarter in Vision bottom-left space: x=0.0, y=0.75, w=0.5, h=0.25
        let rect = vision_norm_bbox_to_physical(0.0, 0.75, 0.5, 0.25, 1000, 800);
        assert_eq!(rect, PhysicalRect::new(0, 0, 500, 200));

        // Bottom-right quarter: x=0.5, y=0.0, w=0.5, h=0.25
        let bottom = vision_norm_bbox_to_physical(0.5, 0.0, 0.5, 0.25, 1000, 800);
        assert_eq!(bottom, PhysicalRect::new(500, 600, 500, 200));
    }

    #[test]
    fn computes_utf16_word_ranges_for_unicode_and_surrogate_pairs() {
        let text = "Hello 😀 বাংলা";
        let ranges = utf16_word_ranges(text);
        assert_eq!(
            ranges,
            vec![
                ("Hello", 0, 5),
                ("😀", 6, 2),  // surrogate pair = 2 UTF-16 code units
                ("বাংলা", 9, 5), // 5 BMP chars = 5 UTF-16 code units
            ]
        );
        assert_eq!(map_iso_to_apple_vision_locale("eng"), "en-US");
        assert_eq!(map_iso_to_apple_vision_locale("chi_sim"), "zh-Hans");
        assert_eq!(map_iso_to_apple_vision_locale("fr-CA"), "fr-CA");
    }

    #[test]
    fn macos_multimonitor_union_bounds_handles_negative_secondary_display() {
        use shellmind_core::LogicalRect;

        // Left-of-primary 4K at negative origin + primary 1080p.
        let displays = [
            (-1600.0, 0.0, 1600.0, 2880.0_f64), // secondary (negative x)
            (0.0, 0.0, 1920.0, 1080.0),         // primary
        ];
        let union = union_display_bounds(&displays).expect("union over 2 displays");
        assert_eq!(union, LogicalRect::new(-1600.0, 0.0, 3520.0, 2880.0));

        // Left + above secondary (negative y) still unions correctly.
        let displays = [(0.0, -1440.0, 2560.0, 1440.0), (0.0, 0.0, 1920.0, 1080.0)];
        let union = union_display_bounds(&displays).unwrap();
        assert_eq!(union, LogicalRect::new(0.0, -1440.0, 2560.0, 2520.0));

        // Malformed entries are skipped; an all-malformed list yields None.
        assert_eq!(
            union_display_bounds(&[(0.0, 0.0, 1920.0, 1080.0), (0.0, 0.0, 0.0, 0.0)]),
            Some(LogicalRect::new(0.0, 0.0, 1920.0, 1080.0))
        );
        assert_eq!(union_display_bounds(&[]), None);
        assert_eq!(union_display_bounds(&[(0.0, 0.0, -5.0, 100.0)]), None);
    }
}
