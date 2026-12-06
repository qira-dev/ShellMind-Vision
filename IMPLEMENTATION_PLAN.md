# ShellMind Vision — Granular Implementation Plan

> **Workspace Root:** `.` (8-crate Pure-Rust Cargo workspace)
> **Toolchain:** Rust 2024 Edition (`rustc >= 1.92`)
> **Discipline:** Every milestone is verified by automated tests, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and real end-to-end execution before proceeding to the next sprint.

---

## 1. Core Crate Dependency Selection (Vetted, Production-Grade Crates)

| Purpose | Selected Crates | Why |
| :--- | :--- | :--- |
| **Async Runtime & Concurrency** | `tokio` (`rt-multi-thread`, `macros`, `sync`, `time`, `io-std`, `net`, `signal`, `process`) | Unified single-process daemon runtime across all 3 OSes |
| **HTTP / SSE / Streamable MCP** | `axum`, `tower`, `hyper`, `tokio-stream`, `futures-core` | Battle-tested HTTP/1.1+SSE server with graceful shutdown & body limits |
| **Serialization & Schema Gen** | `serde`, `serde_json`, `schemars`, `serde_yaml`, `toml` | Auto-generates strict MCP `inputSchema` from Rust types (zero drift) |
| **Image & Hashing** | `image` (`png`, `jpeg`, `webp`, `bmp`, `tiff`), `sha2`, `base64`, `ab_glyph`/`imageproc` (for SoM tags) | Pure-Rust RAM image decode/encode/annotate |
| **SVG Structural Engine** | `roxmltree`, `kurbo` | True XML 1.0 compliance + mathematically exact cubic/quadratic/arc path bounding boxes |
| **ONNX Neural OCR & Icons** | `ort` (`load-dynamic`), `ndarray` | Hardware-agnostic fast PP-OCRv5/v6 + lightweight UI icon detection without bloating core binary size |
| **Linux Native Backend** | `atspi`, `zbus`, `ashpd`, `wayland-client` (`ext-image-copy-capture` / `wlr-screencopy`), `reis` (`libei`), `x11rb`, `libloading` (optional PipeWire `dlopen`), `freedesktop-desktop-entry` | 100% Pure-Rust Linux stack with zero distro C-ABI coupling (no Python, no vendored binary, no hard `libpipewire.so` link) |
| **Windows Native Backend** | `windows` (Win32 + WinRT `Graphics::Capture`, `Media::Ocr`, `UI::UIAutomation`, `SendInput`, `DwmApi`, `Security` token elevation), `uiautomation` | Official Microsoft Rust projections for zero-overhead COM & WinRT |
| **macOS Native Backend** | `objc2`, `objc2-foundation`, `objc2-app-kit`, `objc2-vision`, `objc2-screen-capture-kit`, `core-graphics`, `core-foundation`, `accessibility-sys` | Direct Apple frameworks (`ScreenCaptureKit`, `AXUIElement`, `CGEvent`, `Vision`) |
| **Paths, Clipboard, Locking & CLI** | `directories`, `arboard`, `fs2`, `sysinfo`, `clap`, `tracing`, `tracing-subscriber`, `tracing-appender`, `thiserror`, `uuid`, `subtle`, `reqwest` (`rustls-tls`) | OS-standard paths (XDG/AppData/Library), rotating logs, clipboard, constant-time token compare, TLS without OpenSSL pain |

---

## 2. Sprint-by-Sprint Execution Plan

### Sprint 1 — Workspace Scaffolding & `shellmind-core` (Phase 0)
1. **Create Workspace & Lint Baseline:**
   - Root `Cargo.toml` with `[workspace.package]`, `[workspace.dependencies]`, and strict `[workspace.lints.clippy]`.
   - Create all 8 crate skeletons under `crates/`.
   - Create `.gitignore`, `rustfmt.toml`, and `.github/workflows/ci.yml` (3-OS matrix: Linux, Windows, macOS).
