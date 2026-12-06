# Security & Privacy Model

ShellMind Vision operates with direct access to desktop UI trees, pixels, and input devices. Security, privacy, and fail-closed determinism are therefore core architectural invariants rather than afterthoughts.

---

## 1. Zero-Disk-Write Pixel Pipeline
- All live desktop screenshots, cropped regions, and Set-of-Mark `[eN]` overlays are encoded and cached **exclusively in RAM** (bounded LRU cache).
- Live captures are never written to `/tmp`, project workspaces, or log files.

## 2. Hardened Localhost HTTP / SSE Transport (`127.0.0.1:39200`)
When running the singleton daemon (`shellmind-vision up` / `serve`), every HTTP/SSE request passes five strict security gates in `crates/shellmind-mcp/src/http.rs` and `auth.rs`:

| Gate | Enforcement | Rejection Code |
| :--- | :--- | :--- |
| **DNS Rebinding / Host Allowlist** | Rejects requests whose `Host` header is not `127.0.0.1`, `localhost`, or `[::1]` (or explicitly allowlisted non-wildcard hosts). | `403 Forbidden` |
| **CSRF / Browser Origin Guard** | Rejects requests carrying any untrusted browser `Origin` header. | `403 Forbidden` |
| **Constant-Time Bearer Auth** | Compares per-user daemon token (`0600` file in OS state directory) using `subtle::ConstantTimeEq`. | `401 Unauthorized` |
| **Strict Media Type** | Requires `application/json` on `POST /mcp` and `POST /messages`. | `415 Unsupported Media Type` |
| **Bounded Request Body** | Enforces a hard **16 MiB** payload limit to prevent OOM DoS. | `413 Payload Too Large` |

## 3. Password Redaction & Sensitive App Isolation (`SafetyPolicy`)
- **Password Field Masking:** Any Accessibility node marked as a password field (`ATSPI_ROLE_PASSWORD_TEXT`, `UIA IsPassword`, `AXSecureTextField`) has its value unconditionally masked to `••••••••` before snapshot serialization.
- **Blocked Password Managers:** Applications matching sensitive password-manager rules are blocked from observation and automated interaction by default.
- **Allowlisted App Launch:** `launch_app` only launches entries resolved from OS-indexed desktop manifests (`.desktop` on Linux, Start Menu on Windows, `/Applications` on macOS) — never arbitrary shell strings.

## 4. Anti-Stuck-Key RAII `InputGuard`
- Physical keyboard chords and mouse drags acquire an `InputGuard` in `crates/shellmind-core/src/input_guard.rs`.
- If an error, timeout, or panic interrupts an input sequence, `Drop` releases every held modifier key and mouse button in strict **LIFO order**, guaranteeing the user's host desktop is never left with stuck `Ctrl`/`Alt`/`Shift`/`Cmd` keys or held mouse buttons.

## 5. OS-Native Permission & Boundary Guards
| OS | Active Security & Boundary Guards |
| :--- | :--- |
| **Linux** | Wayland XDG RemoteDesktop Portal `restore_token` persisted with `0600` permissions; `org.freedesktop.ScreenSaver.GetActive` probe returns explicit `SCREEN_LOCKED` error; zero `sudo`/root escalation. |
| **Windows** | Compares daemon vs target PID `TOKEN_ELEVATION` before window/input actions and returns explicit `ELEVATION_REQUIRED_UIPI` instead of silently dropping `SendInput` events. |
| **macOS** | Live `CGPreflightScreenCaptureAccess()` and `AXIsProcessTrusted()` TCC probes return `PERMISSION_DENIED_*`; `IsSecureEventInputEnabled()` returns explicit `SECURE_INPUT_ACTIVE` instead of silently losing keystrokes. |

## 6. Supply-Chain & Artifact Integrity
- **Zero External Script Runtimes:** Single static-linked Pure-Rust binary (no Node.js `npm` tree, no Python `pip` environment).
- **Allowlisted OCR Model Downloads:** `crates/shellmind-vision/src/ocr/models.rs` strictly allowlists 124 `tessdata_fast` codes, validates payload size bounds, writes atomically via `.tmp` rename, and persists `.sha256` receipts.
- **Verified Releases:** Every pre-built binary ships with `SHA256SUMS.txt` verified automatically by `install.sh` and `install.ps1`, plus SLSA GitHub Build Provenance Attestations.
