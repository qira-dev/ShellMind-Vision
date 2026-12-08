use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coords::LogicalRect;
use crate::error::{Result, VisionError};
use crate::model::{A11yNode, A11yRole, ElementSource, UiElement, UiSnapshot};

/// Masked placeholder string for password / secure text fields.
pub const PASSWORD_MASK: &str = "••••••••";

/// Maximum allowed SVG file size (32 MiB).
pub const MAX_SVG_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum allowed raster image file size (64 MiB).
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum allowed HTTP JSON-RPC request body size (16 MiB).
pub const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Configurable local safety & token-budget policy (`policy.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SafetyPolicy {
    /// Mask values of password / secure text fields in snapshots, diffs, and logs.
    #[serde(default = "default_true")]
    pub redact_passwords: bool,

    /// Lowercase app_id / window-title substrings blocked from automated actions.
    #[serde(default = "default_blocked_apps")]
    pub blocked_apps: Vec<String>,

    /// Maximum elements included in a compact snapshot by default.
    #[serde(default = "default_max_nodes")]
    pub max_nodes: usize,

    /// Maximum serialized bytes for compact snapshot outputs by default.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,

    /// Maximum clipboard read size in bytes (prevents context flooding).
    #[serde(default = "default_max_clipboard_bytes")]
    pub max_clipboard_bytes: usize,

    /// Write one JSON line per mutating tool call to a daily-rotating redacted audit log.
    #[serde(default = "default_true")]
    pub audit_log_enabled: bool,

    /// Sliding-window ceiling on mutating tool calls per 1-second window.
    #[serde(default = "default_max_actions_per_sec")]
    pub max_actions_per_sec: u32,

    /// Maximum steps accepted in a single `batch_actions` call.
    #[serde(default = "default_max_batch_steps")]
    pub max_batch_steps: usize,

    /// Normalized key chords never sent by `press_key` (e.g. Ctrl+Alt+Delete).
    #[serde(default = "default_blocked_key_chords")]
    pub blocked_key_chords: Vec<String>,

    /// OS desktop-shell processes that can never be closed via `close_window`.
    #[serde(default = "default_protected_shell_apps")]
    pub protected_shell_apps: Vec<String>,
}

const fn default_true() -> bool {
    true
}

fn default_blocked_apps() -> Vec<String> {
    vec![
        "1password".into(),
        "bitwarden".into(),
        "keepassxc".into(),
        "keychain access".into(),
    ]
}

const fn default_max_nodes() -> usize {
    250
}

const fn default_max_output_bytes() -> usize {
    32 * 1024
}

const fn default_max_clipboard_bytes() -> usize {
    64 * 1024
}

const fn default_max_actions_per_sec() -> u32 {
    20
}

const fn default_max_batch_steps() -> usize {
    50
}

fn default_blocked_key_chords() -> Vec<String> {
    vec!["ctrl+alt+delete".into()]
}

fn default_protected_shell_apps() -> Vec<String> {
    vec![
        "explorer.exe".into(),
        "finder".into(),
        "gnome-shell".into(),
        "plasmashell".into(),
        "kwin_wayland".into(),
        "hyprland".into(),
        "sway".into(),
    ]
}

impl Default for SafetyPolicy {
    fn default() -> Self {
        Self {
            redact_passwords: true,
            blocked_apps: default_blocked_apps(),
            max_nodes: default_max_nodes(),
            max_output_bytes: default_max_output_bytes(),
            max_clipboard_bytes: default_max_clipboard_bytes(),
            audit_log_enabled: true,
            max_actions_per_sec: default_max_actions_per_sec(),
            max_batch_steps: default_max_batch_steps(),
            blocked_key_chords: default_blocked_key_chords(),
            protected_shell_apps: default_protected_shell_apps(),
        }
    }
}

impl SafetyPolicy {
    /// Returns true when `app_id` or `title` names a protected OS desktop-shell process.
    /// Matching is case-insensitive and separator-insensitive (`org.gnome.Shell`,
    /// `GNOME Shell`, and `gnome-shell` all match the `gnome-shell` pattern) so dot-notation
    /// app ids and human window titles cannot bypass the guard.
    pub fn is_protected_shell(&self, app_id: &str, title: &str) -> bool {
        let normalize = |raw: &str| -> String {
            raw.to_lowercase()
                .chars()
                .filter(|c| !matches!(c, '-' | '.' | '_' | ' '))
                .collect()
        };
        let app_lc = normalize(app_id);
        let title_lc = normalize(title);
        self.protected_shell_apps
            .iter()
            .filter(|pat| !pat.is_empty())
            .any(|pat| {
                let pat_lc = normalize(pat);
                !pat_lc.is_empty() && (app_lc.contains(&pat_lc) || title_lc.contains(&pat_lc))
            })
    }

    /// Returns true when a canonical chord string (lowercase, `+`-joined modifiers first,
    /// e.g. `"ctrl+alt+delete"`) matches a policy-blocked key chord.
    pub fn is_blocked_chord(&self, canonical_chord: &str) -> bool {
        let normalized = normalize_chord_str(canonical_chord);
        self.blocked_key_chords
            .iter()
            .any(|blocked| normalize_chord_str(blocked) == normalized)
    }
}

/// Normalizes a free-form chord string (`"Ctrl+Alt+Delete"`) to a canonical form that is
/// case-insensitive, alias-normalized, AND modifier-order-insensitive: parts are lowercased,
/// canonicalized (`control`->`ctrl`, `del`->`delete`, `cmd`/`win`/`meta`->`super`, `option`->`alt`),
/// and sorted, so `Ctrl+Alt+Delete`, `alt+ctrl+delete`, and `Alt+Ctrl+DEL` all normalize identically.
pub fn normalize_chord_str(raw: &str) -> String {
    let mut parts: Vec<String> = raw
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let lc = part.to_lowercase();
            match lc.as_str() {
                "control" => "ctrl".to_string(),
                "del" => "delete".to_string(),
                "esc" => "escape".to_string(),
                "return" => "enter".to_string(),
                "bs" => "backspace".to_string(),
                "option" | "opt" => "alt".to_string(),
                "cmd" | "command" | "meta" | "win" | "windows" => "super".to_string(),
                _ => lc,
            }
        })
        .collect();
    parts.sort();
    parts.dedup();
    parts.join("+")
}

impl SafetyPolicy {
    /// Loads `policy.toml` if present, or returns `SafetyPolicy::default()`.
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        toml::from_str(&raw)
            .map_err(|e| VisionError::InvalidInput(format!("invalid policy.toml: {e}")))
    }

    /// Returns an error if the target app_id or window title matches a blocked app pattern.
    pub fn check_app_allowed(&self, app_id: &str, window_title: &str) -> Result<()> {
        let app_lc = app_id.to_lowercase();
        let title_lc = window_title.to_lowercase();
        for blocked in &self.blocked_apps {
            let pat = blocked.to_lowercase();
            if !pat.is_empty() && (app_lc.contains(&pat) || title_lc.contains(&pat)) {
                return Err(VisionError::PolicyDenied(format!(
                    "target app '{app_id}' ('{window_title}') is blocked by safety policy ('{blocked}')"
                )));
            }
        }
        Ok(())
    }

    /// Recursively masks password field values (and child text within password subtrees)
    /// in an accessibility tree.
    pub fn redact_a11y_node(&self, node: &mut A11yNode) {
        self.redact_a11y_node_inner(node, false);
    }

    fn redact_a11y_node_inner(&self, node: &mut A11yNode, in_password_subtree: bool) {
        let is_pw =
            in_password_subtree || node.role == A11yRole::PasswordInput || node.states.password;
        if self.redact_passwords && is_pw {
            node.states.password = true;
            if node.value.as_ref().is_some_and(|v| !v.is_empty()) {
                node.value = Some(PASSWORD_MASK.to_string());
            }
            // WebKit/Electron often expose typed characters in child StaticText/Label nodes
            // inside a PasswordInput container. Mask descendant names to prevent leakage.
            if in_password_subtree && !node.name.is_empty() {
                node.name = PASSWORD_MASK.to_string();
            }
        }
        for child in &mut node.children {
            self.redact_a11y_node_inner(child, is_pw);
        }
    }

    /// Masks password field values in a `UiElement`.
    pub fn redact_element(&self, el: &mut UiElement) {
        if self.redact_passwords && (el.role == A11yRole::PasswordInput || el.states.password) {
            el.states.password = true;
            if el.value.as_ref().is_some_and(|v| !v.is_empty()) {
                el.value = Some(PASSWORD_MASK.to_string());
            }
        }
    }

    /// Post-fusion redaction pass across all `UiElement`s and `OcrBlock`s in a `UiSnapshot`.
    /// Masks values on password nodes AND redacts any OCR elements/blocks spatially overlapping
    /// a password input bounding box so secrets cannot leak via OCR names, diffs, or resources.
    pub fn redact_snapshot(&self, snapshot: &mut UiSnapshot) {
        if !self.redact_passwords {
            return;
        }
        let pw_boxes: Vec<LogicalRect> = snapshot
            .elements
            .iter()
            .filter(|el| el.role == A11yRole::PasswordInput || el.states.password)
            .map(|el| el.logical_bbox)
            .filter(|b| b.width > 0.0 && b.height > 0.0)
            .collect();

        for el in &mut snapshot.elements {
            self.redact_element(el);
            let overlaps_pw = pw_boxes.iter().any(|pw| {
                pw.contains_point(el.logical_center)
                    || pw
                        .intersection(el.logical_bbox)
                        .is_some_and(|inter| inter.area() >= el.logical_bbox.area() * 0.25)
            });
            if overlaps_pw && matches!(el.source, ElementSource::Ocr | ElementSource::A11yAndOcr) {
                el.states.password = true;
                if (el.source == ElementSource::Ocr
                    || (el.source == ElementSource::A11yAndOcr
                        && el.role != A11yRole::PasswordInput))
                    && !el.name.is_empty()
                {
                    el.name = PASSWORD_MASK.to_string();
                }
                if el.value.as_ref().is_some_and(|v| !v.is_empty()) {
                    el.value = Some(PASSWORD_MASK.to_string());
                }
            }
        }

        if !pw_boxes.is_empty() {
            for block in &mut snapshot.ocr_blocks {
                let overlaps_pw = pw_boxes.iter().any(|pw| {
                    pw.contains_point(block.logical_bbox.center())
                        || pw.intersection(block.logical_bbox).is_some()
                });
                if overlaps_pw {
                    block.text = PASSWORD_MASK.to_string();
                    block.text_raw = PASSWORD_MASK.to_string();
                    for w in &mut block.words {
                        w.text = PASSWORD_MASK.to_string();
                        w.text_raw = PASSWORD_MASK.to_string();
                    }
                }
            }
        }
    }
}

/// Validates that a file exists, is a regular file (blocks `/dev/zero` OOM), and is within `max_bytes`.
pub fn validate_regular_file(path: &Path, max_bytes: u64) -> Result<u64> {
    let file = File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VisionError::NotFound(format!("file not found: {}", path.display()))
        } else {
            VisionError::Io(e)
        }
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(VisionError::InvalidInput(format!(
            "path is not a regular file: {}",
            path.display()
        )));
    }
    let len = meta.len();
    if len > max_bytes {
        return Err(VisionError::PayloadTooLarge(format!(
            "file '{}' is {} bytes (max {} bytes)",
            path.display(),
            len,
            max_bytes
        )));
    }
    Ok(len)
}

/// Opens a regular file once, validates via `fstat` on the open descriptor (eliminating symlink
/// TOCTOU races and `/dev/zero` or FIFO hangs), and reads at most `max_bytes` into memory.
pub fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VisionError::NotFound(format!("file not found: {}", path.display()))
        } else {
            VisionError::Io(e)
        }
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(VisionError::InvalidInput(format!(
            "path is not a regular file: {}",
            path.display()
        )));
    }
    let stated_len = meta.len();
    if stated_len > max_bytes {
        return Err(VisionError::PayloadTooLarge(format!(
            "file '{}' is {} bytes (max {} bytes)",
            path.display(),
            stated_len,
            max_bytes
        )));
    }

    let capacity = usize::try_from(stated_len.min(max_bytes)).unwrap_or(0);
    let mut buf = Vec::with_capacity(capacity);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(VisionError::PayloadTooLarge(format!(
            "file '{}' exceeded maximum allowed size of {} bytes during read",
            path.display(),
            max_bytes
        )));
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::A11yState;

    #[test]
    fn policy_redacts_password_fields_and_blocks_password_managers() {
        let policy = SafetyPolicy::default();
        assert!(policy.check_app_allowed("1password", "Vault").is_err());
        assert!(policy.check_app_allowed("firefox", "Docs").is_ok());

        let mut node = A11yNode {
            uid: "pw-1".into(),
            role: A11yRole::PasswordInput,
            name: "Password".into(),
            value: Some("super-secret-123".into()),
            description: None,
            states: A11yState {
                password: true,
                editable: true,
                enabled: true,
                visible: true,
                ..Default::default()
            },
            bounds: Some(LogicalRect::new(10.0, 20.0, 200.0, 32.0)),
            native_handle: None,
            children: vec![A11yNode {
                uid: "pw-child".into(),
                role: A11yRole::Label,
                name: "super-secret-123".into(),
                value: Some("super-secret-123".into()),
                description: None,
                states: A11yState::default(),
                bounds: Some(LogicalRect::new(12.0, 22.0, 180.0, 28.0)),
                native_handle: None,
                children: vec![],
            }],
        };
        policy.redact_a11y_node(&mut node);
        assert_eq!(node.name, "Password");
        assert_eq!(node.value.as_deref(), Some(PASSWORD_MASK));
        assert_eq!(node.children[0].name, PASSWORD_MASK);
        assert_eq!(node.children[0].value.as_deref(), Some(PASSWORD_MASK));
        assert!(node.children[0].states.password);
    }

    #[test]
    fn redact_snapshot_scrubs_ocr_overlapping_password_fields() {
        use crate::coords::{CaptureTransform, LogicalPoint, PhysicalRect};
        use crate::model::{OcrBlock, OcrWord};
        use chrono::Utc;

        let policy = SafetyPolicy::default();
        let mut snap = UiSnapshot {
            snapshot_id: "s1".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(800, 600),
            elements: vec![
                UiElement {
                    ref_id: "@e1".into(),
                    source: ElementSource::A11y,
                    role: A11yRole::PasswordInput,
                    name: "Password".into(),
                    value: Some("hunter2".into()),
                    states: A11yState {
                        password: true,
                        ..Default::default()
                    },
                    logical_bbox: LogicalRect::new(50.0, 100.0, 200.0, 32.0),
                    logical_center: LogicalPoint::new(150.0, 116.0),
                    window_bbox: None,
                    image_bbox: None,
                    confidence: 1.0,
                    native_handle: None,
                },
                UiElement {
                    ref_id: "@e2".into(),
                    source: ElementSource::Ocr,
                    role: A11yRole::Label,
                    name: "hunter2".into(),
                    value: None,
                    states: A11yState::default(),
                    logical_bbox: LogicalRect::new(55.0, 104.0, 80.0, 20.0),
                    logical_center: LogicalPoint::new(95.0, 114.0),
                    window_bbox: None,
                    image_bbox: None,
                    confidence: 0.95,
                    native_handle: None,
                },
            ],
            ocr_blocks: vec![OcrBlock {
                text: "hunter2".into(),
                text_raw: "hunter2".into(),
                confidence: 0.95,
                logical_bbox: LogicalRect::new(55.0, 104.0, 80.0, 20.0),
                image_bbox: PhysicalRect::new(55, 104, 80, 20),
                words: vec![OcrWord {
                    text: "hunter2".into(),
                    text_raw: "hunter2".into(),
                    confidence: 0.95,
                    logical_bbox: LogicalRect::new(55.0, 104.0, 80.0, 20.0),
                    image_bbox: PhysicalRect::new(55, 104, 80, 20),
                }],
            }],
            frame_sha256: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
            frame_thumb: None,
        };
        policy.redact_snapshot(&mut snap);
        assert_eq!(snap.elements[0].value.as_deref(), Some(PASSWORD_MASK));
        assert_eq!(snap.elements[1].name, PASSWORD_MASK);
        assert_eq!(snap.ocr_blocks[0].text, PASSWORD_MASK);
        assert_eq!(snap.ocr_blocks[0].words[0].text, PASSWORD_MASK);
    }
}
