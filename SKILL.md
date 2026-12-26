---
name: shellmind-vision
description: Mandatory skill for deterministic cross-platform (Linux, Windows, macOS) desktop UI observation, silent background accessibility control, Gate-0 on-demand 124-language OCR provisioning (English default + automatic secondary language activation), in-memory screenshots, Set-of-Mark overlays, and exact SVG parsing via the Pure-Rust ShellMind Vision MCP plugin.
---
# ShellMind Vision — Deterministic Cross-Platform Vision & Desktop Automation Skill

Use the local Pure-Rust **ShellMind Vision** MCP plugin (`shellmind-vision stdio` singleton proxy or `http://127.0.0.1:39200/mcp`) to deterministically observe, inspect, and control desktop applications, windows, images, and SVG files across **Linux (Wayland/X11), Windows, and macOS** without Vision LLM coordinate guessing.

---

## 1. Core Operating Principles

1. **Zero Vision LLM Guessing:** Never estimate pixel coordinates or guess small terminal/UI text using multimodal Vision estimation. Always rely on `ShellMind Vision` tool outputs (`@eN` refs, `logical_center`, `logical_bbox`, `text`, and native OS accessibility labels).
2. **Silent Background Control First:** Prefer `observe_ui` → `act(ref="@eN", action="press", background=true)` and `fill(ref="@eN", text="...", background=true)`. They invoke native OS accessibility patterns (**Linux AT-SPI2 D-Bus**, **Windows COM UIA**, **macOS AXUIElement**) directly without hijacking the user's physical mouse cursor.
3. **Browser Isolation:** When working inside an IDE with a built-in browser view (Antigravity, Cursor, Windsurf), use the IDE's internal browser rather than hijacking the user's host OS browsers (Chrome, Brave, Firefox, Safari, Edge) unless explicitly requested.
4. **100% In-Memory Zero-Disk Pipeline:** For live windows or desktop state, use `observe_ui` / `screenshot_and_ocr` rather than saving temporary `.png` files to disk.

---

## 2. Gate 0: Mandatory Just-In-Time Language Onboarding (124+ Languages)

On a fresh install, **only English (`eng`) is active by default** so the engine stays ultra-lightweight (~9 MiB binary) and uses native OS OCR on Windows/macOS at peak speed.
1. Call `ensure_language({"language": "list"})` (or `{"list_only": true}`) to inspect currently `installed` and `active` OCR languages.
2. If the user communicates in or inspects any non-English language (e.g., Bengali `"ben"`, Hindi `"hin"`, Arabic `"ara"`, Japanese `"jpn"`, Spanish `"spa"`, French `"fra"`, German `"deu"`, Simplified Chinese `"chi_sim"`, Korean `"kor"`, Russian `"rus"`, Portuguese `"por"`, Urdu `"urd"`):
   - Immediately call `ensure_language({"language": "<3-letter-code>"})` (for example `ensure_language({"language": "ben"})`).
   - The quantized SHA-256-verified `tessdata_fast` 4.1.0 model (~0.5–4.1 MB) plus companion `eng` downloads with **zero daemon restart** and **automatically activates** alongside English (e.g., `["ben", "eng"]`, capped at `<= 3` active languages) for all subsequent OCR calls.
   - ShellMind Vision's **Script-Aware OCR Router** automatically bypasses OS-native OCR whenever a script (such as Bengali/Indic) is unsupported by the host OS and routes seamlessly to ONNX PP-OCR / Tesseract.
3. To return to English-only fast mode at any time, call `ensure_language({"language": "eng"})`.

---

## 3. Tool Reference (36 Tools — 100% 3-OS Parity)

