# Changelog

All notable changes to **ShellMind Vision** are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [5.0.0] - 2026-12-27

### Added
- **Zero-Copy Frame & Truth Contracts (`shellmind-core`, `shellmind-platform`):** Added `#![forbid(unsafe_code)]` v5 frame metadata, pixel buffer contracts, truth/abstention types, and `StreamCapturer` / `StreamCapabilities` / `MoveRect` traits with deterministic `MockStreamCapturer`.
- **SIMD Kernel & Zero-Copy Preprocessing (`shellmind-vision`):** Pure stable Rust SIMD/luma/HDR kernels, `16×16` dirty-tile diffing, and zero-copy `frame_rgba_slice`.
- **BCEA Consensus OCR & Conflict-Preserving Fusion (`shellmind-vision`):** Exact Clopper–Pearson upper bound calibration, per-script buckets (`Latin`, `Indic`, `Cjk`, `Hdr`), `DriftMonitor`, horizontal-flip spatial validation, `fuse_tri_layer_v5`, and lossless PNG SHA-256 evidence crops.
- **1px Exact Contour & Z-Order Occlusion DAG (`shellmind-vision`):** Native 1px Scharr/bitset contour detector with 8-connectivity BFS and Wayland-aware `OcclusionDag`.
- **Temporal Engine Crate (`shellmind-temporal`):** New `#![forbid(unsafe_code)]` crate providing a bounded 64 MiB ring buffer, `move_rects` → `dirty_rects` compositor, SAD block motion vectors, blinking-caret-ignoring `StabilityGate`, closed-loop `ActionProof` & TOCTOU ROI guard, and feature-gated video decoding (`pure-rust-codecs`, `hw-videotoolbox`, `hw-vaapi`, `hw-d3dva`) with B-frame PTS reordering, IDR recovery, DoS bounds, and symlink/traversal validation.
- **3-OS Stream-Adapter Contracts (`shellmind-platform-{linux,windows,macos}`):** Pure-Rust `#![forbid(unsafe_code)]` `stream_adapter.rs` modules covering Linux `DRM_FORMAT_MOD_LINEAR`/Wayland routing, Windows WGC/DXGI recovery, and macOS `SCStream`/`IOSurface`/Retina scaling.
- **MCP v5 Surface, CLI & Packaging (`shellmind-mcp`, `shellmind-cli`):** Expanded catalog from **32 → 36** compile-time typed MCP tools (`observe_stream_timeline`, `decode_video_timeline`, `get_evidence_crop`, `verify_action_proof` with `#[serde(deny_unknown_fields)]`), added `v5_temporal_and_codecs` check to `doctor`, synced all plugin skills/rules/manifests, and added `Dockerfile` + `packaging/PKGBUILD`.

### Changed
- Archived internal planning/roadmap/blueprint/audit documents out of the repository root and `docs/` to keep the open-source repository focused on the runtime project, plugins, and user documentation.

---

## [4.0.0] - 2026-12-09

