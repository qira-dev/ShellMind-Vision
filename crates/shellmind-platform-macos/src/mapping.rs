//! Pure-Rust macOS `CGWindowID`, `AXRole`, and `CGKeyCode` mappings
//! (compiled and unit-tested on every host OS, including Linux & Windows CI).

use shellmind_core::A11yRole;

/// Parses a canonical macOS `window_id` (`"cg:12345"` or `"12345"`) into `u32`.
pub fn parse_cg_window_id(raw: &str) -> Option<u32> {
    let s = raw.trim().strip_prefix("cg:").unwrap_or(raw.trim());
    s.parse::<u32>().ok()
}

pub fn format_cg_window_id(wid: u32) -> String {
    format!("cg:{wid}")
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
        "9" => 25,
        "7" => 26,
        "8" => 28,
        "0" => 29,
        "o" => 31,
        "u" => 32,
        "i" => 34,
        "p" => 35,
        "return" | "enter" => 36,
        "l" => 37,
        "j" => 38,
        "k" => 40,
        "n" => 45,
        "m" => 46,
        "tab" => 48,
        "space" | " " => 49,
        "backspace" => 51,
        "escape" | "esc" => 53,
        "delete" => 117,
        "left" | "arrowleft" => 123,
        "right" | "arrowright" => 124,
        "down" | "arrowdown" => 125,
        "up" | "arrowup" => 126,
        _ => return None,
    };
    Some(code)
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
    }
}
