---
name: vision-control
description: Launch, focus, inspect, and automate desktop applications deterministically across Linux, Windows, and macOS via ShellMind Vision MCP (silent @eN background A11y actions first, exact OCR/SoM coordinates second, with mandatory diff verification).
---
# ShellMind Vision Control

Automate desktop applications reliably across **Linux, Windows, and macOS** without coordinate guessing or blind retries.

## Workflow

1. **Discover or Launch:** Call `list_windows` / `focused_window` first; if the target app is not running, call `launch_app({"app_id": "<allowlisted-app>"})`. Respect IDE built-in browser isolation unless the user explicitly asks to automate a host browser.
2. **Observe With `@eN` Semantic Refs:** Call `observe_ui` on the target window to receive compact `@e1..@eN` handles fusing native Accessibility (AT-SPI2 / Win32 UIA / macOS AX), OCR, and Visual Icons.
3. **Prefer Silent Background Actions Over Mouse Input:**
   - Trigger buttons/checkboxes/tabs with `act({"ref": "@eN", "action": "press", "background": true, "verify": true})`.
   - Enter text with `fill({"ref": "@eN", "text": "...", "background": true, "verify": true})`.
   - For multi-step forms, chain steps via `batch_actions` and wait for UI state transitions with `wait_for` instead of blind sleeps.
4. **Fallback to Exact Coordinates Only When Needed:** For canvas/custom-drawn apps without accessibility nodes, pass `include_som_image: true` to `observe_ui` (or call `find_text_in_image`) to obtain exact `logical_center` coordinates, then invoke `click`, `type_text`, or `press_key` (`Mod+` auto-maps to `Cmd+` on macOS and `Ctrl+` on Linux/Windows).
5. **Verify State After Action:** Always confirm the UI transitioned via `verify: true`, `get_ui_diff`, `verify_action_proof`, or a follow-up `observe_ui` (use `observe_stream_timeline` to check stream stability state). Never retry a timed-out mutating action before inspecting state.
