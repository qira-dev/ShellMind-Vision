# Changelog

All notable changes to **ShellMind Vision** are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
