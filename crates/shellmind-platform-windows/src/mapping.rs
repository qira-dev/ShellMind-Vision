//! Pure-Rust Windows coordinate, handle, UIA role, and virtual-key mappings
//! (compiled and unit-tested on every host OS, including Linux & macOS CI).

use shellmind_core::A11yRole;

/// Parses a canonical Windows `window_id` (`"hwnd:0x1234"` or `"0x1234"` or decimal) into `isize`.
pub fn parse_hwnd_id(raw: &str) -> Option<isize> {
    let s = raw.trim().strip_prefix("hwnd:").unwrap_or(raw.trim());
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).ok().map(|v| v as isize)
    } else {
        s.parse::<isize>().ok()
    }
}

/// Formats a Win32 `HWND` integer value into canonical `"hwnd:0x..."` format.
pub fn format_hwnd_id(hwnd: isize) -> String {
    format!("hwnd:0x{:x}", hwnd as usize)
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
        50018 => A11yRole::TabList,
        50019 => A11yRole::Tab,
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

/// Maps common cross-OS key names to Win32 Virtual-Key (`VK_*`) codes.
pub fn key_name_to_vk(key: &str) -> Option<u16> {
    let lower = key.trim().to_ascii_lowercase();
    let vk = match lower.as_str() {
        "backspace" => 0x08,
        "tab" => 0x09,
        "return" | "enter" => 0x0D,
        "shift" => 0x10,
        "ctrl" | "control" => 0x11,
        "alt" => 0x12,
        "escape" | "esc" => 0x1B,
        "space" | " " => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" | "arrowleft" => 0x25,
        "up" | "arrowup" => 0x26,
        "right" | "arrowright" => 0x27,
        "down" | "arrowdown" => 0x28,
        "delete" => 0x2E,
        "super" | "meta" | "win" => 0x5B,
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
        assert_eq!(format_hwnd_id(0x1a2b), "hwnd:0x1a2b");

        // Left monitor at x=-1920..0, primary at 0..1920 -> total virtual width = 3840
        let (nx, ny) = to_virtual_desktop_abs(-1920.0, 0.0, -1920, 0, 3840, 1080);
        assert_eq!((nx, ny), (0, 0));

        let (mx, my) = to_virtual_desktop_abs(0.0, 540.0, -1920, 0, 3840, 1080);
        assert!((mx - 32768).abs() <= 16);
        assert!((my - 32768).abs() <= 64);
    }

    #[test]
    fn maps_uia_roles_and_virtual_keys() {
        assert_eq!(map_uia_control_type(50004, true), A11yRole::PasswordInput);
        assert_eq!(map_uia_control_type(50000, false), A11yRole::Button);
        assert_eq!(key_name_to_vk("Enter"), Some(0x0D));
        assert_eq!(key_name_to_vk("c"), Some(u16::from(b'C')));
    }
}
