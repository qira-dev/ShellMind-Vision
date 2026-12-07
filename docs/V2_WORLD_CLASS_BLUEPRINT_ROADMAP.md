# ShellMind Vision — World-Class Master Blueprint, Roadmap & Phased Execution Plan (`v2.1.0` → `v2.2.0`)

> **Anchored Live Baseline:** `v2.0.1` (Git commit `5b9520c`, 8-crate Pure-Rust workspace, Edition 2024, MSRV `1.92`)  
> **Status:** **APPROVED & LOCKED** (80 calibrated decisions via `decision-make-mcp` `d1.3-ultra`, `2.91 / 3.0` = **`92.03%` World-Class**)  
> **Purpose:** Self-contained, zero-ambiguity, zero-shortcut engineering handoff specification. Any engineer or AI agent starting in a **brand-new session** MUST be able to execute `T-01` through `T-26` A-to-Z with zero guesswork, zero skipped edge cases, and zero regressions.

---

## 0. Mandatory Execution Rules & Non-Negotiable Invariants (READ FIRST)

Before writing a single line of code in any session, obey every invariant below without exception:

1. **Zero Shortcuts, Zero Stubs, Zero Fake Fallbacks:** Never ship `todo!()`, `unimplemented!()`, silent `unwrap_or_default()` swallowing OS errors, or no-op stubs. Every error must map to a canonical `VisionError` / `ErrorCode` (`SCREAMING_SNAKE_CASE`).
2. **Pure-Rust, Zero External Script Runtimes, `<= 20 MiB` Stripped Binary:** Never shell out to Node.js, Python, PowerShell, `osascript`, `screencapture`, `xdotool`, `wtype`, or `ydotool`. Every OS integration compiles natively via Cargo.
3. **Zero Clippy Pedantic Warnings & Clean Formatting:** Every phase MUST pass:
   ```bash
   cargo fmt --all -- --check
   RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   ```
4. **Preserve All `v2.0.1` (`5b9520c`) Hardening Invariants (DO NOT REGRESS):**
   - `SafetyPolicy::check_app_allowed` enforced on all observe/capture/A11y/input tools.
   - Recursive password-subtree redaction (`PASSWORD_MASK = "••••••••"`).
   - `write_restricted_file` creates Unix secret files directly with `0o600` (`OpenOptionsExt::mode(0o600)`).
   - `RefRegistry` session isolation + byte-budget LRU caps.
   - `fusion.rs` container-role exclusion (OCR & VisualIcon survive inside root `Window` boxes).
   - `svg.rs` `MAX_SVG_ELEMENTS` / `MAX_USE_DEPTH` DAG DoS shield + `is_finite()` guard.
   - All 124 `tessdata_fast` models SHA-256 pinned + streaming download cap + UUID `.tmp`.
   - Windows `SoftwareBitmap::CreateCopyWithAlphaFromBuffer` (`Bgra8`), UIPI fail-closed on `ERROR_ACCESS_DENIED`, RAII GDI guards, dedicated MTA UIA worker.
   - Concurrent `stdio` `startup.lock` + zero-zombie reaping + `--allow-remote` guard.
   - `crates/shellmind-mcp/tests/readme_tool_sync.rs` (32 tools + 5 resources synced with docs) and `security_and_protocol.rs`.
5. **Version Parity Rule (`release.yml`):** Whenever bumping version (`2.1.0` / `2.2.0`), update ALL 5 files atomically: `Cargo.toml`, `.claude-plugin/plugin.json`, `.claude-plugin/marketplace.json`, `plugins/claude-plugin/.claude-plugin/plugin.json`, and `Formula/shellmind-vision.rb`.
6. **Work Strictly One Phase at a Time:** Complete all tasks + unit/integration tests + verification gate of Phase `N` before starting Phase `N+1`.

---

## 1. Baseline Verification Matrix (`v2.0.1` Already Done vs `v2.1.0`/`v2.2.0` Remaining)

Verified directly against commit `5b9520c`:

- **Already Implemented in `v2.0.1` (DO NOT RE-IMPLEMENT):** `SafetyPolicy` fail-closed across tools, `RefRegistry` session-scoped + byte-budget LRU, `fusion.rs` container fix, `svg.rs` DAG DoS shield, 124 pinned `tessdata_fast` SHA-256 hashes, Windows WinRT `Bgra8` + GDI RAII + UIPI + MTA UIA, Wayland multi-stream portal coords, `startup.lock` + zero-zombie reaping, `--allow-remote` CLI guard, `arboard` clipboard `get_image`, Zed JSONC + Codex `toml_edit`.
- **Verified Missing in `v2.0.1` (EXACT SCOPE OF THIS BLUEPRINT — 26 Tasks across 6 Phases):**
  - **Release `v2.1.0` (Phases 1–3, Tasks `T-01`–`T-14`):** Desktop Chaos Resilience, MCP `2025-11-25` Protocol & Agent Ergonomics, and Deep Human-in-the-Loop Safety.
  - **Release `v2.2.0` (Phases 4–6, Tasks `T-15`–`T-26`):** High-Throughput Performance & 1-Command ONNX UX, Enterprise Audit & Supply Chain, Direct CLI + Xvfb E2E Harness + `crates.io` Launch.

---

## 2. Detailed Task-by-Task Engineering Blueprint (`T-01` – `T-26`)

---

### PHASE 1 (`v2.1.0`) — Real-World Desktop Chaos Resilience & Concurrency Safety