2. **Implement `shellmind-core` Modules:**
   - `paths.rs`: OS-standard runtime/state/logs/cache/config paths via `directories` (zero files written inside the source repo).
   - `error.rs`: `VisionError` enum + canonical `ErrorCode` (`PERMISSION_DENIED_ACCESSIBILITY`, `PERMISSION_DENIED_SCREEN_RECORDING`, `ELEVATION_REQUIRED_UIPI`, `SECURE_INPUT_ACTIVE`, `SCREEN_LOCKED`, `WINDOW_NOT_FOUND`, `STALE_ELEMENT_REF`, `OCR_ENGINE_FAILED`, `ACTION_TIMEOUT_UNKNOWN_STATE`, `LAUNCH_REFUSED_NOT_ALLOWLISTED`, `PAYLOAD_TOO_LARGE`, `INVALID_COORDINATES`).
   - `coords.rs`: `LogicalPoint`, `LogicalRect`, `PhysicalPoint`, `PhysicalRect`, `CaptureTransform`, `MonitorInfo`, and bidirectional transforms with negative-origin and fractional-DPI tests.
   - `model.rs`: `WindowInfo`, `A11yNode`, `OcrWord`, `OcrBlock`, `VisualBox`, `UiElement`, `UiSnapshot`, `CompactSnapshot` (token-budgeted YAML/JSON formatter with viewport-visible interactive pruning).
   - `refs.rs`: `RefRegistry` (maps `@e1..@eN` to `UiElement` + native handle + verification fingerprint, LRU capped at 16 snapshots).
   - `input_guard.rs`: RAII `InputGuard` tracking pressed mouse buttons and modifier keys so errors/timeouts/panics always release held inputs cleanly.
   - `diff.rs`: `compute_ui_diff(prev, curr)` producing added/removed/changed elements & text deltas.
   - `policy.rs`: `SafetyPolicy` (password-field redaction, host browser isolation rules, app denylist, action rate/size limits).
   - `cache.rs`: Bounded SHA-256 `FrameCache` & `FileOcrCache` keyed by `(content_hash, lang_set, engine_tier, transform)`.
3. **Implement `shellmind-platform` Traits + `MockPlatformBackend`:**
   - All 8 traits (`MonitorProvider`, `WindowManager`, `ScreenCapturer`, `AccessibilityProvider`, `InputInjector`, `AppLauncher`, `ClipboardProvider`, `NativeOcrEngine`).
   - Full `MockPlatformBackend` simulating 2 monitors (1x + 1.5x HiDPI with negative left monitor), 3 windows, A11y tree, and synthetic PNG frames.
4. **Verification Gate:** `cargo test -p shellmind-core -p shellmind-platform` passes 100% including HiDPI, `InputGuard`, token-budget pruning, & diff property tests.

---

### Sprint 2 — Hardened Native MCP Server & CLI (`shellmind-mcp` + `shellmind-cli`) (Phase 1)
1. **Implement `shellmind-mcp`:**
   - `protocol.rs`: JSON-RPC 2.0 single & batch dispatcher, MCP `2025-11-25` & `2024-11-05` negotiation, `tools/list`, `tools/call` (with `deep_atspi_tree`/`atspi_invoke_node` backward-compatible aliases), `resources/list`, `resources/read`, `ping`.
   - `schemas.rs`: Strictly typed Rust input/output structs for all 32 tools deriving `Deserialize` + `JsonSchema` (`schemars`).
   - `handlers.rs`: Unified tool router connecting MCP calls to `PlatformBackend`, `VisionEngine`, `RefRegistry`, `WaitEngine`, and `SafetyPolicy`.
   - `auth.rs`: `0600` (Unix) / user-DACL (Windows) 256-bit token manager + `subtle::ConstantTimeEq` bearer verification + `Host` allowlist + `Origin` rejection + `Content-Type` validation.
   - `http.rs`: `axum` server with `/health` (static, returns `{ ok, pid, version, binary_sha256, os, arch }`), `/mcp` (Streamable HTTP + `Mcp-Session-Id` UUID tracking), `/sse` + `/messages` (64-stream cap, 25s heartbeat, 404 on unknown session), 16 MiB body cap returning `413`.
   - `stdio.rs`: Concurrent non-blocking `tokio::io::stdin/stdout` proxy that auto-connects to singleton daemon (auto-restarting stale daemons when `binary_sha256` differs), persists `Mcp-Session-Id`, never double-executes mutating actions on mid-flight errors.
2. **Implement `shellmind-cli`:**
   - Subcommands: `up`, `down`, `restart`, `status`, `doctor`, `stdio`, `serve`, `lang`, `engine`, `install-plugin`, `bench`.
   - Cross-OS singleton lock (`flock` with `O_CLOEXEC` / Windows Named Mutex) + `/health` startup polling + PID executable verification + rotating file logger.
3. **Verification Gate:** Integration test spawns real HTTP daemon on an ephemeral port using `MockPlatformBackend`, runs security audit tests (`Origin 403`, `Host 403`, `NoAuth 401`, `text/plain 415`, `>16MiB 413`, unknown SSE session `404`), concurrent `stdio` race tests, version-skew restart check, and validates all 32 tool schemas have non-empty typed definitions.

---

