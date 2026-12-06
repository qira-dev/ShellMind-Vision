# ShellMind Vision

[![CI](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/ci.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/ci.yml)
[![Release](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/release.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/release.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)

**100% Pure-Rust, Single-Binary (~8.8 MB), Cross-Platform Deterministic OS Vision, 124-Language Gate-0 OCR, SVG Parser & Accessibility Automation MCP Platform** for **Linux, Windows, and macOS**.

- **Zero External Runtimes:** No Node.js, no Python, no PowerShell, no `osascript`, no `screencapture` CLI subprocesses.
- **Equal 3-OS Native Parity:**
  - **Linux (`shellmind-platform-linux`):** GNOME Mutter D-Bus / Hyprland IPC / Sway IPC / X11 RandR monitors; Wayland XDG Desktop Portal Screenshot & persistent RemoteDesktop Portal input (`restore_token` `0600`) + X11 RAM capture & XTest input with RAII `InputGuard`; Pure-Rust `zbus` AT-SPI2 D-Bus accessibility + silent actions; GNOME Shell WindowControl D-Bus / Sway IPC / Hyprland / X11 EWMH / AT-SPI2 window manager; `.desktop` allowlisted launcher.
  - **Windows (`shellmind-platform-windows`):** Per-Monitor DPI v2 + `GetDpiForWindow`, `DWMWA_EXTENDED_FRAME_BOUNDS`, `PrintWindow(PW_RENDERFULLCONTENT)` / `BitBlt` 100% RAM capture, batched COM `IUIAutomationCacheRequest` + `WM_GETOBJECT` Chromium/Electron activation + HWND-rooted silent actions, `SendInput` `KEYEVENTF_UNICODE` + RAII `InputGuard` + UIPI elevation guard, WinRT `Windows.Media.Ocr`.
  - **macOS (`shellmind-platform-macos`):** CoreGraphics Retina topology & RAM capture with exact Retina scale detection, `AXUIElement` with automatic `AXManualAccessibility`/`AXEnhancedUserInterface` Electron activation, bounds extraction & window control (`AXRaise`/`AXPosition`/`AXSize`/`AXCloseButton`), `CGEvent` Unicode input with RAII `InputGuard` + `Mod+` → `Cmd+` normalization, pure-Rust Apple Vision OCR (`objc2-vision` `VNRecognizeTextRequest`), live TCC & `IsSecureEventInputEnabled()` guards.
- **Tri-Layer Vision & Grounding (`shellmind-vision`):**
  - Standards-compliant SVG engine (`roxmltree` + `kurbo` exact cubic/quadratic/arc extrema, `<defs>`/`<symbol>`/`<use>`, `<tspan dx/dy>`, `viewBox` mapping).
  - 3-Tier Script-Aware Hybrid OCR Router: OS-Native OCR (Apple Vision / WinRT) → dynamically loaded ONNX PP-OCR (`ort` `load-dynamic`, DBNet + SVTR/CRNN + CTC decoder) → 124-language allowlisted `tessdata_fast` Tesseract fallback (never silently drops Bengali/Indic or non-Latin scripts).
  - Pure-Rust UI contour detector, Set-of-Mark `[e1]`, `[e2]` RAM PNG renderer, and A11y + OCR + Visual Icon fusion.
- **Gate-0 On-Demand Language Engine:**
  - Ships fast & lean with English (`eng`) active by default.
  - Calling `ensure_language` (or `shellmind-vision lang add <code>`) dynamically downloads and auto-activates any of 124+ languages (e.g., `ben` → `["ben", "eng"]`, capped at `<= 3` models) with zero daemon restart.
- **Hardened MCP Server (`shellmind-mcp`):**
  - **32 compile-time `schemars`-typed tools** + **5 MCP resources** (`vision://monitors`, `vision://windows`, `vision://focused`, `vision://snapshot/latest`, `vision://capabilities`).
  - Non-blocking concurrent `stdio` (auto-starting singleton daemon proxy with binary SHA-256 version-skew auto-restart, or `--in-process`), Streamable HTTP (`/mcp`), and SSE (`/sse` + `/messages`) with strict localhost security (`Origin` `403`, `Host` allowlist `403`, constant-time `Bearer` `401`, `Content-Type` `415`, 16 MiB `413` cap, password field masking `••••••••`).

---

## One-Command Install

### Linux & macOS
```bash
curl -fsSL https://raw.githubusercontent.com/qira-dev/ShellMind-Vision/main/install.sh | bash
```

### Windows (PowerShell)
```powershell
irm https://raw.githubusercontent.com/qira-dev/ShellMind-Vision/main/install.ps1 | iex
```

### Build from Source
```bash
git clone https://github.com/qira-dev/ShellMind-Vision.git
cd ShellMind-Vision
cargo build --release --locked -p shellmind-cli
```

---

## Universal AI Coding Host Integration

Install MCP config + Always-On `RULE.md`/`AGENTS.md` + `vision-control` / `vision-inspect` skills safely (non-destructive atomic JSON/TOML merge):

```bash
shellmind-vision install-plugin --target all --dry-run
shellmind-vision install-plugin --target antigravity   # Antigravity (~/.gemini/config/plugins/shellmind-vision/)
shellmind-vision install-plugin --target claude        # Claude Code (~/.claude.json + ~/.claude/skills/)
shellmind-vision install-plugin --target cursor        # Cursor (~/.cursor/mcp.json + rules/skills)
shellmind-vision install-plugin --target windsurf      # Windsurf (~/.codeium/windsurf/)
shellmind-vision install-plugin --target zed           # Zed (~/.config/zed/settings.json)
shellmind-vision install-plugin --target codex         # OpenAI Codex CLI (~/.codex/config.toml)
```

Or add directly inside **Claude Code**:
```text
/plugin marketplace add qira-dev/ShellMind-Vision
```

---

## Workspace Layout

```text
.claude-plugin/               # Root plugin.json & marketplace.json
skills/                       # shellmind-vision, vision-control, vision-inspect SKILL.md
rules/AGENTS.md               # Always-on deterministic grounding & Gate-0 rules
crates/
├── shellmind-core/           # HiDPI coordinate algebra, @eN RefRegistry, UI diff, SafetyPolicy, InputGuard, caches
├── shellmind-platform/       # 8 async OS-agnostic traits + deterministic MockPlatformBackend
├── shellmind-platform-linux/ # Pure-Rust Linux native backend (Wayland Portals + X11 + AT-SPI2 + Sway/Hyprland/GNOME)
├── shellmind-platform-windows/# Pure-Rust Windows native backend (Win32 + batched COM UIA + WinRT OCR)
├── shellmind-platform-macos/ # Pure-Rust macOS native backend (Quartz + AXUIElement + Apple Vision OCR)
├── shellmind-vision/         # SVG (roxmltree+kurbo), preprocessing, contour, SoM, 3-tier hybrid OCR (incl. ONNX PP-OCR), fusion
├── shellmind-mcp/            # MCP 2025-11-25 / 2024-11-05 JSON-RPC server (concurrent stdio + axum HTTP/SSE)
└── shellmind-cli/            # Single binary (`shellmind-vision`) + singleton daemon manager + universal plugin installer
```

---

## CLI Quick Reference

```bash
# Build & verify
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked

# Manage the singleton daemon lifecycle
shellmind-vision up
shellmind-vision status
shellmind-vision logs -n 50
shellmind-vision restart
shellmind-vision down

# Gate-0 Language Management (English default, 124+ on-demand languages)
shellmind-vision lang list             # Check active & installed languages (default: ["eng"])
shellmind-vision lang add ben          # Provision Bengali (~855 KB) & auto-activate ben+eng
shellmind-vision lang add eng          # Switch active combo back to English-only
shellmind-vision lang --list --catalog # View all 124 allowlisted languages

# Live diagnostics, Tier-2 ONNX OCR provisioning & benchmarks
shellmind-vision doctor
shellmind-vision engine status
shellmind-vision engine install
shellmind-vision bench

# Run MCP over stdio (auto-starts singleton daemon & handles version skew) or --in-process
shellmind-vision stdio
shellmind-vision stdio --in-process
```

## Documentation

- [Architecture Blueprint](ARCHITECTURE_BLUEPRINT.md)
- [Roadmap](ROADMAP.md)
- [Implementation Plan](IMPLEMENTATION_PLAN.md)
- [Agent Rules](RULE.md) · [Primary Skill](SKILL.md)

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