#### `T-01`: Global Async `input_mutex` Serialization in `McpRuntime`
- **Decision Lock:** `input_concurrency_serialization` (`99.6%`)
- **Files:** `crates/shellmind-mcp/src/handlers.rs`
- **Exact Specification:**
  1. Add `pub input_mutex: Arc<tokio::sync::Mutex<()>>` field to `McpRuntime` (initialized in `McpRuntime::new`).
  2. Acquire `let _input_lock = self.input_mutex.lock().await;` at the top of every mutating hardware-input path: `handle_click`, `drag`, `scroll`, `type_text`, `press_key`, and the hardware-input fallback branches of `handle_act` and `handle_fill` (release before post-action `verify` snapshot capture so observation does not hold the input lock).
  3. **DO NOT** lock read-only tools (`observe_ui`, `query_ui`, `screenshot`, `screenshot_and_ocr`, `inspect_image_ocr`, `inspect_svg`, `list_windows`, `list_monitors`, `deep_a11y_tree`)—they MUST remain 100% concurrent.
- **Mandatory Test:** `crates/shellmind-mcp/tests/security_and_protocol.rs::concurrent_hardware_input_is_serialized_while_reads_stay_parallel` — dispatch two overlapping `drag` calls + one `list_windows` call via `tokio::join!`; assert input calls do not interleave and `list_windows` completes without blocking on `drag`.

#### `T-02`: Electron / Chromium Cold-Start A11y Adaptive Retry
- **Decision Lock:** `electron_chromium_cold_a11y` (`99.8%`)
- **Files:** `crates/shellmind-mcp/src/handlers.rs`, `crates/shellmind-core/src/model.rs`
- **Exact Specification:**
  1. Add helper `fn is_chromium_or_electron_app(app_id: &str) -> bool` matching case-insensitively: `code`, `electron`, `chrome`, `chromium`, `brave`, `edge`, `slack`, `discord`, `cursor`, `windsurf`, `obsidian`, `notion`, `spotify`, `figma`, `webview2`.
  2. In `McpRuntime::capture_snapshot`, when `target_window` matches `is_chromium_or_electron_app(&w.app_id)` AND the initial `walk_tree` returns `walk.node_count < 5` AND `!walk.timed_out`:
     - Sleep `tokio::time::sleep(Duration::from_millis(200)).await`.
     - Run **at most 1** retry of `walk_tree` with the same `window_id` and `A11yWalkOptions`.
  3. Add `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub a11y_warming: bool` to `UiSnapshot` (set `true` if after retry `node_count < 5` on an Electron/Chromium window).
- **Mandatory Test:** `electron_cold_a11y_triggers_single_bounded_retry_and_sets_warming_flag` using a mock backend returning 1 node on call 1 and 12 nodes on call 2.

#### `T-03`: Linux `RwLock<LinuxSession>` Hot-Rediscovery on Compositor Restart / IPC Disconnect
- **Decision Lock:** `linux_session_hot_switch` (`99.7%`)
- **Files:** `crates/shellmind-platform-linux/src/lib.rs`, `crates/shellmind-platform-linux/src/session.rs`
- **Exact Specification:**
  1. In `LinuxPlatformBackend`, change `session: LinuxSession` to `session: parking_lot::RwLock<LinuxSession>`.
  2. Add `fn current_session(&self) -> LinuxSession { self.session.read().clone() }` and `fn refresh_session(&self) -> LinuxSession { let fresh = LinuxSession::discover(); *self.session.write() = fresh.clone(); fresh }`.
  3. Add helper `fn is_recoverable_session_error(err: &VisionError) -> bool` matching D-Bus disconnect, broken pipe, `ENOENT` on Wayland/Hyprland/Sway socket, or X11 connection closed.
  4. On `list_monitors`, `list_windows`, `capture`, `walk_tree`, and `input` methods: if the first attempt returns `Err(e)` where `is_recoverable_session_error(&e)`, call `self.refresh_session()` and retry **once** (never infinite loop).
- **Mandatory Test:** `session_rediscovery_updates_cached_session_on_ipc_failure` in `crates/shellmind-platform-linux/src/session.rs`.

#### `T-04`: Linux Wayland Lossless Unicode `type_text` (`NotifyKeyboardKeysym` + Atomic Clipboard Paste/Restore)
- **Decision Lock:** `wayland_non_ascii_type_text` (`99.9%`)
- **Files:** `crates/shellmind-platform-linux/src/portal_input.rs`, `crates/shellmind-platform-linux/src/input.rs`
- **Exact Specification:**
  1. Add `PortalInputManager::keyboard_keysym(&self, session: &LinuxSession, keysym: i32, pressed: bool) -> Result<()>` calling `org.freedesktop.portal.RemoteDesktop.NotifyKeyboardKeysym(&session_handle, empty_opts, keysym, state)`.
  2. In Wayland `type_text(session, portal, text)`:
     - For pure ASCII printable characters (`0x20..=0x7E`, `\n`, `\t`), send via `keyboard_keysym` (fast, zero clipboard touch).
     - When `text` contains any non-ASCII Unicode (Bengali `বাংলা`, Hindi, Arabic, CJK, Emoji, combining marks):
       1. Save existing clipboard text via `crate::clipboard::read_clipboard(1024 * 1024).ok()`.
       2. Write `text` to clipboard via `crate::clipboard::write_clipboard(text)?`.
       3. Send `Ctrl+V` (`KEY_LEFTCTRL = 29`, `KEY_V = 47`) inside RAII `InputGuard`.
       4. Wait `60 ms` for target app paste consumption, then restore saved clipboard text (if any was saved).
