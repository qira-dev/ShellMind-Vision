<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/wordmark-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/wordmark-light.svg">
  <img alt="ShellMind Vision" src="assets/wordmark-light.svg" width="460">
</picture>

**Zero-Hallucination Desktop Perception, Temporal Video/Stream Analysis, Calibrated 124-Language OCR, 1px Contour & Occlusion DAG, SVG Geometry & Native Accessibility MCP Engine**

*Replaces fragile Vision-LLM coordinate guessing and Node.js/Python/AppleScript wrappers with a single static Pure-Rust daemon—delivering equal native parity across **Linux** (Wayland Portals + X11 + `zbus` AT-SPI2), **Windows** (`PrintWindow`/`BitBlt` + batched COM UIA + WinRT OCR), and **macOS** (Quartz Retina + `AXUIElement` + Apple Vision OCR)—exposing **36 compile-time typed MCP tools**, **5 live resources**, silent background `@eN` UI actions, **temporal motion/stability/ActionProof verification**, **feature-gated video decoding**, and a **3-tier BCEA-calibrated script-aware 124-model OCR router**.*

[![CI](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/ci.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/ci.yml)
[![Benchmarks](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/benchmarks.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/benchmarks.yml)
[![Release](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/release.yml/badge.svg)](https://github.com/qira-dev/ShellMind-Vision/actions/workflows/release.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Rust Edition](https://img.shields.io/badge/Rust-2024_Edition-orange.svg)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/OS-Linux_%7C_Windows_%7C_macOS-06B6D4.svg)](#equal-3-os-native-parity-matrix)
[![MCP Server](https://img.shields.io/badge/MCP-36_Tools_%7C_5_Resources-purple.svg)](docs/mcp.md)
[![OCR Languages](https://img.shields.io/badge/OCR-124%2B_Languages_(Gate--0)-10B981.svg)](docs/ocr-languages.md)

[**Architecture**](#system-architecture) · [**3-OS Parity**](#equal-3-os-native-parity-matrix) · [**Gate-0 OCR (124 Lang)**](#tri-layer-vision--gate-0-124-language-ocr) · [**MCP Reference (36 Tools)**](#model-context-protocol-32-tools--5-resources) · [**Benchmarks**](#verified-performance-benchmarks--footprint-slos) · [**Quickstart**](#quickstart) · [**CLI Reference**](#cli-command-reference) · [**Security**](#security--privacy-model) · [**Blueprint**](docs/BLUEPRINT.md)

</div>

---

## Why ShellMind Vision?

Desktop AI agents routinely fail on real operating systems in two predictable ways:

1. **Vision-LLM Coordinate Guessing** sends multi-megabyte full-screen PNGs into an LLM, burns thousands of tokens per step, hallucinates pixel coordinates on HiDPI/Retina/multi-monitor setups, hijacks the user's physical mouse cursor, and silently breaks on non-English UI text.
2. **Polyglot Wrapper Stacks** glue together Node.js, Python, PowerShell, `osascript`, `screencapture`, and temporary `/tmp/*.png` files—introducing fragile distro dependencies, disk-write privacy leaks, stuck modifier keys, and wildly unequal OS support.

**ShellMind Vision** eliminates both failure modes with a deterministic, systems-engineered Pure-Rust architecture:

- **Zero External Runtimes & RAM-First Capture Pipeline:** One self-contained **~9 MiB** native binary (`~3.1–3.8 MB` compressed). Live screenshots on X11, Windows, and macOS stay 100% in RAM (Wayland XDG Desktop Portal Screenshot returns a portal-created temporary file URI that ShellMind Vision reads into RAM and immediately unlinks); Set-of-Mark `[eN]` overlays stay 100% in RAM.
- **Silent Background Control First:** Uses native OS Accessibility APIs (`AT-SPI2` D-Bus / `COM UIA` / `AXUIElement`) to inspect trees, fill fields, and invoke buttons (`act(ref="@eN", background=true)`) **without moving the user's cursor**—and skips screen capture completely when `include_ocr: false`.
- **HiDPI-Exact Coordinate Algebra & RAII `InputGuard`:** Handles negative monitor origins, fractional Windows scaling (125%/150%), and macOS Retina 2× coordinates deterministically; RAII `Drop` releases every held key/mouse button in interleaved LIFO order on any error or panic.
- **Script-Aware 3-Tier OCR + Gate-0 124-Model Engine:** Ships lean with English (`eng`) active by default, provisions any of 124 SHA-256-pinned `tessdata_fast` 4.1.0 models (123 languages + `osd`) on demand (`ensure_language`) with zero daemon restart, and never silently drops Bengali, Hindi, Arabic, Japanese, or Chinese text onto an English-only recognizer. (macOS & Windows include built-in Tier-1 OS-Native OCR; Linux uses optional Tier-2 ONNX PP-OCR or Tier-3 `tesseract-ocr`.)

---

## System Architecture

```mermaid
flowchart TD
    subgraph Surfaces["Access Surfaces (shellmind-vision — 13 Subcommands & Universal Plugin)"]
        C1["CLI & Singleton Daemon Manager\nup · down · restart · status · logs · doctor · bench · completions"]
        C2["Universal 6-Host AI Plugin & Skills\nAntigravity · Claude Code · Cursor · Windsurf · Zed · Codex"]
        C3["Hardened MCP 2025-11-25 Server\nConcurrent stdio proxy / --in-process · HTTP /mcp · SSE /sse"]
    end

    subgraph Core["ShellMind Vision Core Engine (8 Pure-Rust Crates · Zero Disk Writes · ~8.9 MiB)"]
        A1["Coordinate Algebra & Safety Core (shellmind-core)\nHiDPI Affine Transform · @eN RefRegistry · UI Diff · InputGuard · SafetyPolicy"]
        A2["Tri-Layer Vision & SVG Engine (shellmind-vision)\nroxmltree + kurbo Bezier · Pure-Rust Contour · SoM [eN] PNG · IoU Fusion"]
        A3["3-Tier Script-Aware OCR & Gate-0 (shellmind-vision::ocr)\nTier 1 OS Native · Tier 2 ONNX PP-OCR (ort) · Tier 3 124-Lang tessdata_fast"]
        A4["Typed MCP Runtime & Auth Gates (shellmind-mcp)\n32 schemars Tools · 5 Resources · Origin/Host/Bearer · Password Mask"]
        DB[("RAM LRU Frame Cache + OS State\nSHA-256 Image Cache · active_languages.json · 0600 Tokens")]
    end

    subgraph Backends["Equal 3-OS Native Platform Backends (8 Async Traits + MockPlatformBackend)"]
        P1["Linux Native (shellmind-platform-linux)\nWayland Portals · X11 RAM/XTest · zbus AT-SPI2 · Mutter/Sway/Hyprland"]
        P2["Windows Native (shellmind-platform-windows)\nPrintWindow/BitBlt RAM · Batched COM UIA · SendInput · WinRT OCR · UIPI"]
        P3["macOS Native (shellmind-platform-macos)\nQuartz Retina RAM · AXUIElement · CGEvent · Apple Vision OCR · TCC"]
    end

    C1 & C2 & C3 --> A4
    A4 --> A1
    A1 --> DB
    A4 -->|"Zero-Capture A11y Fast Path"| P1 & P2 & P3
    A4 -->|"RAM RGBA8 / File / SVG"| A2
    A2 --> A3
    A3 --> DB
    P1 & P2 & P3 -->|"Native A11y Tree / RAM Frame"| A2
    A1 -->|"Silent @eN Action / InputGuard"| P1 & P2 & P3
```

### Deep-Dive Pipeline: Zero-Capture A11y, 3-Tier Script-Aware OCR & Structural SVG Fusion

Inside the core engine, every observation request first passes a zero-capture gate (skipping screen capture completely when `include_ocr: false && include_som_image: false`) and a script-coverage gate (`keys_cover_languages()`) before fanning out across three parallel deterministic grounding engines and merging through spatial IoU deduplication:

```mermaid
flowchart LR
    SRC["Live OS Session / Files\nNative A11y Tree · RAM RGBA8\nPNG/JPEG/WebP · SVG XML"] --> GATE["Zero-Capture & Script Gate\nSkip Pixels if include_ocr=false\nGate-0 Active Languages (<= 3)"]

    GATE --> E_A11Y["1. Native Accessibility Tree\nAT-SPI2 / COM UIA / AXUIElement\nChromium/Electron Trigger · Mask"]
    GATE --> E_OCR["2. 3-Tier Script-Aware OCR\nTier 1: Apple Vision / WinRT\nTier 2: ONNX DBNet+CTC · Tier 3: 124-Lang"]
    GATE --> E_GEOM["3. Structural SVG & Contours\nroxmltree + kurbo Exact Bezier\nPure-Rust Edge Contours · SoM [eN]"]

    E_A11Y & E_OCR & E_GEOM --> FUSE["Spatial IoU Deduplicator\nPriority: A11y > OCR > VisualIcon\nSession-Scoped @eN RefRegistry"]
    FUSE --> OUT["Compact Grounded Snapshot\n84.4% YAML Compaction · UI Diff\nBijective Logical & Physical Coords"]
```

### Runtime Execution Protocol: Silent `@eN` Verification, RAII `InputGuard` & Diff Loop

When an AI agent invokes `act` or `fill` on a grounded handle `@eN`, `shellmind-mcp` never performs a blind coordinate click—it enforces `SafetyPolicy`, validates the live element's `(expected_name, expected_role, pid)` fingerprint, attempts silent background Accessibility invocation first, guards any hardware fallback with OS boundary checks and RAII `InputGuard`, and optionally verifies the resulting state change on the same target window via `get_ui_diff`:

```mermaid
sequenceDiagram
    participant AGENT as AI Agent Host (MCP Client)
    participant MCP as shellmind-mcp (RefRegistry & SafetyPolicy)
    participant OS as OS Native Backend (A11y / InputGuard)
    participant APP as Target Desktop Application

    AGENT->>MCP: observe_ui(include_ocr=false)
    MCP->>OS: Zero-capture native A11y tree walk (AT-SPI2 / UIA / AX)
    OS-->>MCP: Live nodes + logical bounds + native handles
    MCP->>MCP: Enforce SafetyPolicy, mask password subtrees, assign session @eN + (name, role, pid) fingerprints
    MCP-->>AGENT: Compact YAML snapshot_id + @eN handles

    AGENT->>MCP: act(ref="@e4", background=true, verify=true) / fill(ref="@e2", text)
    MCP->>OS: Resolve session handle & verify live fingerprint (name + role + pid)
    alt Fingerprint mismatch (UI mutated)
        MCP-->>AGENT: Fail-closed STALE_ELEMENT_REF (zero blind click)
    else Silent Background Accessibility Path (default)
        OS->>APP: InvokePattern / ValuePattern / AXPress / AT-SPI2 Action (zero cursor move)
        APP-->>OS: Action acknowledged
    else Hardware Input Fallback (background=false or non-A11y canvas)
        OS->>OS: Verify OS guards (UIPI / TCC / SecureInput / ScreenLock)
        OS->>OS: Acquire RAII InputGuard (LIFO Drop releases held keys & mouse buttons)
        OS->>APP: HiDPI-transformed SendInput / CGEvent / Wayland Portal / XTest
        OS->>OS: InputGuard::release_all()
    end

    MCP->>OS: Post-action target-window snapshot -> compute structural UI diff
    MCP-->>AGENT: { ok: true, mode, diff: { changed, added, removed, modified } }
```

### Mathematical Formulations: HiDPI Coordinate Algebra, Spatial IoU Fusion & Exact Bezier Extrema

#### 1. Multi-Monitor HiDPI Bijective Affine Transform (`shellmind-core::coords`)

Every captured frame carries a `CaptureTransform` binding its window/monitor logical origin $`\mathbf{o}_{\text{win}} = (x_0, y_0) \in \mathbb{R}^2`$ (supporting negative secondary-monitor coordinates) and fractional monitor scale $`s_m \in \mathbb{R}_{>0}`$ (e.g., $`1.0, 1.25, 1.5, 2.0`$):

```math
\mathbf{p}_{\text{logical}} = \mathbf{o}_{\text{win}} + \frac{\mathbf{p}_{\text{phys}}}{s_m}, \qquad \mathbf{p}_{\text{phys}} = \text{round}\left((\mathbf{p}_{\text{logical}} - \mathbf{o}_{\text{win}}) \cdot s_m\right)
```

- **macOS Apple Vision Bottom-Left Normalization Inversion (`shellmind-platform-macos`):** Converts Vision's bottom-left normalized box $`(x_n, y_n, w_n, h_n) \in [0, 1]^4`$ on a $`W \times H`$ Retina frame into top-left physical pixels:

```math
x_{\text{px}} = x_n \cdot W, \qquad y_{\text{px}} = (1 - y_n - h_n) \cdot H
```

- **Windows Virtual Desktop Normalization (`shellmind-platform-windows`):** Maps arbitrary multi-monitor virtual desktop coordinates $`(x, y)`$ with origin $`(V_x, V_y)`$ and extent $`(V_w, V_h)`$ into `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` range $`[0, 65535]`$:

```math
X_{\text{abs}} = \left\lfloor \frac{(x - V_x) \cdot 65535}{\max(V_w - 1, 1)} \right\rfloor, \qquad Y_{\text{abs}} = \left\lfloor \frac{(y - V_y) \cdot 65535}{\max(V_h - 1, 1)} \right\rfloor
```

#### 2. Tri-Layer Spatial IoU Fusion & Analytical Cubic Bezier Extrema (`shellmind-vision`)

Candidate boxes from Accessibility, OCR, and visual contours are deduplicated by Intersection-over-Union under a strict semantic precedence lattice:

```math
\text{IoU}(A, B) = \frac{|A \cap B|}{|A \cup B|}, \qquad \text{Precedence: } \text{Native A11y} \succ \text{OCR Span} \succ \text{Visual Contour}
```

For vector graphics (`inspect_svg`), `kurbo` evaluates the exact analytical extrema of affine-transformed cubic/quadratic Bezier and elliptical arc paths by solving $`\frac{d\mathbf{B}(t)}{dt} = \mathbf{0}`$ for $`t \in (0, 1)`$ directly—eliminating polygon-approximation drift.

### Grounding Tiers, Action Modes & Fail-Closed Error Semantics

ShellMind Vision keeps **element provenance**, **execution mode**, and **OS boundary failures** strictly typed and machine-verifiable so agents never silently proceed on stale or blocked state:

| Field / Mode | Value | Crate Origin | Exact Guarantee & Evidence |
| :--- | :--- | :--- | :--- |
| **Action Mode**<br>(`act` / `fill`) | **`background_a11y`** | `shellmind-platform-*` | Action executed silently via native OS Accessibility handle (`AT-SPI2` / `COM UIA` / `AXUIElement`) after live `(expected_name, expected_role, pid)` fingerprint match—zero physical cursor or focus hijack. |
| **Action Mode** | **`hardware_input`** | `shellmind-core` + `platform-*` | Action dispatched via HiDPI-transformed OS input (`Wayland Portal`/`XTest`/`SendInput`/`CGEvent`) inside RAII `InputGuard` after `SafetyPolicy` and OS boundary probes succeed. |
| **Observation Source**<br>(`observe_ui`) | **`a11y` / `a11y+ocr` / `ocr` / `visual_icon`** | `shellmind-vision` | Every fused `UiElement` carries its exact provenance, logical + physical bounding boxes, session-scoped `@eN` ref, and recursive/post-fusion password masking (`••••••••`). |
| **Vector Geometry**<br>(`inspect_svg`) | **`svg_structural`** | `shellmind-vision::svg` | Exact XML DOM + `<defs>`/`<symbol>`/`<use>` resolution (iterative depth/expansion-capped) + `kurbo` analytical Bezier extrema in `viewBox` user coordinates. |
| **Fail-Closed Errors**<br>(`error_code`) | **`STALE_ELEMENT_REF`**, **`POLICY_DENIED`**, **`ELEVATION_REQUIRED_UIPI`**, **`SECURE_INPUT_ACTIVE`**, **`SCREEN_LOCKED`**, **`PERMISSION_DENIED_*`** | `shellmind-core::error` | Explicit, structured `SCREAMING_SNAKE_CASE` error payloads with `recoverable` flag—never silent no-op drops or swallowed clicks. |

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
| **Tier 3** | **124-Model `tessdata_fast` 4.1.0 Fallback** | Allowlisted 124-entry catalog (123 languages + `osd`, e.g. `ben`, `hin`, `ara`, `jpn`, `chi_sim`) with compile-time pinned SHA-256 verification, cross-process `.install.lock`, atomic writes, and strict `TESSDATA_PREFIX` completeness checks (requires `tesseract` CLI on PATH for Tier-3 execution). |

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
| **v5 Temporal, Video & Evidence (`4`)** | `observe_stream_timeline` · `decode_video_timeline` · `get_evidence_crop` · `verify_action_proof` |
| **Live MCP Resources (`5`)** | `vision://monitors` · `vision://windows` · `vision://focused` · `vision://snapshot/latest` · `vision://capabilities` |

---

## Verified Performance Benchmarks & Footprint SLOs

Automated on every commit and release by [`scripts/run_benchmarks.sh`](scripts/run_benchmarks.sh) & [`.github/workflows/benchmarks.yml`](.github/workflows/benchmarks.yml). See [docs/benchmarks.md](docs/benchmarks.md).

| Target / Benchmark | SLO Guardrail | Verified Result |
| :--- | :---: | :---: |
| **Linux `x86_64` / `aarch64` Archive** (`v4.0.0`) | Binary `<= 20 MiB` | **`4.23 MiB`** / **`3.97 MiB`** `.tar.gz` |
| **macOS `aarch64` / `x86_64` Archive** (`v4.0.0`) | Binary `<= 20 MiB` | **`3.69 MiB`** / **`3.81 MiB`** `.tar.gz` |
| **Windows `x86_64` / `aarch64` Archive** (`v4.0.0`) | Binary `<= 20 MiB` | **`3.65 MiB`** / **`3.52 MiB`** `.zip` |
| **1,000-Element SVG Structural Parse** (`bench`) | `< 15.0 ms` (50 ms CI) | **`2.48 ms`** (`roxmltree` + `kurbo` exact Bezier extrema) |
| **1280×720 UI Contour Detection** (`bench`) | `< 50.0 ms` (250 ms CI) | **`14.36 ms`** (12 UI boxes detected) |
| **1280×720 Set-of-Mark `[eN]` RAM PNG** (`bench`) | `< 50.0 ms` (500 ms CI) | **`16.44 ms`** (`21.7 KB` in-RAM PNG) |
| **Snapshot Token Compaction** (JSON → Compact YAML) | `>= 50%` (75% target) | **`84.4%` reduction** (`5,007 B` → `782 B`) |
| **Zero-Capture A11y `observe_ui`** (`include_ocr: false`) | `< 80 ms` | **`~15–40 ms`** (live AT-SPI2 elements) |
| **Tier-2 ONNX PP-OCR Warm Cache** (`inspect_image_ocr`) | `< 250 ms` | **`172.7 ms`** (90 text blocks + 140 UI boxes, 57× speedup) |
| **Exact Phrase Localization** (`find_text_in_image`) | `< 250 ms` | **`133.4 ms`** |
| **4-RPC Cold `stdio --in-process` Gate** (`32` tools + `5` resources + SVG) | `< 200 ms` (2000 ms CI) | **`137.59 ms`** |
| **Graceful Daemon Restart** (`shellmind-vision restart`) | `< 500 ms` | **`253 ms`** (`83 ms` stop + `170 ms` start) |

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
| `shellmind-vision pause` / `resume` | Emergency human kill-switch: immediately block or re-enable all mutating desktop tools |
| `shellmind-vision logs [-n 100] [-f]` | Inspect or tail rolling daily daemon logs |
| `shellmind-vision stdio [--in-process]` | Run concurrent MCP JSON-RPC over `stdio` (singleton proxy or direct in-process) |
| `shellmind-vision serve` | Run the foreground HTTP/SSE MCP daemon (acquires exclusive OS lock) |
| `shellmind-vision inspect <path>` | Directly inspect a local `.svg` or raster image file as structured JSON |
| `shellmind-vision ocr [path]` | Run 3-tier OCR on a local image file or live desktop/window screenshot |
| `shellmind-vision windows` / `observe` | Directly list desktop windows or observe compact `@eN` UI elements from CLI |
| `shellmind-vision doctor` | Run live OS session, monitor, A11y, allowlist, ONNX, and Gate-0 OCR diagnostics |
| `shellmind-vision engine status \| install [--script <pack>]` | Inspect or 1-command bootstrap pinned `libonnxruntime` + multi-script PP-OCR models |
| `shellmind-vision lang list \| active \| add <code>` | Manage Gate-0 124-language OCR models (`--catalog` lists all 124 languages) |
| `shellmind-vision install-plugin --target <host>` | Non-destructively install MCP + Skills + Rules into Antigravity, Claude, Cursor, Windsurf, Zed, Codex, VS Code, Cline, OpenCode, or `print-mcp` |
| `shellmind-vision uninstall [--purge-cache]` | Stop daemon and cleanly remove only `shellmind-vision` entries from host configs (preserving comments & other servers) |
| `shellmind-vision bench` | Run local Rust SVG, contour, SoM, and token-compaction micro-benchmarks |
| `shellmind-vision completions <shell>` | Generate shell auto-completions (`bash`, `zsh`, `fish`, `powershell`, `elvish`) |

---

## Security & Privacy Model

- **RAM-First Pixel Pipeline:** Live captures on X11, Windows, and macOS stay exclusively in RAM (Wayland XDG Desktop Portal Screenshot writes a portal-managed temporary file URI that ShellMind Vision reads into RAM and immediately unlinks).
- **Hardened Localhost HTTP/SSE:** Enforces single allowlisted `Host` (`403`), `Origin` rejection (`403`), constant-time RFC 7235 case-insensitive `Bearer` auth (`401`), `Content-Type: application/json` (`415`), non-blocking SSE eviction, non-loopback `--host` refusal, and 16 MiB body cap (`413`).
- **Global `SafetyPolicy` & Redaction:** Password subtrees and overlapping OCR blocks unconditionally serialize as `••••••••`; password managers are blocked across every observation, capture, input, A11y, and window-control tool; `launch_app` uses OS-indexed allowlists only; malformed `policy.toml` fails closed.
- **Pinned 124-Model SHA-256 & SLSA Provenance:** Every `tessdata_fast` 4.1.0 model is verified against a compile-time pinned SHA-256 digest; verify any release archive with:
  ```bash
  gh attestation verify shellmind-vision-v4.0.0-x86_64-unknown-linux-gnu.tar.gz --repo qira-dev/ShellMind-Vision
  ```

See [docs/security-model.md](docs/security-model.md) and [SECURITY.md](SECURITY.md).

---

## Workspace Architecture

ShellMind Vision is organized as a **9-crate** Pure-Rust Cargo workspace (zero runtime Node.js, Python, PowerShell, or AppleScript dependencies; all OS integrations compile natively via Cargo):

```text
ShellMind-Vision/
├── Cargo.toml                         # Workspace root (Rust 2024 Edition, clippy::pedantic, unsafe_code = "warn")
├── Cargo.lock                         # Locked dependency graph enforced across all 3-OS CI & release builds
├── deny.toml                          # cargo-deny v2 supply-chain license, wildcard & crates.io-only policy
├── .gitattributes                     # Deterministic LF line endings across Linux, macOS & Windows checkouts
├── install.sh / install.ps1           # Rate-limit-free redirect + SHA256SUMS.txt one-command installers
├── Dockerfile                         # Minimal multi-stage OCI container image (`ghcr.io` ready)
├── packaging/
│   └── PKGBUILD                       # Arch Linux / AUR packaging manifest
├── Formula/
│   └── shellmind-vision.rb            # Official Homebrew formula (macOS ARM64/Intel & Linux ARM64/x64 + completions)
├── .github/
│   ├── workflows/
│   │   ├── ci.yml                     # SHA-pinned 3-OS CI (fmt, Clippy, tests, PS1 AST, offline MCP & completions gate)
│   │   ├── benchmarks.yml             # Zero-maintenance binary-footprint, vision microbench & MCP latency gate
│   │   └── release.yml                # 4-way tag-parity check, 6-target release matrix & SLSA provenance attestation
│   ├── ISSUE_TEMPLATE/                # Structured Bug, OS/OCR Compatibility & Feature Request forms
│   └── pull_request_template.md       # Cross-OS invariant & verification PR checklist
├── scripts/
│   └── run_benchmarks.sh              # Reproducible binary-size, Rust microbench, SVG dogfood & MCP latency runner
├── .claude-plugin/
│   ├── plugin.json                    # Claude Code / agent plugin manifest (`skills: ["./skills/"]`)
│   ├── marketplace.json               # GitHub Marketplace index (`qira-dev/ShellMind-Vision`)
│   └── icon.png                       # 256x256 supersampled plugin icon
├── .mcp.json                          # Standalone & plugin stdio MCP configuration (`shellmind-vision stdio`)
├── RULE.md / SKILL.md                 # Root agent rules & master skill overview
├── rules/AGENTS.md                    # Always-on deterministic grounding, Gate-0 language & SafetyPolicy rules
├── skills/
│   ├── shellmind-vision/SKILL.md      # Primary ShellMind Vision skill (embedded into binary via include_str!)
│   ├── vision-control/SKILL.md        # Silent @eN background A11y control & diff-verification workflow
│   └── vision-inspect/SKILL.md        # Deterministic screenshot, 124-language OCR & SVG inspection workflow
├── plugins/
│   ├── antigravity/                   # Native Antigravity plugin bundle (`plugin.json`, `mcp_config.json`, rules, skills)
│   ├── claude-plugin/                 # Synced Claude Code plugin bundle
│   └── manifests/                     # Portable `mcp.json` & OpenAI Codex `codex.mcp.toml` templates
├── assets/                            # Adaptive dark/light SVG wordmarks, geometric logos & favicons
├── docs/
│   ├── BLUEPRINT.md                   # End-to-end Pure-Rust system architecture & OS backend specification
│   ├── PLANNING.md                    # Crate selection & milestone engineering plan
│   ├── ROADMAP.md                     # Phased 3-OS implementation & parity roadmap
│   ├── mcp.md                         # Complete 36-tool & 5-resource MCP 2025-11-25 reference
│   ├── security-model.md              # Localhost HTTP/SSE gates, SafetyPolicy, InputGuard & OS boundary model
│   ├── ocr-languages.md               # 3-tier script-aware OCR routing & Gate-0 124-language catalog guide
│   └── benchmarks.md                  # Reproducible SLOs, live host measurements & CI telemetry artifacts
└── crates/
    ├── shellmind-core/                # HiDPI coordinate algebra (`coords`), `@eN` `RefRegistry`, structural UI diff,
    │                                  # v5 zero-copy frame/truth contracts (`v5`), `SafetyPolicy` masking, RAII `InputGuard`
    ├── shellmind-platform/            # Async OS-agnostic platform & `StreamCapturer` traits + `MockPlatformBackend`
    ├── shellmind-platform-linux/      # Wayland XDG Portals, X11 RAM/XTest, `zbus` AT-SPI2, WM, `stream_adapter`
    ├── shellmind-platform-windows/    # Per-Monitor DPI v2, `PrintWindow`/`BitBlt`, COM UIA, WinRT OCR, `stream_adapter`
    ├── shellmind-platform-macos/      # Quartz Retina, `AXUIElement`, Apple Vision OCR, `stream_adapter`
    ├── shellmind-vision/              # SIMD preprocessing (`simd`), SVG (`svg`), 1px contour (`contour`),
    │                                  # occlusion DAG (`occlusion`), BCEA calibration (`calibration`), SoM, fusion,
    │                                  # 3-tier script-aware OCR router (`ocr/mod`, `onnx_ppocr`, `tesseract`, `models`)
    ├── shellmind-temporal/            # Pure-Rust ring buffer (`ring`), move/dirty compositor (`delta`), SAD motion
    │                                  # (`motion`), stability gate (`stability`), `ActionProof` (`proof`), video (`video`)
    ├── shellmind-mcp/                 # MCP 2025-11-25 server (`schemas`, `handlers`, concurrent `stdio`, `http`/SSE, `auth`)
    │   └── tests/
    │       ├── security_and_protocol.rs   # End-to-end HTTP security gates (401/403/413/415) & MCP protocol tests
    │       └── readme_tool_sync.rs        # CI drift gate verifying all 36 tools & 5 resources stay synced with docs
    └── shellmind-cli/                 # Single binary (`shellmind-vision`): detached singleton daemon (`up`/`down`/`restart`),
                                       # rolling `logs`, `doctor`, `engine`, `lang`, `bench`, `completions` & `plugin_installer`
```

## Contributing & Architecture Invariants

External contributions—new OS compositor integrations, accessibility patterns, OCR language tuning, and IDE plugin targets—are welcome! Every PR is automatically verified for zero Clippy warnings, 3-OS compilation parity, benchmark SLO compliance, and zero tool-catalog documentation drift:

1. **Read the Engineering Invariants:** Follow [**`CONTRIBUTING.md`**](CONTRIBUTING.md) (Zero External Runtimes, Zero-Disk-Write RAM pipeline, RAII `InputGuard`, script-aware OCR guards, `SafetyPolicy` redaction, and `readme_tool_sync.rs` parity).
2. **Run the Local Verification & Benchmark Gate:**
   ```bash
   cargo fmt --all -- --check
   RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   bash scripts/run_benchmarks.sh
   ```

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
