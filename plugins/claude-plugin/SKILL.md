---
name: shellmind-vision
description: Deterministic cross-platform desktop UI observation, background accessibility control, hybrid OCR, and SVG inspection via the Pure-Rust ShellMind Vision MCP server.
---

# ShellMind Vision — Agent Operating Guide

## Core Workflow (Zero Coordinate Guessing)
1. **Observe First:** Call `observe_ui` to capture the active window in RAM, fuse native Accessibility + OCR + Visual Icons, and receive stable `@e1..@eN` element handles with compact YAML/JSON output.
2. **Silent Background Control First:** Prefer `act(ref="@eN", action="press", background=true)` and `fill(ref="@eN", text="...", background=true)` — they invoke native AT-SPI2 / Win32 UIA / macOS AX patterns directly without hijacking the user's mouse cursor.
3. **Verify With Diffs:** Pass `verify: true` or `diff_since_snapshot_id` to inspect exact structural & textual changes instead of taking repeated raw screenshots.
4. **Canvas / Non-Accessible Apps:** Pass `include_som_image: true` to `observe_ui` to receive Set-of-Mark `[e1]`, `[e2]` overlays for deterministic clicking.
5. **Images & SVGs:** Use `inspect_svg` (exact `roxmltree` + `kurbo` geometry), `inspect_image_ocr`, and `find_text_in_image` for local files.
6. **Multilingual OCR:** Call `ensure_language` to check or download allowlisted OCR models (e.g., `eng`, `ben`, `hin`, `jpn`).
