# ShellMind Vision — Master Architecture Blueprint

> **Vision Statement:** A **100% Pure-Rust**, single-binary, open-source **Deterministic OS Vision, Accessibility & Computer-Use MCP Platform** engineered for **equal, maximum-potential native performance** across **Linux, Windows, and macOS**.
>
> **Core Principle:** Zero shortcuts. Zero superficial shell/PowerShell/Python wrappers. Zero Vision-LLM coordinate guessing. Every AI agent gets identical, sub-100ms, deterministic desktop perception and control regardless of host OS.

---

## 1. Architectural Shift: Why Pure Rust from Scratch?

| Dimension | Legacy Stack (Mixed) | New ShellMind Vision (100% Pure Rust) |
| :--- | :--- | :--- |
| **Runtime Dependencies** | Node.js + Python 3 (`gi`/AT-SPI) + PowerShell + Bash + Swift CLI + vendored Linux-only binary | **Zero external runtimes** — one native binary per OS+Arch (`shellmind-vision`) |
| **Process Model** | 4–6 subprocess hops per action (`stdio -> node daemon -> computer-use-linux / python / powershell / rust / tesseract`) | **1 long-lived native daemon** (in-process async Tokio runtime, zero IPC serialization hops) |
| **Windows / macOS Parity** | Shell/PS1 scripts with empty MCP `inputSchema`, 300–800ms per-call spawn tax, missing actions | **First-class native OS drivers** (Win32/UIA/WGC/WinRT OCR on Windows; AXUIElement/ScreenCaptureKit/Apple Vision on macOS) |
| **Linux Compositor Support** | GNOME-centric extension + closed vendored binary | **Native multi-compositor** (XDG Portal + wlroots/PipeWire + X11 SHM, GNOME, KDE KWin, Hyprland, Sway, X11) |
| **Agent Grounding** | Raw `(x, y)` coordinates + flat OCR dumps | **Tri-Layer Semantic Fusion** (Accessibility + Script-Aware Hybrid OCR + Visual Icons) with Playwright-style **`@e1` Element Refs** + **UI Delta Diffs** |
| **Security & Reliability** | Retrofitted patches across 4 languages | **Compile-time typed invariants**, strict localhost/token auth, RAII input-release guards, UIPI/TCC/Screen-Lock awareness, deterministic error codes |

---

## 2. High-Level System Architecture

```mermaid
flowchart TB
    subgraph Clients["AI Agents & MCP Hosts (Claude Code, Antigravity, Cursor, Zed, Windsurf, Codex)"]
        C1["Stdio Transport (shellmind-vision stdio)"]
        C2["Streamable HTTP / SSE (127.0.0.1:39200/mcp)"]
    end

    subgraph Daemon["Single Native Binary: shellmind-vision (Tokio Async Runtime)"]
        MCP["shellmind-mcp\nJSON-RPC 2.0 + MCP 2025-11-25/2024-11-05\nHost/Origin/Bearer Auth + Typed Schemars"]
        CORE["shellmind-core\n@eN Ref Registry | HiDPI Coord Algebra\nEvent Wait Engine | UI Delta Diff | Safety Policy"]
        VISION["shellmind-vision\nHybrid OCR Router | Unsharp/Contrast Pipeline\nONNX UI Icon & SoM Grounding | SVG (roxmltree+kurbo)\nTri-Layer Fusion Engine"]
        PLAT["shellmind-platform\nOS-Agnostic Async Traits"]
    end

    subgraph Drivers["Compile-Time Native OS Backends (Equal First-Class Parity)"]
        LIN["shellmind-platform-linux\nPipeWire/Portal/X11 Capture\natspi+zbus D-Bus | reis/libei Input\nGNOME/KWin/Hyprland/Sway/X11 WM"]
        WIN["shellmind-platform-windows\nWGC / DXGI Duplication\nUIA COM Patterns | SendInput Unicode\nWindows.Media.Ocr (WinRT)"]
        MAC["shellmind-platform-macos\nScreenCaptureKit (IOSurface)\nAXUIElement Read/Write | CGEvent\nApple Vision (Neural Engine)"]
    end

    C1 --> MCP
    C2 --> MCP
    MCP --> CORE
    CORE --> VISION
    CORE --> PLAT
    VISION --> PLAT
    PLAT -.->|cfg target_os=linux| LIN
    PLAT -.->|cfg target_os=windows| WIN
    PLAT -.->|cfg target_os=macos| MAC
```

---

## 3. Cargo Workspace Topology

