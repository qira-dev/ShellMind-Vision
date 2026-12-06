# ShellMind Vision — Engineering Roadmap

> **Goal:** Deliver a category-defining, 100% Pure-Rust, zero-shortcut AI Agent Desktop Vision & Automation MCP Platform with **full feature and performance parity across Linux, Windows, and macOS**.

---

## Target Performance & Reliability SLOs (All 3 Operating Systems)

| Metric | Target SLO | Measurement |
| :--- | :--- | :--- |
| **Daemon Cold Start** | `< 80 ms` | Binary spawn to `/health` HTTP 200 |
| **Daemon Idle RAM** | `< 35 MB` RSS | Idle with cached monitor topology |
| **Full UI Observation (`observe_ui` — A11y only)** | `< 80 ms` | Window A11y walk + `@eN` Ref compaction |
| **Full UI Observation (`observe_ui` — RAM Capture + Native OCR + Fusion)** | `< 250 ms` (macOS/Win), `< 400 ms` (Linux ONNX CPU) | End-to-end 1080p/1440p frame |
| **Warm Frame Cache Hit** | `< 3 ms` | Identical frame SHA-256 hash |
| **SVG Parse (`inspect_svg`, 1000 elements)** | `< 15 ms` | `roxmltree` + `kurbo` exact geometry |
| **Silent Background Action (`act` via UIA/AX/AT-SPI)** | `< 25 ms` | Without moving physical mouse cursor |
| **Multi-Agent Concurrency** | `16` concurrent MCP clients | Zero deadlocks, zero EADDRINUSE races, bounded queues |
| **Core Binary Footprint (per OS)** | `< 20 MB` | Zero bundled `libonnxruntime` (loaded dynamically on demand via `ort` `load-dynamic`) |

---

## Phased Delivery Roadmap

### Phase 0 — Workspace Foundation, Core Contracts & Security Harness
**Objective:** Establish the 100% Pure-Rust multi-crate workspace, compile-time typed domain models, coordinate math, mock backend, and CI validation before writing any OS-specific code.
- **Deliverables:**
  - Cargo workspace (`crates/shellmind-{core,platform,platform-linux,platform-windows,platform-macos,vision,mcp,cli}`).
  - Typed `LogicalPoint` / `PhysicalPoint` / `CaptureTransform` HiDPI coordinate algebra with exhaustive property tests (including 125%/150%/200% scaling & negative multi-monitor coordinates).
  - `RefRegistry` (`@e1..@eN` TTL + snapshot versioning), `UiDeltaDiff` engine, `SafetyPolicy` (password masking + app denylist + host browser isolation).
  - `MockPlatformBackend` enabling deterministic unit & integration tests on any OS without a display server.
  - Strict GitHub Actions CI (`cargo fmt`, `cargo clippy -D warnings`, `cargo test` on `ubuntu-latest`, `windows-latest`, `macos-latest`).
- **Exit Gate:** All 3 OS CI runners compile the workspace cleanly and pass 100% of core coordinate, diff, policy, and mock-backend tests.

---

### Phase 1 — Native MCP Server, Hardened Daemon & CLI (`shellmind-mcp` + `shellmind-cli`)
**Objective:** Replace Node.js `server.mjs`, `mcp-stdio.mjs`, `shellmind-vision` bash script, and `shellmind-vision.cmd` with a single native Rust binary.
- **Deliverables:**
  - Full MCP 2025-11-25 & 2024-11-05 JSON-RPC engine supporting `stdio`, Streamable HTTP (`/mcp`), and SSE (`/sse` + `/messages`).
  - Auto-generated JSON Schemas (`schemars`) for all 32 tools — guaranteed identical schemas on Linux, Windows, and macOS.
  - Built-in security guard (`127.0.0.1` bind, `Host` allowlist, `Origin` block `403`, `Content-Type` `415`, constant-time `Bearer` token `401`, 16 MiB `413` body guard, per-session UUID `Mcp-Session-Id`, SSE cap 64 + 25s heartbeat).
  - Native daemon lifecycle CLI (`up`, `down`, `restart`, `status`, `doctor`, `stdio`, `serve`, `lang`, `install-plugin`) using OS advisory locks (`O_CLOEXEC` / Windows Named Mutex) and executable-verified PID files.
  - MCP Resources (`vision://monitors`, `vision://windows`, `vision://focused`, `vision://snapshot/latest`, `vision://capabilities`).
