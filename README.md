# ShellMind Vision

**100% Pure-Rust, Single-Binary, Cross-Platform Deterministic OS Vision, Accessibility & Computer-Use MCP Platform** for **Linux, Windows, and macOS**.

- **Zero External Runtimes:** No Node.js, no Python, no PowerShell, no `osascript`, no `screencapture` CLI subprocesses.
- **Equal 3-OS Native Parity:**
  - **Linux (`shellmind-platform-linux`):** GNOME Mutter D-Bus / Hyprland IPC / X11 RandR monitors, Pure-Rust `zbus` AT-SPI2 D-Bus accessibility + silent actions, X11 EWMH + AT-SPI2 window manager, X11 RAM capture & XTest input, `.desktop` allowlisted launcher.
  - **Windows (`shellmind-platform-windows`):** Per-Monitor DPI v2, `DWMWA_EXTENDED_FRAME_BOUNDS`, `PrintWindow(PW_RENDERFULLCONTENT)` / `BitBlt` 100% RAM capture, dedicated MTA COM UIA silent actions, `SendInput` `KEYEVENTF_UNICODE` + UIPI elevation guard, WinRT `Windows.Media.Ocr`.
  - **macOS (`shellmind-platform-macos`):** CoreGraphics Retina topology & RAM capture, `AXUIElement` with automatic `AXManualAccessibility`/`AXEnhancedUserInterface` Electron activation, `CGEvent` Unicode input + `Mod+` → `Cmd+` normalization, live TCC & `IsSecureEventInputEnabled()` guards.
- **Tri-Layer Vision & Grounding (`shellmind-vision`):**
  - Standards-compliant SVG engine (`roxmltree` + `kurbo` exact cubic/quadratic/arc extrema, `<defs>`/`<symbol>`/`<use>`, `<tspan dx/dy>`, `viewBox` mapping).
  - Script-aware hybrid OCR router (never silently drops Bengali/Indic scripts), pure-Rust UI contour detector, Set-of-Mark `[e1]`, `[e2]` RAM PNG renderer, and A11y + OCR + Visual Icon fusion.
- **Hardened MCP Server (`shellmind-mcp`):**
  - **32 compile-time `schemars`-typed tools** + **5 MCP resources** (`vision://monitors`, `vision://windows`, `vision://focused`, `vision://snapshot/latest`, `vision://capabilities`).
  - Supports `stdio`, Streamable HTTP (`/mcp`), and SSE (`/sse` + `/messages`) with strict localhost security (`Origin` `403`, `Host` allowlist `403`, constant-time `Bearer` `401`, `Content-Type` `415`, 16 MiB `413` cap, password field masking `••••••••`).

## Workspace Layout

```text
crates/
├── shellmind-core/             # HiDPI coordinate algebra, @eN RefRegistry, UI diff, SafetyPolicy, InputGuard, caches
├── shellmind-platform/         # 8 async OS-agnostic traits + deterministic MockPlatformBackend
├── shellmind-platform-linux/   # Pure-Rust Linux native backend
├── shellmind-platform-windows/ # Pure-Rust Windows native backend
├── shellmind-platform-macos/   # Pure-Rust macOS native backend
├── shellmind-vision/           # SVG (roxmltree+kurbo), preprocessing, contour, SoM, hybrid OCR router, fusion
├── shellmind-mcp/              # MCP 2025-11-25 / 2024-11-05 JSON-RPC server (stdio + axum HTTP/SSE)
└── shellmind-cli/              # Single binary (`shellmind-vision`)
```

## Quick Start

```bash
# Build & verify
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked

# Run live diagnostics & benchmarks
cargo run -p shellmind-cli -- doctor
cargo run -p shellmind-cli -- bench

# Preview MCP host configs (Claude Code, Cursor, Antigravity, Windsurf, Zed, Codex)
cargo run -p shellmind-cli -- install-plugin --target all --dry-run

# Start stdio MCP server or local HTTP/SSE daemon
cargo run -p shellmind-cli -- stdio --in-process
cargo run -p shellmind-cli -- serve
```