```text
ShellMind-Vision/
├── Cargo.toml                          # Workspace manifest (Rust 2024 edition, MSRV pinned)
├── docs/BLUEPRINT.md                   # This document
├── docs/ROADMAP.md                     # Phased milestones & release matrix
├── docs/PLANNING.md                    # Sprint-level build & verification plan
├── crates/
│   ├── shellmind-core/                 # Domain types, CoordSpace algebra, RefMap, Diff, Safety, Config
│   ├── shellmind-platform/             # PlatformBackend traits + MockBackend for deterministic testing
│   ├── shellmind-platform-linux/       # Pure-Rust Linux backend (Wayland + X11 + AT-SPI2 + libei)
│   ├── shellmind-platform-windows/     # Pure-Rust Windows backend (UIA + WGC/DXGI + SendInput + WinRT OCR)
│   ├── shellmind-platform-macos/       # Pure-Rust macOS backend (AXUIElement + ScreenCaptureKit + CGEvent + Vision)
│   ├── shellmind-vision/               # OCR router, ONNX PP-OCR, UI/Icon detector, SoM renderer, SVG parser, Fusion
│   ├── shellmind-mcp/                  # MCP protocol server (stdio + axum HTTP/SSE), auth, typed schemas, resources
│   └── shellmind-cli/                  # Single binary entrypoint (`shellmind-vision`) & daemon lifecycle manager
├── plugins/
│   ├── claude-plugin/                  # .claude-plugin/plugin.json, .mcp.json, skills/, RULE.md
│   └── manifests/                      # Cursor, Antigravity, Windsurf, Zed, Codex ready configs
├── tests/
│   ├── fixtures/                       # Golden PNG/WebP/BMP/SVG/HiDPI/multilingual test corpus
│   └── e2e/                            # Cross-platform live & mock MCP integration harness
└── .github/workflows/                  # 6-target CI build, clippy/fmt, live OS E2E, SHA256 release pipeline
```

---

## 4. Platform Abstraction Contract (`shellmind-platform`)

Every operating system implements the **exact same 8 async trait interfaces**. No OS is permitted to stub core traits with empty no-ops; any genuinely OS-restricted capability must advertise structured capability flags in `PlatformCapabilities` and fail with explicit, actionable error codes (e.g., `PERMISSION_DENIED_ACCESSIBILITY`, `PERMISSION_DENIED_SCREEN_RECORDING`).

### 4.1 Trait Surface

```rust
#[async_trait]
pub trait PlatformBackend: Send + Sync {
    fn capabilities(&self) -> PlatformCapabilities;
    fn monitors(&self) -> &dyn MonitorProvider;
    fn windows(&self) -> &dyn WindowManager;
    fn capture(&self) -> &dyn ScreenCapturer;
    fn a11y(&self) -> &dyn AccessibilityProvider;
    fn input(&self) -> &dyn InputInjector;
    fn launcher(&self) -> &dyn AppLauncher;
    fn clipboard(&self) -> &dyn ClipboardProvider;
    fn native_ocr(&self) -> Option<&dyn NativeOcrEngine>;
    async fn doctor(&self) -> DoctorReport;
}
```

### 4.2 Native Driver Matrix (Zero-Compromise Parity)