- **Exit Gate:** 10 concurrent `shellmind-vision stdio` clients cold-starting simultaneously elect exactly 1 daemon with zero race errors; security pen-test suite passes 100% (CORS/Origin/Host/Auth/413/Batch-RPC).

---

### Phase 2 — Deterministic Vision, SVG Engine & Tri-Layer Fusion (`shellmind-vision`)
**Objective:** Build the OS-agnostic Pure-Rust vision, OCR routing, SVG structural parsing, and Tri-Layer Fusion engine.
- **Deliverables:**
  - **SVG Engine (`roxmltree` + `kurbo`):** Full XML 1.0, all transforms (`translate`/`scale`/`rotate`/`skewX`/`skewY`/`matrix`), exact path extrema (`M/L/H/V/C/S/Q/T/A/Z`), `<defs>`/`<symbol>`/`<use>`, `<tspan dx/dy>`, CDATA, numeric entities, and `viewBox` → viewport pixel mapping.
  - **Image Preprocessing & Formats:** Full PNG, JPEG, WebP, BMP, TIFF decoding in RAM; Rec.709 / saturation-preserving preprocessing + 3x3 unsharp mask + crop-local adaptive polarity (no destructive global dark-mode inversion).
  - **Hybrid OCR Router (Script-Aware):** Pluggable `OcrEngine` trait with `ocr_engine: "auto" | "native" | "onnx" | "tesseract"`:
    1. OS-Native OCR adapter hook (routed **only** when `supported_languages()` covers all requested scripts — never drops Bengali/Hindi/Indic silently!)
    2. Dynamically loaded ONNX Runtime (`ort` `load-dynamic`) **PP-OCRv5/v6** (detection + recognition + word-level bounding boxes + angle classifier)
    3. Tesseract fallback with strict error reporting (`OCR_ENGINE_FAILED`) and 123+ SHA-256-verified on-demand models (`ensure_language`)
  - **Visual UI/Icon Detector + Set-of-Mark Renderer:** Pure-Rust fast UI component segmenter + optional lightweight ONNX icon detector + RAM-rendered `[e1]`, `[e2]` numbered overlay generator.
  - **Tri-Layer Fusion Engine:** Merges Accessibility + OCR + Visual Icons in canonical `LogicalRect` space with word-span click targeting and token-budgeted YAML/JSON serialization.
- **Exit Gate:** Golden fixture test suite (50+ PNG/WebP/BMP/SVG/HiDPI/dark-mode/Bengali/CJK/code/dense-UI images) achieves `>= 98%` exact coordinate & text pass rate with zero silent failures.

---

### Phase 3 — First-Class Linux Native Backend (`shellmind-platform-linux`)
**Objective:** Eliminate the closed vendored `computer-use-linux` binary and Python `atspi_helper.py` completely with 100% Pure-Rust Linux drivers supporting every major desktop environment.
- **Deliverables:**
  - **Capture (Zero Distro ABI Traps):** Pure-Rust Wayland `ext-image-copy-capture` / `wlr-screencopy` + XDG Desktop Portal (`ashpd` with persisted `restore_token`, optional `dlopen` PipeWire stream so there is no hard `libpipewire.so` ABI break) + X11 MIT-SHM (`x11rb`).
  - **Accessibility:** Pure-Rust `atspi` + `zbus` direct D-Bus walker & invoker with `org.a11y.Status.IsEnabled` activation for Electron/Chromium, `500ms` per-call timeout, walk deadline, partial-tree flags (`timed_out`, `truncated`), and stale-node verification.
  - **Input & Guards:** Pure-Rust `reis` (`libei`) via RemoteDesktop Portal on Wayland + `x11rb` XTest on X11 + full Unicode text injection (Bengali/CJK/Emoji) + `InputGuard` stuck-key release + screen-lock detection (`SCREEN_LOCKED`).
  - **Multi-Compositor Window Manager:** Native adapters for GNOME Shell, KDE KWin, Hyprland IPC, Sway IPC, and X11 EWMH — zero lock-in to GNOME only.
  - **Launcher & Clipboard:** XDG `.desktop` + Flatpak + Snap allowlisted launcher + Wayland/X11 clipboard (text + image).
