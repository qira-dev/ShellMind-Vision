# Security & Privacy Model

ShellMind Vision operates with direct access to desktop UI trees, pixels, and input devices. Security, privacy, and fail-closed determinism are therefore core architectural invariants rather than afterthoughts.

---

## 1. RAM-First Pixel Pipeline
- All live desktop screenshots on X11, Windows, and macOS, cropped regions, and Set-of-Mark `[eN]` overlays are encoded and cached **exclusively in RAM** (bounded LRU cache).
- On Linux Wayland, the XDG Desktop Portal Screenshot API writes a portal-managed temporary file URI; ShellMind Vision immediately reads it into RAM and unlinks the file. No screenshots are ever written to project workspaces or log files.

## 2. Hardened Localhost HTTP / SSE Transport (`127.0.0.1:39200`)
When running the singleton daemon (`shellmind-vision up` / `serve`), every HTTP/SSE request passes strict security gates in `crates/shellmind-mcp/src/http.rs` and `auth.rs`:

| Gate | Enforcement | Rejection Code |
| :--- | :--- | :--- |
| **DNS Rebinding / Host Allowlist** | Requires exactly one `Host` header (duplicate `Host` forbidden) matching `127.0.0.1`, `localhost`, or `[::1]` (or explicitly allowlisted non-wildcard hosts). Non-loopback `--host` binding is refused unless `SHELLMIND_VISION_ALLOW_REMOTE=1`. | `403 Forbidden` |
| **CSRF / Browser Origin Guard** | Rejects requests carrying any untrusted browser `Origin` header. | `403 Forbidden` |
| **Constant-Time Bearer Auth** | Rejects duplicate `Authorization` headers and compares per-user daemon token (atomic `O_EXCL` `0600` file) with RFC 7235 case-insensitive `Bearer` scheme using `subtle::ConstantTimeEq`. | `401 Unauthorized` |
| **Strict Media Type** | Requires `application/json` on `POST /mcp` and `POST /messages`. | `415 Unsupported Media Type` |
| **Bounded Request Body & SSE Backpressure** | Enforces a hard **16 MiB** payload limit (`413`) and non-blocking `try_send` SSE dispatch that evicts stalled readers (`503`). | `413` / `503` |

## 3. Password Redaction & Sensitive App Isolation (`SafetyPolicy`)
- **Recursive & Post-Fusion Password Masking:** Any Accessibility node marked as a password field (`ATSPI_ROLE_PASSWORD_TEXT`, `UIA IsPassword`, `AXSecureTextField`) masks its own value AND all descendant text/label nodes to `••••••••`; post-fusion `redact_snapshot()` also scrubs OCR elements and `ocr_blocks` overlapping password bounding boxes.
- **Global Blocked Password Managers:** Applications matching `SafetyPolicy::blocked_apps` are denied across every observation, capture (`screenshot`, `screenshot_and_ocr`, full-desktop/monitor/region), hardware input (`click`, `drag`, `scroll`, `type_text`, `press_key`), A11y (`deep_a11y_tree`, `a11y_invoke_node`, `act`, `fill`), and window-control tool. Malformed `policy.toml` fails closed at startup.
- **Allowlisted App Launch:** `launch_app` only launches entries resolved from OS-indexed desktop manifests (`.desktop` on Linux, Start Menu on Windows, `/Applications` on macOS) — never arbitrary shell strings.

## 4. Anti-Stuck-Key RAII `InputGuard`
- Physical keyboard chords and mouse drags acquire an `InputGuard` in `crates/shellmind-core/src/input_guard.rs` across X11, Wayland Portal, Win32, and macOS Quartz.
- If an error, timeout, or panic interrupts an input sequence, `Drop` unwinds held modifier keys and mouse buttons in strict interleaved **LIFO order** (each release isolated with `catch_unwind`), guaranteeing the user's host desktop is never left with stuck keys or held mouse buttons.

## 5. OS-Native Permission, File & SVG DoS Guards
| Subsystem | Active Security & Boundary Guards |
| :--- | :--- |
| **Linux** | Wayland XDG RemoteDesktop Portal `restore_token` persisted atomically with `0600` permissions; GNOME + freedesktop `ScreenSaver.GetActive` probe returns `SCREEN_LOCKED`; exact `/proc/{pid}/exe` + `starttime` daemon PID guard; zero `sudo`/root escalation. |
| **Windows** | Dedicated MTA COM threads with RAII `CoUninitialize` & timeouts; RAII GDI guards; `TOKEN_ELEVATION` UIPI guard fails closed on `ERROR_ACCESS_DENIED` (`ELEVATION_REQUIRED_UIPI`). |
| **macOS** | Live `CGPreflightScreenCaptureAccess()`, `AXIsProcessTrusted()`, `CGSessionCopyCurrentDictionary` screen-lock, and `IsSecureEventInputEnabled()` (`SECURE_INPUT_ACTIVE`) guards enforced across all capture and `CGEvent` injectors. |
| **File & SVG Hardening** | Single-open `fstat` regular-file bounded reader (`read_regular_file_bounded`, blocking `/dev/zero` & symlink TOCTOU); `image::Limits` (`16384×16384`, `256 MiB`); pre-parse XML nesting guard (`MAX_SVG_DEPTH = 128`) and 100% iterative `<use>` DAG expansion cap (`100_000`). |

## 6. Supply-Chain & Artifact Integrity
- **Zero External Script Runtimes:** Single static-linked Pure-Rust binary (no Node.js `npm` tree, no Python `pip` environment).
- **124 Pinned SHA-256 OCR Models:** `crates/shellmind-vision/src/ocr/models.rs` embeds compile-time pinned SHA-256 digests for all 124 `tessdata_fast` 4.1.0 models (123 languages + `osd`), enforces 64 MiB/256 MiB download caps, serializes installs via cross-process `.install.lock`, verifies on-disk hashes before reusing cached models, and writes atomically via unique temp files + `sync_all()`.
- **Verified Releases & Supply Chain:** Every CI run enforces `cargo-deny` and `cargo-audit`; every release ships with `SHA256SUMS.txt` (verified automatically by `install.sh` and `install.ps1`), a CycloneDX SBOM (`*.cdx.json`), SLSA GitHub Build Provenance Attestations (`gh attestation verify`), and optional secret-gated Apple Developer ID notarization.
- **Human-in-the-Loop Failsafes & Audit Trail:** `shellmind-vision pause` / `resume` provides an instant kill-switch for all mutating tools; `SafetyPolicy` enforces configurable input rate limits (`max_actions_per_sec`, `max_batch_steps`), OS desktop-shell close protection, `blocked_key_chords`, concealed password-manager clipboard marker detection across all 3 OSes, and a daily-rotating `0600` redacted `audit-YYYY-MM-DD.jsonl` log (never logging typed secrets or raw pixels).