| Capability | Linux (`shellmind-platform-linux`) | Windows (`shellmind-platform-windows`) | macOS (`shellmind-platform-macos`) |
| :--- | :--- | :--- | :--- |
| **Screen & Window Capture** | 1. **Pure-Rust Wayland `ext-image-copy-capture` / `wlr-screencopy`** (zero C-lib linking, Hyprland/Sway/wlroots)<br>2. **XDG Desktop Portal Screenshot + optional `dlopen` PipeWire stream** (`ashpd` + persisted `restore_token`, avoids hard `libpipewire.so` ABI break across distros)<br>3. **X11 MIT-SHM** (`x11rb`) fallback<br>*100% RAM, zero `/tmp` writes* | 1. **Windows.Graphics.Capture (WGC)** per-window & per-monitor (`windows` crate)<br>2. **DXGI Desktop Duplication** for ultra-low-latency full display<br>3. **PrintWindow (`PW_RENDERFULLCONTENT`)** for occluded/background window capture<br>*100% RAM* | 1. **ScreenCaptureKit** (`SCContentFilter` + `SCScreenshotManager` / `SCStream` via `IOSurface`) for exact display or single window (including occluded windows)<br>2. Zero `/tmp` files, no `screencapture` CLI subprocesses |
| **Window Manager** | Auto-detected adapter chain:<br>• GNOME Shell D-Bus (optional extension)<br>• KDE KWin scripting/D-Bus<br>• Hyprland Unix socket IPC<br>• Sway/i3 IPC<br>• X11 EWMH (`_NET_CLIENT_LIST`)<br>• AT-SPI2 fallback (tagged `id_space: "atspi"`, `window_id: None`) | Native Win32 `EnumWindows`, `DwmGetWindowAttribute` (`DWMWA_EXTENDED_FRAME_BOUNDS` for exact non-shadow bounds), `GetForegroundWindow`, `SetWindowPos`, `ShowWindow`, `IVirtualDesktopManager` | `CGWindowListCopyWindowInfo` (exact `CGWindowID`, PID, layer, bounds, owner) + `AXUIElement` window manipulation (`AXPosition`, `AXSize`, `AXMain`, `AXMinimized`, `AXRaise`) + `NSRunningApplication::activate` |
| **Deep Accessibility Tree & Electron/Browser Activation** | Pure-Rust **`atspi` + `zbus`** direct D-Bus (zero Python!):<br>• Sets `org.a11y.Status.IsEnabled = true` so Chromium/Electron/GTK apps expose DOM trees dynamically<br>• Per-call D-Bus timeout (`500ms`) + total walk deadline + partial-tree return (`timed_out`, `truncated`)<br>• Actions: `ActionProxy::do_action`, `EditableTextProxy::set_text_contents`, `ValueProxy`, `SelectionProxy`, `ComponentProxy::grab_focus`<br>• Stale-node guard (`expect_name`, `expect_role`, `uid` verification) | Pure-Rust **`uiautomation` / `windows` COM UIA** (dedicated MTA worker thread):<br>• `TreeWalker::ControlViewWalker` + `CacheRequest` (batch-fetches properties in 1 COM roundtrip -> **10x faster**)<br>• Automatic `WM_GETOBJECT` / UIA listener activation for Chromium/Electron/WebView2 apps<br>• Patterns: `InvokePattern`, `ValuePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ScrollPattern`, `LegacyIAccessiblePattern`<br>• Works on **background windows** without moving the mouse | Pure-Rust/ObjC2 **`AXUIElement`** (`accessibility-sys` / `objc2`):<br>• Automatically sets **`AXManualAccessibility = true`** & **`AXEnhancedUserInterface = true`** on Chromium/Electron/Browser apps (critical—without this, VS Code/Chrome/Slack return empty AX trees on macOS!)<br>• `AXUIElementCopyMultipleAttributeValues` (batched IPC) + deadline + partial return<br>• Actions: `AXPress`, `AXConfirm`, `AXCancel`, `AXShowMenu`, `AXRaise`, `AXIncrement`/`AXDecrement`, `AXSetAttributeValue(kAXValueAttribute)`<br>• Works on **background windows** without moving the mouse |
| **Input Injection & OS Edge-Case Guards** | 1. Wayland: **`reis` (`libei`)** via XDG RemoteDesktop Portal (compositor-native, secure)<br>2. X11: **`x11rb` XTest** extension<br>3. Optional `uinput` backend for headless/wlroots<br>• Full Unicode typing (keysym + safe clipboard-paste restore for Bengali/CJK/Emoji)<br>• Screen-lock probe (`org.freedesktop.ScreenSaver.GetActive` -> `SCREEN_LOCKED`) | **`SendInput`** (`INPUT_MOUSE` + `INPUT_KEYBOARD` with `KEYEVENTF_UNICODE` for 100% lossless Bengali/CJK/Emoji typing, zero `SendKeys` escaping bugs) + Per-Monitor DPI v2<br>• **UIPI Elevation Check:** compares target PID `TOKEN_ELEVATION` vs daemon and returns explicit `ELEVATION_REQUIRED_UIPI` instead of silently dropping events | **`CGEvent`** (`CGEventCreateMouseEvent`, `CGEventCreateKeyboardEvent`, `CGEventKeyboardSetUnicodeString` for lossless Unicode, smooth pixel scroll)<br>• **Secure Input Check:** probes `IsSecureEventInputEnabled()` and returns `SECURE_INPUT_ACTIVE` instead of silently failing `type_text` |
| **Script-Aware Native OS OCR** | Dynamically loaded ONNX **PP-OCRv5/v6** (`ort` via `load-dynamic` so core binary stays `< 20 MB`) + optional **Tesseract** fallback (123+ languages including Bengali/Indic) | Built-in WinRT **`Windows.Media.Ocr.OcrEngine`** (only for scripts reported by `AvailableRecognizerLanguages`) + automatic fallback to ONNX PP-OCR / Tesseract for unsupported scripts (e.g., Bengali/Indic) | Built-in **Apple Vision** (`VNRecognizeTextRequest` on Neural Engine, `< 30ms`, ~18 supported scripts) + automatic fallback to ONNX PP-OCR / Tesseract for unsupported scripts (e.g., Bengali/Hindi/Indic) |
| **App Launcher** | Allowlisted XDG `.desktop` scanner (`~/.local/share/applications`, `/usr/share/applications`, Flatpak, Snap) + Accessibility env injection (`ACCESSIBILITY_ENABLED=1`, `--force-renderer-accessibility`) + new-window polling (never matches stale pre-existing window) | Start Menu `.lnk` + UWP `shell:AppsFolder` + Registry App Paths allowlist + `CreateProcessW` with accessibility flags + new-HWND polling | `/Applications`, `~/Applications`, `/System/Applications` bundle scanner (`NSWorkspace` / `LSApplicationWorkspace` via bundle ID) + Accessibility launch args + new-window polling |
| **Clipboard & System** | Wayland `wl-clipboard`/DataControl or `arboard` (text + PNG image) | Win32 Clipboard API (`arboard` / `windows` — text + DIB/PNG image) | `NSPasteboard` (`arboard` / `objc2` — text + PNG/TIFF image) |

---

## 5. Coordinate System & HiDPI Mathematical Contract

One of the highest-impact bugs in desktop automation is coordinate drift across 4K displays, fractional scaling (125%, 150%, 175%), Apple Retina (2x), negative coordinates on left/top secondary monitors, and window-cropped captures.

