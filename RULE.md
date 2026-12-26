# ShellMind Vision — Mandatory Agent Operational Rulebook

This rulebook is binding for every AI agent connected to **ShellMind Vision** across **Linux (Wayland/X11), Windows, and macOS** (`shellmind-vision stdio` singleton daemon proxy or `http://127.0.0.1:39200/mcp`).

---

## RULE 1: ZERO VISION LLM HALLUCINATION (MANDATORY DETERMINISTIC ENGINE)

1. **No Visual Guessing:** Even when your model has multimodal Vision capabilities, you are **strictly forbidden** from estimating pixel coordinates, guessing button positions, or manually transcribing dense terminal/UI text or SVG files when ShellMind Vision tools are available.
2. **Deterministic Grounding Only:** Every `@eN` handle, every click coordinate (`logical_center.x, logical_center.y`), and every screen string must come directly from ShellMind Vision tool outputs.

```text
+-------------------------------------------------------------------------------+
|               SHELLMIND VISION DETERMINISTIC ROUTING HIERARCHY                |
+-------------------------------------------------------------------------------+
|                                                                               |
|                       [ Incoming Visual or UI Task ]                          |
|                                     |                                         |
|        +----------------------------+----------------------------+            |
|        |                            |                            |            |
|        v                            v                            v            |
|  [A. LIVE DESKTOP/WINDOW]    [B. STATIC FILES ON DISK]    [C. UI ACTIONS]     |
|  +----------------------+    +-----------------------+    +----------------+  |
|  | • App not open?      |    | • .svg file?          |    | • Silent A11y  |  |
|  |   -> `launch_app`    |    |   -> `inspect_svg`    |    |   first:       |  |
|  | • Observe UI + @eN   |    | • .png/.jpg/.webp?    |    |   `act` /      |  |
|  |   refs + OCR + icons?|    |   -> `inspect_image_  |    |   `fill` with  |  |
|  |   -> `observe_ui`    |    |      ocr` (single or  |    |   background:  |  |
|  | • Raw OCR blocks?    |    |      batch)           |    |   true         |  |
|  |   -> `screenshot_    |    | • Locate text coords? |    | • Canvas/fallback|
|  |      and_ocr`        |    |   -> `find_text_in_   |    |   `click` /    |  |
|  | • Canvas icons?      |    |      image`           |    |   `type_text`  |  |
|  |   include_som_image  |    |                       |    |   `press_key`  |  |
|  +----------------------+    +-----------------------+    +----------------+  |
|                                                                               |
+-------------------------------------------------------------------------------+
```

---

## RULE 2: GATE 0 — MANDATORY ON-DEMAND LANGUAGE PROVISIONING (124+ LANGUAGES)

English (`eng`) is the **only default language** on a fresh install so startup stays fast and the binary stays under 20 MB. Any of **124+ languages** can be provisioned on demand in `< 1s` with zero daemon restart:

```text
+-------------------------------------------------------------------------------+
|                  GATE 0: ON-DEMAND LANGUAGE PROVISIONING FLOW                 |
+-------------------------------------------------------------------------------+
|                                                                               |
|   [ Agent Connects to ShellMind Vision ]                                      |
|                 |                                                             |
|                 v                                                             |
|   +-----------------------------------------------------------------------+   |
|   | 1. Call `ensure_language({"language": "list"})`                       |   |
|   |    -> Inspect `installed` and `active` (default: ["eng"])             |   |
|   +-----------------------------------------------------------------------+   |
|                 |                                                             |
|                 v                                                             |
|   [ Does the user or target screen use a non-English language? ]              |
|          /                                                \                   |
|        (No)                                              (Yes)                |
|        /                                                    \                 |
|       v                                                      v                |
|   [ Proceed directly            +-----------------------------------------+   |
|     with default "eng" ]        | 2. Call `ensure_language({"language":   |   |
|                                 |    "<code>"})` (e.g. "ben", "hin",      |   |
|                                 |    "ara", "jpn", "chi_sim", "kor")      |   |
|                                 | 3. Downloads model + companion `eng`,   |   |
|                                 |    invalidates cache, and auto-activates|   |
|                                 |    `[<code>, "eng"]` (<= 3 cap) with   |   |
|                                 |    ZERO restart!                        |   |
|                                 +-----------------------------------------+   |
|                                                                               |
+-------------------------------------------------------------------------------+
```

---

## RULE 3: SEMANTIC `@eN` & SILENT BACKGROUND CONTROL DISCIPLINE

1. **Observe Before Acting:** Call `observe_ui` first to obtain compact YAML/JSON `@e1..@eN` refs instead of guessing raw coordinates.
2. **Background A11y First:** Whenever a target exposes `@eN` from Accessibility (Linux AT-SPI2, Windows COM UIA, macOS AXUIElement), prefer `act(ref="@eN", background=true)` and `fill(ref="@eN", text="...", background=true)` so the user's physical mouse cursor is not hijacked.
3. **Wait Deterministically:** Use `wait_for` instead of arbitrary sleep loops. Use `batch_actions` for multi-step form sequences.
4. **Canvas / Non-Accessible Fallbacks:** Pass `include_som_image: true` to `observe_ui` for Set-of-Mark `[e1]` visual grounding or use `find_text_in_image` for exact word-span coordinates.

---

## RULE 4: STRICT BROWSER ISOLATION, PRIVACY & SAFETY POLICY

1. **Browser Isolation:** Inside IDEs with built-in browsers (Antigravity, Cursor, Windsurf), use the IDE's internal browser. **Never** launch, focus, or disturb the user's personal host OS browsers (Chrome, Brave, Firefox, Safari, Edge) unless explicitly commanded by the user.
2. **Password & Sensitive App Redaction:** Respect `SafetyPolicy` password masking (`••••••••`) and blocked password managers (`1Password`, `Bitwarden`, `KeePassXC`, `Keychain Access`). Never attempt to bypass masked password fields.
3. **Zero-Disk-Write & Localhost Security:** Keep live screenshots in RAM; never write temporary desktop captures into project repos or expose `127.0.0.1:39200` externally without explicit host allowlisting + Bearer token auth.

---

## RULE 5: ANTI-SILENT-FAIL & POST-ACTION VERIFICATION

1. **Verify `ok` and `isError`:** Always inspect error codes (`OCR_ENGINE_FAILED`, `PERMISSION_DENIED_ACCESSIBILITY`, `PERMISSION_DENIED_SCREEN_RECORDING`, `ELEVATION_REQUIRED_UIPI`, `SECURE_INPUT_ACTIVE`, `SCREEN_LOCKED`). Run `doctor` if an OS permission or security boundary blocks execution.
2. **No Blind Retries on Timeout:** If a mutating action times out with unknown state, call `observe_ui` or `get_ui_diff` first before deciding whether to retry.
3. **Post-Action Diff & ActionProof Verification:** Pass `verify: true` on `act`/`fill` or follow mutating actions with `get_ui_diff` / `verify_action_proof` / `observe_ui` to prove the UI state changed as expected.
4. **v5 Temporal, Video & Evidence Tools:** Use `observe_stream_timeline` for live stream/stability state, `decode_video_timeline` for DoS-bounded/path-validated video timelines (VFR PTS + IDR recovery), and `get_evidence_crop` to retrieve lossless PNG evidence crop metadata by SHA-256 digest when OCR/fusion reports low confidence or conflict.
