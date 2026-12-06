//! Pure-Rust Windows coordinate, handle, UIA path/role, and virtual-key mappings
//! (compiled and unit-tested on every host OS, including Linux & macOS CI).

use shellmind_core::A11yRole;

/// Parsed Windows UIA element handle path (`uia://hwnd:0x1a2b/0/2` or `uia://root/0/2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiaPath {
    pub hwnd: Option<isize>,
    pub indices: Vec<usize>,
}

/// Parses a canonical Windows `window_id` (`"hwnd:0x1234"` or `"0x1234"` or decimal) into `isize`.
/// Rejects `0` and negative values so a null/sentinel HWND can never bypass UIPI checks.
pub fn parse_hwnd_id(raw: &str) -> Option<isize> {
    let s = raw.trim().strip_prefix("hwnd:").unwrap_or(raw.trim());
    let parsed = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16)
            .ok()
            .and_then(|v| isize::try_from(v).ok())
    } else {
        s.parse::<isize>().ok()
    };
    parsed.filter(|&v| v > 0)
}

/// Formats a Win32 `HWND` integer value into canonical `"hwnd:0x..."` format.
pub fn format_hwnd_id(hwnd: isize) -> String {
    format!("hwnd:0x{:x}", hwnd as usize)
}

/// Formats the canonical UIA root handle ID for either a specific `HWND` or the desktop root.
pub fn format_uia_root_handle(hwnd: Option<isize>) -> String {
    match hwnd {
        Some(h) if h != 0 => format!("uia://{}", format_hwnd_id(h)),
        _ => "uia://root".into(),
    }
}

/// Parses a UIA handle path produced by `walk_uia_tree`.
///
/// Supported formats:
/// - `uia://hwnd:0x1a2b` or `uia://hwnd:0x1a2b/0/3` (window-scoped root)
/// - `uia://root` or `uia://root/0/3` (desktop root)
/// - Legacy `uia://0/3` (desktop root; skips leading `0`)
pub fn parse_uia_path(raw: &str) -> Option<UiaPath> {
    let rest = raw.strip_prefix("uia://")?;
    let mut parts = rest.split('/');
    let first = parts.next()?;

    let hwnd = if first.starts_with("hwnd:") {
        Some(parse_hwnd_id(first)?)
    } else if first == "root" || first == "0" {
        None
    } else {
        return None;
    };

    let mut indices = Vec::new();
    for seg in parts {
        if seg.is_empty() {
            continue;
        }
        indices.push(seg.parse::<usize>().ok()?);
    }

    Some(UiaPath { hwnd, indices })
}

/// Converts a logical desktop coordinate `(x, y)` inside the virtual desktop rect
/// `(vx, vy, vw, vh)` into Win32 `SendInput` `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
/// normalized `[0..=65535]` coordinates (handles negative coordinates on left/top monitors!).
pub fn to_virtual_desktop_abs(x: f64, y: f64, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let w = f64::from(vw.max(1));
    let h = f64::from(vh.max(1));
    let nx = (((x - f64::from(vx)) * 65535.0) / (w - 1.0).max(1.0))
        .round()
        .clamp(0.0, 65535.0) as i32;
    let ny = (((y - f64::from(vy)) * 65535.0) / (h - 1.0).max(1.0))
        .round()
        .clamp(0.0, 65535.0) as i32;
    (nx, ny)
}

/// Maps Win32 UIA `CONTROLTYPEID` constants to normalized [`A11yRole`].
pub const fn map_uia_control_type(control_type_id: i32, is_password: bool) -> A11yRole {
    if is_password {
        return A11yRole::PasswordInput;
    }
    match control_type_id {
        50000 => A11yRole::Button,
        50002 => A11yRole::CheckBox,
        50003 => A11yRole::ComboBox,
        50004 => A11yRole::TextInput,
        50005 => A11yRole::Link,
        50006 => A11yRole::Image,
        50007 => A11yRole::ListItem,
        50008 => A11yRole::List,
        50009 | 50010 => A11yRole::Menu,
        50011 => A11yRole::MenuItem,
        50013 => A11yRole::RadioButton,
        50014 => A11yRole::ScrollBar,
        50015 => A11yRole::Slider,
        50018 => A11yRole::TabList, // UIA_TabControlTypeId
        50019 => A11yRole::Tab,     // UIA_TabItemControlTypeId
        50020 => A11yRole::Label,
        50021 => A11yRole::Toolbar,
        50023 => A11yRole::Tree,
        50024 => A11yRole::TreeItem,
        50026 | 50033 => A11yRole::Panel,
        50028 => A11yRole::Table,
        50029 => A11yRole::Cell,
        50030 => A11yRole::Document,
        50032 => A11yRole::Window,
        _ => A11yRole::Unknown,
    }
}