**ShellMind Vision enforces strongly-typed coordinate wrappers at the Rust type level** (zero raw untyped `(i32, i32)` mixing):

```rust
pub struct LogicalPoint  { pub x: f64, pub y: f64 } // OS Desktop / Input Space (may be negative on secondary monitors)
pub struct PhysicalPoint { pub x: i32, pub y: i32 } // Raw Capture Framebuffer Pixels (origin 0,0)
pub struct WindowPoint   { pub x: f64, pub y: f64 } // Relative to target window top-left
pub struct NormalizedPt  { pub x: f64, pub y: f64 } // [0.0 .. 1.0] within capture bounds
```

### Mandatory Conversion Invariants
1. **Monitor Topology Snapshot:** Every capture attaches a `CaptureTransform`:
   - `origin_logical: LogicalPoint` (window top-left or virtual desktop origin, supporting negative coordinates)
   - `scale_x: f64`, `scale_y: f64` (`capture_image_px / logical_span`)
   - `monitor_dpi_scale: f64` (e.g., `1.0`, `1.25`, `1.5`, `2.0`)
2. **Unified Emission:** Every OCR word, OCR line, Visual UI box, and Accessibility node is converted **before fusion and caching** into canonical `LogicalRect` (`screen_bbox`, `screen_center`) AND preserves `window_bbox` / `image_bbox` for auditability.
3. **Zero Silent Downscaling Loss:** Captures for OCR run at full native resolution (or capped only when returning preview PNGs to the LLM, while OCR still processes the unscaled RAM buffer).
4. **SVG Viewport Mapping:** In `inspect_svg`, if root `<svg>` specifies `viewBox="min_x min_y vb_w vb_h"` and explicit `width`/`height`, emit both `user_bbox` (SVG user units) and `viewport_bbox` mapped via:
   - `vx = (ux - min_x) * (width / vb_w)`
   - `vy = (uy - min_y) * (height / vb_h)` (respecting `preserveAspectRatio`).

---

## 6. Beyond OCR: The Tri-Layer Vision & Grounding Engine (`shellmind-vision`)

ShellMind Vision is **NOT merely an OCR wrapper**—it is a **3-Layer Deterministic Grounding Engine** that handles native apps, Electron/Chromium apps, terminals, SVGs, AND non-accessible canvases/games/Figma seamlessly:

```mermaid
flowchart LR
    RAW["In-Memory Frame Buffer (RAM)\n+ CaptureTransform"] --> L2["Layer 2: Script-Aware Hybrid OCR\n1. OS-Native OCR (Apple Vision / WinRT)\n   only when script supported\n2. Dynamic ONNX PP-OCRv5/v6 (Multi-Script)\n3. Tesseract Fallback (123+ Langs e.g. ben/hin)\nWord-Level BBoxes + text_raw"]
    RAW --> L3["Layer 3: Visual UI & Icon Detector\n1. Pure-Rust Fast Contour/Edge/Color Segmenter\n2. Optional ONNX UI/Icon Detector (OmniParser-class)\n3. Optional Set-of-Mark [1] [2] Annotated Overlay"]
    OS["Live OS Accessibility Tree\n(AT-SPI2 / Win32 UIA / macOS AX)"] --> L1["Layer 1: Semantic Tree\nExact UTF-8 labels, roles, states,\neditable values, silent invoke handles"]

    L1 --> FUSE["Tri-Layer Fusion Engine\nIoU + Center-Containment + Role Matching\nin Canonical Logical Coordinates"]
    L2 --> FUSE
    L3 --> FUSE

    FUSE --> OUT["Unified Semantic Snapshot\n• @e1, @e2, ... Stable Actionable Refs\n• Token-Budgeted YAML/JSON Tree (10x fewer tokens)\n• UI Delta Diff vs Previous Snapshot\n• Optional Annotated SoM Preview PNG"]
```

### Key Innovations in `shellmind-vision`
1. **3-Tier Script-Aware Adaptive OCR Pipeline (`ocr_engine: "auto" | "native" | "onnx" | "tesseract"`):**
   - **Script-Capability Check (Critical):** Apple Vision (~18 scripts) and Windows.Media.Ocr (installed language packs only) do **not** natively cover every script (for example, Bengali `ben` or Hindi `hin`). `OcrRouter` inspects `native_ocr.supported_languages()` at runtime and routes to Tier 1 **only** when every requested language is natively supported; unsupported scripts automatically route to Tier 2 (ONNX Multi-Script) or Tier 3 (Tesseract 123+ languages) with zero silent accuracy drop.
   - **Tier 1 (macOS & Windows when script supported):** OS-native hardware-accelerated OCR (`VNRecognizeTextRequest` on macOS, `Windows.Media.Ocr` on Windows) — `< 50ms`, zero model downloads, native Retina/DPI quality.
   - **Tier 2 (Linux default + cross-OS multi-script):** Dynamically loaded **ONNX Runtime (`ort` `load-dynamic`)** running quantized **PP-OCRv5/v6** detection + recognition models — keeps the core binary `< 20 MB` while handling dark mode, colored buttons (Rec.709 / RGB, no destructive global inversion), multi-column layouts, tables, and dense small UI fonts far better than Tesseract.
   - **Tier 3 (Universal 123+ Language Fallback):** Tesseract engine with explicit error propagation (`OCR_ENGINE_FAILED` if all passes fail, never silent empty results), per-word bounding boxes (`match_bbox`, `match_center`), and preserved `text_raw` alongside normalized `text`.