### Sprint 3 — Vision, SVG, OCR & Tri-Layer Fusion (`shellmind-vision`) (Phase 2)
1. **Implement `svg.rs` (`roxmltree` + `kurbo`):**
   - Full affine transform stack (`translate`, `scale`, `rotate`, `skewX`, `skewY`, `matrix`).
   - `<defs>`, `<symbol viewBox>`, `<use href/xlink:href>`, `<text>`/`<tspan dx/dy>`, mixed text, CDATA, XML entities, quoted `>`.
   - Exact `kurbo::BezPath::from_svg` bounding boxes for every SVG path command.
   - Both `user_bbox` and `viewBox`→viewport-scaled `viewport_bbox`.
2. **Implement `preprocess.rs` & `contour.rs`:**
   - Support PNG, JPEG, WebP, BMP, TIFF from RAM or bounded regular files (<= 64 MiB).
   - Rec.709 luminance + saturation-aware contrast channel (so blue/red UI text never disappears) + 3x3 unsharp mask + crop-local adaptive polarity.
   - Pure-Rust fast UI/icon contour detector.
3. **Implement `ocr/` (3-Tier Script-Aware Hybrid Router):**
   - `router.rs`: Queries `native_ocr.supported_languages()` before routing; selects `OS-Native (only if script covered) -> ONNX PP-OCR -> Tesseract` with `ocr_engine` override.
   - `onnx_ppocr.rs`: Dynamically loaded `ort` (`load-dynamic`) PP-OCRv5/v6 detection (DBNet) + recognition (SVTR/CRNN) pipeline producing exact word & line boxes.
   - `tesseract.rs`: Safe fallback with explicit `OCR_ENGINE_FAILED` reporting, `text_raw` preservation, opt-in `optimize_for_cli_paths`, and bounded 2-core wave pool.
   - `models.rs`: `ensure_language` & `engine install onnx` downloader with strict allowlist, pinned manifest with **SHA-256 verification**, atomic `.tmp` rename, and live cache invalidation.
4. **Implement `som.rs` & `fusion.rs`:**
   - Set-of-Mark (`[e1]`, `[e2]`) crisp RAM overlay renderer.
   - Tri-Layer Fusion algorithm (A11y + OCR + Visual Icons in canonical `LogicalRect` space) with word-span match targeting and confidence scoring.
5. **Verification Gate:** Build a 50-fixture golden test suite under `tests/fixtures/` (SVG edge cases, WebP/BMP/PNG, dark mode, colored buttons, multi-word click center, Bengali + English + Japanese, dense terminal) and assert 100% pass.

---

### Sprint 4 — Pure-Rust Linux Backend (`shellmind-platform-linux`) (Phase 3)
1. **Display & Session Discovery:** Detect Wayland vs X11, compositor (`GNOME`, `KDE`, `Hyprland`, `Sway`, `Other`), `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`, `/tmp/.X11-unix/X*`, and `ScreenSaver.GetActive` (`SCREEN_LOCKED`) without hardcoded defaults.
2. **Capture Backend:**
   - Primary Wayland: pure-Rust `wayland-client` (`ext-image-copy-capture` / `wlr-screencopy`) + `ashpd` Portal Screenshot + optional `dlopen` PipeWire stream with persisted `restore_token` (`0600`) and auto-reconnect on screen unlock.
   - X11: `x11rb` `GetImage`/MIT-SHM + RandR monitor topology (`ListMonitors`, scale factors).
3. **Accessibility Backend (`atspi` + `zbus`):**
   - Sets `org.a11y.Status.IsEnabled = true` for Electron/Chromium/GTK discovery.
   - Direct Rust D-Bus walker with `500ms` per-call timeout, configurable total deadline, `timed_out`/`truncated` metadata, password-role masking.
   - Direct `invoke_node` (`ActionProxy`, `EditableTextProxy`, `ValueProxy`, `SelectionProxy`) with stale-node verification (`expect_name`/`expect_role`).
4. **Input & Window Management:**
   - Wayland `reis` (`libei`) via RemoteDesktop Portal + X11 `x11rb` XTest + Unicode typing + `InputGuard`.
   - Multi-compositor WM module: `gnome.rs`, `kwin.rs`, `hyprland.rs`, `sway.rs`, `x11_ewmh.rs`.
   - Allowlisted `.desktop` + Flatpak + Snap app launcher + `arboard` clipboard.
5. **Verification Gate:** Live E2E test suite on host GNOME Wayland + headless CI Xvfb (`list_monitors`, `list_windows`, `observe_ui`, silent `act`/`fill`, `screenshot_and_ocr`, HiDPI click verification).

---

