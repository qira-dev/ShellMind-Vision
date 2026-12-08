use std::path::Path;

use rand::RngCore;
use shellmind_core::paths::write_restricted_file;
use shellmind_core::{Result, VisionError, read_regular_file_bounded};
use subtle::ConstantTimeEq;

/// Security configuration for the local HTTP/SSE MCP server.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub bearer_token: String,
    pub allowed_hosts: Vec<String>,
}

impl AuthConfig {
    /// Loads or creates a 256-bit hex bearer token at `token_path` (`0600` on Unix)
    /// and parses optional `SHELLMIND_VISION_ALLOWED_HOSTS` (rejecting wildcards).
    /// Should only be called by the singleton daemon while holding the startup lock.
    pub fn load_or_create(token_path: &Path) -> Result<Self> {
        let token = load_or_create_token(token_path)?;
        let allowed_hosts = build_allowed_hosts(
            std::env::var("SHELLMIND_VISION_ALLOWED_HOSTS")
                .ok()
                .as_deref(),
        )?;
        Ok(Self {
            bearer_token: token,
            allowed_hosts,
        })
    }

    /// Loads an existing bearer token from `token_path` without ever minting or overwriting it.
    /// Used by `stdio` proxies and CLI status probes so clients never race with daemon token
    /// creation or silently diverge from the running daemon's secret.
    pub fn load_existing(token_path: &Path) -> Result<Self> {
        let bytes = read_regular_file_bounded(token_path, 4096).map_err(|e| {
            VisionError::NotFound(format!(
                "failed to read daemon auth token at {}: {e}",
                token_path.display()
            ))
        })?;
        let token = String::from_utf8(bytes)
            .map_err(|_| {
                VisionError::InvalidInput("daemon auth token file contains invalid UTF-8".into())
            })?
            .trim()
            .to_string();
        if token.len() < 32 {
            return Err(VisionError::InvalidInput(format!(
                "daemon auth token at {} is empty or truncated; restart daemon",
                token_path.display()
            )));
        }
        let allowed_hosts = build_allowed_hosts(
            std::env::var("SHELLMIND_VISION_ALLOWED_HOSTS")
                .ok()
                .as_deref(),
        )?;
        Ok(Self {
            bearer_token: token,
            allowed_hosts,
        })
    }

    /// Creates an in-memory `AuthConfig` with a specific token (useful for tests).
    pub fn with_token(token: impl Into<String>) -> Self {
        Self {
            bearer_token: token.into(),
            allowed_hosts: default_allowed_hosts(),
        }
    }

    /// Constant-time comparison of an `Authorization: Bearer <token>` header value.
    /// Matches the `Bearer` auth scheme case-insensitively per RFC 7235 / RFC 6750.
    pub fn verify_bearer_header(&self, header_value: Option<&str>) -> bool {
        let Some(raw) = header_value else {
            return false;
        };
        let trimmed = raw.trim();
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let Some(scheme) = parts.next() else {
            return false;
        };
        let Some(rest) = parts.next() else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return false;
        }
        let provided = rest.trim();
        if provided.is_empty() {
            return false;
        }
        let expected = self.bearer_token.as_bytes();
        let actual = provided.as_bytes();
        expected.len() == actual.len() && bool::from(expected.ct_eq(actual))
    }

    /// Validates the HTTP `Host` header against the strict allowlist (strips port).
    pub fn is_host_allowed(&self, host_header: Option<&str>) -> bool {
        let Some(raw) = host_header else {
            return false;
        };
        let trimmed = raw.trim().to_ascii_lowercase();
        let host_only = strip_host_port(&trimmed);
        self.allowed_hosts.iter().any(|h| h == host_only)
    }
}

fn default_allowed_hosts() -> Vec<String> {
    vec![
        "127.0.0.1".into(),
        "localhost".into(),
        "[::1]".into(),
        "::1".into(),
    ]
}

fn build_allowed_hosts(extra_csv: Option<&str>) -> Result<Vec<String>> {
    let mut hosts = default_allowed_hosts();
    if let Some(csv) = extra_csv {
        for item in csv.split(',') {
            let h = item.trim().to_ascii_lowercase();
            if h.is_empty() {
                continue;
            }
            if h.contains('*') {
                return Err(VisionError::InvalidInput(
                    "wildcards are forbidden in SHELLMIND_VISION_ALLOWED_HOSTS".into(),
                ));
            }
            if !hosts.contains(&h) {
                hosts.push(h);
            }
        }
    }
    Ok(hosts)
}

fn strip_host_port(host: &str) -> &str {
    if let Some(bracketed) = host.strip_prefix('[') {
        if let Some(end) = bracketed.find(']') {
            let rest = &host[end + 2..];
            let rest_ok = rest.is_empty()
                || rest.strip_prefix(':').is_some_and(|port| {
                    !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())
                });
            if rest_ok {
                return &host[..=end + 1];
            }
        }
        return host;
    }
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    }
}

fn load_or_create_token(path: &Path) -> Result<String> {
    if path.exists() {
        let bytes = read_regular_file_bounded(path, 4096)?;
        if let Ok(raw) = String::from_utf8(bytes) {
            let existing = raw.trim().to_string();
            if existing.len() >= 32 {
                return Ok(existing);
            }
        }
    }
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    write_restricted_file(path, hex.as_bytes())?;
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_bearer_and_host_validation() {
        let cfg = AuthConfig::with_token("0123456789abcdef0123456789abcdef");
        assert!(cfg.verify_bearer_header(Some("Bearer 0123456789abcdef0123456789abcdef")));
        assert!(cfg.verify_bearer_header(Some("bearer 0123456789abcdef0123456789abcdef")));
        assert!(cfg.verify_bearer_header(Some("BEARER   0123456789abcdef0123456789abcdef")));
        assert!(!cfg.verify_bearer_header(Some("Basic 0123456789abcdef0123456789abcdef")));
        assert!(!cfg.verify_bearer_header(Some("Bearer wrong")));
        assert!(!cfg.verify_bearer_header(None));

        assert!(cfg.is_host_allowed(Some("127.0.0.1:39200")));
        assert!(cfg.is_host_allowed(Some("localhost:39200")));
        assert!(cfg.is_host_allowed(Some("[::1]:39200")));
        assert!(cfg.is_host_allowed(Some("[::1]")));
        assert!(!cfg.is_host_allowed(Some("[::1]evil.com")));
        assert!(!cfg.is_host_allowed(Some("[::1]:notaport")));
        assert!(!cfg.is_host_allowed(Some("[::1]:")));
        assert!(!cfg.is_host_allowed(Some("evil.com:39200")));
        assert!(!cfg.is_host_allowed(None));
    }

    #[test]
    fn load_existing_fails_without_minting_missing_token() {
        let path = std::env::temp_dir().join(format!("smv-missing-tok-{}", uuid::Uuid::new_v4()));
        assert!(AuthConfig::load_existing(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn rejects_wildcard_allowed_hosts() {
        assert!(build_allowed_hosts(Some("*.example.com")).is_err());
        let ok = build_allowed_hosts(Some("vision.qiranow.com")).unwrap();
        assert!(ok.contains(&"vision.qiranow.com".to_string()));
    }
}