2. **Tri-Layer Element Fusion & `@eN` Handle Registry:**
   - Every observable element gets a short, monotonic session handle (`@e1`, `@e2`, …) stored in `RefRegistry` (TTL-bound & snapshot-versioned) containing:
     - `source`: `"a11y+ocr" | "a11y" | "ocr" | "visual_icon"`
     - `role`, `name`, `value`, `states` (`focused`, `enabled`, `checked`, `expanded`, `password`)
     - `logical_bbox`, `logical_center`
     - `native_handle` (AT-SPI path / UIA RuntimeId / AXUIElement ref) + verification fingerprint `(expected_name, expected_role, pid)`
   - **Fallback transparency:** When an agent calls `act(ref="@e14", action="click")`, ShellMind tries **silent background native invoke** first (zero cursor hijack) if `mode: "auto"` and supported, verifies state change, and falls back to exact `LogicalPoint` hardware input if the widget has no invoke pattern (e.g., canvas/icon).
3. **Pure-Rust Standards-Compliant SVG Engine (`roxmltree` + `kurbo`):**
   - Replaces ad-hoc string scanning with **`roxmltree`** (full XML 1.0 compliance: namespaces, CDATA, comments, numeric/named entities, quoted `>`, self-closing `<defs/>`, nested `<svg>`) + **`kurbo::BezPath`** (exact SVG path bounding boxes for all commands `M/L/H/V/C/S/Q/T/A/Z`, true cubic/quadratic/arc extrema, not control-point hull approximations!) + full affine matrix stack (`translate`, `scale`, `rotate`, `skewX`, `skewY`, `matrix`) + `<use>`/`<symbol>` resolution + `viewBox`→viewport scaling.
4. **Set-of-Mark (SoM) Visual Grounding Mode (Opt-In):**
   - When an app is a pure canvas (Figma, game, remote desktop, custom OpenGL/WebGL), `observe_ui(include_som_image=true)` renders crisp numbered tags `[e1]`, `[e2]`, ... directly onto a downscaled preview PNG in RAM so multimodal agents can pick `@eN` deterministically without ever guessing raw `(x, y)` coordinates.

---

## 7. Unified Agent-First MCP Tool Surface (32 Tools — 100% 3-OS Parity)

Every tool schema is **auto-generated at compile time from Rust structs via `schemars`** — guaranteeing 100% identical, strictly typed `inputSchema` across Linux, Windows, and macOS.

### Category A: High-Level Agent Observation & Grounding (Flagship)
| Tool | Purpose |
| :--- | :--- |
| `observe_ui` | **Primary agent perception tool.** Captures window/screen in RAM + walks native A11y tree + runs OCR/Icon fusion -> returns compact YAML/JSON tree with `@e1..@eN` refs, optional `diff_since_snapshot_id`, and optional Set-of-Mark preview PNG. |
| `query_ui` | Semantic selector query across live desktop (`window_id`, `role`, `name_contains`, `text_contains`, `focused_only`, `visible_only`, `app_id`, `include_ocr`, `languages`) returning matching `@eN` refs in milliseconds without full-screen OCR when A11y suffices. |
| `wait_for` | Adaptive waiter (`text_appears`, `text_disappears`, `element_appears`, `window_opens`, `screen_changes`) with timeout & delta output — eliminates agent polling loops. |
| `get_ui_diff` | Computes structural & textual delta between two `snapshot_id`s (added/removed/changed elements and text regions). |

### Category B: Semantic & Background Actions (No-Mouse First)
| Tool | Purpose |
| :--- | :--- |
| `act` | Unified semantic actuator on `@eN` ref: `click`, `double_click`, `right_click`, `press` (silent A11y), `toggle`, `select`, `expand`, `collapse`, `focus`, `hover`, `scroll_into_view`. Supports `background: true` (zero cursor hijack) and `verify: true` (auto post-action diff). |
| `fill` | Sets text into an input `@eN` ref (prefers native A11y `set_value`, falls back to focus + select-all + Unicode `type_text`), with automatic verification and password-field masking in logs/outputs. |
| `batch_actions` | Executes a deterministic multi-step sequence (`[fill @e1, fill @e2, act @e3 click, wait_for text="Dashboard"]`) in a single MCP roundtrip with abort-on-failure and final UI diff. |

