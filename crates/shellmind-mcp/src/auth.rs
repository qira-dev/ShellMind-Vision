use std::fs;
use std::path::Path;

use rand::RngCore;
use shellmind_core::paths::write_restricted_file;
use shellmind_core::{Result, VisionError};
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

    /// Creates an in-memory `AuthConfig` with a specific token (useful for tests).
    pub fn with_token(token: impl Into<String>) -> Self {
        Self {
            bearer_token: token.into(),
            allowed_hosts: default_allowed_hosts(),
        }
    }

    /// Constant-time comparison of an `Authorization: Bearer <token>` header value.
    pub fn verify_bearer_header(&self, header_value: Option<&str>) -> bool {
        let Some(raw) = header_value else {
            return false;
        };
        let Some(provided) = raw.strip_prefix("Bearer ").map(str::trim) else {
            return false;
        };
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
            return &host[..=end + 1];
        }
        return host;
    }
    match host.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    }
}

fn load_or_create_token(path: &Path) -> Result<String> {
    if path.exists() {
        let existing = fs::read_to_string(path)?.trim().to_string();
        if existing.len() >= 32 {
            return Ok(existing);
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
        assert!(!cfg.verify_bearer_header(Some("Bearer wrong")));
        assert!(!cfg.verify_bearer_header(None));

        assert!(cfg.is_host_allowed(Some("127.0.0.1:39200")));
        assert!(cfg.is_host_allowed(Some("localhost:39200")));
        assert!(cfg.is_host_allowed(Some("[::1]:39200")));
        assert!(!cfg.is_host_allowed(Some("evil.com:39200")));
        assert!(!cfg.is_host_allowed(None));
    }

    #[test]
    fn rejects_wildcard_allowed_hosts() {
        assert!(build_allowed_hosts(Some("*.example.com")).is_err());
        let ok = build_allowed_hosts(Some("vision.qiranow.com")).unwrap();
        assert!(ok.contains(&"vision.qiranow.com".to_string()));
    }
}
