# Model Context Protocol (MCP) Reference

ShellMind Vision implements **MCP `2025-11-25`** (backward-compatible with `2024-11-05`) over three transports from a single Pure-Rust binary:

| Transport | Entrypoint | Default Behavior |
| :--- | :--- | :--- |
| **Concurrent `stdio` (Proxy)** | `shellmind-vision stdio` | Auto-starts singleton HTTP daemon (`127.0.0.1:39200`), checks binary SHA-256 parity, proxies JSON-RPC concurrently (`Semaphore(32)`), preserves request `id` on errors. |
| **In-Process `stdio`** | `shellmind-vision stdio --in-process` | Runs directly inside the stdio process without opening a TCP port (ideal for ephemeral sandboxes and offline CI gates). |
| **Streamable HTTP & SSE** | `shellmind-vision up` / `serve` | Serves `POST /mcp`, `GET /sse`, `POST /messages`, and `GET /health` on `127.0.0.1:39200` with strict Origin/Host/Bearer guards. |

---

## Tool Catalog (36 Compile-Time `schemars`-Typed Tools)

### 1. Grounded Observation & State Diffing (4 Tools)
| Tool | Description |
| :--- | :--- |
| `observe_ui` | Captures live UI state via native Accessibility tree (zero-capture fast path when `include_ocr: false`) or tri-layer A11y + OCR + Contour + Set-of-Mark `[eN]` fusion. Assigns session-scoped `@eN` refs with `(name, role, pid)` fingerprints and recursive/post-fusion password masking. |
| `query_ui` | Queries the live UI by `role`, `name_contains`, `text_contains`, `focused_only`, `visible_only`, `app_id`, and optional `include_ocr` without full snapshot serialization overhead. |
| `wait_for` | Deterministically polls until a target condition (`text_appears`, `text_disappears`, `element_appears`, `window_opens`, `screen_changes`) matches within a bounded timeout (preserving session snapshot LRU). |
| `get_ui_diff` | Computes structural, textual, and frame-SHA-256 pixel diffs between two `snapshot_id`s. |

### 2. Silent Background & Verified Actions (3 Tools)
| Tool | Description |
| :--- | :--- |
| `act` | Invokes a native accessibility action (`press`, `toggle`, `select`, `expand`, `collapse`, `focus`, `scroll_into_view`) on `@eN` in the background (`background: true` default), or hardware `click`, `double_click`, `right_click`, `hover` (falling back automatically on `UnsupportedCapability`), with `(name, role, pid)` fingerprint verification and optional same-window `verify: true` UI diff. |
| `fill` | Sets text on an input `@eN` silently via native Accessibility Value APIs (`AT-SPI2` / `UIA ValuePattern` / `AXValue`), falling back to click + select-all + Unicode physical typing when unsupported, with password masking and optional same-window `verify: true` diff. |
| `batch_actions` | Executes an ordered sequence of grounded actions (up to 64 steps) with `abort_on_error: true` returning `isError: true` while preserving all already-executed step results so side effects are never lost. |

### 3. Deterministic Image, OCR & SVG Inspection (6 Tools)
| Tool | Description |
| :--- | :--- |
| `screenshot_and_ocr` | Captures a monitor, window, region, or full desktop in RAM (zero disk writes) and runs the 3-tier script-aware OCR pipeline. |
| `inspect_image_ocr` | Runs 3-tier OCR + UI contour detection on one or more local image files (`PNG`, `JPEG`, `WebP`, `BMP`, `TIFF`) with SHA-256 content-hash caching. |
| `find_text_in_image` | Locates exact single-word or multi-word phrases inside an image or live capture, returning exact union bounding boxes and click-ready center coordinates. |
| `inspect_svg` | Pure-Rust structural SVG DOM parser (`roxmltree` + `kurbo`) computing mathematically exact cubic/quadratic/arc Bezier bounding boxes, `<defs>`/`<symbol>`/`<use>` resolution, `<tspan dx/dy>`, and `viewBox` transforms. |
| `screenshot` | Captures a RAM-only PNG/JPEG/WebP frame of a monitor, window, region, or desktop with exact HiDPI `CaptureTransform` metadata. |
| `ensure_language` | Gate-0 language provisioning: lists active/cached/catalog languages (`124+` `tessdata_fast`), downloads missing models atomically with `.sha256` receipts, and auto-activates secondary scripts alongside `eng` (capped at `<= 3` models) with zero daemon restart. |