- **Mandatory Test:** `wayland_type_text_routing_splits_ascii_vs_unicode_clusters` (unit test for character classification & XKB keysym mapping including `0x0100_0000 | codepoint` Unicode keysym encoding).

#### `T-05`: Linux Wayland Idle `RemoteDesktop` Portal Auto-Reap (5-Minute Idle Timeout)
- **Decision Lock:** `portal_idle_session_reap` (`99.8%`)
- **Files:** `crates/shellmind-platform-linux/src/portal_input.rs`
- **Exact Specification:**
  1. Add `last_used: Instant` to `ActivePortalSession`, plus `pub const DEFAULT_PORTAL_IDLE_TIMEOUT: Duration = Duration::from_secs(300);`.
  2. On every `PortalInputManager` input call, update `active.last_used = Instant::now()`.
  3. Add `PortalInputManager::close_if_idle(&self, idle_for: Duration) -> bool`: if `active.last_used.elapsed() >= idle_for`, invoke `org.freedesktop.portal.Session.Close` on `active.session_handle` (500 ms timeout) and set `*guard = None`.
  4. Spawn a lightweight background reaper task when `ActivePortalSession` is opened (checking every 30s, exiting cleanly when `*guard` becomes `None`) so the OS "Screen Sharing / Remote Control Active" indicator disappears automatically after 5 minutes idle and seamlessly re-opens via the `0600` `restore_token` on next input.
- **Mandatory Test:** `portal_idle_reap_respects_timeout_threshold`.

#### `T-06`: Wayland Occluded / Minimized Window Explicit Guard (`WINDOW_OCCLUDED` + Opt-In `auto_focus`)
- **Decision Lock:** `occluded_and_minimized_windows` (`99.8%`)
- **Files:** `crates/shellmind-core/src/error.rs`, `crates/shellmind-mcp/src/schemas.rs`, `crates/shellmind-mcp/src/handlers.rs`
- **Exact Specification:**
  1. Add `ErrorCode::WindowOccluded` and `VisionError::WindowOccluded(String)` (recoverable: `true`, hint: `"Target window is minimized or occluded on this compositor; pass auto_focus: true or activate_window first."`).
  2. Add `#[serde(default)] pub auto_focus: bool` to `ObserveUiArgs`, `ScreenshotArgs`, and `ScreenshotAndOcrArgs`.
  3. Before capturing a specific `window_id` when `!self.backend.capabilities().occluded_window_capture`:
     - Check target `WindowInfo` from `list_windows()`.
     - If `win.minimized` (or `!win.focused` on Wayland Portal capture where composited desktop is captured):
       - If `auto_focus == true`, call `self.backend.windows().activate_window(&win.window_id).await?` and sleep `80 ms`.
       - If `auto_focus == false`, fail closed with `VisionError::WindowOccluded(...)` instead of silently capturing an unrelated foreground window.
- **Mandatory Test:** `occluded_window_fails_closed_without_auto_focus_and_raises_with_auto_focus`.

#### `T-07`: Adaptive Dark-Mode Polarity Inversion & `2x` Small-Crop Upscaling for Tesseract OCR
- **Decision Lock:** `dark_mode_and_subpixel_ocr` (`99.8%`)
- **Files:** `crates/shellmind-vision/src/preprocess.rs`, `crates/shellmind-vision/src/ocr/tesseract.rs`
- **Exact Specification:**
  1. Add `pub struct OcrPreprocessResult { pub gray: GrayImage, pub scale_factor: f64, pub inverted: bool }` and `pub fn preprocess_for_tesseract(img: &RgbaImage) -> OcrPreprocessResult`:
     - Compute `rec709_saturation_channel(img)`.
     - Compute sampled median luminance (stride 4px). If `median_luma < 110`, invert every pixel (`255 - p`) and set `inverted = true` (Tesseract LSTM expects dark-on-light text).
     - If `img.width().max(img.height()) < 600` (small UI crop / low-res screenshot), upscale `2x` with `FilterType::CatmullRom` and set `scale_factor = 2.0`, else `1.0`.
     - Apply `unsharp_mask_3x3(&gray, 0.75)`.
  2. In `TesseractFallback::recognize_frame`, use `preprocess_for_tesseract(&rgba)` and divide parsed TSV `left`, `top`, `width`, `height` by `prep.scale_factor` before converting to `PhysicalRect` and `LogicalRect`.
- **Mandatory Test:** `dark_mode_preprocess_inverts_and_upscales_small_crops_with_exact_box_rescaling` in `crates/shellmind-vision/src/preprocess.rs`.

---

### PHASE 2 (`v2.1.0`) — MCP `2025-11-25` Protocol Leadership & Next-Gen Agent Ergonomics