### Sprint 5 — Pure-Rust Windows Backend (`shellmind-platform-windows`) (Phase 4)
1. **DPI & Monitor Topology:** `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`, `EnumDisplayMonitors`, `GetDpiForMonitor` -> exact logical/physical mapping.
2. **Capture Backend:** `Windows.Graphics.Capture` (per-monitor & per-HWND) + DXGI Desktop Duplication + `PrintWindow(PW_RENDERFULLCONTENT)` for occluded background windows (100% RAM).
3. **Accessibility Backend (Dedicated COM MTA Worker Thread):**
   - Batched `IUIAutomationCacheRequest` tree walker with depth/node/time caps, automatic Chromium/Electron `WM_GETOBJECT` activation, and partial return.
   - Pattern invoker: `InvokePattern`, `ValuePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ScrollPattern`, `WindowPattern` — full background window control without moving the cursor.
4. **Input, UIPI Guard, Native OCR, Launcher & Clipboard:**
   - `SendInput` (`MOUSEINPUT` + `KEYBDINPUT` with `KEYEVENTF_UNICODE`) + `InputGuard` + target PID `TOKEN_ELEVATION` check (`ELEVATION_REQUIRED_UIPI`).
   - WinRT `Windows.Media.Ocr.OcrEngine` adapter implementing `NativeOcrEngine` with script-availability reporting.
   - Allowlisted Start Menu `.lnk` + UWP AUMID launcher + Win32 clipboard (text + DIB/PNG).
5. **Verification Gate:** GitHub Actions `windows-latest` automated E2E suite launching Notepad/Calc, performing background UIA `fill` + `act`, WGC capture, WinRT OCR, Unicode typing, and validating zero PowerShell processes spawned.

---

### Sprint 6 — Pure-Rust macOS Backend (`shellmind-platform-macos`) (Phase 5)
1. **Permissions & Monitor Topology:** Live `AXIsProcessTrusted`, `CGPreflightScreenCaptureAccess`, and `IsSecureEventInputEnabled()` probes; `NSScreen` / `CGDisplayBounds` + `backingScaleFactor` Retina mapping.
2. **Capture Backend (`ScreenCaptureKit`):** `SCShareableContent` + `SCScreenshotManager` (`IOSurface` → RAM RGBA buffer) supporting full display and occluded single windows with zero `/tmp` disk writes.
3. **Accessibility Backend (`AXUIElement`):**
   - Automatically enables **`AXManualAccessibility = true`** & **`AXEnhancedUserInterface = true`** on Electron/Chromium/Browser apps.
   - Batched `AXUIElementCopyMultipleAttributeValues` walker with deadline, depth/node caps, and partial return.
   - Silent actions (`AXPress`, `AXSetValue`, `AXConfirm`, `AXCancel`, `AXRaise`, `AXShowMenu`) working on background windows.
4. **Input, Native OCR, Launcher & Clipboard:**
   - `CGEvent` mouse/keyboard/smooth-scroll + `CGEventKeyboardSetUnicodeString` + `Mod+` → `Cmd+` key translation + `InputGuard` + `SECURE_INPUT_ACTIVE` guard.
   - Apple Vision `VNRecognizeTextRequest` adapter implementing `NativeOcrEngine` with script-availability reporting (Neural Engine accelerated).
   - `NSWorkspace` allowlisted bundle launcher + `NSPasteboard` clipboard (text + PNG).
5. **Verification Gate:** GitHub Actions `macos-latest` (`arm64` + `x86_64`) build, unit tests, Apple Vision OCR golden fixture tests, and TCC diagnostic tests.

---

### Sprint 7 — Agent Superpowers, Plugin Packaging & 6-Target Releases (Phase 6)
1. **Agent Superpowers:**
   - `wait_for` adaptive watcher (A11y events where available + fast frame-hash/OCR diff polling with backoff).
   - `batch_actions` transactional macro executor with automatic post-step diff.
   - `Set-of-Mark` annotated canvas workflow + optional ONNX UI icon detector download.
2. **Plugin & Host Integration:**
   - `shellmind-vision install-plugin` auto-configures Claude Code (`.claude-plugin/plugin.json` + `.mcp.json`), Antigravity, Cursor, Windsurf, Zed, and Codex.
   - Updated OS-agnostic `SKILL.md` & `RULE.md` documenting `@eN` semantic workflow, Gate 0 language onboarding, background mode, and browser isolation.
3. **Release Automation & Benchmarks:**
   - Thin bootstrap installers (`install.sh` for Linux/macOS, `install.ps1` for Windows) that fetch the pinned version's pre-built binary + verify `SHA256SUMS` — zero Node.js, zero Cargo needed on end-user machines!
   - `shellmind-vision bench` measuring latency, memory, accuracy, and token savings across all 3 OSes.