- **Exit Gate:** Full E2E verification on GNOME Wayland, X11 (Xvfb in CI), and non-GNOME Wayland (Hyprland/KDE) covering capture, A11y tree, silent D-Bus click/fill, Unicode typing, and HiDPI 150% click accuracy.

---

### Phase 4 — First-Class Windows Native Backend (`shellmind-platform-windows`)
**Objective:** Achieve 100% Linux-level parity (and superior speed) on Windows 10 & Windows 11 with zero PowerShell spawning.
- **Deliverables:**
  - **Capture:** `Windows.Graphics.Capture` (WGC) for monitor & single-window capture + DXGI Desktop Duplication + `PrintWindow(PW_RENDERFULLCONTENT)` for occluded background windows (100% RAM).
  - **Accessibility:** Pure-Rust COM UIA worker thread with `CacheRequest` batching, automatic Electron/Chromium `WM_GETOBJECT` activation, and full pattern execution (`InvokePattern`, `ValuePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ScrollPattern`, `WindowPattern`) — true silent background window automation!
  - **Input, UIPI & HiDPI:** Per-Monitor DPI Awareness v2 (`SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`), `SendInput` with `KEYEVENTF_UNICODE` (lossless Bengali/CJK/Emoji), exact `DWMWA_EXTENDED_FRAME_BOUNDS` window geometry, `InputGuard` release, and explicit `ELEVATION_REQUIRED_UIPI` detection when targeting admin windows.
  - **Native OS OCR:** WinRT `Windows.Media.Ocr.OcrEngine` integration (hardware-accelerated, sub-60ms, automatic script-aware fallback to ONNX PP-OCR / Tesseract for languages not installed in Windows).
  - **Launcher & Clipboard:** Start Menu `.lnk` + UWP AUMID allowlisted launcher + Win32 text/image clipboard.
- **Exit Gate:** Full automated E2E suite passing on GitHub Actions `windows-latest` (launching Notepad/Calc/Edge, background UIA `fill` + `act`, WGC capture, WinRT OCR, Unicode input, and HiDPI bounds check).

---

### Phase 5 — First-Class macOS Native Backend (`shellmind-platform-macos`)
**Objective:** Achieve 100% Linux/Windows-level parity on Apple Silicon (`arm64`) and Intel (`x86_64`) Macs with zero `osascript`/`swift -e`/disk `/tmp` hacks.
- **Deliverables:**
  - **Capture:** Native `ScreenCaptureKit` (`SCShareableContent`, `SCScreenshotManager` / `SCStream` via `IOSurface`) capturing displays and individual (even occluded) windows straight into RAM with exact Retina `backingScaleFactor` metadata.
  - **Accessibility & Electron Activation:** Native `AXUIElement` FFI (`accessibility-sys` / `objc2`) with batched `AXUIElementCopyMultipleAttributeValues`, automatic **`AXManualAccessibility = true`** & **`AXEnhancedUserInterface = true`** activation for Chrome/Electron/VS Code/Slack, deep bounded tree walk, and silent actions (`AXPress`, `AXSetValue`, `AXConfirm`, `AXRaise`, `AXShowMenu`).
  - **Input & Secure-Input Guard:** Native `CGEvent` mouse/keyboard/smooth-scroll injection with `CGEventKeyboardSetUnicodeString` (lossless Unicode), `Mod+` → `Cmd+` key normalization, `InputGuard` release, and `IsSecureEventInputEnabled()` -> `SECURE_INPUT_ACTIVE` detection.
  - **Native OS OCR:** Native **Apple Vision (`VNRecognizeTextRequest`)** running on Apple Neural Engine / Metal (`< 30ms` per frame, script-aware fallback to ONNX PP-OCR / Tesseract for Bengali/Indic).
  - **Permissions, Launcher & Clipboard:** Live TCC diagnostics (`AXIsProcessTrusted`, `CGPreflightScreenCaptureAccess`) inside `doctor`, `NSWorkspace` bundle-ID allowlisted launcher, and `NSPasteboard` text/image clipboard.