#### `T-08`: MCP `2025-11-25` Tool `annotations` on All 32 Tools
- **Decision Lock:** `mcp_tool_annotations` (`99.6%`)
- **Files:** `crates/shellmind-mcp/src/schemas.rs`, `crates/shellmind-mcp/tests/security_and_protocol.rs`
- **Exact Specification:**
  1. Add `#[derive(Debug, Clone, Serialize, Deserialize)] #[serde(rename_all = "camelCase")] pub struct ToolAnnotations { pub read_only_hint: bool, pub destructive_hint: bool, pub idempotent_hint: bool, pub open_world_hint: bool }` and `pub annotations: ToolAnnotations` to `ToolDefinition`.
  2. Assign exact annotations to all 32 tools:
     - **Read-only (`read_only_hint: true, destructive_hint: false, idempotent_hint: true, open_world_hint: false`):** `observe_ui`, `query_ui`, `wait_for`, `get_ui_diff`, `screenshot_and_ocr`, `inspect_image_ocr`, `find_text_in_image`, `inspect_svg`, `screenshot`, `list_monitors`, `list_windows`, `focused_window`, `list_apps`, `clipboard_read`, `deep_a11y_tree`, `doctor`.
     - **Network/Model provisioning (`read_only_hint: false, destructive_hint: false, idempotent_hint: true, open_world_hint: true`):** `ensure_language`.
     - **Non-destructive state change (`read_only_hint: false, destructive_hint: false, idempotent_hint: false, open_world_hint: false`):** `launch_app`, `activate_window`, `move_window`, `resize_window`, `scroll`, `clipboard_write`.
     - **Mutating / potentially destructive (`read_only_hint: false, destructive_hint: true, idempotent_hint: false, open_world_hint: false`):** `act`, `fill`, `batch_actions`, `close_window`, `click`, `drag`, `type_text`, `press_key`, `a11y_invoke_node`.
- **Mandatory Test:** `all_32_tools_declare_accurate_mcp_annotations` in `crates/shellmind-mcp/src/schemas.rs`.

#### `T-09`: Native MCP `{ "type": "image" }` Content Blocks for `screenshot`, `observe_ui(include_som_image: true)` & `clipboard_read`
- **Decision Lock:** `mcp_image_content_blocks` (`99.6%`)
- **Files:** `crates/shellmind-mcp/src/protocol.rs`, `crates/shellmind-mcp/src/handlers.rs`
- **Exact Specification:**
  1. Introduce internal return convention or `ToolCallOutput { pub structured: Value, pub images: Vec<(String, String)> }` (where tuple is `(mime_type, base64_data)`).
  2. In `protocol.rs::handle_tools_call`, emit `content` as:
     - `[{ "type": "text", "text": compact_metadata_json }]`
     - Followed by `{ "type": "image", "data": b64, "mimeType": mime }` for each image in `output.images`.
  3. In `handle_screenshot`, `handle_observe_ui` (`include_som_image: true`), and `clipboard_read` (when clipboard holds an image): emit the image via `output.images` and **omit** the giant Base64 string from the `text` JSON block (keeping `width`, `height`, `format`, `sha256`, `transform`, `bytes` in `structuredContent` + `text`).
  4. For backward compatibility with legacy callers explicitly requesting inline JSON base64, support optional `#[serde(default)] pub inline_base64: bool` (default `false`).
- **Mandatory Test:** `screenshot_emits_native_mcp_image_content_block_without_base64_in_text_json` in `crates/shellmind-mcp/tests/security_and_protocol.rs`.

#### `T-10`: Interactive-First Smart Element Pruning & Semantic Group Indentation in `observe_ui`
- **Decision Lock:** `smart_element_pruning` (`99.8%`) & `table_and_form_structured_extraction` (`99.8%`)
- **Files:** `crates/shellmind-core/src/model.rs`
- **Exact Specification:**
  1. In `UiSnapshot::to_compact(format, max_nodes, max_output_bytes)`:
     - Partition/score elements into 3 priority tiers before truncating to `max_nodes`:
       - **Tier 1 (Highest):** Interactive roles (`role.is_interactive()`), focused elements, or elements with non-empty `value`.
       - **Tier 2:** Named/labeled non-container elements (`Label`, `Heading`, `Alert`, `Image` with non-empty name, `ElementSource::Ocr`, `ElementSource::VisualIcon`).
       - **Tier 3 (Lowest — collapsed/dropped first):** Unnamed structural wrapper containers (`Panel`, `Unknown`, `Group`, `Document`, `Window` with empty `name` and `value`).
     - Select top `max_nodes` elements by tier while preserving reading order (`(y / 12, x)`), and record `omitted_wrappers: usize` in `CompactSnapshot`.
     - For `CompactFormat::Yaml`, emit shallow semantic landmark headers (e.g. `dialog`, `toolbar`, `menu`, `table`, `form`) via 2-space indentation when an element's `logical_center` falls inside a named landmark container.
- **Mandatory Test:** `compact_pruning_keeps_interactive_buttons_when_2000_empty_panels_exist` in `crates/shellmind-core/src/model.rs`.

#### `T-11`: Window-Scoped Relative Coordinates & `dry_run: true` Simulation Mode
- **Decision Lock:** `window_scoped_relative_coords` (`98.9%`) & `dry_run_simulation_mode` (`98.6%`)
- **Files:** `crates/shellmind-mcp/src/schemas.rs`, `crates/shellmind-mcp/src/handlers.rs`
- **Exact Specification:**
  1. Add `pub window_id: Option<String>` and `#[serde(default)] pub relative: bool` to `ClickArgs`, `DragArgs`, and `ScrollArgs`. When `relative == true`, resolve `window_id` (or `focused_window()`), validate `SafetyPolicy`, and translate `(x, y) -> (win.bounds.x + x, win.bounds.y + y)`.
  2. Add `#[serde(default)] pub dry_run: bool` to `ActArgs`, `FillArgs`, `ClickArgs`, `DragArgs`, `ScrollArgs`, `TypeTextArgs`, `PressKeyArgs`, and `BatchActionsArgs`.
  3. When `dry_run == true`: run **all** validation, `SafetyPolicy` checks, `@eN` resolution, and coordinate translation, then return `{ "ok": true, "dry_run": true, "would_execute": { ... } }` **without** calling `backend.input()` or `backend.a11y().invoke_node()`.