/// Maps ISO-639-2 / Tesseract language codes to WinRT BCP-47 language tags.
pub fn iso639_2_to_winrt_bcp47(code: &str) -> &str {
    match code.trim().to_ascii_lowercase().as_str() {
        "eng" | "en" => "en-US",
        "ben" | "bn" => "bn",
        "hin" | "hi" => "hi",
        "ara" | "ar" => "ar",
        "jpn" | "jpn_vert" | "ja" => "ja",
        "kor" | "kor_vert" | "ko" => "ko",
        "chi_sim" | "chi_sim_vert" => "zh-Hans",
        "chi_tra" | "chi_tra_vert" => "zh-Hant",
        "rus" | "ru" => "ru",
        "ukr" | "uk" => "uk",
        "fra" | "fr" => "fr",
        "deu" | "de" => "de",
        "spa" | "es" => "es",
        "ita" | "it" => "it",
        "por" | "pt" => "pt",
        "nld" | "nl" => "nl",
        "pol" | "pl" => "pl",
        "tur" | "tr" => "tr",
        "vie" | "vi" => "vi",
        "tha" | "th" => "th",
        "swe" | "sv" => "sv",
        "nor" | "nb" => "nb",
        "dan" | "da" => "da",
        "fin" | "fi" => "fi",
        "ces" | "cs" => "cs",
        "ron" | "ro" => "ro",
        "hun" | "hu" => "hu",
        "ell" | "el" => "el",
        "heb" | "he" => "he",
        "urd" | "ur" => "ur",
        "tam" | "ta" => "ta",
        "tel" | "te" => "te",
        "ind" | "id" => "id",
        "msa" | "ms" => "ms",
        _ => code.trim(),
    }
}

/// Maps common cross-OS key names to Win32 Virtual-Key (`VK_*`) codes.
pub fn key_name_to_vk(key: &str) -> Option<u16> {
    let lower = key.trim().to_ascii_lowercase();
    let vk = match lower.as_str() {
        "backspace" => 0x08,
        "tab" => 0x09,
        "return" | "enter" => 0x0D,
        "shift" => 0x10,
        "ctrl" | "control" => 0x11,
        "alt" | "menu" => 0x12,
        "escape" | "esc" => 0x1B,
        "space" | " " => 0x20,
        "pageup" | "page_up" => 0x21,
        "pagedown" | "page_down" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" | "arrowleft" => 0x25,
        "up" | "arrowup" => 0x26,
        "right" | "arrowright" => 0x27,
        "down" | "arrowdown" => 0x28,
        "printscreen" | "print_screen" => 0x2C,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "super" | "meta" | "win" | "command" | "cmd" => 0x5B,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        ";" | "semicolon" => 0xBA,
        "=" | "equal" => 0xBB,
        "," | "comma" => 0xBC,
        "-" | "minus" => 0xBD,
        "." | "period" => 0xBE,
        "/" | "slash" => 0xBF,
        "`" | "grave" => 0xC0,
        "[" | "bracketleft" => 0xDB,
        "\\" | "backslash" => 0xDC,
        "]" | "bracketright" => 0xDD,
        "'" | "quote" => 0xDE,
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_digit() || b.is_ascii_lowercase() {
                u16::from(b.to_ascii_uppercase())
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hwnd_and_maps_negative_virtual_desktop_coords() {
        assert_eq!(parse_hwnd_id("hwnd:0x1a2b"), Some(0x1a2b));
        assert_eq!(parse_hwnd_id("hwnd:0"), None);
        assert_eq!(parse_hwnd_id("0"), None);
        assert_eq!(parse_hwnd_id("-5"), None);
        assert_eq!(format_hwnd_id(0x1a2b), "hwnd:0x1a2b");
        assert_eq!(iso639_2_to_winrt_bcp47("ben"), "bn");
        assert_eq!(iso639_2_to_winrt_bcp47("chi_sim"), "zh-Hans");
        assert_eq!(iso639_2_to_winrt_bcp47("eng"), "en-US");

        // Left monitor at x=-1920..0, primary at 0..1920 -> total virtual width = 3840
        let (nx, ny) = to_virtual_desktop_abs(-1920.0, 0.0, -1920, 0, 3840, 1080);
        assert_eq!((nx, ny), (0, 0));

        let (mx, my) = to_virtual_desktop_abs(0.0, 540.0, -1920, 0, 3840, 1080);
        assert!((mx - 32768).abs() <= 16);
        assert!((my - 32768).abs() <= 64);
    }

    #[test]
    fn parses_window_scoped_and_desktop_uia_paths() {
        assert_eq!(format_uia_root_handle(Some(0x1a2b)), "uia://hwnd:0x1a2b");
        assert_eq!(format_uia_root_handle(None), "uia://root");

        assert_eq!(
            parse_uia_path("uia://hwnd:0x1a2b/0/3"),
            Some(UiaPath {
                hwnd: Some(0x1a2b),
                indices: vec![0, 3],
            })
        );
        assert_eq!(
            parse_uia_path("uia://hwnd:0x1a2b"),
            Some(UiaPath {
                hwnd: Some(0x1a2b),
                indices: vec![],
            })
        );
        assert_eq!(
            parse_uia_path("uia://root/2/1"),
            Some(UiaPath {
                hwnd: None,
                indices: vec![2, 1],
            })
        );
        assert_eq!(
            parse_uia_path("uia://0/2"),
            Some(UiaPath {
                hwnd: None,
                indices: vec![2],
            })
        );
        assert_eq!(parse_uia_path("bad://path"), None);
    }

    #[test]
    fn maps_uia_roles_and_virtual_keys() {
        assert_eq!(map_uia_control_type(50004, true), A11yRole::PasswordInput);
        assert_eq!(map_uia_control_type(50000, false), A11yRole::Button);
        assert_eq!(key_name_to_vk("Enter"), Some(0x0D));
        assert_eq!(key_name_to_vk("c"), Some(u16::from(b'C')));
        assert_eq!(key_name_to_vk("F12"), Some(0x7B));
        assert_eq!(key_name_to_vk("Insert"), Some(0x2D));
    }
}
