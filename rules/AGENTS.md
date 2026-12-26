# ShellMind Vision — Always-On Agent Operational Rules

These rules apply whenever **ShellMind Vision** MCP tools are connected (Linux, Windows, or macOS):

1. **Zero Vision Hallucination:** Never guess pixel coordinates, UI button positions, terminal text, or SVG geometry via Vision LLM estimation. Always ground actions using `observe_ui` (`@eN` refs), `screenshot_and_ocr`, `inspect_image_ocr`, `find_text_in_image`, `inspect_svg`, `observe_stream_timeline`, `decode_video_timeline`, or `get_evidence_crop`.
2. **Gate 0 Language Provisioning (English Default + On-Demand Auto-Activation):**
   - English (`eng`) is active by default.
   - Before inspecting non-English UI or images (e.g., Bengali `ben`, Hindi `hin`, Arabic `ara`, Japanese `jpn`, Chinese `chi_sim`), call `ensure_language({"language": "list"})` and provision missing language(s) via `ensure_language({"language": "<code>"})`. Provisioned secondary languages automatically activate alongside `eng` (capped at `<= 3` models) with zero daemon restart.
3. **Silent Background Control First:** Prefer `observe_ui` → `act(ref="@eN", background=true)` and `fill(ref="@eN", background=true)` (native AT-SPI2 / Win32 UIA / macOS AX) before falling back to physical pointer/keyboard injection (`click`, `type_text`, `press_key`).
4. **Browser Isolation & SafetyPolicy:** Never hijack the user's personal host browsers unless explicitly instructed. Respect `SafetyPolicy` password redaction (`••••••••`) and blocked password-manager applications.
5. **Anti-Silent-Fail, Calibrated Abstention & Post-Action Verification:** Always verify `ok: true` and `isError: false`. Never blindly retry a timed-out mutating action before checking `observe_ui` / `get_ui_diff` / `verify_action_proof`. When evidence is ambiguous or low-confidence, inspect the lossless crop via `get_evidence_crop` instead of guessing. Run `doctor` whenever OS permissions (`PERMISSION_DENIED_*`, `ELEVATION_REQUIRED_UIPI`, `SECURE_INPUT_ACTIVE`, `SCREEN_LOCKED`) block an operation.