- **Mandatory Test:** `dry_run_validates_policy_and_resolves_window_relative_coords_without_mutating` in `crates/shellmind-mcp/tests/security_and_protocol.rs`.

#### `T-12`: Lightweight `160×90` Grid Pixel-Diff Regions in `get_ui_diff` + Bounded `scroll_into_view` Search + Clipboard Image OCR
- **Decision Lock:** `visual_diff_pixel_region` (`99.6%`), `semantic_scroll_to_find` (`98.8%`), `clipboard_image_support` (`98.7%`)
- **Files:** `crates/shellmind-core/src/model.rs`, `crates/shellmind-core/src/diff.rs`, `crates/shellmind-mcp/src/schemas.rs`, `crates/shellmind-mcp/src/handlers.rs`
- **Exact Specification:**
  1. **Visual Pixel Diff (`diff.rs`):** Store an optional `#[serde(skip)] pub frame_thumb: Option<FrameThumbnail>` (`width: u32, height: u32, luma: Vec<u8>` downscaled to max `160×90` = `<= 14.4 KB` per snapshot) on `UiSnapshot`. In `compute_ui_diff`, if both `prev` and `curr` carry thumbnails of matching aspect, compute a `16×9` cell mean-abs-diff (`threshold >= 12`); populate `pub visual_changed_pct: Option<f32>` and `pub visual_changed_regions: Vec<LogicalRect>` on `UiDiff`, and include `!visual_changed_regions.is_empty()` in `diff.changed`.
  2. **Bounded Scroll Search (`handlers.rs`):** In `WaitForArgs`, add `#[serde(default)] pub auto_scroll: bool` and `#[serde(default = "default_max_scrolls")] pub max_scrolls: u32` (default `5`, max `20`). When `auto_scroll == true` and `element_appears`/`text_appears` has not matched on the current poll, send one bounded vertical scroll `(0.0, 4.0)` at the target window center per iteration up to `max_scrolls`.
  3. **Clipboard Image OCR (`handlers.rs`):** Add `#[serde(default)] pub run_ocr: bool` and `#[serde(default)] pub languages: Vec<String>` to `ClipboardReadArgs`. When clipboard contains an image and `run_ocr == true`, construct an in-memory `CapturedFrame` and route it through `self.ocr_router.recognize_frame(...)`.
- **Mandatory Test:** `visual_pixel_diff_detects_canvas_change_when_a11y_is_unchanged` in `crates/shellmind-core/src/diff.rs`.

---

### PHASE 3 (`v2.1.0`) — Deep Human-in-the-Loop Safety, Audit Trail & Concealed Clipboard Hygiene

#### `T-13`: Emergency Kill-Switch (`pause`/`resume`), Input Rate Limiter & OS Desktop-Shell Protection
- **Decision Lock:** `emergency_kill_switch` (`99.9%`), `input_rate_limiter` (`99.2%`), `destructive_shortcut_guard` (`99.9%`)
- **Files:** `crates/shellmind-core/src/policy.rs`, `crates/shellmind-core/src/paths.rs`, `crates/shellmind-mcp/src/handlers.rs`, `crates/shellmind-cli/src/main.rs`
- **Exact Specification:**
  1. **Kill-Switch (`pause.flag`):** Add `AppPaths::pause_flag_file(&self) -> PathBuf { self.runtime_dir.join("paused.flag") }`.
     - Add CLI commands `shellmind-vision pause` (creates `paused.flag`) and `shellmind-vision resume` (removes `paused.flag`).
     - Before **every** mutating tool (`act`, `fill`, `click`, `drag`, `scroll`, `type_text`, `press_key`, `launch_app`, `close_window`, `move_window`, `resize_window`, `a11y_invoke_node`, `clipboard_write`), check `if self.paths.pause_flag_file().exists() { return Err(VisionError::PolicyDenied("desktop automation is paused by user kill-switch (`shellmind-vision resume` to re-enable)".into())); }`.
  2. **Rate Limiter (`policy.rs`, `handlers.rs`):** Add `max_actions_per_sec: u32` (default `20`), `max_batch_steps: usize` (default `50`), `blocked_key_chords: Vec<String>` (default `["ctrl+alt+delete"]`), and `protected_shell_apps: Vec<String>` (default `["explorer.exe", "finder", "gnome-shell", "plasmashell", "kwin_wayland", "hyprland", "sway"]`) to `SafetyPolicy`.
     - Enforce sliding-window 1-second token bucket in `McpRuntime` for mutating calls (returns `PolicyDenied` if exceeded).
     - Reject `batch_actions` with `steps.len() > policy.max_batch_steps`.
     - Reject `close_window` when target `app_id` matches `protected_shell_apps`.
     - Reject `press_key` when normalized chord matches `blocked_key_chords`.
- **Mandatory Test:** `kill_switch_rate_limiter_shell_close_and_chord_guards_fail_closed` in `crates/shellmind-mcp/tests/security_and_protocol.rs`.