### Category C: Deterministic Vision, OCR & SVG Inspection
| Tool | Purpose |
| :--- | :--- |
| `screenshot_and_ocr` | Backward-compatible + upgraded RAM capture + Tri-Layer OCR/A11y fusion with exact logical coordinates and word-level matches. |
| `inspect_image_ocr` | Single (`file_path`) or sequential batch (`file_paths`) OCR + UI box detection for `.png`, `.jpg`, `.jpeg`, `.webp`, `.bmp`, `.tiff`, `.svg`. |
| `find_text_in_image` | Returns exact word-span `match_bbox` and `match_center` for target substrings. |
| `inspect_svg` | Exact `roxmltree` + `kurbo` SVG structural parser returning `viewBox`, viewport-scaled bboxes, `<text>`/`<tspan>` coords, shapes, and `<defs>`/`<use>`. |
| `screenshot` | Raw/annotated capture of full screen, specific monitor, window (`window_id`/`app_id`), or region rect (PNG/JPEG/WebP, 100% RAM). |
| `ensure_language` | Lists or downloads SHA-256-verified OCR language models (ONNX / Tesseract 123+ languages) atomically with live cache invalidation. |

### Category D: Window, Monitor & Application Lifecycle
| Tool | Purpose |
| :--- | :--- |
| `list_monitors` | Multi-monitor geometry, logical bounds, physical pixels, DPI scale factor, primary flag. |
| `list_windows` | All visible windows with canonical `window_id`, `id_space`, `pid`, `app_id`, `title`, `focused`, `minimized`, `monitor_id`, `bounds` (logical). |
| `focused_window` | Returns active window metadata and owning app. |
| `list_apps` | Running GUI applications + launchable allowlisted apps. |
| `launch_app` | Allowlisted app launcher across Linux/Windows/macOS; injects accessibility flags; waits for new window registration; returns `launch_timeout` (`isError: true`) if window never renders. |
| `activate_window` | Focuses/unminimizes a target window. |
| `move_window` | Moves window in validated logical monitor coordinates. |
| `resize_window` | Resizes window in validated logical coordinates. |
| `close_window` | Gracefully closes a target window (with safety policy check). |

### Category E: Low-Level Hardware Input (When Needed for Canvases/Games)
| Tool | Purpose |
| :--- | :--- |
| `click` | Hardware mouse click (`left`/`right`/`middle`, `single`/`double`/`triple`, modifiers) at logical `(x, y)` or `@eN` ref. |
| `drag` | Smooth interpolated mouse drag between two logical points or `@eN` refs. |
| `scroll` | Pixel/line horizontal & vertical scrolling at target point or `@eN` ref. |
| `type_text` | Lossless Unicode text typing (English, Bengali, CJK, Emoji, code symbols). |
| `press_key` | Normalized cross-OS key chords (`Mod+C` auto-maps to `Cmd+C` on macOS and `Ctrl+C` on Linux/Windows; plus explicit `Ctrl`, `Alt`, `Super`/`Meta`, `Shift`). |

### Category F: Clipboard & Deep Accessibility Introspection
| Tool | Purpose |
| :--- | :--- |
| `clipboard_read` | Reads clipboard text or image metadata (with size cap & opt-in secret redaction). |
| `clipboard_write` | Writes text or image to OS clipboard. |
| `deep_a11y_tree` | Raw bounded accessibility tree walk (replaces Linux-only `deep_atspi_tree`; works identically on AT-SPI2, UIA, and AXUIElement). |
| `a11y_invoke_node` | Direct native accessibility invocation with mandatory stale-path verification (`expect_name`, `expect_role`). |

### Category G: Diagnostics & MCP Resources
| Tool / Resource | Purpose |
| :--- | :--- |
| `doctor` | Live self-diagnostics: OS/compositor detection, Screen Recording & Accessibility permission status, capture backend probe, OCR engines available, monitor DPI table, and remediation commands. |
| **MCP Resources** | `vision://monitors`, `vision://windows`, `vision://focused`, `vision://snapshot/latest`, `vision://capabilities` (zero-tool-call read access for MCP 2025 clients). |

---

## 8. Non-Negotiable Security & Reliability Invariants (Baked In From Day 1)

Every defect found during the Principal Systems Audit becomes a hard architectural invariant from Day 1:

1. **Zero Browser Takeover / DNS Rebinding:**
   - Default bind strictly `127.0.0.1:39200` (opt-in reverse-proxy host allowlist via `SHELLMIND_VISION_ALLOWED_HOSTS`, wildcards rejected).
   - Reject ANY request with an `Origin` header (`403`) — browsers send it, native MCP clients do not.
   - Strict `Host` validation (`403`), `Content-Type: application/json` enforcement on `POST` (`415`), constant-time `Authorization: Bearer <token>` comparison (`401`, token file mode `0600` on Unix / current-user-only DACL on Windows).
   - Hard 16 MiB body cap returning `413 Payload Too Large` before closing the connection cleanly.
2. **No Arbitrary Command Execution (`launch_app`):**
   - Strictly allowlisted installed desktop apps (`.desktop` / Start Menu / `.app` bundles) only. No raw `/bin/sh` or arbitrary executable path fallback.
3. **Password, Sensitive Field & Token-Budget Protection:**
   - A11y nodes marked `password` / `IsPassword` / `AXSecureTextField` have their values masked (`"••••••••"`) in all snapshots, logs, and diffs unless explicitly permitted by local user config.
   - Optional confirmation/denylist policy file (`policy.toml`) to block actions on sensitive apps (password managers, banking browsers, host personal browser isolation).
   - Every tree/snapshot tool enforces a configurable `max_output_bytes` & `max_nodes` budget with viewport-visible interactive prioritization so huge DOMs never flood an AI agent's context window.
