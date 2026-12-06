# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :---: |
| `1.0.x` | Yes |

## Reporting a Vulnerability

If you discover a security vulnerability in **ShellMind Vision** (such as localhost HTTP/SSE auth bypass, DNS rebinding, password-redaction leakage, allowlist bypass in `launch_app`, or OS input-injection boundary bypass):

1. **Do not** open a public GitHub Issue with exploit details.
2. Report privately via [GitHub Security Advisories](https://github.com/qira-dev/ShellMind-Vision/security/advisories/new).
3. Include reproduction steps, target OS/display server (`wayland`, `x11`, `windows`, `macos`), and `shellmind-vision --version`.

We aim to acknowledge reports within 48 hours and publish a verified fix with a regression test in `crates/shellmind-mcp/tests/security_and_protocol.rs`.

## Verifying Release Provenance & Integrity

Every official release publishes:
- **`SHA256SUMS.txt`** verified automatically by `install.sh` and `install.ps1`.
- **GitHub Artifact Build Provenance Attestations** verifiable via:

```bash
gh attestation verify shellmind-vision-v1.0.1-x86_64-unknown-linux-gnu.tar.gz \
  --repo qira-dev/ShellMind-Vision
```

## Security Architecture

See [docs/security-model.md](docs/security-model.md) for full details on our Zero-Disk-Write RAM pipeline, localhost HTTP/SSE security gates (`Origin` `403`, `Host` `403`, constant-time `Bearer` `401`, `Content-Type` `415`, 16 MiB `413`), `SafetyPolicy` password redaction, RAII `InputGuard`, and OS permission boundaries (Wayland Portal, Windows UIPI, macOS TCC/Secure Input).