---

### Sprint 8 — Universal Plugin Packaging & Bulletproof Gate 0 Language System (Phase 7)
1. **Gate 0 Language Engine (`shellmind-core` + `shellmind-vision` + `shellmind-mcp` + `shellmind-cli`):**
   - Add `AppPaths::active_languages_file()` (`state_dir/active_languages.json`).
   - Add `resolve_effective_languages(models_dir, state_dir, requested)` in `shellmind-vision/src/ocr/models.rs`:
     - Default = `["eng"]` when nothing extra is installed/configured.
     - Automatically activates newly provisioned secondary languages (e.g. `["ben", "eng"]`, capped at `<= 3` models) when `requested` is empty or `["auto"]`.
     - Ensures companion `eng.traineddata` is present in `models_dir` whenever a non-English model is downloaded (copying from system tessdata if available, else downloading) so `TESSDATA_PREFIX=models_dir` never fails on `ben+eng`.
   - Harden `TesseractFallback` to set `TESSDATA_PREFIX=models_dir` only when every requested language's `.traineddata` (`>= 10_000` bytes) is present in `models_dir`.
   - Upgrade `EnsureLanguageArgs` in `shellmind-mcp/src/schemas.rs` to accept BOTH legacy `language: Option<String>` (`"list"`, `"status"`, `"ben"`, `"ben+eng"`, `"all"`) and `languages: Vec<String>`, `list_only: bool`, `set_active: Option<bool>`.
   - Wire `resolve_effective_languages` into `observe_ui`, `screenshot_and_ocr`, `inspect_image_ocr`, and `find_text_in_image` inside `shellmind-mcp/src/handlers.rs`.
   - Upgrade `shellmind-vision lang` CLI to support `lang list`, `lang add <codes|all>`, `lang active`, `lang --list`, `lang --catalog`.
2. **Root-Level Universal Plugin & Embedded Skills/Rules:**
   - Create root `.claude-plugin/plugin.json`, `.mcp.json`, `SKILL.md`, `RULE.md`, `rules/AGENTS.md`, `skills/shellmind-vision/SKILL.md`, `skills/vision-control/SKILL.md`, `skills/vision-inspect/SKILL.md`.
   - Sync `plugins/claude-plugin/`, `plugins/antigravity/`, and `plugins/manifests/` (all using singleton `stdio` proxy).
   - Embed skills & rules via `include_str!` inside `shellmind-cli` and upgrade `install-plugin` with **real official host paths** + **non-destructive atomic JSON/TOML merging** for Antigravity, Claude Code, Cursor, Windsurf, Zed, and Codex!
   - Update `install.sh` & `install.ps1` to pre-warm default `eng` (Linux), start the daemon, run `doctor`, and print exact plugin setup instructions.
3. **Verification Gate:**
   - Unit tests for Gate 0 auto-combo (`eng` default -> `ben` adds `ben+eng` -> `all` caps `<= 3` -> `eng` resets -> legacy `language` string parsing -> `TESSDATA_PREFIX` partial dir guard).
   - Unit tests for non-destructive JSON/TOML merge & full plugin file layout generation in isolated temp directories for all 6 hosts.
   - `cargo fmt --all -- --check`, `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, release binary build (`< 20 MB`), and live `lang`/`install-plugin --dry-run`/`stdio` smoke tests.

---

## 3. Zero-Shortcut Engineering Rules (Mandatory for Every Commit)

1. **No Stubbed OS Features:** Every tool in `tools/list` must have full typed `schemars` definitions and real native execution on Linux, Windows, and macOS.
2. **No Silent Failures:** Never swallow OS errors, OCR crashes, UIPI elevation denials, macOS Secure Input blocks, screen locks, or TCC/Portal permission denials into `ok: true` with empty lists.
3. **No Subprocess Hacks on Hot Paths:** Zero `powershell.exe`, `osascript`, `swift -e`, `screencapture`, or `python3` spawning during live desktop operations.
4. **No Untyped Coordinates:** Every geometry calculation goes through `shellmind-core::coords` (`LogicalRect` ↔ `PhysicalRect` ↔ `WindowRect`).
5. **No Fragile Distro C-ABI Linking:** Core binary must stay `< 20 MB` and portable across Linux distros (`load-dynamic` for optional ONNX runtime, pure-Rust Wayland/Portal D-Bus before optional `dlopen` PipeWire).
6. **CI Must Stay Green Across All 3 OSes:** Every sprint ends with `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and live smoke verification passing.