4. **RAII Stuck-Input Protection (`InputGuard`):**
   - Tracks all pressed mouse buttons and keyboard modifiers (`Ctrl`, `Shift`, `Alt`, `Super`/`Cmd`) in an RAII guard + signal handler so a mid-drag/mid-chord error, timeout, or crash **always** releases held keys/buttons and never leaves the user's desktop stuck.
5. **Singleton Daemon, Auto-Upgrade & OS-Standard Paths (Zero Repo Pollution):**
   - OS-native advisory lock (`flock` with `O_CLOEXEC` on Unix; named Mutex on Windows) — **impossible** to leak across child processes.
   - PID + executable identity verification (`/proc/<pid>/exe`, `QueryFullProcessImageNameW`, `proc_pidpath`).
   - Version-skew auto-restart: `/health` returns `{ ok, pid, version, binary_sha256, os, arch }` so upgraded binaries cleanly restart stale daemons.
   - Standard OS paths (never writing logs/PIDs into the source repo):
     - **Linux:** `$XDG_RUNTIME_DIR/shellmind-vision/` (lock, pid), `$XDG_STATE_HOME/shellmind-vision/` (rotating logs 10 MiB × 3, auth token `0600`, portal restore token), `$XDG_CACHE_HOME/shellmind-vision/` (models/ONNX runtime), `$XDG_CONFIG_HOME/shellmind-vision/policy.toml`.
     - **Windows:** `%LOCALAPPDATA%\ShellMindVision\{runtime,state,logs,cache,config}` (user-only DACL).
     - **macOS:** `~/Library/Application Support/ShellMindVision/`, `~/Library/Caches/ShellMindVision/`, `~/Library/Logs/ShellMindVision/`.
   - Bounded async worker pools (OCR concurrency semaphore + max queue depth `16`, SSE session cap `64` with 25s heartbeat, per-session UUID `Mcp-Session-Id`).
6. **Anti-Silent-Fail Contract & OS Boundary Detection:**
   - Every failure returns structured `{ ok: false, error_code: "...", message: "...", recoverable: bool, hint: "..." }` and sets MCP `isError: true`.
   - Explicit boundary detection for `ELEVATION_REQUIRED_UIPI` (Windows admin target), `SECURE_INPUT_ACTIVE` (macOS secure keyboard), `SCREEN_LOCKED` (Linux/Win/macOS lock screen), and `PERMISSION_DENIED_ACCESSIBILITY` / `PERMISSION_DENIED_SCREEN_RECORDING`.
   - Timeouts on mutating actions explicitly return `state: "unknown_may_have_executed"` so agents verify before retrying.
   - Backward-compatible MCP aliases: `deep_atspi_tree` -> `deep_a11y_tree`, `atspi_invoke_node` -> `a11y_invoke_node`.
7. **Zero-Disk-Write Privacy & Integrity:**
   - Live screenshots and OCR buffers stay 100% in RAM.
   - Model & optional ONNX runtime downloads use HTTPS + pinned release URLs + **SHA-256 verification** + atomic `.tmp` rename.
   - All stdin/file inputs enforce strict size bounds (32 MiB SVG, 64 MiB image) and regular-file checks (blocks `/dev/zero` OOM).

---

## 9. Universal Multi-Host MCP Plugin Architecture (Zero Performance Overhead)

Packaging **ShellMind Vision** as a first-class AI agent plugin adds **0% runtime overhead** because plugin manifests, skills, and operational rules are static metadata files read only by the host agent — while every live tool call executes inside the single **~8.7 MB Pure-Rust singleton daemon** (`shellmind-vision stdio` proxy → local Streamable HTTP daemon).

### 9.1 Dual-Ready Repository & Embedded Binary Packaging
1. **Repository Root IS a Valid Plugin:** Pointing Claude Code or any plugin-capable agent directly at the repository root exposes everything immediately:
   ```text
   ShellMind-Vision/
   ├── .claude-plugin/plugin.json         # Claude Code manifest ("skills": "./skills/", "mcpServers": "./.mcp.json")
   ├── .mcp.json                          # Stdio singleton proxy (`shellmind-vision stdio`)
   ├── SKILL.md                           # Master agent skill guide (32 tools + Gate 0 language onboarding)
   ├── RULE.md                            # Mandatory operational rulebook (Zero Hallucination, Gate 0, Browser Isolation, Safety)
   ├── rules/AGENTS.md                    # Consolidated always-on rules for Antigravity / Codex / Universal hosts
   ├── skills/
   │   ├── shellmind-vision/SKILL.md      # Progressive-disclosure orchestrator skill
   │   ├── vision-control/SKILL.md        # Silent background A11y (`@eN` act/fill) & desktop automation skill
   │   └── vision-inspect/SKILL.md        # Gate-0 multilingual OCR, live window inspection & SVG DOM skill
   └── plugins/                           # Synced host-specific reference bundles (claude-plugin, antigravity, manifests)
   ```
