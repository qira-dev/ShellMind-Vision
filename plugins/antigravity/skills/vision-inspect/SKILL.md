---
name: vision-inspect
description: Deterministically inspect live desktop windows, screenshots, batch images, or SVG files across Linux, Windows, and macOS using ShellMind Vision MCP (Gate-0 124-language hybrid OCR + native Accessibility fusion + pure-Rust SVG DOM parser) instead of guessing pixels or text.
---
# ShellMind Vision Inspect

Inspect live UI state, static raster images, and SVG documents deterministically with zero text or coordinate hallucination.

## Workflow

1. **Gate 0 — Language Check (English Default + On-Demand Secondary):**
   - English (`eng`) is active by default.
   - If the target screen, document, or user conversation involves any non-English script (e.g., Bengali `ben`, Hindi `hin`, Arabic `ara`, Japanese `jpn`, Chinese `chi_sim`, Korean `kor`), call `ensure_language({"language": "list"})` and provision missing model(s) via `ensure_language({"language": "<code>"})`.
   - The model downloads in `< 1s` with zero daemon restart and **automatically activates** alongside `eng` (e.g., `["ben", "eng"]`) for all subsequent inspection calls, while Script-Aware Routing automatically chooses the right OCR tier (OS-Native / ONNX PP-OCR / Tesseract).
2. **Choose the Right Deterministic Tool:**
   - **Live window or desktop (structured UI + text):** Call `observe_ui` (`{"window_id": "..."}` or `{}`) for compact `@eN` refs fused from native A11y + OCR + Visual Icons; add `include_som_image: true` for `[e1]` visual badges.
   - **Live window or desktop (raw OCR blocks):** Call `screenshot_and_ocr` for 100% in-memory capture + OCR blocks with physical & logical bounding boxes.
   - **Static image file(s) on disk:** Call `inspect_image_ocr` (`{"file_path": "/abs/path.png"}` or batch `{"file_paths": [...]}`).
   - **Locate exact button/label coordinates:** Call `find_text_in_image({"file_path": "/abs/path.png", "query": "Submit"})` to get exact word-span `match_bbox` and `match_center`.
   - **SVG file inspection:** Call `inspect_svg({"file_path": "/abs/path.svg", "include_shapes": true})` for exact `roxmltree` + `kurbo` `viewBox`-mapped `<text>` and shape coordinates.
3. **Verify Output:** Always check `ok: true` and `isError: false`. Never treat `OCR_ENGINE_FAILED` or permission errors as an empty screen; call `doctor` to diagnose missing permissions or models.