- **Exit Gate:** Automated CI build & integration tests passing on `macos-latest` (`arm64` + `x86_64` cross-check), plus TCC permission diagnostics, Apple Vision OCR golden suite, and live macOS app automation E2E.

---

### Phase 6 — Agent Superpowers, Plugin Ecosystem & 6-Target Release Pipeline
**Objective:** Polish the agent-experience layer and ship zero-friction installers & pre-built verified binaries for every major AI IDE/agent host.
- **Deliverables:**
  - **Agent Superpowers:** `wait_for` adaptive event engine, `batch_actions` atomic macro runner, `get_ui_diff` delta compression, `Set-of-Mark` annotated canvas mode, and `policy.toml` safety guardrails.
  - **Universal Plugin Packaging:** Auto-installer command (`shellmind-vision install-plugin --host claude|cursor|antigravity|zed|windsurf|codex|all`) + updated cross-OS `SKILL.md` & `RULE.md` + backward-compatible tool aliases.
  - **6-Target Reproducible Release Pipeline:** GitHub Actions releases signed/SHA-256-verified archives for:
    1. `x86_64-unknown-linux-gnu`
    2. `aarch64-unknown-linux-gnu`
    3. `x86_64-pc-windows-msvc`
    4. `aarch64-pc-windows-msvc`
    5. `aarch64-apple-darwin`
    6. `x86_64-apple-darwin`
  - **Empirical Benchmark Suite (`shellmind-vision bench`):** Automated latency, token-reduction, and click-accuracy benchmark report across all 3 OSes.
- **Exit Gate:** One-liner install (`curl | sh` on Linux/macOS, `irm | iex` on Windows) downloads verified binary for detected OS+Arch, passes `shellmind-vision doctor`, and completes end-to-end agent workflow benchmarks across all 3 platforms.

---

### Phase 7 — Universal Multi-Host Plugin Package & Gate 0 Auto-Language Architecture
**Objective:** Unify the high-performance 8.7 MB Pure-Rust singleton engine with full zero-overhead multi-host AI agent plugin packaging and bulletproof Gate 0 multilingual OCR onboarding (English default + automatic on-demand secondary language activation).
- **Deliverables:**
  - **Root-Level Universal Plugin Layout:**
    - Root [`.claude-plugin/plugin.json`], [`.mcp.json`], [`SKILL.md`], [`RULE.md`], [`rules/AGENTS.md`], and progressive-disclosure [`skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md`] — zero performance overhead (`0%`), running the exact same singleton Rust daemon (`shellmind-vision stdio`).
    - Synced host plugin bundles in `plugins/claude-plugin/`, `plugins/antigravity/`, and `plugins/manifests/` (all using singleton `stdio` proxy).
  - **Real Multi-Host Auto-Installer (`shellmind-vision install-plugin`):**
    - Embeds all skills and rules inside the single binary (`include_str!`), so even standalone binary installs provision complete MCP + Skills + Rules with zero Git clone required.
    - Performs **non-destructive atomic JSON/TOML merging** into each host's real official config path:
      - **Antigravity:** `~/.gemini/config/plugins/shellmind-vision/{plugin.json,mcp_config.json,rules/AGENTS.md,skills/*/SKILL.md}`
      - **Claude Code:** `~/.claude.json` (`mcpServers`) + `~/.claude/skills/*/SKILL.md`
      - **Cursor:** `~/.cursor/mcp.json` (`mcpServers`) + `~/.cursor/skills/*/SKILL.md`
      - **Windsurf:** `~/.codeium/windsurf/mcp_config.json` (`mcpServers`) + `~/.codeium/windsurf/skills/*/SKILL.md`
      - **Zed:** `~/.config/zed/settings.json` (`context_servers`) + `~/.agents/skills/*/SKILL.md`
      - **Codex:** `~/.codex/config.toml` (`[mcp_servers.shellmind-vision]`) + `~/.agents/skills/*/SKILL.md`
  - **Gate 0 Language Engine (Zero-Error Guarantee):**
    - Default language = English (`eng`) only (`install.sh` ensures `eng` on Linux; macOS/Windows run native OS OCR immediately).
    - Persisted `active_languages.json` + automatic combo resolution (`resolve_effective_languages`, capped at `<= 3` models): calling `ensure_language({"language": "ben"})` downloads `ben.traineddata` (+ companion `eng.traineddata` so `TESSDATA_PREFIX` never breaks!), invalidates caches, and automatically activates `["ben", "eng"]` for all subsequent `observe_ui`, `screenshot_and_ocr`, `inspect_image_ocr`, and `find_text_in_image` calls.
    - Full backward-compatible `ensure_language` schema (`language: "list" | "ben" | "ben+eng" | "all"` AND `languages: [...]`, `list_only: bool`) + ergonomic CLI (`shellmind-vision lang list`, `shellmind-vision lang add ben`, `shellmind-vision lang active`).
    - Smart `TesseractFallback` `TESSDATA_PREFIX` guard (only overrides when all requested `.traineddata` files exist and pass size check).
