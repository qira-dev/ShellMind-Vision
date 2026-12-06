<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/wordmark-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/wordmark-light.svg">
  <img alt="ShellMind Vision" src="assets/wordmark-light.svg" width="460">
</picture>

**100% Pure-Rust, Single-Binary Cross-Platform Deterministic OS Vision, 124-Language Gate-0 OCR, SVG Parser & Accessibility Automation MCP Platform**

*Replaces fragile Vision-LLM coordinate guessing and Node.js/Python/AppleScript wrappers with a single **~8.9 MiB** static Pure-Rust daemon—delivering equal native parity across **Linux** (Wayland Portals + X11 + `zbus` AT-SPI2), **Windows** (`PrintWindow`/`BitBlt` + batched COM UIA + WinRT OCR), and **macOS** (Quartz Retina + `AXUIElement` + Apple Vision OCR)—exposing **32 compile-time typed MCP tools**, **5 live resources**, silent background `@eN` UI actions, and a **3-tier script-aware 124-language OCR router**.*

[![CI](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/ci.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/ci.yml)
[![Benchmarks](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/benchmarks.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/benchmarks.yml)
[![Release](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/release.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/release.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Rust Edition](https://img.shields.io/badge/Rust-2024_Edition-orange.svg)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/OS-Linux_%7C_Windows_%7C_macOS-06B6D4.svg)](#equal-3-os-native-parity-matrix)
[![MCP Server](https://img.shields.io/badge/MCP-32_Tools_%7C_5_Resources-purple.svg)](docs/mcp.md)
[![OCR Languages](https://img.shields.io/badge/OCR-124%2B_Languages_(Gate--0)-10B981.svg)](docs/ocr-languages.md)

[**Architecture**](#system-architecture) · [**3-OS Parity**](#equal-3-os-native-parity-matrix) · [**Gate-0 OCR (124 Lang)**](#tri-layer-vision--gate-0-124-language-ocr) · [**MCP Reference (32 Tools)**](#model-context-protocol-32-tools--5-resources) · [**Benchmarks**](#verified-performance-benchmarks--footprint-slos) · [**Quickstart**](#quickstart) · [**CLI Reference**](#cli-command-reference) · [**Security**](#security--privacy-model) · [**Blueprint**](docs/BLUEPRINT.md)

</div>

---

## Why ShellMind Vision?

Desktop AI agents routinely fail on real operating systems in two predictable ways:

1. **Vision-LLM Coordinate Guessing** sends multi-megabyte full-screen PNGs into an LLM, burns thousands of tokens per step, hallucinates pixel coordinates on HiDPI/Retina/multi-monitor setups, hijacks the user's physical mouse cursor, and silently breaks on non-English UI text.
2. **Polyglot Wrapper Stacks** glue together Node.js, Python, PowerShell, `osascript`, `screencapture`, and temporary `/tmp/*.png` files—introducing fragile distro dependencies, disk-write privacy leaks, stuck modifier keys, and wildly unequal OS support.

**ShellMind Vision** eliminates both failure modes with a deterministic, systems-engineered Pure-Rust architecture:

- **Zero External Runtimes & Zero Disk Writes:** One self-contained **~8.9 MiB** native binary (`~3.1–3.7 MB` compressed). Live screenshots and Set-of-Mark `[eN]` overlays stay 100% in RAM.
- **Silent Background Control First:** Uses native OS Accessibility APIs (`AT-SPI2` D-Bus / `COM UIA` / `AXUIElement`) to inspect trees, fill fields, and invoke buttons (`act(ref="@eN", background=true)`) **without moving the user's cursor**—and skips screen capture completely when `include_ocr: false`.
- **HiDPI-Exact Coordinate Algebra & RAII `InputGuard`:** Handles negative monitor origins, fractional Windows scaling (125%/150%), and macOS Retina 2× coordinates deterministically; RAII `Drop` releases every held key/mouse button in LIFO order on any error or panic.
- **Script-Aware 3-Tier OCR + Gate-0 124-Language Engine:** Ships lean with English (`eng`) active by default, provisions any of 124+ languages on demand (`ensure_language`) with zero daemon restart, and never silently drops Bengali, Hindi, Arabic, Japanese, or Chinese text onto an English-only recognizer.

---

## System Architecture

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/architecture-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/architecture-light.svg">
  <img alt="ShellMind Vision Architecture" src="assets/architecture-light.svg" width="920">
</picture>
</div>

### Core Architectural Invariants
- **Singleton Daemon + Version-Skew Auto-Restart:** `shellmind-vision stdio` automatically boots and shares one detached localhost daemon (`127.0.0.1:39200`) across all concurrent IDE sessions, checks binary SHA-256 parity on connect, and gracefully recycles stale processes with PID-reuse protection.
- **Deterministic `@eN` Grounding & Structural Diffs:** Every observed element receives a short `@eN` handle bound to a SHA-256 fingerprint (`role + name + native_handle`). Mutating actions verify the fingerprint before acting and return structured `added` / `removed` / `modified` UI diffs (`verify: true`).
- **Pure-Rust Structural SVG Engine (`roxmltree` + `kurbo`):** Parses SVG XML directly to compute mathematically exact cubic/quadratic/arc Bezier bounding boxes, `<defs>`/`<symbol>`/`<use>` trees (cycle-safe), `<tspan dx/dy>`, and `viewBox` coordinate mapping without rasterizing.

---

## Equal 3-OS Native Parity Matrix

| Subsystem | Linux (`shellmind-platform-linux`) | Windows (`shellmind-platform-windows`) | macOS (`shellmind-platform-macos`) |
| :--- | :--- | :--- | :--- |
| **Monitor & HiDPI Topology** | GNOME Mutter D-Bus · Hyprland IPC · Sway IPC · X11 RandR | Per-Monitor DPI v2 · `EnumDisplayMonitors` · `GetDpiForMonitor` / `GetDpiForWindow` | CoreGraphics `CGDisplay` exact Retina scale (`pixels_wide / bounds.width`) |
| **Zero-Disk RAM Capture** | Wayland XDG Desktop Portal Screenshot · X11 RAM capture | `PrintWindow(PW_RENDERFULLCONTENT)` (occluded windows) · GDI `BitBlt` | CoreGraphics Quartz RAM capture (`CGWindowListCreateImage`) |
| **Native Accessibility** | Pure-Rust `zbus` AT-SPI2 D-Bus tree walk & live focus | Batched COM `IUIAutomationCacheRequest` + `WM_GETOBJECT` Chromium/Electron trigger | `AXUIElement` + `AXManualAccessibility` / `AXEnhancedUserInterface` Electron trigger |
| **Silent Background Actions** | AT-SPI2 Action/Value/Component interfaces (`atspi://...`) | HWND-rooted `Invoke`/`Value`/`Toggle`/`Select`/`ExpandCollapse` (`uia://hwnd:0x.../...`) | `AXPress` / `AXValue` / `AXFocused` / `AXRaise` (`ax://...`) |
| **Window Management** | GNOME Shell WindowControl D-Bus · Sway IPC · Hyprland · X11 EWMH · AT-SPI2 | `DWMWA_EXTENDED_FRAME_BOUNDS` · `SetForegroundWindow` · `SetWindowPos` · `WM_CLOSE` | `AXRaise` · `AXPosition` · `AXSize` · `AXCloseButton` |
| **Lossless Unicode Input** | Wayland persistent RemoteDesktop Portal (`restore_token` `0600`) · X11 XTest | `SendInput` `KEYEVENTF_UNICODE` (lossless Bengali/CJK/Emoji) | `CGEvent` Unicode string + `CGEventCreateScrollWheelEvent2` + `Mod+` → `Cmd+` |
| **OS Security Guards** | `ScreenSaver.GetActive` (`SCREEN_LOCKED`) · `.desktop` allowlist | `TOKEN_ELEVATION` UIPI guard (`ELEVATION_REQUIRED_UIPI`) · Start Menu allowlist | `CGPreflightScreenCaptureAccess` · `AXIsProcessTrusted` · `IsSecureEventInputEnabled` (`SECURE_INPUT_ACTIVE`) |
| **Native Hardware OCR** | Tier-2 ONNX PP-OCR (`libonnxruntime`) → Tier-3 124-Lang Tesseract | Tier-1 WinRT `Windows.Media.Ocr` → Tier-2 ONNX → Tier-3 124-Lang | Tier-1 Apple Vision (`objc2-vision` `VNRecognizeTextRequest`) → Tier-2 ONNX → Tier-3 124-Lang |

---

## Tri-Layer Vision & Gate-0 124-Language OCR

| Tier | Engine | When Selected |
| :---: | :--- | :--- |
| **Tier 1** | **OS-Native Hardware OCR** (`Apple Vision` / `WinRT OCR`) | Selected automatically when the OS recognizer supports **all** requested scripts (zero download, Neural Engine / WinRT accelerated). Automatically bypassed for unsupported scripts. |
| **Tier 2** | **Dynamic ONNX PP-OCR** (`ort` `load-dynamic`, DBNet + SVTR/CRNN + CTC) | Fast CPU/GPU neural OCR via dynamically discovered `libonnxruntime`. Guarded by `keys_cover_languages()` so English dictionaries never silently drop Indic/Arabic/CJK scripts. |
| **Tier 3** | **124-Language `tessdata_fast` Fallback** | Allowlisted 124-language catalog (`ben`, `hin`, `ara`, `jpn`, `chi_sim`, etc.) with atomic `.tmp` writes, `.sha256` receipts, and strict `TESSDATA_PREFIX` completeness checks. |

**Gate-0 On-Demand Protocol:** Only English (`["eng"]`) is active out of the box. Calling `ensure_language({"language": "ben"})` or `shellmind-vision lang add ben` downloads `ben.traineddata` (~855 KB) plus companion `eng.traineddata` if absent, and auto-activates `["ben", "eng"]` (capped at `<= 3` active models) with **zero daemon restart**. See [docs/ocr-languages.md](docs/ocr-languages.md).

---

## Model Context Protocol (32 Tools · 5 Resources)

Full schemas and JSON-RPC examples: **[docs/mcp.md](docs/mcp.md)**.

| Category | Tools |
| :--- | :--- |
| **Observation & Diff (`4`)** | `observe_ui` · `query_ui` · `wait_for` · `get_ui_diff` |
| **Silent & Verified Actions (`3`)** | `act` · `fill` · `batch_actions` |
| **Vision, OCR, SVG & Gate-0 (`6`)** | `screenshot_and_ocr` · `inspect_image_ocr` · `find_text_in_image` · `inspect_svg` · `screenshot` · `ensure_language` |
| **Monitors, Windows & Apps (`9`)** | `list_monitors` · `list_windows` · `focused_window` · `list_apps` · `launch_app` · `activate_window` · `move_window` · `resize_window` · `close_window` |
| **Physical Input & Low-Level (`10`)** | `click` · `drag` · `scroll` · `type_text` · `press_key` · `clipboard_read` · `clipboard_write` · `deep_a11y_tree` · `a11y_invoke_node` · `doctor` |
| **Live MCP Resources (`5`)** | `vision://monitors` · `vision://windows` · `vision://focused` · `vision://snapshot/latest` · `vision://capabilities` |

---

## Verified Performance Benchmarks & Footprint SLOs

Automated on every commit and release by [`scripts/run_benchmarks.sh`](scripts/run_benchmarks.sh) & [`.github/workflows/benchmarks.yml`](.github/workflows/benchmarks.yml). See [docs/benchmarks.md](docs/benchmarks.md).

| Target / Benchmark | SLO Guardrail | Verified Result |
| :--- | :---: | :---: |
| **Linux `x86_64` / `aarch64` Archive** | Binary `<= 20 MiB` | **`3.68 MB`** / **`3.46 MB`** `.tar.gz` (`8.98 MiB` unpacked) |
| **macOS `aarch64` / `x86_64` Archive** | Binary `<= 20 MiB` | **`3.22 MB`** / **`3.30 MB`** `.tar.gz` |
| **Windows `x86_64` / `aarch64` Archive** | Binary `<= 20 MiB` | **`3.14 MB`** / **`3.03 MB`** `.zip` (`7.1–7.7 MB` unpacked) |
| **1,000-Element SVG Structural Parse** (`bench`) | `< 15.0 ms` | **`2.40 ms`** (`roxmltree` + `kurbo` exact Bezier extrema) |
| **1280×720 UI Contour Detection** (`bench`) | `< 50.0 ms` | **`14.66 ms`** (12 UI boxes detected) |
| **1280×720 Set-of-Mark `[eN]` RAM PNG** (`bench`) | `< 50.0 ms` | **`17.11 ms`** (`21.7 KB` in-RAM PNG) |
| **Snapshot Token Compaction** (JSON → Compact YAML) | `>= 75%` reduction | **`84.4%` reduction** (`5,007 B` → `782 B`) |
| **Zero-Capture A11y `observe_ui`** (`include_ocr: false`) | `< 80 ms` | **`~15–40 ms`** (179 live AT-SPI2 elements) |
| **Tier-2 ONNX PP-OCR Warm Cache** (`inspect_image_ocr`) | `< 250 ms` | **`172.7 ms`** (90 text blocks + 140 UI boxes, 57× speedup) |
| **Exact Phrase Localization** (`find_text_in_image`) | `< 250 ms` | **`133.4 ms`** |
| **4-RPC Cold `stdio --in-process` Gate** (`32` tools + `5` resources + SVG) | `< 200 ms` | **`98.7 ms`** |
| **Graceful Daemon Restart** (`shellmind-vision restart`) | `< 500 ms` | **`245 ms`** (`81 ms` stop + `164 ms` start) |

---

## Quickstart

### 1. One-Command Install (Rate-Limit-Free + SHA-256 Verified)

**Linux & macOS:**
```bash
curl -fsSL https://raw.githubusercontent.com/qira-dev/ShellMind-Vision/main/install.sh | bash
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/qira-dev/ShellMind-Vision/main/install.ps1 | iex
```

### 2. Homebrew (macOS & Linux)
```bash
brew install --formula https://raw.githubusercontent.com/qira-dev/ShellMind-Vision/main/Formula/shellmind-vision.rb
```

### 3. Universal AI Coding Host Integration (Non-Destructive Atomic Merge)

Install MCP config + Always-On `AGENTS.md`/`RULE.md` + `vision-control` / `vision-inspect` skills in one command:

```bash
# Preview changes without writing files
shellmind-vision install-plugin --target all --dry-run

# Install into your AI coding host(s)
shellmind-vision install-plugin --target antigravity   # ~/.gemini/config/plugins/shellmind-vision/
shellmind-vision install-plugin --target claude        # ~/.claude.json + ~/.claude/skills/
shellmind-vision install-plugin --target cursor        # ~/.cursor/mcp.json + rules/skills
shellmind-vision install-plugin --target windsurf      # ~/.codeium/windsurf/
shellmind-vision install-plugin --target zed           # ~/.config/zed/settings.json
shellmind-vision install-plugin --target codex         # ~/.codex/config.toml
```

Or install directly inside **Claude Code** via GitHub Marketplace:
```text
/plugin marketplace add qira-dev/ShellMind-Vision
```

### 4. Build from Source
```bash
git clone https://github.com/qira-dev/ShellMind-Vision.git
cd ShellMind-Vision
cargo build --release --locked -p shellmind-cli
```

---

## CLI Command Reference

| Command | Purpose |
| :--- | :--- |
| `shellmind-vision up` / `down` / `restart` | Manage the detached singleton daemon lifecycle (`127.0.0.1:39200`) with SHA-256 parity checks |
| `shellmind-vision status` | Print live daemon health, PID, version, and binary parity |
| `shellmind-vision logs [-n 100] [-f]` | Inspect or tail rolling daily daemon logs |
| `shellmind-vision stdio [--in-process]` | Run concurrent MCP JSON-RPC over `stdio` (singleton proxy or direct in-process) |
| `shellmind-vision serve` | Run the foreground HTTP/SSE MCP daemon (acquires exclusive OS lock) |
| `shellmind-vision doctor` | Run live OS session, monitor, A11y, allowlist, ONNX, and Gate-0 OCR diagnostics |
| `shellmind-vision engine status \| install` | Inspect or download optional Tier-2 ONNX PP-OCR neural models |
| `shellmind-vision lang list \| active \| add <code>` | Manage Gate-0 124-language OCR models (`--catalog` lists all 124 languages) |
| `shellmind-vision install-plugin --target <host>` | Non-destructively install MCP + Skills + Rules into Antigravity, Claude, Cursor, Windsurf, Zed, Codex |
| `shellmind-vision bench` | Run local Rust SVG, contour, SoM, and token-compaction micro-benchmarks |
| `shellmind-vision completions <shell>` | Generate shell auto-completions (`bash`, `zsh`, `fish`, `powershell`, `elvish`) |

---

## Security & Privacy Model

- **Zero-Disk-Write Captures:** Live screenshots stay exclusively in RAM.
- **Hardened Localhost HTTP/SSE:** Enforces `Host` allowlist (`403`), `Origin` rejection (`403`), constant-time `Bearer` token auth (`401`), `Content-Type: application/json` (`415`), and 16 MiB cap (`413`).
- **`SafetyPolicy` Redaction:** Password fields unconditionally serialize as `••••••••`; password managers are blocked by default; `launch_app` uses OS-indexed allowlists only.
- **SLSA Provenance & SHA-256 Verification:** Verify any release archive with:
  ```bash
  gh attestation verify shellmind-vision-v1.0.1-x86_64-unknown-linux-gnu.tar.gz --repo qira-dev/ShellMind-Vision
  ```

See [docs/security-model.md](docs/security-model.md) and [SECURITY.md](SECURITY.md).

---

## Workspace Architecture

```text
.claude-plugin/                # plugin.json, marketplace.json, icon.png
assets/                        # Dark/light SVG wordmarks, logos, favicons, architecture diagrams
docs/                          # BLUEPRINT.md, PLANNING.md, ROADMAP.md, mcp.md, security-model.md, ocr-languages.md, benchmarks.md
Formula/                       # Official Homebrew formula (shellmind-vision.rb)
rules/ & skills/               # Always-on AGENTS.md + shellmind-vision, vision-control, vision-inspect skills
scripts/                       # Automated CI benchmark & MCP latency gate (run_benchmarks.sh)
crates/
├── shellmind-core/            # HiDPI coordinate algebra, @eN RefRegistry, UI diff, SafetyPolicy, InputGuard, caches
├── shellmind-platform/        # 8 async OS-agnostic traits + deterministic MockPlatformBackend
├── shellmind-platform-linux/  # Pure-Rust Linux backend (Wayland Portals + X11 + AT-SPI2 + Sway/Hyprland/GNOME)
├── shellmind-platform-windows/# Pure-Rust Windows backend (Win32 + batched COM UIA + WinRT OCR + UIPI guard)
├── shellmind-platform-macos/  # Pure-Rust macOS backend (Quartz + AXUIElement + Apple Vision OCR + TCC/SecureInput)
├── shellmind-vision/          # SVG (roxmltree+kurbo), preprocessing, contour, SoM, 3-tier hybrid OCR, Gate-0 models, fusion
├── shellmind-mcp/             # MCP 2025-11-25 JSON-RPC server (concurrent stdio + axum Streamable HTTP/SSE)
└── shellmind-cli/             # Single binary (`shellmind-vision`), daemon manager, 6-host plugin installer, completions
```

## Contributing & License

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) and [CHANGELOG.md](CHANGELOG.md).

Licensed under the [Apache License, Version 2.0](LICENSE).