| Category | Tool Name | Key Parameters & Purpose |
| :--- | :--- | :--- |
| **Gate 0 Language** | `ensure_language` | `{"language": "list"}`, `{"language": "ben"}`, `{"languages": ["hin", "eng"]}`, or `{"language": "all"}` (124+ languages, auto-activates secondary language alongside `eng`, zero restart). |
| **Observe & Query** | `observe_ui` | Primary entry point: captures window/desktop in RAM, fuses A11y + OCR + Visual Icons, returns compact YAML/JSON `@e1..@eN` refs. Pass `include_som_image: true` for Set-of-Mark `[e1]` visual badges or `diff_since_snapshot_id` for token-saving deltas. |
| | `query_ui` | Queries live UI by `role`, `name_contains`, `text_contains`, `focused_only`, `visible_only`, `app_id`, and optional `include_ocr`. |
| | `wait_for` | Event-driven/adaptive wait until target text, `@eN` role/name, or window title appears/disappears (zero blind `sleep` loops). |
| | `get_ui_diff` | Computes exact added/removed/changed UI elements between two snapshots. |
| **Semantic Control** | `act` | `{"ref": "@e3", "action": "press", "background": true, "verify": true}` — silent native A11y action with automatic post-action diff verification. |
| | `fill` | `{"ref": "@e5", "text": "hello", "background": true, "verify": true}` — silent native text entry (respects password masking). |
| | `batch_actions` | Executes a multi-step macro atomically with `abort_on_error: true`. |
| **Vision & SVG** | `screenshot_and_ocr` | Live in-memory capture + preprocessing + script-aware hybrid OCR (`eng` default or auto-activated secondary combo). |
| | `inspect_image_ocr` | Single (`file_path`) or batch (`file_paths`) multilingual OCR + UI contour box detection on PNG, JPEG, WebP, BMP, TIFF, and SVG files. |
| | `find_text_in_image` | Returns exact word-span `match_bbox` and `(match_center.x, match_center.y)` click coordinates. |
| | `inspect_svg` | Pure-Rust `roxmltree` + `kurbo` SVG DOM parser returning exact `viewBox`-mapped `<text>`, `<tspan>`, `<use>`, and Bézier shape bounds. |
| | `screenshot` | Captures desktop/monitor/window/region directly in RAM (`png`/`jpeg`/`webp`). |
| **Windows & Apps** | `list_monitors`, `list_windows`, `focused_window`, `list_apps`, `launch_app`, `activate_window`, `move_window`, `resize_window`, `close_window` | Multi-monitor HiDPI topology, window control (Wayland GNOME/Sway/Hyprland, X11, Win32, macOS AX), and allowlisted app launching. |
| **Raw Input** | `click`, `drag`, `scroll`, `type_text`, `press_key` | Bounded pointer & lossless Unicode keyboard injection (`Mod+` auto-maps to `Cmd+` on macOS, `Ctrl+` on Linux/Windows) protected by RAII `InputGuard`. |
| **Direct A11y & Clipboard** | `deep_a11y_tree`, `a11y_invoke_node`, `clipboard_read`, `clipboard_write`, `doctor` | Direct bounded OS accessibility tree traversal/invocation (backward-compatible aliases `deep_atspi_tree` / `atspi_invoke_node`), bounded clipboard, and live diagnostics (including `v5_temporal_and_codecs`). |
| **v5 Temporal, Video & Evidence** | `observe_stream_timeline`, `decode_video_timeline`, `get_evidence_crop`, `verify_action_proof` | Live stream capabilities & stability state, safe-path/DoS-bounded video decoding metadata (VFR PTS + IDR recovery), SHA-256 lossless PNG evidence crop lookup, and closed-loop `ActionProof` verification. |

---

## 4. Verification & Anti-Silent-Fail Discipline

1. **Always Check `ok` and `isError`:** Never treat `OCR_ENGINE_FAILED`, `PERMISSION_DENIED_ACCESSIBILITY`, `PERMISSION_DENIED_SCREEN_RECORDING`, `ELEVATION_REQUIRED_UIPI`, `SECURE_INPUT_ACTIVE`, or `SCREEN_LOCKED` as an empty screen. Run `doctor` for remediation hints.
2. **Never Blindly Retry Unknown Timeout State:** If a mutating action returns a timeout error, call `observe_ui` or `get_ui_diff` first to confirm whether the action took effect before retrying.
3. **Verify State After Actions:** Use `verify: true` on `act`/`fill` or follow up with `get_ui_diff` / `verify_action_proof` / `observe_ui` to prove the UI transitioned as expected.
4. **Calibrated Abstention Over Guessing:** When source pixels lack sufficient evidence (blur, compression, occlusion), respect abstention/conflict outputs and inspect the lossless PNG evidence crop (`get_evidence_crop`) rather than guessing.