### Security & Hardening (Full 69-File Forensic Audit Resolution)
- **macOS Memory Safety & Backend (`shellmind-platform-macos`):** Retained `+0` borrowed ScreenCaptureKit completion-handler pointers (`CFRetain` / `Retained::retain`) eliminating double-free/UAF crashes on macOS 14+; added `10s` `recv_timeout` on SCK channels; replaced zero-copy `CGDataProvider` borrow in Apple Vision OCR with an owned heap-reclaimed release callback; added `autoreleasepool` to `clipboard_has_concealed_marker`; required positive match threshold in `find_matching_ax_window`; mapped `Expand`/`Collapse` to `AXExpanded`; and failed closed on truncated RGBA capture buffers.
- **MCP Safety Policy, Dry-Run & Protocol (`shellmind-mcp`, `shellmind-core`):** Rejected `pid: 0` in `a11y_invoke_node`; resolved `Modifier::Mod` to OS-native `ctrl`/`super` and canonicalized chord aliases (`del`, `control`, `cmd`, `option`) before `is_blocked_chord`; added full `dry_run: true` support across `close_window`, `launch_app`, `move_window`, `resize_window`, `activate_window`, `clipboard_write`, and `a11y_invoke_node`; gated `activate_window`, `auto_focus`, and `wait_for(auto_scroll: true)` through kill-switch/rate-limiter/audit; scoped `notifications/cancelled` by `(session_id, request_id)`; forwarded `CallContext` into `batch_actions` steps; re-verified target window geometry before hardware fallback; masked `A11yAndOcr` password-overlapping names; validated bracketed IPv6 `Host` ports; and enforced JSON-RPC 2.0 id-less notification silence.
- **Windows & Linux Native Parity (`shellmind-platform-windows`, `shellmind-platform-linux`):** Wired `clipboard_has_concealed_marker()` into Windows `ClipboardProvider::read`; filtered `DWMWA_CLOAKED` UWP/inactive-desktop windows; propagated `SendInput` errors in `win32::drag`; added `30s` timeout to WinRT OCR; preserved concealed clipboard markers and cleared post-paste text on Linux `type_text`; validated strict hex Hyprland IPC addresses (fixing `x11:` routing); reaped spawned launcher children; serialized Wayland portal emergency releases; and added AT-SPI2 cycle detection + per-bus PID caching.
- **Vision/OCR, CLI & Supply-Chain (`shellmind-vision`, `shellmind-cli`, CI):** Guarded `uninstall` cache deletion behind `if purge_cache` and skipped `stop_daemon` on `--dry-run`; routed `OnnxPpOcrEngine` to installed `--script <pack>` directories and defaulted `engine install` to the SHA-256-pinned English pack with HTTPS-only redirects and host allowlisting; offloaded `flock` and preprocessing off Tokio async workers; added `--proto '=https' --tlsv1.2` to `install.sh`; and added `plugins/claude-plugin/.claude-plugin/plugin.json` to `release.yml` tag parity checks.

---

## [3.0.1] - 2026-12-08