#### `T-14`: Redacted Rotating `audit.jsonl` + Concealed Password-Manager Clipboard Hygiene
- **Decision Lock:** `audit_trail_log` (`99.7%`) & `clipboard_secret_hygiene` (`99.8%`)
- **Files:** `crates/shellmind-core/src/policy.rs`, `crates/shellmind-mcp/src/handlers.rs`, `crates/shellmind-platform-{linux,windows,macos}/src/`
- **Exact Specification:**
  1. **Audit Trail:** Add `#[serde(default = "default_true")] pub audit_log_enabled: bool` to `SafetyPolicy`. Create a lightweight `AuditLogger` writing one JSON line per mutating tool call to `logs_dir/audit-YYYY-MM-DD.jsonl` (created with `0o600` on Unix) containing `{ ts, session_id, tool, target_window, ref_id, mode, ok, error_code, dry_run }`. **STRICT PRIVACY RULE:** NEVER log `text` from `fill`/`type_text`/`clipboard_write` (log only `text_chars: usize` and `redacted: true`) and NEVER log screenshot pixels or Base64.
  2. **Concealed Clipboard Markers:**
     - **macOS (`quartz.rs`):** Check `NSPasteboard.generalPasteboard().types()` for `org.nspasteboard.ConcealedType` or `org.nspasteboard.TransientType`.
     - **Windows (`win32.rs`):** Check `IsClipboardFormatAvailable` for registered formats `"ExcludeClipboardContentFromMonitorProcessing"` / `"CanIncludeInClipboardHistory"`.
     - **Linux (`clipboard.rs`):** Check X11/Wayland MIME target `x-kde-passwordManagerHint`.
     - When concealed marker is detected and `policy.redact_passwords == true`, `clipboard_read` returns `VisionError::PolicyDenied("clipboard contains concealed password-manager content")` (never returning plaintext).
- **Mandatory Test:** `audit_jsonl_never_logs_typed_text_or_passwords` in `crates/shellmind-mcp/tests/security_and_protocol.rs`.

---

### PHASE 4 (`v2.2.0`) — High-Throughput Performance, macOS `ScreenCaptureKit` & 1-Command ONNX UX

#### `T-15`: macOS `ScreenCaptureKit` Primary Capture + Multi-Monitor `FullDesktop` Union + Zero-PNG `CGImage` Apple Vision
- **Decision Lock:** `macos_sck_and_multimon` (`99.6%`) & `png_fast_compression_for_ram` (`99.8%`)
- **Files:** `crates/shellmind-platform-macos/src/{screencapturekit.rs, quartz.rs, vision_ocr.rs}`, `crates/shellmind-platform-macos/Cargo.toml`
- **Exact Specification:**
  1. Add `screencapturekit.rs` using macOS 14+ `SCScreenshotManager::captureImageWithFilter` for window/display/region capture; fall back to `CGDisplay::screenshot` only on macOS `< 14.0` or when SCK is unavailable.
  2. Update `CaptureTarget::FullDesktop` in `quartz.rs` to compute the bounding union of **all** active displays in `list_monitors()`, capture each display, and composite them into one unified RGBA8 buffer with exact `CaptureTransform`.
  3. In `vision_ocr.rs`, construct a `CGImage` directly from `frame.rgba` (`CGDataProvider` + `CGImage::new`) and pass it to `VNImageRequestHandler::initWithCGImage_options`, eliminating the redundant RGBA → PNG encode → `NSData` → PNG decode roundtrip.
- **Mandatory Test:** `macos_multimonitor_union_bounds_handles_negative_secondary_display` in `crates/shellmind-platform-macos/src/mapping.rs` + macOS CI compile/test gate.

#### `T-16`: Linux Parallel AT-SPI2 Property Fetching (`tokio::join!`) & Fast RAM PNG Compression
- **Decision Lock:** `a11y_parallel_child_walk` (`99.0%`) & `png_fast_compression_for_ram` (`99.8%`)
- **Files:** `crates/shellmind-platform-linux/src/a11y.rs`, `crates/shellmind-vision/src/preprocess.rs`
- **Exact Specification:**
  1. In `a11y.rs::walk_recursive`, replace the 5 sequential `.await` calls (`get_name`, `get_role`, `get_state_flags`, `get_extents`, `get_bus_pid`) with:
     ```rust
     let (name, role, states, bounds, pid) = tokio::join!(
         get_name(conn, dest, path, state.per_call),
         get_role(conn, dest, path, state.per_call),
         get_state_flags(conn, dest, path, state.per_call),
         get_extents(conn, dest, path, state.per_call),
         get_bus_pid(conn, dest, state.per_call),
     );
     ```
  2. In `preprocess.rs::encode_rgba`, use `PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, FilterType::Sub)` for `ImageFormat::Png` (3–4× faster 4K RAM encoding).
- **Mandatory Test:** `fast_png_encode_roundtrips_4k_frame_under_slo` in `crates/shellmind-vision/src/preprocess.rs`.

#### `T-17`: 1-Command `engine install` Auto-Bootstrap of Pinned `libonnxruntime` + Curated Multi-Script PP-OCR Packs
- **Decision Lock:** `onnx_runtime_auto_bootstrap` (`99.4%`) & `multilingual_onnx_pack` (`99.9%`)
- **Files:** `crates/shellmind-vision/src/ocr/models.rs`, `crates/shellmind-vision/src/ocr/onnx_ppocr.rs`, `crates/shellmind-cli/src/main.rs`
- **Exact Specification:**
  1. Add a pinned `OnnxRuntimeSpec` table in `models.rs` mapping `(target_os, target_arch)` (`linux-x86_64`, `linux-aarch64`, `macos-aarch64`, `macos-x86_64`, `windows-x86_64`, `windows-aarch64`) to the official Microsoft ONNX Runtime GitHub Release archive URL + pinned SHA-256 + extracted dylib path.
  2. Add `--script <eng|latin|cjk|cyrillic|arabic|devanagari|bengali>` to `shellmind-vision engine install`, storing each pack under `models_dir/onnx_ppocr/<script>/{det.onnx,rec.onnx,keys.txt}` with pinned SHA-256 digests and streaming size cap (`256 MiB`).
  3. Update `OnnxPpOcrEngine` to select the installed script pack whose `keys.txt` covers the requested `languages`.
