//! Redacted daily-rotating `audit.jsonl` trail for mutating tool calls.
//!
//! STRICT PRIVACY RULE: audit records never contain typed/filled clipboard or fill `text`
//! (only `text_chars` + `redacted: true`), and never screenshot pixels or Base64 payloads.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use chrono::Utc;
use serde::Serialize;

use crate::error::{Result, VisionError};

/// One redacted audit record describing a single mutating tool call.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEvent {
    /// RFC 3339 UTC timestamp.
    pub ts: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_window: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
    /// Character count for text-bearing tools (`fill`, `type_text`, `clipboard_write`).
    /// The text itself is NEVER recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_chars: Option<usize>,
    /// Always `true` when `text_chars` is present, marking the value as redacted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
}

impl AuditEvent {
    /// Starts a record for a mutating tool call with the given session/tool context.
    pub fn new(session_id: Option<&str>, tool: &str) -> Self {
        Self {
            ts: Utc::now().to_rfc3339(),
            session_id: session_id.map(str::to_owned),
            tool: tool.to_owned(),
            target_window: None,
            ref_id: None,
            mode: None,
            ok: false,
            error_code: None,
            dry_run: false,
            text_chars: None,
            redacted: false,
        }
    }

    /// Records the character count of a text payload without ever storing the payload itself.
    pub fn with_text_chars(mut self, chars: usize) -> Self {
        self.text_chars = Some(chars);
        self.redacted = true;
        self
    }
}

/// Append-only JSONL audit writer with daily file rotation (`audit-YYYY-MM-DD.jsonl`).
#[derive(Debug, Clone)]
pub struct AuditLogger {
    logs_dir: PathBuf,
}

impl AuditLogger {
    pub fn new(logs_dir: PathBuf) -> Self {
        Self { logs_dir }
    }

    /// Resolves today's audit file path (`logs_dir/audit-YYYY-MM-DD.jsonl`).
    pub fn audit_file_for_day(day: &str) -> PathBuf {
        PathBuf::from(format!("audit-{day}.jsonl"))
    }

    /// Appends one redacted JSON line to today's audit file (created `0600` on Unix).
    /// Rotation is implicit: every call resolves the current UTC date, so writes roll over
    /// to a fresh file at midnight without any background task.
    pub fn append(&self, event: &AuditEvent) -> Result<()> {
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let path = self.logs_dir.join(Self::audit_file_for_day(&day));
        let line = serde_json::to_string(event)
            .map_err(|e| VisionError::Internal(format!("audit serialize failed: {e}")))?;

        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path).map_err(|e| {
            VisionError::Internal(format!("failed opening audit file {}: {e}", path.display()))
        })?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        Ok(())
    }

    /// Reads every non-empty line of today's audit file (used by tests and `doctor`).
    pub fn read_today(&self) -> Result<Vec<String>> {
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let path = self.logs_dir.join(Self::audit_file_for_day(&day));
        if !path.exists() {
            return Ok(Vec::new());
        }
        Ok(fs::read_to_string(path)?
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("smv-audit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn audit_jsonl_never_logs_typed_text_or_passwords() {
        let dir = temp_dir("privacy");
        let logger = AuditLogger::new(dir.clone());

        // A fill with a plaintext secret is logged as char count + redacted marker ONLY.
        let event = AuditEvent::new(Some("session-a"), "fill")
            .with_text_chars("super-secret-password-123".chars().count());
        logger.append(&event).unwrap();

        let lines = logger.read_today().unwrap();
        assert_eq!(lines.len(), 1);
        let record: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(record["tool"], "fill");
        assert_eq!(record["session_id"], "session-a");
        assert_eq!(record["text_chars"], 25);
        assert_eq!(record["redacted"], true);
        let raw = &lines[0];
        assert!(
            !raw.contains("super-secret-password-123"),
            "audit line leaked typed text: {raw}"
        );
        assert!(!raw.contains("secret-password"));

        // Unix permissions: audit files are created 0600, never world/group readable.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(logger.logs_dir.join(AuditLogger::audit_file_for_day(
                &Utc::now().format("%Y-%m-%d").to_string(),
            )))
            .unwrap()
            .permissions()
            .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_records_ok_and_error_outcomes_with_rotation_shape() {
        let dir = temp_dir("outcomes");
        let logger = AuditLogger::new(dir.clone());

        let mut ok = AuditEvent::new(None, "click");
        ok.ok = true;
        ok.target_window = Some("win-1".into());
        logger.append(&ok).unwrap();

        let mut failed = AuditEvent::new(Some("session-b"), "drag");
        failed.ok = false;
        failed.error_code = Some("POLICY_DENIED".into());
        logger.append(&failed).unwrap();

        let lines = logger.read_today().unwrap();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(first["ok"], true);
        assert_eq!(first["target_window"], "win-1");
        assert!(first.get("error_code").is_none());
        let second: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(second["ok"], false);
        assert_eq!(second["error_code"], "POLICY_DENIED");

        // No pixels / base64 anywhere in the trail.
        let all = lines.join("\n").to_lowercase();
        assert!(!all.contains("base64") && !all.contains("image/png"));

        let _ = fs::remove_dir_all(&dir);
    }
}