### Added
- **Desktop Chaos Resilience & Concurrency Safety (Phase 1):** Global async `input_mutex` serializing mutating hardware input while keeping reads 100% concurrent; Electron/Chromium cold-start A11y adaptive retry + `a11y_warming` metadata; Linux `RwLock<LinuxSession>` hot-rediscovery on compositor/IPC disconnect; Wayland lossless Unicode `type_text` (`NotifyKeyboardKeysym` + atomic clipboard save/paste/restore); 5-minute idle Wayland `RemoteDesktop` Portal session auto-reap; `WINDOW_OCCLUDED` + opt-in `auto_focus`; and adaptive dark-mode polarity inversion + `2x` small-crop upscaling for Tesseract OCR.
- **MCP `2025-11-25` Leadership & Agent Ergonomics (Phase 2):** Exact MCP tool `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) on all 32 tools; native MCP `{ "type": "image" }` content blocks for `screenshot`, `observe_ui(include_som_image: true)`, and clipboard images; interactive-first smart element pruning + semantic YAML grouping; window-relative `click`/`drag`/`scroll` + `dry_run: true` simulation mode; `160×90` grid pixel-diff regions in `get_ui_diff`, bounded `auto_scroll` in `wait_for`, and clipboard image OCR (`run_ocr: true`).
- **Human-in-the-Loop Safety & Audit Trail (Phase 3):** Emergency `shellmind-vision pause` / `resume` kill-switch; sliding-window input rate limiter (`max_actions_per_sec`, `max_batch_steps`); protected OS desktop-shell `close_window` guard & `blocked_key_chords`; daily-rotating `0600` password-redacted `audit-YYYY-MM-DD.jsonl`; and 3-OS concealed password-manager clipboard marker detection.
- **High-Throughput Capture, OCR & 1-Command ONNX UX (Phase 4):** macOS `ScreenCaptureKit` primary capture + multi-monitor `FullDesktop` + zero-PNG `CGImage` Apple Vision OCR; Linux `tokio::join!` parallel AT-SPI2 property fetching + fast RAM PNG encoding; 1-command `engine install` pinned `libonnxruntime` auto-bootstrap + curated multi-script PP-OCR packs; SVG `text-anchor` + inline `style` + nested `viewBox` support.
- **Streaming Cancellation/Progress, Universal IDE Targets & Direct CLI (Phase 5):** Per-request `notifications/cancelled` + `notifications/progress`; universal IDE installer targets (`vscode`, `cline`, `opencode`, `print-mcp`) + non-destructive `shellmind-vision uninstall`; direct CLI subcommands (`inspect`, `ocr`, `windows`, `observe`) with lazy binary SHA-256 hashing.
- **Supply-Chain CI, 3-OS Benchmarks & Real Xvfb E2E Harness (Phase 6):** `cargo-deny` + `cargo-audit` CI job, CycloneDX SBOM release artifact, 3-OS `benchmarks.yml` matrix, real Xvfb live-GUI E2E CI step, expanded multilingual/dark-mode/SVG-DoS golden tests, secret-gated macOS notarization hook, and `crates.io`-ready public crate metadata.

---

## [2.0.1] - 2026-12-07

### Security & Integrity
- **Global `SafetyPolicy` Enforcement (`shellmind-mcp`):** Enforced blocked password-manager checks and fail-closed `WindowNotFound` verification across every observation, capture (`screenshot`, `screenshot_and_ocr`, full-desktop/monitor/region), hardware input (`click`, `drag`, `scroll`, `type_text`, `press_key`), A11y (`deep_a11y_tree`, `a11y_invoke_node`, `act`, `fill`), and window-control tool.
- **Recursive & Post-Fusion Password Redaction (`shellmind-core`):** Masked nested child `StaticText` nodes inside password subtrees and added post-fusion `redact_snapshot()` scrubbing for OCR elements and `ocr_blocks` overlapping password bounding boxes.
- **Pinned SHA-256 Integrity for All 124 `tessdata_fast` 4.1.0 Models (`shellmind-vision`):** Embedded verified SHA-256 digests for the entire 124-entry catalog, bounded HTTP download sizes (64 MiB tessdata / 256 MiB ONNX), added cross-process exclusive `.install.lock`, unique temp files with `sync_all()` + atomic rename, and on-disk SHA-256 verification before skipping or copying cached models.
- **Anti-DoS SVG & File Ingestion Hardening (`shellmind-core`, `shellmind-vision`):** Added single-open `fstat` regular-file bounded reading (`read_regular_file_bounded`, eliminating TOCTOU symlinks & `/dev/zero` OOM), pre-parse XML nesting depth guard (`MAX_SVG_DEPTH = 128`), 100% iterative heap-stack SVG walker with `<use>` DAG expansion cap (`100_000`), and `image::Limits` (`16384×16384`, `256 MiB`).
- **Hardened Transport, Auth & Daemon Lifecycle (`shellmind-mcp`, `shellmind-cli`):** Rejected duplicate `Host` / `Authorization` headers, supported RFC 7235 case-insensitive `Bearer` schemes, added `AuthConfig::load_existing` for stdio proxies, refused non-loopback `--host` without `SHELLMIND_VISION_ALLOW_REMOTE=1`, failed closed on malformed `policy.toml`, switched `write_restricted_file` to atomic `O_EXCL` `0600` creation, and added non-blocking SSE `try_send` with stalled-reader eviction.

### Fixed (3-OS Native Parity & Vision Core)
- **Linux (`shellmind-platform-linux`):** Corrected all AT-SPI2 state bits & role codes against `atspi-constants.h`, added editable `atspi.Text.GetText` retrieval, fixed multi-monitor Wayland RemoteDesktop Portal stream coordinate mapping and unified `0600` restore-token paths, added `InputGuard` coverage for Wayland Portal actions, stopped silent Wayland→XWayland fallbacks, added 3s IPC timeouts for Sway/Hyprland, fixed Hyprland-before-X11 WM dispatch order, fixed X11 root-clamped region capture (`BadMatch`), added process-lifetime `arboard` clipboard + terminal `Ctrl+Shift+V` paste detection, and added spec-compliant `.desktop` `Exec=` tokenization.
- **Windows (`shellmind-platform-windows`):** Moved WinRT OCR and COM UIA onto dedicated MTA OS threads with RAII `CoUninitialize` guards and wall-clock timeouts, fixed WinRT RGBA→BGRA8 premultiplied pixel format + `MaxImageDimension` scaling + multi-language execution, added RAII GDI guards (`SelectObject` deselection before `GetDIBits`), cropped `PrintWindow` 7px DWM invisible border to `DWMWA_EXTENDED_FRAME_BOUNDS` (blocking minimized HWND capture), and hardened UIPI elevation checks to fail closed.
- **macOS (`shellmind-platform-macos`):** Enforced `AXIsProcessTrusted` and screen-lock checks across all `CGEvent` injectors, added `AXUIElementSetMessagingTimeout`, wrapped Apple Vision OCR in `objc2::rc::autoreleasepool`, captured multi-monitor virtual desktop union for `FullDesktop`, detected minimized windows via `kCGWindowListOptionAll` + `kCGWindowIsOnscreen`, tracked live drag release coordinates in `QuartzReleaseCallback`, and expanded Apple Vision locale mappings.
- **Vision, Core & MCP Reliability:** Prevented container A11y nodes (`Window`/`Panel`/`Document`) from swallowing OCR & visual-icon elements during fusion, fixed `TesseractFallback` self-provisioned `TESSDATA_PREFIX` TSV output (`-c tessedit_create_tsv=1`) with 30s timeout & `kill_on_drop`, added space-less CJK/Thai span matching in `find_text_in_image`, fixed numeric semver ONNX dylib ranking & original-space DBNet unclipping, fixed interleaved LIFO & panic-safe `InputGuard`, added per-session `@eN` isolation in `RefRegistry`, implemented real cross-OS `hover` (`move_cursor`), preserved executed steps on `batch_actions` abort (`isError: true`), added pixel `frame_sha256` detection for `wait_for(screen_changes)`, fixed PID/starttime verification & startup lock + zombie reaper in `shellmind-cli`, and upgraded `plugin_installer` with JSONC support (Zed), comment-preserving `toml_edit` (Codex), permission preservation, and `.bak` backups.

---

## [1.0.1] - 2026-12-06

### Added
- **Unified ShellMind Visual Identity (`assets/`):** Added dark/light adaptive `wordmark-dark.svg`, `wordmark-light.svg`, `logo*.svg`, `favicon.*`, and `.claude-plugin/icon.png`.
- **Deep Engineering System Architecture (`README.md`):** Added multi-subgraph Mermaid system architecture, tri-layer grounding pipeline, silent-action & `InputGuard` sequence diagram, LaTeX HiDPI/IoU/Bézier mathematical formulations, grounding-tier semantics table, and automated `readme_tool_sync.rs` CI drift gate.
- **Dedicated `docs/` Architecture:** Reorganized architecture docs into `docs/BLUEPRINT.md`, `docs/PLANNING.md`, and `docs/ROADMAP.md`, and added deep-dive references `docs/mcp.md`, `docs/security-model.md`, `docs/ocr-languages.md`, and `docs/benchmarks.md`.
- **Open-Source Governance & Supply-Chain Policy:** Added `CHANGELOG.md`, `CONTRIBUTING.md`, `SECURITY.md`, `deny.toml`, `.gitattributes`, structured GitHub Issue templates (`.github/ISSUE_TEMPLATE/*`), and PR template.
- **Native Shell Auto-Completions:** Added `shellmind-vision completions <bash|zsh|fish|powershell>` via `clap_complete`.
- **Automated Benchmark Suite & CI Gate:** Added `scripts/run_benchmarks.sh` and `.github/workflows/benchmarks.yml` enforcing `< 20 MiB` binary size, live MCP `stdio --in-process` round-trip latency, and Rust vision micro-benchmarks with JSON + Markdown telemetry artifacts.
- **Official Homebrew Formula:** Added `Formula/shellmind-vision.rb` for macOS (ARM64 & Intel) and Linux (ARM64 & x64) with shell completions and SHA-256 verification.
- **CI/CD & Supply-Chain Hardening:** SHA-pinned all GitHub Actions, added explicit least-privilege `permissions`, `concurrency` cancellation, `install.sh` + Windows `install.ps1` AST syntax validation, offline MCP `initialize`/`tools/list` CI smoke gate, and SLSA Build Provenance Attestations in `release.yml`.

### Fixed
- **Rate-Limit-Free Installers:** Switched `install.sh` and `install.ps1` to resolve `latest` via `github.com/.../releases/latest` HTTP 302 redirect first (eliminating unauthenticated GitHub REST API `403` rate limits), with API fallback.
- **Standard Apache-2.0 License Detection:** Aligned `LICENSE` to standard Apache-2.0 boilerplate for GitHub license detection.
- **Claude Code Plugin Schema:** Updated `.claude-plugin/plugin.json` `"skills"` to array format `["./skills/"]` with `homepage`, `keywords`, and `icon.png`.

---

## [1.0.0] - 2026-12-06

### Added
- **100% Pure-Rust 8-Crate Workspace (`~8.9 MiB` single binary):** Zero Node.js, Python, PowerShell, `osascript`, or `screencapture` dependencies.
- **Equal 3-OS Native Parity:**
  - **Linux (`shellmind-platform-linux`):** GNOME Mutter / Hyprland / Sway / X11 RandR topology, Wayland XDG Desktop Portal Screenshot + persistent RemoteDesktop Portal (`restore_token` `0600`), X11 RAM capture & XTest with RAII `InputGuard`, Pure-Rust `zbus` AT-SPI2 accessibility, and `.desktop` allowlisted launcher.
  - **Windows (`shellmind-platform-windows`):** Per-Monitor DPI v2 + `GetDpiForWindow`, `DWMWA_EXTENDED_FRAME_BOUNDS`, `PrintWindow(PW_RENDERFULLCONTENT)` / `BitBlt` RAM capture, batched COM `IUIAutomationCacheRequest` + `WM_GETOBJECT` Chromium/Electron activation, `SendInput` Unicode + UIPI guard, WinRT `Windows.Media.Ocr`.
  - **macOS (`shellmind-platform-macos`):** CoreGraphics Retina topology & RAM capture, `AXUIElement` with Electron activation & window controls, `CGEvent` Unicode & pixel scroll with RAII `InputGuard`, pure-Rust Apple Vision OCR (`objc2-vision`), TCC & `IsSecureEventInputEnabled()` guards.
- **Tri-Layer Vision & Gate-0 124-Language OCR (`shellmind-vision`):** Pure-Rust `roxmltree` + `kurbo` SVG engine, 3-tier script-aware OCR router (OS Native → ONNX PP-OCR → 124-language `tessdata_fast`), Gate-0 dynamic language engine (`eng` default, `ensure_language` auto-activation capped at `<= 3` models), contour detector, Set-of-Mark `[eN]` RAM renderer, and A11y + OCR + Visual fusion.
- **Hardened MCP 2025-11-25 Server (`shellmind-mcp`):** 32 compile-time `schemars`-typed tools, 5 live resources, concurrent `stdio` proxy + `--in-process`, Streamable HTTP + SSE with Origin/Host/Bearer/Content-Type/16 MiB gates, and `SafetyPolicy` password redaction.
- **Universal 6-Host Plugin Installer (`shellmind-vision install-plugin`):** Non-destructive atomic JSON/TOML configuration for Antigravity, Claude Code, Cursor, Windsurf, Zed, and OpenAI Codex.
- **6-Target Pre-Built Releases:** Linux (`x86_64`, `aarch64`), macOS (`aarch64`, `x86_64`), and Windows (`x86_64`, `aarch64`) with `SHA256SUMS.txt`.