- **Mandatory Test:** `onnx_script_pack_selector_routes_bengali_cjk_arabic_to_matching_pack`.

#### `T-18`: SVG `text-anchor` (`start`/`middle`/`end`), Inline `style="font-size:..."` & Nested `<svg viewBox>` Accuracy
- **Decision Lock:** `svg_font_and_css_accuracy` (`99.6%`)
- **Files:** `crates/shellmind-vision/src/svg.rs`
- **Exact Specification:**
  1. Add `extract_style_prop(node, "font-size")` and `extract_style_prop(node, "text-anchor")` parsing both direct attributes and inline `style="key: val; ..."` declarations (plus simple `.classname { font-size: ... }` rules from `<style>`).
  2. Adjust text box `x0` in `collect_text`:
     - `text-anchor="middle"` → `[cursor_x - est_w / 2.0, cursor_x + est_w / 2.0]`
     - `text-anchor="end"` → `[cursor_x - est_w, cursor_x]`
     - `start` / default → `[cursor_x, cursor_x + est_w]`
  3. On nested `<svg x y width height viewBox>` elements, compose `build_viewport_affine(nested_vb, nested_w, nested_h, nested_par)` onto `nested_tf`.
- **Mandatory Test:** `svg_text_anchor_middle_end_and_inline_style_font_size_compute_exact_bounds` in `crates/shellmind-vision/src/svg.rs`.

---

### PHASE 5 (`v2.2.0`) — MCP Streaming Cancellation/Progress, Universal Open-Source CLI & `uninstall`

#### `T-19`: MCP `notifications/cancelled` & `notifications/progress` Support
- **Decision Lock:** `mcp_notifications_and_progress` (`99.9%`)
- **Files:** `crates/shellmind-mcp/src/protocol.rs`, `crates/shellmind-mcp/src/stdio.rs`, `crates/shellmind-mcp/src/http.rs`, `crates/shellmind-mcp/src/handlers.rs`
- **Exact Specification:**
  1. Maintain an `in_flight: Mutex<HashMap<String, tokio_util::sync::CancellationToken>>` keyed by JSON-RPC request `id`.
  2. When receiving `notifications/cancelled` (`params.requestId`), cancel the matching `CancellationToken` immediately—aborting `wait_for` polling loops, `ensure_language` downloads, `batch_actions`, and multi-file `inspect_image_ocr` cleanly (and ensuring `InputGuard` releases any held input).
  3. When a request supplies `params._meta.progressToken`, emit `notifications/progress` (`{ progressToken, progress, total, message }`) over the stdio/SSE channel during multi-model downloads, multi-file OCR, and `batch_actions`.
- **Mandatory Test:** `mcp_cancelled_notification_aborts_inflight_wait_for_immediately` in `crates/shellmind-mcp/tests/security_and_protocol.rs`.

#### `T-20`: Universal IDE Plugin Targets (`vscode`, `cline`, `opencode`, `print-mcp`) & Clean `shellmind-vision uninstall`
- **Decision Lock:** `universal_ide_plugin_strategy` (`99.6%`) & `daemon_uninstall_cmd` (`99.3%`)
- **Files:** `crates/shellmind-cli/src/plugin_installer.rs`, `crates/shellmind-cli/src/main.rs`
- **Exact Specification:**
  1. Extend `PluginHost` enum with `Vscode`, `Cline`, `Opencode`, and `PrintMcp`:
     - `Vscode`: JSONC-safe merge into `~/.config/Code/User/mcp.json` (macOS: `~/Library/Application Support/Code/User/mcp.json`, Windows: `%APPDATA%\Code\User\mcp.json`) under `"servers"`.
     - `Cline`: JSON merge into Cline MCP settings + `.clinerules/shellmind-vision.md`.
     - `Opencode`: JSONC-safe merge into `~/.config/opencode/opencode.json` under `"mcp"`.
     - `PrintMcp`: Print clean ready-to-paste JSON & TOML snippets to `stdout` without touching disk (universal fallback for Neovim, Emacs, JetBrains, custom agents).
  2. Ensure rules (`AGENTS.md` / host-specific rule file) + all 3 skills (`shellmind-vision`, `vision-control`, `vision-inspect`) are installed consistently across all hosts.
  3. Add `shellmind-vision uninstall [--purge-cache] [--dry-run]`: stops the singleton daemon cleanly and non-destructively removes ONLY the `"shellmind-vision"` key from detected host MCP configs (preserving all other user MCP servers and comments).
- **Mandatory Test:** `install_and_uninstall_roundtrip_preserves_other_servers_and_comments_across_all_hosts` in `crates/shellmind-cli/src/plugin_installer.rs`.

#### `T-21`: Direct Human/Script CLI Subcommands (`inspect`, `ocr`, `windows`, `observe`)
- **Decision Lock:** `cli_direct_agent_subcommands` (`99.2%`)
- **Files:** `crates/shellmind-cli/src/main.rs`
- **Exact Specification:**
  1. Ensure clean, script-friendly CLI subcommands (default JSON output, `--pretty` or compact YAML where applicable) work directly without requiring JSON-RPC boilerplate:
     - `shellmind-vision inspect <PATH> [--include-shapes] [--languages eng,ben]` (dispatches `.svg` → `inspect_svg_file`, raster → `inspect_image_ocr`)
     - `shellmind-vision ocr [PATH] [--window <ID>] [--languages eng,ben]`
     - `shellmind-vision windows`
     - `shellmind-vision observe [--window <ID>] [--ocr] [--format yaml|json]`