2. **Embedded Assets Inside the Single Binary (`include_str!`):**
   - `shellmind-cli` embeds all canonical skill and rule files at compile time (~18 KB total), so a standalone binary downloaded via `install.sh` / `install.ps1` can run `shellmind-vision install-plugin --target <host>` on **any** machine without cloning the Git repository!

### 9.2 Verified Real Host Config Paths & Safe Non-Destructive Merging
`shellmind-vision install-plugin` NEVER writes fake/unused filenames and NEVER overwrites a user's existing MCP servers — it performs atomic read → parse → merge → write-temp → rename:

| Host (`--target`) | Real MCP Config Path (Non-Destructive Merge) | Real Skills & Rules Discovery Path |
| :--- | :--- | :--- |
| **`antigravity`** | `~/.gemini/config/plugins/shellmind-vision/mcp_config.json` + `plugin.json` | `~/.gemini/config/plugins/shellmind-vision/skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md` + `rules/AGENTS.md` |
| **`claude`** | `~/.claude.json` (`mcpServers.shellmind-vision`) | `~/.claude/skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md` |
| **`cursor`** | `~/.cursor/mcp.json` (`mcpServers.shellmind-vision`) | `~/.cursor/skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md` |
| **`windsurf`** | `~/.codeium/windsurf/mcp_config.json` (`mcpServers.shellmind-vision`) | `~/.codeium/windsurf/skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md` |
| **`zed`** | `~/.config/zed/settings.json` (`%APPDATA%\Zed\settings.json` on Windows) under **`context_servers.shellmind-vision`** | `~/.agents/skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md` |
| **`codex`** | `~/.codex/config.toml` (or `$CODEX_HOME/config.toml`) under **`[mcp_servers.shellmind-vision]`** | `~/.agents/skills/{shellmind-vision,vision-control,vision-inspect}/SKILL.md` |

---

## 10. Gate 0 Language Architecture (English Default + On-Demand Auto-Activation)

To keep installation fast and lightweight while delivering rock-solid multilingual OCR across **124+ languages** (including Bengali, Hindi, Arabic, CJK, Cyrillic, and Latin scripts):

1. **Default Language = English (`eng`) Only:**
   - On a fresh install, only English (`eng`) is active by default.
   - **macOS & Windows:** English executes immediately via hardware-accelerated OS-Native OCR (Apple Vision `VNRecognizeTextRequest` / WinRT `Windows.Media.Ocr`) with zero model downloads required.
   - **Linux:** `install.sh` pre-fetches `eng.traineddata` (~4 MB, non-fatal if offline) into `$XDG_CACHE_HOME/shellmindvision/models/`.
2. **Mandatory Gate 0 Agent Provisioning (`ensure_language`):**
   - When an agent connects and detects a non-English user/screen language (e.g., Bengali `"ben"`, Hindi `"hin"`, Japanese `"jpn"`, Arabic `"ara"`), the agent calls `ensure_language` to download the quantized `tessdata_fast` model (~0.8–2.5 MB) in `< 1s` with **zero daemon restart**.
   - **Full Backward Compatibility:** `ensure_language` accepts BOTH the legacy single-string syntax (`{"language": "list"}`, `{"language": "ben"}`, `{"language": "ben+eng"}`, `{"language": "all"}`) AND the structured array syntax (`{"languages": ["ben"], "list_only": false}`).
3. **Automatic Secondary-Language Activation + Cap (<= 3 Models):**
   - Whenever `ensure_language` installs or activates secondary language(s), ShellMind Vision persists the active ordered combo in `state_dir/active_languages.json` (and invalidates stale frame/file OCR caches):
     - Fresh install → `["eng"]`.
     - After `ensure_language({"language": "ben"})` → automatically activates `["ben", "eng"]` for all subsequent `observe_ui`, `screenshot_and_ocr`, `inspect_image_ocr`, and `find_text_in_image` calls when `languages` is omitted or `["auto"]`!
     - Installing `"all"` (124 models) keeps the active auto-combo safely capped at **at most 3 models** (prioritizing previously active secondary languages + `"eng"`) so OCR accuracy and memory never degrade.
     - Calling `ensure_language({"language": "eng"})` switches the active combo cleanly back to `["eng"]` (restoring fast OS-Native OCR on macOS/Windows).
4. **Bulletproof `TESSDATA_PREFIX` & Companion-`eng` Invariant:**
   - Whenever `ensure_language` installs any non-English model (e.g. `ben.traineddata`) into `models_dir`, it **also ensures `eng.traineddata` exists in `models_dir`** (copying from system tessdata if present or downloading via HTTPS) so combined `ben+eng` runs with `TESSDATA_PREFIX=models_dir` **never fail** due to a missing `eng.traineddata`.
   - `TesseractFallback` sets `TESSDATA_PREFIX=models_dir` **only** when every requested language's `.traineddata` exists inside `models_dir` (valid size `>= 10_000` bytes); otherwise it falls back cleanly to system Tesseract data paths.
