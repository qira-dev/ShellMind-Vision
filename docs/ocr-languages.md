# 3-Tier Script-Aware OCR & Gate-0 124-Language Engine

ShellMind Vision never guesses text through Vision LLMs and never silently drops non-Latin scripts (such as Bengali, Hindi, Arabic, Japanese, or Chinese) by passing them to an English-only recognizer.

---

## 3-Tier Script-Aware Routing Architecture

```text
Image / Live Frame (RAM RGBA8) + Active Languages (e.g. ["eng"] or ["ben", "eng"])
        │
        ├─▶ Tier 1: OS-Native Hardware OCR (Apple Vision on macOS / WinRT OCR on Windows)
        │     • Automatically selected ONLY when the OS engine reports support for ALL requested scripts.
        │     • Automatically bypassed when a non-installed script (e.g., `ben`) is requested.
        │
        ├─▶ Tier 2: Dynamically Loaded ONNX PP-OCR (`ort` load-dynamic, DBNet + SVTR/CRNN + CTC)
        │     • Sub-200ms warm OCR on Linux/Windows/macOS via system `libonnxruntime`.
        │     • Guarded by `keys_cover_languages()`: English-only dictionaries never run on Indic/Arabic/CJK requests.
        │
        └─▶ Tier 3: 124-Language Allowlisted Tesseract `tessdata_fast` Fallback
              • Full coverage for 124 scripts (Bengali `ben`, Hindi `hin`, Arabic `ara`, Japanese `jpn`, Chinese `chi_sim`, etc.).
              • Strict `TESSDATA_PREFIX` guard ensures partial model directories never cause silent fallback failures.
```

---

## Gate-0 On-Demand Language Protocol

1. **Lean English Default:** On first launch, only `["eng"]` is active so cold install and startup stay instantaneous.
2. **Dynamic Provisioning (Zero Restart & Pinned SHA-256):** Calling the MCP tool `ensure_language` (or CLI `shellmind-vision lang add <code>`) downloads the requested `tessdata_fast` 4.1.0 model (~0.5–4.1 MB) into the OS cache directory, verifies it against its compile-time pinned SHA-256 digest under an exclusive `.install.lock`, writes atomically via unique temp file + `sync_all()`, ensures companion `eng.traineddata` is present, and auto-activates the language pair alongside English (e.g., `["ben", "eng"]`).
3. **Bounded Active Combo (`<= 3` Models) & Linux Prerequisite:** Active languages persist in `~/.local/state/shellmindvision/active_languages.json` and are capped at at most 3 concurrent models to prevent OCR latency blowup. Note: macOS and Windows ship built-in OS-Native OCR; Linux Tier-3 fallback invokes the `tesseract` CLI (`sudo apt install tesseract-ocr`) unless Tier-2 ONNX (`libonnxruntime`) is provisioned.

---

## CLI & MCP Usage

### CLI
```bash
# Inspect active & cached languages
shellmind-vision lang list

# Browse all 124 allowlisted language codes
shellmind-vision lang --list --catalog

# Provision & auto-activate Bengali alongside English (["ben", "eng"])
shellmind-vision lang add ben

# Switch active set back to English-only (["eng"])
shellmind-vision lang add eng

# Inspect or install optional Tier-2 ONNX PP-OCR models
shellmind-vision engine status
shellmind-vision engine install
```

### MCP (`ensure_language`)
```json
{ "language": "list" }
{ "language": "ben" }
{ "languages": ["jpn", "eng"], "set_active": true }
```