- **Mandatory Test:** CLI integration test running `shellmind-vision --mock windows` and `shellmind-vision inspect assets/logo.svg` verifying exit code `0` and valid JSON output.

---

### PHASE 6 (`v2.2.0`) — Enterprise Supply-Chain CI, 3-OS Benchmarks, Real Xvfb E2E Harness & `crates.io`

#### `T-22`: CI Supply-Chain Gates (`cargo-deny` + `cargo-audit` + CycloneDX SBOM)
- **Decision Lock:** `supply_chain_cargo_audit_sbom` (`99.9%`)
- **Files:** `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `deny.toml`
- **Exact Specification:**
  1. Add a `supply-chain` job in `ci.yml` running `cargo deny check` and `cargo audit` (pinned GitHub Actions SHA).
  2. In `release.yml`, generate a CycloneDX SBOM (`shellmind-vision-vX.Y.Z.cdx.json`) via `cargo-cyclonedx` and attach it to the GitHub Release alongside `SHA256SUMS.txt` and SLSA provenance attestations.

#### `T-23`: 3-OS CI Benchmark SLO Gate (Linux, Windows, macOS)
- **Decision Lock:** `benchmark_slo_3os_enforcement` (`98.7%`)
- **Files:** `.github/workflows/benchmarks.yml`, `scripts/run_benchmarks.sh`
- **Exact Specification:**
  1. Expand `benchmarks.yml` matrix to `ubuntu-latest`, `windows-latest`, and `macos-latest`, running `shellmind-vision --mock bench` + binary size `<= 20 MiB` assertion on all 3 OSes and publishing per-OS metrics artifacts.

#### `T-24`: Real Xvfb Live-GUI E2E + Multilingual Golden Vision CI Harness
- **Decision Lock:** `golden_3os_e2e_harness` (`99.7%`)
- **Files:** `crates/shellmind-vision/tests/vision_golden.rs`, `.github/workflows/ci.yml`
- **Exact Specification:**
  1. Expand `vision_golden.rs` with synthetic golden test cases covering: dark-mode English UI, Bengali (`বাংলা`) NFC/NFD word matching, RTL Arabic, SVG `text-anchor` + `<use>` DAG DoS rejection, and Tri-Layer Fusion with a full-window root A11y container.
  2. Add an Ubuntu CI step under `xvfb-run -a` launching a minimal live GUI window (e.g., `zenity` or Python `tkinter` in CI only) and executing `list_windows` → `screenshot` → `observe_ui` end-to-end against the real `LinuxPlatformBackend`.

#### `T-25`: Phased Binary Code Signing & Package Manager Distribution (`Scoop` / `Winget` / `Homebrew`)
- **Decision Lock:** `macos_windows_code_signing` (`99.8%`)
- **Files:** `README.md`, `docs/security-model.md`, `.github/workflows/release.yml`
- **Exact Specification:**
  1. Document `gh attestation verify` + Homebrew / Winget / Scoop installation channels (minimizing Gatekeeper/SmartScreen friction).
  2. Wire optional secret-gated SignPath OSS (Windows) and Apple Developer ID notarization (`xcrun notarytool`) steps in `release.yml` so enabling signing requires only adding repository secrets with zero workflow rewrites.

#### `T-26`: `crates.io` Public Library API Polish & 1-to-1 Documentation Truth Audit
- **Decision Lock:** `rust_library_public_api` (`99.9%`) & `docs_truth_reconciliation` (`99.5%`)
- **Files:** `crates/shellmind-{core,vision,platform}/Cargo.toml`, `README.md`, `docs/*.md`, `CHANGELOG.md`, `RULE.md`, `SKILL.md`
- **Exact Specification:**
  1. Ensure `cargo doc --workspace --no-deps` builds with zero broken intra-doc links and clean crate-level READMEs/metadata (`description`, `documentation`, `homepage`, `keywords`, `categories`).
  2. Reconcile **every** metric, CLI flag, tool annotation, error code, and OS capability in `README.md`, `docs/mcp.md`, `docs/security-model.md`, `docs/ocr-languages.md`, and `docs/benchmarks.md` 1-to-1 with verified live code.

---

## 3. Master Release Verification Checklist (Run Before Every Tag)

```bash
# 1. Formatting & strict Clippy (zero warnings across all 8 crates & tests)
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked -- -D warnings

# 2. Full workspace test suite (unit + protocol + security + fusion + SVG + CLI)
cargo test --workspace --locked

# 3. Doc build & supply-chain check
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo deny check

# 4. Release binary size (<= 20 MiB) & empirical benchmark gate
cargo build --release --locked -p shellmind-cli
bash scripts/run_benchmarks.sh

# 5. Live daemon parity & 5-way concurrent stdio smoke check
./target/release/shellmind-vision doctor
./target/release/shellmind-vision install-plugin --target all --dry-run
```

**Final Ship Gate:** All 26 tasks (`T-01`–`T-26`) green across all 3 OSes, zero Clippy/doc warnings, zero claim-vs-code drift, and `d1.3-ultra` post-release verification gate `>= 90%`.