### 4. Monitors, Windows & Application Lifecycle (9 Tools)
| Tool | Description |
| :--- | :--- |
| `list_monitors` | Enumerates physical & logical monitor geometry and per-monitor DPI scale factors (including negative coordinates & fractional HiDPI). |
| `list_windows` | Lists visible top-level windows with native WM IDs, PIDs, app IDs, bounds, focus, minimized state, and monitor mapping. |
| `focused_window` | Returns the currently focused window metadata. |
| `list_apps` | Enumerates allowlisted installed desktop applications (`.desktop` on Linux, Start Menu on Windows, `/Applications` on macOS). |
| `launch_app` | Launches an allowlisted application cleanly without invoking an arbitrary shell command. |
| `activate_window` | Brings a window to foreground and restores it if minimized (with OS elevation/permission guards). |
| `move_window` | Moves a window to exact logical `(x, y)` coordinates. |
| `resize_window` | Resizes a window to exact positive finite `(width, height)`. |
| `close_window` | Requests graceful window close (`WM_CLOSE` / `AXCloseButton` / WM close). |

### 5. Physical Input, Clipboard & Low-Level Accessibility (10 Tools)
| Tool | Description |
| :--- | :--- |
| `click` | Dispatches left/right/middle single/double/triple clicks at exact logical `(x, y)` with optional modifier chord under RAII `InputGuard`. |
| `drag` | Smoothly drags from `(from_x, from_y)` to `(to_x, to_y)` with RAII mouse-button release guarantee on error/panic. |
| `scroll` | Dispatches smooth horizontal/vertical scroll deltas at logical `(x, y)`. |
| `type_text` | Lossless Unicode typing (Bengali, Hindi, Arabic, CJK, Emoji) with Secure Input / UIPI / Screen-Lock guards. |
| `press_key` | Sends normalized key chords (`Mod+` auto-maps to `Cmd+` on macOS and `Ctrl+` on Linux/Windows) under RAII `InputGuard`. |
| `clipboard_read` | Reads plain-text clipboard content safely. |
| `clipboard_write` | Writes plain-text content to system clipboard. |
| `deep_a11y_tree` | Walks a window or desktop Accessibility tree with configurable depth, node budget, and deadline timeout. |
| `a11y_invoke_node` | Directly invokes a native A11y action by handle path (`atspi://...`, `uia://hwnd:0x.../...`, `ax://...`). |
| `doctor` | Runs live platform diagnostics: display session, monitors, native A11y bus, allowlisted apps, Tier-2 ONNX runtime, and Gate-0 OCR language models. |

### 6. v5 Temporal, Video & Evidence Verification (4 Tools)
| Tool | Description |
| :--- | :--- |
| `observe_stream_timeline` | Reports live temporal stream capabilities, stability state, ring cap, and compiled video decoder backends. |
| `decode_video_timeline` | Validates a local video file path against traversal/symlink escapes and reports decoder backends, DoS bounds, and pagination cursor metadata. |
| `get_evidence_crop` | Looks up lossless PNG evidence crop metadata by 64-character SHA-256 hex digest. |
| `verify_action_proof` | Verifies closed-loop post-action ROI change against v5 `ActionProof` timing and stability thresholds. |

---

## Live MCP Resources (5 Resources)

| URI | Content |
| :--- | :--- |
| `vision://monitors` | Current multi-monitor physical/logical topology and DPI scale factors |
| `vision://windows` | Live list of visible top-level windows across all monitors |
| `vision://focused` | Currently focused window snapshot |
| `vision://snapshot/latest` | Most recent compact grounded UI snapshot |
| `vision://capabilities` | Live OS backend capabilities, active OCR tier, and Gate-0 language state |

---

## Offline JSON-RPC Verification Example

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"verify","version":"1.0"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
  | shellmind-vision stdio --in-process
```
