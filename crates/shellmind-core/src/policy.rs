use std::fs;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Result, VisionError};
use crate::model::{A11yNode, A11yRole, UiElement};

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

impl Default for SafetyPolicy {
    fn default() -> Self {
        Self {
            redact_passwords: true,
            blocked_apps: default_blocked_apps(),
            max_nodes: default_max_nodes(),
            max_output_bytes: default_max_output_bytes(),
            max_clipboard_bytes: default_max_clipboard_bytes(),
        }
    }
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

    /// Recursively masks password field values in an accessibility tree.
    pub fn redact_a11y_node(&self, node: &mut A11yNode) {
        if self.redact_passwords
            && (node.role == A11yRole::PasswordInput || node.states.password)
            && node.value.as_ref().is_some_and(|v| !v.is_empty())
        {
            node.value = Some(PASSWORD_MASK.to_string());
        }
        for child in &mut node.children {
            self.redact_a11y_node(child);
        }
    }

    /// Masks password field values in a `UiElement`.
    pub fn redact_element(&self, el: &mut UiElement) {
        if self.redact_passwords
            && (el.role == A11yRole::PasswordInput || el.states.password)
            && el.value.as_ref().is_some_and(|v| !v.is_empty())
        {
            el.value = Some(PASSWORD_MASK.to_string());
        }
    }
}

/// Validates that a file exists, is a regular file (blocks `/dev/zero` OOM), and is within `max_bytes`.
pub fn validate_regular_file(path: &Path, max_bytes: u64) -> Result<u64> {
    let meta = fs::metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VisionError::NotFound(format!("file not found: {}", path.display()))
        } else {
            VisionError::Io(e)
        }
    })?;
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
            bounds: None,
            native_handle: None,
            children: vec![],
        };
        policy.redact_a11y_node(&mut node);
        assert_eq!(node.value.as_deref(), Some(PASSWORD_MASK));
    }
}