- **Exit Gate:** Unit & integration tests prove (1) default language is `["eng"]`, (2) adding `ben` activates `["ben", "eng"]` and invalidates caches, (3) `all` caps active combo at `<= 3`, (4) `TESSDATA_PREFIX` guard never breaks partial dirs, (5) `install-plugin` non-destructively merges existing JSON/TOML configs and installs all skills & rules cleanly across all 6 hosts, and (6) `cargo fmt`, `cargo clippy -- -D warnings`, `cargo test --workspace --locked`, and release binary smoke checks pass 100%.

---

## Key Risk Register & Concrete Mitigations

| Risk | Affected OS | Mitigation Strategy |
| :--- | :--- | :--- |
| **Linux distro C-ABI breaks (`libpipewire` / `libxml2` mismatch)** | Linux | Avoid static/direct linking to distro-fragile C libs; use pure-Rust Wayland `ext-image-copy-capture` / `ashpd` Portal D-Bus, and load optional `libpipewire` / `libonnxruntime` dynamically (`dlopen` / `load-dynamic`). |
| **Wayland Portal re-prompts or screen-lock stream drop** | Linux | Persist XDG ScreenCast & RemoteDesktop `restore_token` (`0600`) in `$XDG_STATE_HOME/shellmind-vision/`; probe `ScreenSaver.GetActive` (`SCREEN_LOCKED`) and auto-renegotiate broken streams on unlock. |
| **Electron / Chromium empty accessibility trees** | All 3 | Explicitly set `AXManualAccessibility = true` on macOS, `org.a11y.Status.IsEnabled = true` on Linux, and trigger `WM_GETOBJECT` / UIA listener on Windows before walking Chromium/Electron windows. |
| **Native OS OCR missing Bengali / Indic scripts** | Windows / macOS | `OcrRouter` checks `native_ocr.supported_languages()` before routing and transparently dispatches unsupported scripts (e.g., `ben`, `hin`) to ONNX PP-OCR or Tesseract. |
| **COM Apartment (STA vs MTA) deadlocks & UIPI admin elevation** | Windows | Isolate all COM/UIA calls onto a dedicated MTA thread with bounded channels + hard timeouts; compare target PID `TOKEN_ELEVATION` and return explicit `ELEVATION_REQUIRED_UIPI` when blocked. |
| **macOS TCC permissions & Secure Input silent failure** | macOS | Probe `AXIsProcessTrusted()`, `CGPreflightScreenCaptureAccess()`, and `IsSecureEventInputEnabled()` explicitly and return structured error codes with System Settings deep-links. |
| **Stuck modifier keys / mouse buttons after action abort** | All 3 | Enforce RAII `InputGuard` + OS signal cleanup that always releases every pressed key/button on error, timeout, or panic. |
| **ONNX runtime binary bloat** | All 3 | Keep core binary `< 20 MB` via `ort` `load-dynamic`; download ONNX Runtime shared lib + quantized models on demand with pinned SHA-256 checksums into OS cache dirs. |
| **Cross-OS compilation regressions when developing on Linux** | All 3 | Enforce strict `#[cfg(target_os = "...")]` isolation in `shellmind-platform-*` crates and run 3-OS GitHub Actions matrix (`ubuntu`, `windows`, `macos`) on every push. |
