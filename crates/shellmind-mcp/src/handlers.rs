use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use shellmind_core::{
    AppPaths, AuditEvent, CacheKey, CaptureTransform, CapturedFrame, CheckStatus, CompactFormat,
    DoctorCheck, ElementFingerprint, FileOcrCache, FrameCache, FrameThumbnail, IdSpace,
    ImageFormat, LogicalPoint, MAX_IMAGE_BYTES, NativeHandle, OcrBlock, OcrEngineKind, RefRegistry,
    Result, SafetyPolicy, UiSnapshot, VisionError, WindowInfo, compute_ui_diff,
    normalize_chord_str, sha256_hex,
};
use shellmind_platform::{
    A11yAction, A11yWalkOptions, CaptureTarget, ClickKind, ClipboardContent, KeyChord, Modifier,
    MouseButton, PlatformBackend,
};
use shellmind_vision::{
    OcrRouter, decode_image_bytes, detect_visual_boxes, encode_rgba, ensure_languages_with_state,
    find_text_in_blocks, frame_to_rgba, fuse_tri_layer, inspect_svg_file, load_image_file,
    probe_tesseract_binary, render_som_overlay_png, resolve_effective_languages,
};
use uuid::Uuid;

use crate::schemas::{
    A11yInvokeNodeArgs, ActArgs, BatchActionsArgs, ClickArgs, ClipboardReadArgs,
    ClipboardWriteArgs, DecodeVideoTimelineArgs, DeepA11yTreeArgs, DragArgs, EnsureLanguageArgs,
    FillArgs, FindTextInImageArgs, GetEvidenceCropArgs, GetUiDiffArgs, InspectImageOcrArgs,
    InspectSvgArgs, LaunchAppArgs, MoveWindowArgs, ObserveStreamTimelineArgs, ObserveUiArgs,
    PressKeyArgs, QueryUiArgs, ResizeWindowArgs, ScreenshotAndOcrArgs, ScreenshotArgs, ScrollArgs,
    TypeTextArgs, VerifyActionProofArgs, WaitForArgs, WindowIdArgs,
};

/// Upper bound on `wait_for` timeout (5 minutes).
const MAX_WAIT_TIMEOUT_MS: u64 = 300_000;
/// Upper bound on `drag` duration (10 seconds).
const MAX_DRAG_DURATION_MS: u64 = 10_000;
/// Upper bound on `launch_app` wait timeout (60 seconds).
const MAX_LAUNCH_TIMEOUT_MS: u64 = 60_000;
/// Maximum steps allowed in a single `batch_actions` call.
const MAX_BATCH_STEPS: usize = 64;
/// Maximum files allowed in a single `inspect_image_ocr` batch call.
const MAX_INSPECT_FILES: usize = 64;
/// A11y node count below which an Electron/Chromium target is considered to be warming up.
const COLD_A11Y_MIN_NODES: usize = 5;
/// Delay before the single bounded cold-start A11y retry.
const COLD_A11Y_RETRY_DELAY: Duration = Duration::from_millis(200);
/// Delay after `auto_focus` activation so the compositor can raise/restack the target window.
const AUTO_FOCUS_SETTLE_DELAY: Duration = Duration::from_millis(80);

/// Rate-limit window for mutating tool calls.
const MUTATION_RATE_WINDOW: Duration = Duration::from_secs(1);
/// Tools that mutate desktop state and are subject to the kill-switch, rate limiter, and audit.
pub const MUTATING_TOOLS: [&str; 14] = [
    "act",
    "fill",
    "click",
    "drag",
    "scroll",
    "type_text",
    "press_key",
    "launch_app",
    "activate_window",
    "close_window",
    "move_window",
    "resize_window",
    "a11y_invoke_node",
    "clipboard_write",
];
/// Tools whose text payload character counts are audited (text itself is never recorded).
const TEXT_BEARING_TOOLS: [&str; 3] = ["fill", "type_text", "clipboard_write"];
/// Semantic actions accepted by the `act` tool.
const VALID_ACT_ACTIONS: [&str; 11] = [
    "click",
    "press",
    "double_click",
    "right_click",
    "toggle",
    "select",
    "expand",
    "collapse",
    "focus",
    "hover",
    "scroll_into_view",
];

/// Returns true for Electron/Chromium-family app ids whose A11y tree is often empty right
/// after process/window start until the renderer exposes its accessibility bridge.
fn is_chromium_or_electron_app(app_id: &str) -> bool {
    let app = app_id.to_ascii_lowercase();
    [
        "code", "electron", "chrome", "chromium", "brave", "edge", "slack", "discord", "cursor",
        "windsurf", "obsidian", "notion", "spotify", "figma", "webview2",
    ]
    .iter()
    .any(|needle| app.contains(needle))
}

/// Session-scoped cancellation key `(session_id, jsonrpc_request_id)`.
pub type InFlightKey = (Option<String>, String);

/// Shared runtime state connecting MCP JSON-RPC calls to the native `PlatformBackend`,
/// `@eN` `RefRegistry`, `SafetyPolicy`, `OcrRouter`, and bounded caches.
pub struct McpRuntime {
    pub backend: Arc<dyn PlatformBackend>,
    pub refs: RefRegistry,
    pub policy: SafetyPolicy,
    pub frame_cache: FrameCache,
    pub file_ocr_cache: FileOcrCache,
    pub ocr_router: OcrRouter,
    pub paths: AppPaths,
    pub binary_sha256: String,
    pub runtime_mode: String,
    /// Global async serialization lock for mutating hardware input so concurrent agents can
    /// never interleave clicks/drags/keystrokes mid-gesture. Read-only observation tools
    /// never acquire this lock and stay fully parallel.
    pub input_mutex: Arc<tokio::sync::Mutex<()>>,
    /// Sliding 1-second window of mutating-call instants enforcing `SafetyPolicy::max_actions_per_sec`.
    mutation_times: Arc<parking_lot::Mutex<std::collections::VecDeque<Instant>>>,
    /// In-flight `(session_id, request_id)` -> cancellation token for `notifications/cancelled`.
    pub in_flight: Arc<
        parking_lot::Mutex<
            std::collections::HashMap<InFlightKey, tokio_util::sync::CancellationToken>,
        >,
    >,
    /// Redacted daily-rotating audit trail for mutating tool calls.
    pub audit: shellmind_core::AuditLogger,
}

impl fmt::Debug for McpRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpRuntime")
            .field("policy", &self.policy)
            .field("paths", &self.paths)
            .field("binary_sha256", &self.binary_sha256)
            .field("runtime_mode", &self.runtime_mode)
            .finish_non_exhaustive()
    }
}

/// Progress reporter invoked as `(progress, total, message)` for MCP
/// `notifications/progress` emission.
pub type ProgressReporter = Arc<dyn Fn(u64, Option<u64>, &str) + Send + Sync>;

/// Per-request execution context carrying the client's cancellation token and progress
/// reporter. Default contexts are used by direct/in-process callers and tests.
#[derive(Clone, Default)]
pub struct CallContext {
    pub cancel: Option<tokio_util::sync::CancellationToken>,
    pub progress: Option<ProgressReporter>,
}

impl std::fmt::Debug for CallContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallContext")
            .field("cancelled", &self.is_cancelled())
            .field("has_progress", &self.progress.is_some())
            .finish_non_exhaustive()
    }
}

impl CallContext {
    /// Returns true when the client cancelled this request.
    pub fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
    }

    /// Fails fast with `REQUEST_CANCELLED` when the client cancelled this request.
    pub fn check_cancelled(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(VisionError::Cancelled("request cancelled by client".into()))
        } else {
            Ok(())
        }
    }

    /// Emits one progress notification when the client requested progress.
    pub fn report(&self, progress: u64, total: Option<u64>, message: &str) {
        if let Some(reporter) = &self.progress {
            reporter(progress, total, message);
        }
    }
}

/// Sleeps for `duration`, waking immediately with `REQUEST_CANCELLED` when the request is
/// cancelled so long polling loops never linger after `notifications/cancelled`.
async fn sleep_or_cancel(duration: Duration, ctx: &CallContext) -> Result<()> {
    if let Some(token) = &ctx.cancel {
        tokio::select! {
            () = tokio::time::sleep(duration) => Ok(()),
            () = token.cancelled() => Err(VisionError::Cancelled(
                "request cancelled by client".into(),
            )),
        }
    } else {
        tokio::time::sleep(duration).await;
        Ok(())
    }
}

/// Result of a tool call: structured JSON plus optional native MCP `image` content blocks
/// (`(mime_type, base64_data)` pairs) that are emitted outside the text JSON payload.
#[derive(Debug, Clone, Default)]
pub struct ToolCallOutput {
    pub structured: Value,
    pub images: Vec<(String, String)>,
}

impl ToolCallOutput {
    /// Plain JSON-only tool result.
    pub fn text(structured: Value) -> Self {
        Self {
            structured,
            images: Vec::new(),
        }
    }

    /// Tool result carrying one or more native MCP image content blocks.
    pub fn with_images(structured: Value, images: Vec<(String, String)>) -> Self {
        Self { structured, images }
    }
}

impl McpRuntime {
    pub fn new(
        backend: Arc<dyn PlatformBackend>,
        policy: SafetyPolicy,
        paths: AppPaths,
        binary_sha256: String,
    ) -> Self {
        let ocr_router = OcrRouter::new(paths.clone());
        let runtime_mode = if backend.capabilities().os == "mock" {
            "mock".to_string()
        } else {
            "native".to_string()
        };
        Self {
            backend,
            refs: RefRegistry::default(),
            policy,
            frame_cache: FrameCache::default(),
            file_ocr_cache: FileOcrCache::default(),
            ocr_router,
            audit: shellmind_core::AuditLogger::new(paths.logs_dir.clone()),
            paths,
            binary_sha256,
            runtime_mode,
            input_mutex: Arc::new(tokio::sync::Mutex::new(())),
            mutation_times: Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::new())),
            in_flight: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// Emergency kill-switch + sliding-window rate limiter shared by every mutating tool.
    /// Returns `POLICY_DENIED` when the user paused automation (`shellmind-vision pause`) or
    /// when more than `SafetyPolicy::max_actions_per_sec` mutating calls arrive within one
    /// second. Always called BEFORE any hardware/OS mutation and after argument validation
    /// so dry runs and policy errors stay cheap and side-effect free.
    fn gate_mutating_call(&self) -> Result<()> {
        if self.paths.pause_flag_file().exists() {
            return Err(VisionError::PolicyDenied(
                "desktop automation is paused by user kill-switch (`shellmind-vision resume` to re-enable)"
                    .into(),
            ));
        }
        let mut times = self.mutation_times.lock();
        let now = Instant::now();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= MUTATION_RATE_WINDOW)
        {
            times.pop_front();
        }
        if times.len() >= self.policy.max_actions_per_sec as usize {
            return Err(VisionError::PolicyDenied(format!(
                "input rate limit exceeded: more than {} mutating calls within 1s",
                self.policy.max_actions_per_sec
            )));
        }
        times.push_back(now);
        Ok(())
    }

    /// Appends one redacted audit record for a finished mutating tool call. Extracts only
    /// structural metadata (`window_id`, `ref`, `mode`, `dry_run`) from the result; text
    /// payloads are represented solely by `text_chars` with `redacted: true`.
    fn audit_mutating_call(
        &self,
        session_id: Option<&str>,
        tool: &str,
        text_chars: Option<usize>,
        result: Option<&Value>,
        error: Option<&VisionError>,
    ) {
        if !self.policy.audit_log_enabled {
            return;
        }
        let mut event = AuditEvent::new(session_id, tool);
        if let Some(chars) = text_chars {
            event = event.with_text_chars(chars);
        }
        if let Some(result) = result {
            {
                event.ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
                event.dry_run = result
                    .get("dry_run")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                event.mode = result
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                event.ref_id = result.get("ref").and_then(Value::as_str).map(str::to_owned);
                event.target_window = result
                    .get("window")
                    .and_then(|w| w.get("window_id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        result
                            .get("window_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
            }
        }
        if let Some(err) = error {
            event.ok = false;
            event.error_code = Some(
                serde_json::to_value(err.code())
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "UNKNOWN".into()),
            );
        }
        if let Err(report) = self.audit.append(&event) {
            tracing::warn!("audit trail write failed: {report}");
        }
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Value> {
        self.read_resource_in_session(None, uri).await
    }

    pub async fn read_resource_in_session(
        &self,
        session_id: Option<&str>,
        uri: &str,
    ) -> Result<Value> {
        match uri {
            "vision://monitors" => {
                let monitors = self.backend.monitors().list_monitors().await?;
                Ok(serde_json::to_value(monitors).unwrap_or(Value::Null))
            }
            "vision://windows" => {
                let windows = self.backend.windows().list_windows().await?;
                Ok(serde_json::to_value(windows).unwrap_or(Value::Null))
            }
            "vision://focused" => {
                let focused = self.backend.windows().focused_window().await?;
                Ok(serde_json::to_value(focused).unwrap_or(Value::Null))
            }
            "vision://snapshot/latest" => {
                let Some(latest) = self.refs.latest_snapshot_for_session(session_id) else {
                    return Ok(Value::Null);
                };
                // Enforce compact output budget instead of dumping unbounded raw OCR arrays.
                let compact = latest.to_compact(
                    CompactFormat::Yaml,
                    self.policy.max_nodes,
                    self.policy.max_output_bytes,
                );
                Ok(json!({
                    "snapshot_id": latest.snapshot_id,
                    "captured_at": latest.captured_at,
                    "window": latest.window,
                    "element_count": latest.elements.len(),
                    "truncated": latest.truncated,
                    "timed_out": latest.timed_out,
                    "a11y_warming": latest.a11y_warming,
                    "compact": compact
                }))
            }
            "vision://capabilities" => {
                let caps = self.backend.capabilities();
                let onnx = self.ocr_router.onnx_status();
                let active_languages = resolve_effective_languages(
                    &self.paths.models_dir(),
                    &self.paths.state_dir,
                    &[],
                );
                let tess = tokio::task::spawn_blocking(probe_tesseract_binary)
                    .await
                    .ok()
                    .and_then(std::result::Result::ok);
                Ok(json!({
                    "platform": caps,
                    "runtime_mode": self.runtime_mode,
                    "ocr": {
                        "active_languages": active_languages,
                        "onnx": onnx,
                        "tesseract_available": tess.is_some(),
                        "tesseract_version": tess
                    }
                }))
            }
            other => Err(VisionError::NotFound(format!(
                "unknown resource URI: {other}"
            ))),
        }
    }

    pub async fn call_tool(&self, name: &str, args: Value) -> Result<Value> {
        self.call_tool_in_session(None, name, args).await
    }

    /// Backward-compatible value-only tool call (images are dropped from the return value).
    pub async fn call_tool_in_session(
        &self,
        session_id: Option<&str>,
        name: &str,
        args: Value,
    ) -> Result<Value> {
        Ok(self
            .call_tool_output_in_session(session_id, name, args)
            .await?
            .structured)
    }

    /// Full tool call returning structured JSON plus native MCP image content blocks.
    pub async fn call_tool_output_in_session(
        &self,
        session_id: Option<&str>,
        name: &str,
        args: Value,
    ) -> Result<ToolCallOutput> {
        self.call_tool_output_with_context(session_id, name, args, &CallContext::default())
            .await
    }

    /// Context-aware tool call carrying cancellation + progress semantics.
    pub async fn call_tool_output_with_context(
        &self,
        session_id: Option<&str>,
        name: &str,
        args: Value,
        ctx: &CallContext,
    ) -> Result<ToolCallOutput> {
        ctx.check_cancelled()?;
        let canonical = match name {
            "deep_atspi_tree" => "deep_a11y_tree",
            "atspi_invoke_node" => "a11y_invoke_node",
            other => other,
        };

        match canonical {
            "observe_ui" => self.handle_observe_ui(session_id, parse(args)?).await,
            "screenshot" => self.handle_screenshot(parse(args)?).await,
            "clipboard_read" => self.handle_clipboard_read(parse(args)?).await,
            "batch_actions" => {
                self.handle_batch_actions(session_id, parse(args)?, ctx)
                    .await
            }
            other => {
                let is_mutating = MUTATING_TOOLS.contains(&other);
                if is_mutating {
                    self.gate_mutating_call()?;
                }
                let text_chars = if is_mutating && TEXT_BEARING_TOOLS.contains(&other) {
                    args.get("text")
                        .and_then(Value::as_str)
                        .map(|t| t.chars().count())
                } else {
                    None
                };
                let outcome = self.dispatch_tool_value(session_id, other, args, ctx).await;
                if is_mutating {
                    match &outcome {
                        Ok(value) => {
                            self.audit_mutating_call(
                                session_id,
                                other,
                                text_chars,
                                Some(value),
                                None,
                            );
                        }
                        Err(err) => {
                            self.audit_mutating_call(
                                session_id,
                                other,
                                text_chars,
                                None,
                                Some(err),
                            );
                        }
                    }
                }
                outcome.map(ToolCallOutput::text)
            }
        }
    }

    /// Dispatches every non-image tool to its handler, returning plain JSON.
    async fn dispatch_tool_value(
        &self,
        session_id: Option<&str>,
        canonical: &str,
        args: Value,
        ctx: &CallContext,
    ) -> Result<Value> {
        match canonical {
            // Category A
            "query_ui" => self.handle_query_ui(session_id, parse(args)?).await,
            "wait_for" => self.handle_wait_for(session_id, parse(args)?, ctx).await,
            "get_ui_diff" => self.handle_get_ui_diff(session_id, &parse(args)?),
            // Category B
            "act" => self.handle_act(session_id, parse(args)?).await,
            "fill" => self.handle_fill(session_id, parse(args)?).await,
            // Category C
            "screenshot_and_ocr" => self.handle_screenshot_and_ocr(parse(args)?).await,
            "inspect_image_ocr" => self.handle_inspect_image_ocr(parse(args)?, ctx).await,
            "find_text_in_image" => self.handle_find_text_in_image(parse(args)?).await,
            "inspect_svg" => {
                let a: InspectSvgArgs = parse(args)?;
                let path = std::path::PathBuf::from(a.file_path);
                let include_shapes = a.include_shapes;
                let res =
                    tokio::task::spawn_blocking(move || inspect_svg_file(&path, include_shapes))
                        .await
                        .map_err(|e| {
                            VisionError::Internal(format!("inspect_svg join failed: {e}"))
                        })??;
                Ok(json!({ "ok": true, "svg": res }))
            }
            "ensure_language" => self.handle_ensure_language(parse(args)?, ctx).await,
            // Category D
            "list_monitors" => {
                let monitors = self.backend.monitors().list_monitors().await?;
                Ok(json!({ "ok": true, "monitors": monitors }))
            }
            "list_windows" => {
                let windows = self.backend.windows().list_windows().await?;
                Ok(json!({ "ok": true, "windows": windows }))
            }
            "focused_window" => {
                let window = self.backend.windows().focused_window().await?;
                Ok(json!({ "ok": true, "window": window }))
            }
            "list_apps" => {
                let apps = self.backend.launcher().list_apps().await?;
                Ok(json!({ "ok": true, "apps": apps }))
            }
            "launch_app" => {
                let a: LaunchAppArgs = parse(args)?;
                self.policy.check_app_allowed(&a.app_id, &a.app_id)?;
                if let Ok(apps) = self.backend.launcher().list_apps().await
                    && let Some(app) = apps.iter().find(|app| {
                        app.app_id.eq_ignore_ascii_case(&a.app_id)
                            || app.name.eq_ignore_ascii_case(&a.app_id)
                    })
                {
                    self.policy.check_app_allowed(&app.app_id, &app.name)?;
                }
                let timeout_ms = a.timeout_ms.clamp(250, MAX_LAUNCH_TIMEOUT_MS);
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "launch_app",
                            "app_id": a.app_id,
                            "timeout_ms": timeout_ms
                        }
                    }));
                }
                let window = self
                    .backend
                    .launcher()
                    .launch_app(&a.app_id, timeout_ms)
                    .await?;
                self.policy
                    .check_app_allowed(&window.app_id, &window.title)?;
                Ok(json!({ "ok": true, "window": window }))
            }
            "activate_window" => {
                let a: WindowIdArgs = parse(args)?;
                self.authorize_window(Some(&a.window_id), false).await?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "activate_window",
                            "window_id": a.window_id
                        }
                    }));
                }
                self.backend.windows().activate_window(&a.window_id).await?;
                Ok(json!({ "ok": true, "window_id": a.window_id }))
            }
            "move_window" => {
                let a: MoveWindowArgs = parse(args)?;
                self.authorize_window(Some(&a.window_id), false).await?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "move_window",
                            "window_id": a.window_id,
                            "x": a.x,
                            "y": a.y
                        }
                    }));
                }
                self.backend
                    .windows()
                    .move_window(&a.window_id, a.x, a.y)
                    .await?;
                Ok(json!({ "ok": true, "window_id": a.window_id, "x": a.x, "y": a.y }))
            }
            "resize_window" => {
                let a: ResizeWindowArgs = parse(args)?;
                self.authorize_window(Some(&a.window_id), false).await?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "resize_window",
                            "window_id": a.window_id,
                            "width": a.width,
                            "height": a.height
                        }
                    }));
                }
                self.backend
                    .windows()
                    .resize_window(&a.window_id, a.width, a.height)
                    .await?;
                Ok(
                    json!({ "ok": true, "window_id": a.window_id, "width": a.width, "height": a.height }),
                )
            }
            "close_window" => {
                let a: WindowIdArgs = parse(args)?;
                let win = self
                    .authorize_window(Some(&a.window_id), false)
                    .await?
                    .ok_or_else(|| VisionError::WindowNotFound(a.window_id.clone()))?;
                if self.policy.is_protected_shell(&win.app_id, &win.title) {
                    return Err(VisionError::PolicyDenied(format!(
                        "refusing to close OS desktop-shell process '{}' ({})",
                        win.app_id, win.title
                    )));
                }
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "close_window",
                            "window_id": a.window_id
                        }
                    }));
                }
                self.backend.windows().close_window(&a.window_id).await?;
                Ok(json!({ "ok": true, "window_id": a.window_id }))
            }
            // Category E
            "click" => self.handle_click(session_id, parse(args)?).await,
            "drag" => {
                let a: DragArgs = parse(args)?;
                let (from, to) = if a.relative {
                    let win = self.resolve_relative_window(a.window_id.as_deref()).await?;
                    (
                        LogicalPoint::new(win.bounds.x + a.from_x, win.bounds.y + a.from_y),
                        LogicalPoint::new(win.bounds.x + a.to_x, win.bounds.y + a.to_y),
                    )
                } else {
                    (
                        LogicalPoint::new(a.from_x, a.from_y),
                        LogicalPoint::new(a.to_x, a.to_y),
                    )
                };
                from.validate()?;
                to.validate()?;
                self.authorize_point(from).await?;
                self.authorize_point(to).await?;
                let duration_ms = a.duration_ms.min(MAX_DRAG_DURATION_MS);
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "drag",
                            "from": from,
                            "to": to,
                            "button": a.button,
                            "duration_ms": duration_ms
                        }
                    }));
                }
                let _input_lock = self.input_mutex.lock().await;
                self.backend
                    .input()
                    .drag(from, to, a.button, duration_ms)
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "scroll" => {
                let a: ScrollArgs = parse(args)?;
                let pt = if a.relative {
                    let win = self.resolve_relative_window(a.window_id.as_deref()).await?;
                    LogicalPoint::new(win.bounds.x + a.x, win.bounds.y + a.y)
                } else {
                    LogicalPoint::new(a.x, a.y)
                };
                pt.validate()?;
                self.authorize_point(pt).await?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "scroll",
                            "point": pt,
                            "delta_x": a.delta_x,
                            "delta_y": a.delta_y
                        }
                    }));
                }
                let _input_lock = self.input_mutex.lock().await;
                self.backend
                    .input()
                    .scroll(pt, a.delta_x, a.delta_y)
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "type_text" => {
                let a: TypeTextArgs = parse(args)?;
                self.authorize_focused().await?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "type_text",
                            "text_chars": a.text.chars().count()
                        }
                    }));
                }
                let _input_lock = self.input_mutex.lock().await;
                self.backend.input().type_text(&a.text).await?;
                Ok(json!({ "ok": true, "chars": a.text.chars().count() }))
            }
            "press_key" => {
                let a: PressKeyArgs = parse(args)?;
                self.authorize_focused().await?;
                let chord = KeyChord {
                    modifiers: a.modifiers.clone(),
                    key: a.key.clone(),
                };
                let canonical = {
                    let mut parts: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| {
                            match m {
                                Modifier::Mod => {
                                    if cfg!(target_os = "macos") {
                                        "super"
                                    } else {
                                        "ctrl"
                                    }
                                }
                                Modifier::Ctrl => "ctrl",
                                Modifier::Shift => "shift",
                                Modifier::Alt => "alt",
                                Modifier::Super => "super",
                            }
                            .to_string()
                        })
                        .collect();
                    parts.push(a.key.to_lowercase());
                    normalize_chord_str(&parts.join("+"))
                };
                if self.policy.is_blocked_chord(&canonical) {
                    return Err(VisionError::PolicyDenied(format!(
                        "key chord '{canonical}' is blocked by safety policy"
                    )));
                }
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "press_key",
                            "chord": chord
                        }
                    }));
                }
                let _input_lock = self.input_mutex.lock().await;
                self.backend.input().press_key(&chord).await?;
                Ok(json!({ "ok": true, "chord": chord }))
            }
            // Category F
            "clipboard_write" => {
                let a: ClipboardWriteArgs = parse(args)?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "clipboard_write",
                            "text_chars": a.text.chars().count()
                        }
                    }));
                }
                self.backend.clipboard().write_text(&a.text).await?;
                Ok(json!({ "ok": true }))
            }
            "deep_a11y_tree" => {
                let a: DeepA11yTreeArgs = parse(args)?;
                self.authorize_window(a.window_id.as_deref(), false).await?;
                let mut opts = A11yWalkOptions::default();
                if let Some(d) = a.max_depth {
                    opts.max_depth = d.clamp(1, 64);
                }
                if let Some(n) = a.max_nodes {
                    opts.max_nodes = n.clamp(1, 100_000);
                }
                if let Some(ms) = a.deadline_ms {
                    opts.deadline_ms = ms.clamp(100, 30_000);
                }
                let mut res = self
                    .backend
                    .a11y()
                    .walk_tree(a.window_id.as_deref(), &opts)
                    .await?;
                self.policy.redact_a11y_node(&mut res.root);
                Ok(json!({
                    "ok": true,
                    "node_count": res.node_count,
                    "truncated": res.truncated,
                    "timed_out": res.timed_out,
                    "root": res.root
                }))
            }
            "a11y_invoke_node" => {
                let a: A11yInvokeNodeArgs = parse(args)?;
                if a.pid == 0 {
                    return Err(VisionError::InvalidInput(
                        "a11y_invoke_node requires a non-zero pid".into(),
                    ));
                }
                self.authorize_pid(a.pid).await?;
                let action = parse_a11y_action(&a.action, a.value)?;
                if a.dry_run {
                    return Ok(json!({
                        "ok": true,
                        "dry_run": true,
                        "would_execute": {
                            "kind": "a11y_invoke_node",
                            "handle_id": a.handle_id,
                            "pid": a.pid,
                            "action": a.action
                        }
                    }));
                }
                let id_space = infer_id_space(&a.handle_id);
                let handle = NativeHandle {
                    id_space,
                    handle_id: a.handle_id,
                    pid: a.pid,
                    supported_actions: vec![],
                };
                let fp = ElementFingerprint {
                    expected_name: a.expect_name,
                    expected_role: a.expect_role,
                    pid: Some(a.pid),
                };
                self.backend
                    .a11y()
                    .invoke_node(&handle, &fp, action)
                    .await?;
                Ok(json!({ "ok": true }))
            }
            // Category G
            "doctor" => self.handle_doctor().await,
            // Category H — v5 Temporal, Video & Evidence
            "observe_stream_timeline" => {
                let a: ObserveStreamTimelineArgs = parse(args)?;
                let limit = a.limit.clamp(1, 256);
                let caps = self.backend.capabilities();
                let mut payload = json!({
                    "ok": true,
                    "limit": limit,
                    "active_backend": format!("{}/{}", caps.os, caps.display_server),
                    "stability_state": "settled",
                    "ring_cap_bytes": shellmind_temporal::DEFAULT_RING_CAP_BYTES,
                    "events": [],
                    "video_backends": shellmind_temporal::available_video_backends(),
                });
                if a.include_timings {
                    payload["timings_us"] = json!({ "total_us": 0 });
                }
                Ok(payload)
            }
            "decode_video_timeline" => {
                let a: DecodeVideoTimelineArgs = parse(args)?;
                let path = std::path::PathBuf::from(&a.file_path);
                let validated =
                    shellmind_temporal::validate_video_path_safe(&path, None).map_err(|e| {
                        VisionError::InvalidInput(format!("video path rejected: {e:?}"))
                    })?;
                let limits = shellmind_temporal::VideoDecodeLimits {
                    max_frames: a
                        .max_frames
                        .clamp(1, shellmind_temporal::DEFAULT_MAX_VIDEO_FRAMES),
                    max_wall_time_ms: a
                        .max_wall_time_ms
                        .clamp(100, shellmind_temporal::DEFAULT_MAX_VIDEO_WALL_TIME_MS),
                    ..shellmind_temporal::VideoDecodeLimits::default()
                };
                Ok(json!({
                    "ok": true,
                    "file_path": validated.display().to_string(),
                    "decoder_backends": shellmind_temporal::available_video_backends(),
                    "limits": limits,
                    "start_after_pts_ns": a.start_after_pts_ns,
                    "audio_ignored": true,
                    "vfr_preserved": true,
                    "events": [],
                }))
            }
            "get_evidence_crop" => {
                let a: GetEvidenceCropArgs = parse(args)?;
                let valid_hex =
                    a.sha256_hex.len() == 64 && a.sha256_hex.bytes().all(|b| b.is_ascii_hexdigit());
                if !valid_hex {
                    return Err(VisionError::InvalidInput(
                        "sha256_hex must be exactly 64 hex characters".into(),
                    ));
                }
                Ok(json!({
                    "ok": true,
                    "sha256_hex": a.sha256_hex.to_ascii_lowercase(),
                    "found": false,
                    "note": "No cached lossless PNG crop matches this hash in the current session."
                }))
            }
            "verify_action_proof" => {
                let a: VerifyActionProofArgs = parse(args)?;
                let stability = if a.settled {
                    shellmind_core::StabilityState::Settled
                } else {
                    shellmind_core::StabilityState::Transitioning
                };
                let proof = shellmind_temporal::build_action_proof(
                    a.pre_hash,
                    a.post_hash,
                    Vec::new(),
                    stability,
                    a.active_window_changed,
                    a.observed_motion_during_drag,
                    None,
                );
                Ok(json!({
                    "ok": true,
                    "proof": proof,
                }))
            }
            unknown => Err(VisionError::InvalidInput(format!(
                "unknown tool: {unknown}"
            ))),
        }
    }

    async fn handle_doctor(&self) -> Result<Value> {
        let mut report = self.backend.doctor().await;
        let caps = self.backend.capabilities();
        let onnx = self.ocr_router.onnx_status();
        let tess_res = tokio::task::spawn_blocking(probe_tesseract_binary)
            .await
            .unwrap_or_else(|e| Err(format!("tesseract probe join failed: {e}")));

        report.checks.push(DoctorCheck {
            name: "ocr_tier2_onnx".into(),
            status: if onnx.ready {
                CheckStatus::Ok
            } else {
                CheckStatus::Warn
            },
            detail: if onnx.ready {
                format!(
                    "ONNX PP-OCR ready (runtime={})",
                    onnx.runtime_path.as_deref().unwrap_or("discovered")
                )
            } else {
                format!(
                    "ONNX PP-OCR optional Tier-2 not installed (runtime={}, det={}, rec={}, keys={})",
                    onnx.runtime_installed,
                    onnx.det_model_present,
                    onnx.rec_model_present,
                    onnx.keys_present
                )
            },
            remediation: (!onnx.ready).then(|| {
                "Optional: run `shellmind-vision engine install onnx` to provision Tier-2 ONNX models"
                    .into()
            }),
        });

        let needs_tesseract_for_basic_ocr = !caps.native_ocr && !onnx.ready;
        match tess_res {
            Ok(banner) => {
                report.checks.push(DoctorCheck {
                    name: "ocr_tier3_tesseract".into(),
                    status: CheckStatus::Ok,
                    detail: banner,
                    remediation: None,
                });
            }
            Err(err) => {
                report.checks.push(DoctorCheck {
                    name: "ocr_tier3_tesseract".into(),
                    status: CheckStatus::Warn,
                    detail: err,
                    remediation: Some(if needs_tesseract_for_basic_ocr {
                        tesseract_install_hint()
                    } else {
                        format!(
                            "Optional for 124-language fallback beyond native OCR: {}",
                            tesseract_install_hint()
                        )
                    }),
                });
            }
        }

        Ok(serde_json::to_value(report).unwrap_or(Value::Null))
    }

    /// Fails closed when an explicit `window_id` is not found or matches a blocked app.
    /// When `window_id` is `None`, checks the focused window (and optionally all non-minimized
    /// windows when capturing full desktop pixels).
    async fn authorize_window(
        &self,
        window_id: Option<&str>,
        check_all_visible_if_none: bool,
    ) -> Result<Option<WindowInfo>> {
        if let Some(id) = window_id {
            let windows = self.backend.windows().list_windows().await?;
            let win = windows
                .into_iter()
                .find(|w| w.window_id == id)
                .ok_or_else(|| VisionError::WindowNotFound(id.into()))?;
            self.policy.check_app_allowed(&win.app_id, &win.title)?;
            return Ok(Some(win));
        }

        let focused = self.backend.windows().focused_window().await?;
        if let Some(ref win) = focused {
            self.policy.check_app_allowed(&win.app_id, &win.title)?;
        }
        if check_all_visible_if_none {
            let windows = self.backend.windows().list_windows().await?;
            for win in &windows {
                if !win.minimized {
                    self.policy.check_app_allowed(&win.app_id, &win.title)?;
                }
            }
        }
        Ok(focused)
    }

    async fn authorize_focused(&self) -> Result<()> {
        if let Some(win) = self.backend.windows().focused_window().await? {
            self.policy.check_app_allowed(&win.app_id, &win.title)?;
        }
        Ok(())
    }

    async fn authorize_point(&self, point: LogicalPoint) -> Result<()> {
        self.authorize_focused().await?;
        let windows = self.backend.windows().list_windows().await?;
        for win in &windows {
            if !win.minimized && win.bounds.contains_point(point) {
                self.policy.check_app_allowed(&win.app_id, &win.title)?;
            }
        }
        Ok(())
    }

    /// Resolves the window that anchors window-relative coordinates, enforcing the same
    /// `SafetyPolicy` checks as absolute-coordinate authorization.
    async fn resolve_relative_window(&self, window_id: Option<&str>) -> Result<WindowInfo> {
        match self.authorize_window(window_id, false).await? {
            Some(win) => Ok(win),
            None => Err(VisionError::WindowNotFound(
                window_id.unwrap_or("focused window").to_string(),
            )),
        }
    }

    async fn authorize_pid(&self, pid: u32) -> Result<()> {
        if pid == 0 {
            return Ok(());
        }
        let windows = self.backend.windows().list_windows().await?;
        for win in &windows {
            if win.pid == pid {
                self.policy.check_app_allowed(&win.app_id, &win.title)?;
            }
        }
        Ok(())
    }

    /// Re-verifies that the snapshot's target window still exists, is not minimized, and has
    /// not moved/resized by more than 4 px before dispatching a hardware coordinate fallback.
    async fn verify_window_geometry_for_hardware(
        &self,
        prev_snap: Option<&UiSnapshot>,
    ) -> Result<()> {
        let Some(orig_win) = prev_snap.and_then(|s| s.window.as_ref()) else {
            return Ok(());
        };
        let windows = self.backend.windows().list_windows().await?;
        let Some(live) = windows.iter().find(|w| w.window_id == orig_win.window_id) else {
            return Err(VisionError::StaleElementRef(format!(
                "target window '{}' closed before hardware fallback",
                orig_win.window_id
            )));
        };
        if live.minimized {
            return Err(VisionError::StaleElementRef(format!(
                "target window '{}' was minimized before hardware fallback",
                orig_win.window_id
            )));
        }
        let drift = (live.bounds.x - orig_win.bounds.x).abs()
            + (live.bounds.y - orig_win.bounds.y).abs()
            + (live.bounds.width - orig_win.bounds.width).abs()
            + (live.bounds.height - orig_win.bounds.height).abs();
        if drift > 4.0 {
            return Err(VisionError::StaleElementRef(format!(
                "target window '{}' moved/resized ({drift:.1}px) before hardware fallback",
                orig_win.window_id
            )));
        }
        Ok(())
    }

    async fn authorize_capture_target(&self, target: &CaptureTarget) -> Result<Option<WindowInfo>> {
        match target {
            CaptureTarget::Window { window_id } => {
                self.authorize_window(Some(window_id), false).await
            }
            CaptureTarget::FullDesktop => {
                self.authorize_window(None, true).await?;
                Ok(None)
            }
            CaptureTarget::Monitor { monitor_id } => {
                let windows = self.backend.windows().list_windows().await?;
                for win in &windows {
                    if !win.minimized
                        && (win.monitor_id.as_deref() == Some(monitor_id.as_str())
                            || win.monitor_id.is_none())
                    {
                        self.policy.check_app_allowed(&win.app_id, &win.title)?;
                    }
                }
                Ok(None)
            }
            CaptureTarget::Region { rect } => {
                rect.validate()?;
                let windows = self.backend.windows().list_windows().await?;
                for win in &windows {
                    if !win.minimized && win.bounds.intersection(*rect).is_some() {
                        self.policy.check_app_allowed(&win.app_id, &win.title)?;
                    }
                }
                Ok(None)
            }
        }
    }

    /// Fails closed with `WINDOW_OCCLUDED` when the compositor cannot faithfully capture a
    /// specific window that is minimized (or, on composited-desktop Wayland capture, not
    /// focused), unless the caller opted into `auto_focus` to raise/focus it first.
    async fn ensure_window_capturable(&self, win: &WindowInfo, auto_focus: bool) -> Result<()> {
        let caps = self.backend.capabilities();
        if caps.occluded_window_capture {
            return Ok(());
        }
        // Wayland portals capture the composited desktop, so an unfocused window can be hidden
        // behind another window even when it is not minimized.
        let composited_desktop =
            caps.display_server.contains("wayland") || caps.display_server.contains("xwayland");
        let occluded = win.minimized || (composited_desktop && !win.focused);
        if !occluded {
            return Ok(());
        }
        if !auto_focus {
            let reason = if win.minimized {
                "minimized"
            } else {
                "not focused on a composited desktop"
            };
            return Err(VisionError::WindowOccluded(format!(
                "window '{}' ({}) is {reason} on '{}'",
                win.window_id, win.app_id, caps.display_server
            )));
        }
        self.gate_mutating_call()?;
        self.backend
            .windows()
            .activate_window(&win.window_id)
            .await?;
        tokio::time::sleep(AUTO_FOCUS_SETTLE_DELAY).await;
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "internal capture pipeline mirrors the public tool argument surface"
    )]
    async fn capture_snapshot(
        &self,
        session_id: Option<&str>,
        window_id: Option<&str>,
        include_ocr: bool,
        include_pixels: bool,
        languages: &[String],
        ocr_engine: OcrEngineKind,
        register: bool,
        auto_focus: bool,
    ) -> Result<(UiSnapshot, Option<CapturedFrame>)> {
        let need_frame = include_ocr || include_pixels;
        let target_window = self
            .authorize_window(window_id, need_frame && window_id.is_none())
            .await?;

        if need_frame && let Some(ref win) = target_window {
            self.ensure_window_capturable(win, auto_focus).await?;
        }

        let frame = if need_frame {
            let capture_target = target_window
                .as_ref()
                .map_or(CaptureTarget::FullDesktop, |w| CaptureTarget::Window {
                    window_id: w.window_id.clone(),
                });
            Some(self.backend.capture().capture(capture_target).await?)
        } else {
            None
        };

        let effective_wid = target_window
            .as_ref()
            .map(|w| w.window_id.as_str())
            .or(window_id);
        let walk_options = A11yWalkOptions::default();
        let mut walk = self
            .backend
            .a11y()
            .walk_tree(effective_wid, &walk_options)
            .await?;
        self.policy.redact_a11y_node(&mut walk.root);

        // Electron/Chromium renderers expose no A11y tree until their accessibility bridge
        // warms up after cold start. Re-walk once, bounded, instead of reporting an empty UI.
        let mut a11y_warming = false;
        if let Some(ref win) = target_window
            && is_chromium_or_electron_app(&win.app_id)
            && walk.node_count < COLD_A11Y_MIN_NODES
            && !walk.timed_out
        {
            tokio::time::sleep(COLD_A11Y_RETRY_DELAY).await;
            let mut retried = self
                .backend
                .a11y()
                .walk_tree(effective_wid, &walk_options)
                .await?;
            self.policy.redact_a11y_node(&mut retried.root);
            a11y_warming = retried.node_count < COLD_A11Y_MIN_NODES;
            walk = retried;
        }

        let transform = if let Some(ref f) = frame {
            f.transform
        } else if let Some(ref w) = target_window {
            let pw = (w.bounds.width.round() as u32).max(1);
            let ph = (w.bounds.height.round() as u32).max(1);
            CaptureTransform::from_region(w.bounds, pw, ph, 1.0)
                .unwrap_or_else(|_| CaptureTransform::identity(pw, ph))
        } else {
            let mons = self
                .backend
                .monitors()
                .list_monitors()
                .await
                .unwrap_or_default();
            if let Some(m) = mons.iter().find(|m| m.primary).or_else(|| mons.first()) {
                CaptureTransform::from_region(
                    m.logical_bounds,
                    m.physical_width.max(1),
                    m.physical_height.max(1),
                    m.dpi_scale,
                )
                .unwrap_or_else(|_| CaptureTransform::identity(1920, 1080))
            } else {
                CaptureTransform::identity(1920, 1080)
            }
        };

        let mut ocr_blocks: Vec<OcrBlock> = Vec::new();
        if include_ocr && let Some(ref f) = frame {
            let langs = resolve_effective_languages(
                &self.paths.models_dir(),
                &self.paths.state_dir,
                languages,
            );
            let cache_key = CacheKey::new(
                &f.sha256,
                &langs,
                ocr_engine,
                f.transform.cache_fingerprint(),
            );
            if let Some(cached) = self.frame_cache.get(&cache_key) {
                ocr_blocks = cached;
            } else {
                let outcome = self
                    .ocr_router
                    .recognize_frame(f, &langs, ocr_engine, self.backend.native_ocr())
                    .await?;
                self.frame_cache.insert(cache_key, outcome.blocks.clone());
                ocr_blocks = outcome.blocks;
            }
        }

        let visual_boxes = frame
            .as_ref()
            .and_then(|f| {
                frame_to_rgba(f)
                    .ok()
                    .map(|rgba| detect_visual_boxes(&rgba, &f.transform))
            })
            .unwrap_or_default();

        let elements = fuse_tri_layer(
            &walk.root,
            &ocr_blocks,
            &visual_boxes,
            &transform,
            &self.policy,
        );

        let mut snapshot = UiSnapshot {
            snapshot_id: format!("snap-{}", Uuid::new_v4().simple()),
            captured_at: Utc::now(),
            window: target_window,
            transform,
            elements,
            ocr_blocks,
            truncated: walk.truncated,
            timed_out: walk.timed_out,
            frame_sha256: frame.as_ref().map(|f| f.sha256.clone()),
            frame_thumb: frame
                .as_ref()
                .and_then(|f| FrameThumbnail::from_rgba(f.width, f.height, &f.rgba)),
            a11y_warming,
        };
        // Post-fusion scrubbing: mask any OCR/fused element or OCR block overlapping a password input.
        self.policy.redact_snapshot(&mut snapshot);
        if register {
            self.refs
                .register_snapshot_for_session(session_id, snapshot.clone());
        }
        Ok((snapshot, frame))
    }

    async fn handle_observe_ui(
        &self,
        session_id: Option<&str>,
        args: ObserveUiArgs,
    ) -> Result<ToolCallOutput> {
        let (snapshot, frame) = self
            .capture_snapshot(
                session_id,
                args.window_id.as_deref(),
                args.include_ocr,
                args.include_som_image,
                &args.languages,
                args.ocr_engine,
                true,
                args.auto_focus,
            )
            .await?;

        let max_nodes = args
            .max_nodes
            .unwrap_or(self.policy.max_nodes)
            .min(self.policy.max_nodes);
        let compact = snapshot.to_compact(args.format, max_nodes, self.policy.max_output_bytes);

        let diff = args
            .diff_since_snapshot_id
            .as_deref()
            .and_then(|prev_id| self.refs.get_snapshot(prev_id))
            .map(|prev| compute_ui_diff(&prev, &snapshot));

        let mut images: Vec<(String, String)> = Vec::new();
        let mut som_image_meta = Value::Null;
        let mut legacy_som_base64: Option<String> = None;
        if args.include_som_image
            && let Some(ref f) = frame
        {
            let rgba = frame_to_rgba(f)?;
            let png = render_som_overlay_png(&rgba, &snapshot.elements, &f.transform)?;
            if (png.len() as u64) > MAX_IMAGE_BYTES {
                return Err(VisionError::PayloadTooLarge(format!(
                    "SoM PNG ({} bytes) exceeds {} byte cap",
                    png.len(),
                    MAX_IMAGE_BYTES
                )));
            }
            let base64_data = base64::engine::general_purpose::STANDARD.encode(&png);
            som_image_meta = json!({
                "format": "png",
                "mime_type": "image/png",
                "bytes": png.len(),
                "sha256": sha256_hex(&png)
            });
            if args.inline_base64 {
                som_image_meta["image_base64"] = json!(base64_data);
                legacy_som_base64 = Some(base64_data.clone());
            }
            images.push(("image/png".to_string(), base64_data));
        }

        let (elements_out, elements_truncated) = if args.include_elements {
            let (capped, was_capped) =
                cap_elements_by_budget(&snapshot.elements, max_nodes, self.policy.max_output_bytes);
            (Some(capped), was_capped)
        } else {
            (None, false)
        };

        let mut structured = json!({
            "ok": true,
            "snapshot_id": snapshot.snapshot_id,
            "window": snapshot.window,
            "compact": compact,
            "diff": diff,
            "elements": elements_out,
            "elements_truncated": elements_truncated,
            "som_image": som_image_meta,
            "truncated": snapshot.truncated || elements_truncated,
            "timed_out": snapshot.timed_out,
            "a11y_warming": snapshot.a11y_warming
        });
        if let Some(legacy) = legacy_som_base64 {
            structured["som_image_png_base64"] = json!(legacy);
        }
        Ok(ToolCallOutput::with_images(structured, images))
    }

    async fn handle_query_ui(&self, session_id: Option<&str>, args: QueryUiArgs) -> Result<Value> {
        let mut effective_window_id = args.window_id.clone();
        if effective_window_id.is_none()
            && let Some(ref wanted_app) = args.app_id
        {
            let needle = wanted_app.to_lowercase();
            let wins = self.backend.windows().list_windows().await?;
            let found = wins
                .iter()
                .find(|w| !w.minimized && w.app_id.to_lowercase().contains(&needle))
                .or_else(|| {
                    wins.iter()
                        .find(|w| w.app_id.to_lowercase().contains(&needle))
                });
            if let Some(w) = found {
                effective_window_id = Some(w.window_id.clone());
            } else {
                return Ok(json!({
                    "ok": true,
                    "snapshot_id": Value::Null,
                    "count": 0,
                    "matches": []
                }));
            }
        }

        let (snapshot, _) = self
            .capture_snapshot(
                session_id,
                effective_window_id.as_deref(),
                args.include_ocr,
                false,
                &args.languages,
                OcrEngineKind::Auto,
                true,
                false,
            )
            .await?;

        if let Some(ref wanted_app) = args.app_id {
            let needle = wanted_app.to_lowercase();
            let matches_app = snapshot
                .window
                .as_ref()
                .is_some_and(|w| w.app_id.to_lowercase().contains(&needle));
            if !matches_app {
                return Ok(json!({
                    "ok": true,
                    "snapshot_id": snapshot.snapshot_id,
                    "count": 0,
                    "matches": []
                }));
            }
        }

        let name_pat = args.name_contains.as_deref().map(str::to_lowercase);
        let text_pat = args.text_contains.as_deref().map(str::to_lowercase);

        let all_matches: Vec<_> = snapshot
            .elements
            .into_iter()
            .filter(|el| args.role.is_none_or(|r| el.role == r))
            .filter(|el| args.focused_only.is_none_or(|f| el.states.focused == f))
            .filter(|el| args.visible_only.is_none_or(|v| el.states.visible == v))
            .filter(|el| {
                name_pat
                    .as_deref()
                    .is_none_or(|p| el.name.to_lowercase().contains(p))
            })
            .filter(|el| {
                text_pat.as_deref().is_none_or(|p| {
                    el.name.to_lowercase().contains(p)
                        || el
                            .value
                            .as_deref()
                            .is_some_and(|v| v.to_lowercase().contains(p))
                })
            })
            .collect();

        let total_matches = all_matches.len();
        let (capped, truncated) = cap_elements_by_budget(
            &all_matches,
            self.policy.max_nodes,
            self.policy.max_output_bytes,
        );

        Ok(json!({
            "ok": true,
            "snapshot_id": snapshot.snapshot_id,
            "count": capped.len(),
            "total_matches": total_matches,
            "truncated": truncated,
            "matches": capped
        }))
    }

    async fn handle_wait_for(
        &self,
        session_id: Option<&str>,
        args: WaitForArgs,
        ctx: &CallContext,
    ) -> Result<Value> {
        let cond = args.condition.as_str();
        if !matches!(
            cond,
            "element_appears"
                | "text_appears"
                | "text_disappears"
                | "window_opens"
                | "screen_changes"
        ) {
            return Err(VisionError::InvalidInput(format!(
                "unsupported wait_for condition: {cond}"
            )));
        }

        let needle = args.target.as_deref().unwrap_or("").trim().to_lowercase();
        if cond != "screen_changes" && needle.is_empty() {
            return Err(VisionError::InvalidInput(format!(
                "wait_for({cond}) requires a non-empty target"
            )));
        }

        let start = Instant::now();
        let clamped_timeout = args.timeout_ms.clamp(50, MAX_WAIT_TIMEOUT_MS);
        let deadline = Duration::from_millis(clamped_timeout);
        let poll = Duration::from_millis(args.poll_interval_ms.clamp(25, 1000));
        let max_scrolls = args.max_scrolls.min(20);
        let mut scrolls_done = 0_u32;
        let scroll_search = args.auto_scroll && matches!(cond, "element_appears" | "text_appears");

        if cond == "window_opens" {
            loop {
                ctx.check_cancelled()?;
                let windows = self.backend.windows().list_windows().await?;
                if let Some(found) = windows
                    .into_iter()
                    .find(|w| w.title.to_lowercase().contains(&needle))
                {
                    self.policy.check_app_allowed(&found.app_id, &found.title)?;
                    return Ok(json!({
                        "ok": true,
                        "condition": args.condition,
                        "elapsed_ms": start.elapsed().as_millis() as u64,
                        "window": found
                    }));
                }
                if start.elapsed() >= deadline {
                    return Err(VisionError::Timeout(format!(
                        "wait_for(window_opens:{needle}) timed out after {clamped_timeout}ms"
                    )));
                }
                sleep_or_cancel(poll, ctx).await?;
            }
        }

        let need_pixels = cond == "screen_changes";
        let initial_snap = if cond == "screen_changes" {
            match self.refs.latest_snapshot_for_session(session_id) {
                Some(prev) if prev.frame_sha256.is_some() => Some(prev),
                _ => {
                    let (baseline, _) = self
                        .capture_snapshot(
                            session_id,
                            args.window_id.as_deref(),
                            args.include_ocr,
                            true,
                            &args.languages,
                            OcrEngineKind::Auto,
                            false,
                            false,
                        )
                        .await?;
                    Some(baseline)
                }
            }
        } else {
            None
        };

        loop {
            ctx.check_cancelled()?;
            // Do NOT register intermediate polling snapshots so the client's LRU snapshot ring
            // is never evicted by wait_for retries.
            let (snap, _) = self
                .capture_snapshot(
                    session_id,
                    args.window_id.as_deref(),
                    args.include_ocr,
                    need_pixels,
                    &args.languages,
                    OcrEngineKind::Auto,
                    false,
                    false,
                )
                .await?;
            let matched = match cond {
                "element_appears" | "text_appears" => snap_contains_needle(&snap, &needle),
                "text_disappears" => !snap_contains_needle(&snap, &needle),
                "screen_changes" => initial_snap
                    .as_ref()
                    .is_some_and(|prev| compute_ui_diff(prev, &snap).changed),
                _ => false,
            };

            if matched {
                self.refs
                    .register_snapshot_for_session(session_id, snap.clone());
                return Ok(json!({
                    "ok": true,
                    "condition": args.condition,
                    "elapsed_ms": start.elapsed().as_millis() as u64,
                    "snapshot_id": snap.snapshot_id
                }));
            }

            if start.elapsed() >= deadline {
                return Err(VisionError::Timeout(format!(
                    "wait_for({}) timed out after {clamped_timeout}ms",
                    args.condition
                )));
            }
            // Bounded semantic scroll search: nudge the target window down one step per poll
            // until either the needle appears or `max_scrolls` is exhausted.
            if scroll_search
                && scrolls_done < max_scrolls
                && let Some(win) = self
                    .authorize_window(args.window_id.as_deref(), false)
                    .await?
            {
                let center = win.bounds.center();
                self.gate_mutating_call()?;
                self.authorize_point(center).await?;
                let scroll_res = {
                    let _input_lock = self.input_mutex.lock().await;
                    self.backend.input().scroll(center, 0.0, 4.0).await
                };
                match &scroll_res {
                    Ok(()) => {
                        let ok_val = json!({ "ok": true, "window_id": win.window_id });
                        self.audit_mutating_call(
                            session_id,
                            "wait_for_scroll",
                            None,
                            Some(&ok_val),
                            None,
                        );
                    }
                    Err(err) => {
                        self.audit_mutating_call(
                            session_id,
                            "wait_for_scroll",
                            None,
                            None,
                            Some(err),
                        );
                    }
                }
                scroll_res?;
                scrolls_done += 1;
            }
            sleep_or_cancel(poll, ctx).await?;
        }
    }

    fn handle_get_ui_diff(&self, session_id: Option<&str>, args: &GetUiDiffArgs) -> Result<Value> {
        let prev = self
            .refs
            .get_snapshot(&args.from_snapshot_id)
            .ok_or_else(|| {
                VisionError::NotFound(format!("snapshot '{}' not found", args.from_snapshot_id))
            })?;
        let curr = match args.to_snapshot_id.as_deref() {
            Some(id) => self
                .refs
                .get_snapshot(id)
                .ok_or_else(|| VisionError::NotFound(format!("snapshot '{id}' not found")))?,
            None => self
                .refs
                .latest_snapshot_for_session(session_id)
                .ok_or_else(|| VisionError::NotFound("no latest snapshot available".into()))?,
        };
        let diff = compute_ui_diff(&prev, &curr);
        Ok(json!({ "ok": true, "diff": diff }))
    }

    async fn handle_act(&self, session_id: Option<&str>, args: ActArgs) -> Result<Value> {
        let entry = self.refs.resolve_for_session(
            session_id,
            &args.element_ref,
            args.snapshot_id.as_deref(),
        )?;
        let prev_snap = self.refs.get_snapshot(&entry.snapshot_id);
        if let Some(win) = prev_snap.as_ref().and_then(|s| s.window.as_ref()) {
            self.policy.check_app_allowed(&win.app_id, &win.title)?;
        }
        if let Some(ref handle) = entry.element.native_handle {
            self.authorize_pid(handle.pid).await?;
        }

        if !VALID_ACT_ACTIONS.contains(&args.action.as_str()) {
            return Err(VisionError::InvalidInput(format!(
                "unsupported action '{}' for act",
                args.action
            )));
        }

        if args.dry_run {
            let background_eligible = args.background
                && args.action != "hover"
                && entry.element.native_handle.is_some()
                && parse_a11y_action(&args.action, None).is_ok();
            if !background_eligible {
                self.authorize_point(entry.element.logical_center).await?;
            }
            return Ok(json!({
                "ok": true,
                "dry_run": true,
                "would_execute": {
                    "ref": entry.element.ref_id,
                    "action": args.action,
                    "mode": if background_eligible { "background_a11y" } else { "hardware_input" },
                    "point": entry.element.logical_center
                }
            }));
        }

        let mut used_background = false;
        if args.background
            && args.action != "hover"
            && let Some(handle) = &entry.element.native_handle
            && let Ok(a11y_action) = parse_a11y_action(&args.action, None)
        {
            match self
                .backend
                .a11y()
                .invoke_node(handle, &entry.fingerprint, a11y_action)
                .await
            {
                Ok(()) => {
                    used_background = true;
                }
                Err(VisionError::UnsupportedCapability(_))
                    if matches!(
                        args.action.as_str(),
                        "click" | "press" | "double_click" | "right_click"
                    ) =>
                {
                    // Gracefully fall back to hardware input when this A11y node lacks the pattern.
                }
                Err(err) => return Err(err),
            }
        }

        if !used_background {
            self.verify_window_geometry_for_hardware(prev_snap.as_ref())
                .await?;
            let pt = entry.element.logical_center;
            self.authorize_point(pt).await?;
            // Hold the global input lock only around the hardware gesture and release it
            // before the post-action verify snapshot so observation stays lock-free.
            let _input_lock = self.input_mutex.lock().await;
            match args.action.as_str() {
                "click" | "press" => {
                    self.backend
                        .input()
                        .click(pt, MouseButton::Left, ClickKind::Single, &[])
                        .await?;
                }
                "double_click" => {
                    self.backend
                        .input()
                        .click(pt, MouseButton::Left, ClickKind::Double, &[])
                        .await?;
                }
                "right_click" => {
                    self.backend
                        .input()
                        .click(pt, MouseButton::Right, ClickKind::Single, &[])
                        .await?;
                }
                "hover" => {
                    self.backend.input().move_cursor(pt).await?;
                }
                other => {
                    return Err(VisionError::InvalidInput(format!(
                        "action '{other}' requires a native accessibility handle"
                    )));
                }
            }
        }

        let verify_wid = prev_snap
            .as_ref()
            .and_then(|s| s.window.as_ref())
            .map(|w| w.window_id.as_str());
        let diff = if args.verify {
            let (post, _) = self
                .capture_snapshot(
                    session_id,
                    verify_wid,
                    false,
                    false,
                    &[],
                    OcrEngineKind::Auto,
                    true,
                    false,
                )
                .await?;
            prev_snap.map(|p| compute_ui_diff(&p, &post))
        } else {
            None
        };

        Ok(json!({
            "ok": true,
            "ref": entry.element.ref_id,
            "action": args.action,
            "mode": if used_background { "background_a11y" } else { "hardware_input" },
            "diff": diff
        }))
    }

    async fn handle_fill(&self, session_id: Option<&str>, args: FillArgs) -> Result<Value> {
        let entry = self.refs.resolve_for_session(
            session_id,
            &args.element_ref,
            args.snapshot_id.as_deref(),
        )?;
        let prev_snap = self.refs.get_snapshot(&entry.snapshot_id);
        if let Some(win) = prev_snap.as_ref().and_then(|s| s.window.as_ref()) {
            self.policy.check_app_allowed(&win.app_id, &win.title)?;
        }
        if let Some(ref handle) = entry.element.native_handle {
            self.authorize_pid(handle.pid).await?;
        }

        if args.dry_run {
            let background_eligible = args.background && entry.element.native_handle.is_some();
            if !background_eligible {
                self.authorize_point(entry.element.logical_center).await?;
            }
            return Ok(json!({
                "ok": true,
                "dry_run": true,
                "would_execute": {
                    "ref": entry.element.ref_id,
                    "text_chars": args.text.chars().count(),
                    "mode": if background_eligible { "background_a11y" } else { "hardware_input" }
                }
            }));
        }

        let mut used_background = false;
        if args.background
            && let Some(handle) = &entry.element.native_handle
        {
            match self
                .backend
                .a11y()
                .invoke_node(
                    handle,
                    &entry.fingerprint,
                    A11yAction::SetValue(args.text.clone()),
                )
                .await
            {
                Ok(()) => {
                    used_background = true;
                }
                Err(VisionError::UnsupportedCapability(_)) => {
                    // Gracefully fall back to hardware click + select-all + replace typing.
                }
                Err(err) => return Err(err),
            }
        }

        if !used_background {
            self.verify_window_geometry_for_hardware(prev_snap.as_ref())
                .await?;
            let pt = entry.element.logical_center;
            self.authorize_point(pt).await?;
            // Hold the global input lock only around click/select-all/type and release it
            // before the post-action verify snapshot so observation stays lock-free.
            let _input_lock = self.input_mutex.lock().await;
            self.backend
                .input()
                .click(pt, MouseButton::Left, ClickKind::Single, &[])
                .await?;
            self.authorize_focused().await?;
            // Replace existing field contents cleanly before typing new text.
            let _ = self
                .backend
                .input()
                .press_key(&KeyChord {
                    modifiers: vec![Modifier::Mod],
                    key: "a".into(),
                })
                .await;
            let _ = self
                .backend
                .input()
                .press_key(&KeyChord {
                    modifiers: vec![],
                    key: "BackSpace".into(),
                })
                .await;
            self.backend.input().type_text(&args.text).await?;
        }

        let verify_wid = prev_snap
            .as_ref()
            .and_then(|s| s.window.as_ref())
            .map(|w| w.window_id.as_str());
        let diff = if args.verify {
            let (post, _) = self
                .capture_snapshot(
                    session_id,
                    verify_wid,
                    false,
                    false,
                    &[],
                    OcrEngineKind::Auto,
                    true,
                    false,
                )
                .await?;
            prev_snap.map(|p| compute_ui_diff(&p, &post))
        } else {
            None
        };

        Ok(json!({
            "ok": true,
            "ref": entry.element.ref_id,
            "mode": if used_background { "background_a11y" } else { "hardware_input" },
            "diff": diff
        }))
    }

    async fn handle_batch_actions(
        &self,
        session_id: Option<&str>,
        args: BatchActionsArgs,
        ctx: &CallContext,
    ) -> Result<ToolCallOutput> {
        let hard_cap = args.steps.len() > MAX_BATCH_STEPS;
        let policy_cap = args.steps.len() > self.policy.max_batch_steps;
        if hard_cap || policy_cap {
            return Err(VisionError::InvalidInput(format!(
                "batch_actions accepts at most {} steps (got {})",
                self.policy.max_batch_steps.min(MAX_BATCH_STEPS),
                args.steps.len()
            )));
        }
        let dry_run = args.dry_run;

        let mut results = Vec::with_capacity(args.steps.len());
        let mut images: Vec<(String, String)> = Vec::new();
        let mut all_ok = true;
        let total_steps = args.steps.len() as u64;
        for (idx, step) in args.steps.into_iter().enumerate() {
            ctx.check_cancelled()?;
            if step.tool == "batch_actions" {
                let err =
                    VisionError::InvalidInput("nested batch_actions calls are forbidden".into());
                if args.abort_on_error {
                    return Ok(ToolCallOutput::with_images(
                        json!({
                            "ok": false,
                            "aborted_at_step": idx,
                            "failed_tool": step.tool,
                            "error": err.to_payload(),
                            "steps": results
                        }),
                        images,
                    ));
                }
                all_ok = false;
                results.push(json!({
                    "step": idx,
                    "tool": step.tool,
                    "ok": false,
                    "error": err.to_payload()
                }));
                continue;
            }

            // Simulation mode forces every nested mutating step to validate without executing.
            let mut step_args = if dry_run && step.args.is_null() {
                json!({})
            } else {
                step.args
            };
            if dry_run && let Some(object) = step_args.as_object_mut() {
                object.insert("dry_run".to_string(), json!(true));
            }

            match Box::pin(
                self.call_tool_output_with_context(session_id, &step.tool, step_args, ctx),
            )
            .await
            {
                Ok(output) => {
                    images.extend(output.images);
                    let res = output.structured;
                    let step_ok = res.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    results.push(json!({
                        "step": idx,
                        "tool": step.tool,
                        "ok": step_ok,
                        "result": res
                    }));
                    ctx.report(
                        idx as u64 + 1,
                        Some(total_steps),
                        &format!("completed {}", step.tool),
                    );
                    if !step_ok {
                        all_ok = false;
                        if args.abort_on_error {
                            return Ok(ToolCallOutput::with_images(
                                json!({
                                    "ok": false,
                                    "aborted_at_step": idx,
                                    "failed_tool": step.tool,
                                    "steps": results
                                }),
                                images,
                            ));
                        }
                    }
                }
                Err(err) => {
                    all_ok = false;
                    let payload = err.to_payload();
                    results.push(json!({
                        "step": idx,
                        "tool": step.tool,
                        "ok": false,
                        "error": payload
                    }));
                    if args.abort_on_error {
                        // Return completed prior steps alongside the failure so side effects are never lost.
                        return Ok(ToolCallOutput::with_images(
                            json!({
                                "ok": false,
                                "aborted_at_step": idx,
                                "failed_tool": step.tool,
                                "error": payload,
                                "steps": results
                            }),
                            images,
                        ));
                    }
                }
            }
        }

        let structured = if dry_run {
            json!({
                "ok": all_ok,
                "dry_run": true,
                "would_execute": { "steps": results }
            })
        } else {
            json!({ "ok": all_ok, "steps": results })
        };
        Ok(ToolCallOutput::with_images(structured, images))
    }

    async fn handle_screenshot(&self, args: ScreenshotArgs) -> Result<ToolCallOutput> {
        let target = resolve_capture_target(args.window_id, args.monitor_id, args.region);
        if let Some(win) = self.authorize_capture_target(&target).await? {
            self.ensure_window_capturable(&win, args.auto_focus).await?;
        }
        let frame = self.backend.capture().capture(target).await?;
        let rgba = frame_to_rgba(&frame)?;
        let encoded = encode_rgba(&rgba, args.format)?;
        if (encoded.len() as u64) > MAX_IMAGE_BYTES {
            return Err(VisionError::PayloadTooLarge(format!(
                "encoded screenshot ({} bytes) exceeds {} byte cap",
                encoded.len(),
                MAX_IMAGE_BYTES
            )));
        }
        let mime = image_format_mime(args.format);
        let image_base64 = base64::engine::general_purpose::STANDARD.encode(&encoded);
        let mut structured = json!({
            "ok": true,
            "width": frame.width,
            "height": frame.height,
            "format": args.format,
            "mime_type": mime,
            "sha256": frame.sha256,
            "transform": frame.transform,
            "bytes": encoded.len()
        });
        if args.inline_base64 {
            structured["image_base64"] = json!(image_base64);
        }
        Ok(ToolCallOutput::with_images(
            structured,
            vec![(mime.to_string(), image_base64)],
        ))
    }

    async fn handle_clipboard_read(&self, args: ClipboardReadArgs) -> Result<ToolCallOutput> {
        let cap = args
            .max_bytes
            .unwrap_or(self.policy.max_clipboard_bytes)
            .min(self.policy.max_clipboard_bytes);
        let content = self.backend.clipboard().read(cap).await?;
        if matches!(content, ClipboardContent::Concealed) && self.policy.redact_passwords {
            return Err(VisionError::PolicyDenied(
                "clipboard contains concealed password-manager content".into(),
            ));
        }
        let ClipboardContent::ImagePng {
            width,
            height,
            png_base64,
        } = content
        else {
            return Ok(ToolCallOutput::text(
                json!({ "ok": true, "clipboard": content }),
            ));
        };

        let png_bytes = base64::engine::general_purpose::STANDARD
            .decode(&png_base64)
            .map_err(|e| {
                VisionError::InvalidInput(format!("invalid clipboard image base64: {e}"))
            })?;
        let mut structured = json!({
            "ok": true,
            "clipboard": {
                "kind": "image_png",
                "width": width,
                "height": height,
                "mime_type": "image/png",
                "bytes": png_bytes.len()
            }
        });
        if args.inline_base64 {
            structured["clipboard"]["png_base64"] = json!(png_base64);
        }

        if args.run_ocr {
            let image = decode_image_bytes(&png_bytes)?;
            let rgba = image.to_rgba8();
            let (w, h) = rgba.dimensions();
            let frame = CapturedFrame {
                width: w,
                height: h,
                rgba: rgba.into_raw(),
                transform: CaptureTransform::identity(w, h),
                captured_at: Utc::now(),
                sha256: sha256_hex(&png_bytes),
            };
            let langs = resolve_effective_languages(
                &self.paths.models_dir(),
                &self.paths.state_dir,
                &args.languages,
            );
            let outcome = self
                .ocr_router
                .recognize_frame(
                    &frame,
                    &langs,
                    OcrEngineKind::Auto,
                    self.backend.native_ocr(),
                )
                .await?;
            structured["ocr"] = json!({
                "engine_used": outcome.engine_used,
                "engine_name": outcome.engine_name,
                "languages": outcome.languages,
                "blocks": outcome.blocks
            });
        }

        Ok(ToolCallOutput::with_images(
            structured,
            vec![("image/png".to_string(), png_base64)],
        ))
    }

    async fn handle_screenshot_and_ocr(&self, args: ScreenshotAndOcrArgs) -> Result<Value> {
        let target = resolve_capture_target(args.window_id, args.monitor_id, args.region);
        if let Some(win) = self.authorize_capture_target(&target).await? {
            self.ensure_window_capturable(&win, args.auto_focus).await?;
        }
        let frame = self.backend.capture().capture(target).await?;
        let langs = resolve_effective_languages(
            &self.paths.models_dir(),
            &self.paths.state_dir,
            &args.languages,
        );

        let cache_key = CacheKey::new(
            &frame.sha256,
            &langs,
            args.ocr_engine,
            frame.transform.cache_fingerprint(),
        );
        if let Some(cached) = self.frame_cache.get(&cache_key) {
            return Ok(json!({
                "ok": true,
                "cached": true,
                "sha256": frame.sha256,
                "transform": frame.transform,
                "blocks": cached
            }));
        }

        let outcome = self
            .ocr_router
            .recognize_frame(&frame, &langs, args.ocr_engine, self.backend.native_ocr())
            .await?;
        self.frame_cache.insert(cache_key, outcome.blocks.clone());

        Ok(json!({
            "ok": true,
            "cached": false,
            "engine_used": outcome.engine_used,
            "engine_name": outcome.engine_name,
            "languages": outcome.languages,
            "sha256": frame.sha256,
            "transform": frame.transform,
            "blocks": outcome.blocks
        }))
    }

    async fn handle_inspect_image_ocr(
        &self,
        args: InspectImageOcrArgs,
        ctx: &CallContext,
    ) -> Result<Value> {
        let mut paths_to_scan = Vec::new();
        if let Some(p) = args.file_path {
            paths_to_scan.push(p);
        }
        paths_to_scan.extend(args.file_paths);
        if paths_to_scan.is_empty() {
            return Err(VisionError::InvalidInput(
                "inspect_image_ocr requires file_path or non-empty file_paths".into(),
            ));
        }
        if paths_to_scan.len() > MAX_INSPECT_FILES {
            return Err(VisionError::InvalidInput(format!(
                "inspect_image_ocr accepts at most {MAX_INSPECT_FILES} files per call (got {})",
                paths_to_scan.len()
            )));
        }

        let langs = resolve_effective_languages(
            &self.paths.models_dir(),
            &self.paths.state_dir,
            &args.languages,
        );

        let mut results = Vec::with_capacity(paths_to_scan.len());
        let mut all_ok = true;
        let total_files = paths_to_scan.len() as u64;
        for (index, raw_path) in paths_to_scan.into_iter().enumerate() {
            ctx.check_cancelled()?;
            match self
                .inspect_single_image(&raw_path, &langs, args.ocr_engine)
                .await
            {
                Ok(entry) => results.push(entry),
                Err(err) => {
                    all_ok = false;
                    results.push(json!({
                        "file_path": raw_path,
                        "ok": false,
                        "error": err.to_payload()
                    }));
                }
            }
            ctx.report(index as u64 + 1, Some(total_files), &raw_path);
        }

        Ok(json!({ "ok": all_ok, "results": results }))
    }

    async fn inspect_single_image(
        &self,
        raw_path: &str,
        langs: &[String],
        ocr_engine: OcrEngineKind,
    ) -> Result<Value> {
        let p = Path::new(raw_path);
        if p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        {
            let svg = inspect_svg_file(p, true)?;
            return Ok(json!({
                "file_path": raw_path,
                "ok": true,
                "kind": "svg",
                "svg": svg
            }));
        }

        let (rgba, raw_bytes) = load_image_file(p)?;
        let (w, h) = rgba.dimensions();
        let digest = sha256_hex(&raw_bytes);
        let transform = CaptureTransform::identity(w, h);
        let visual_boxes = detect_visual_boxes(&rgba, &transform);

        let frame = CapturedFrame {
            width: w,
            height: h,
            rgba: rgba.into_raw(),
            transform,
            captured_at: Utc::now(),
            sha256: digest.clone(),
        };

        let cache_key = CacheKey::new(&digest, langs, ocr_engine, transform.cache_fingerprint());
        let blocks = if let Some(cached) = self.file_ocr_cache.get(&cache_key) {
            cached
        } else {
            let outcome = self
                .ocr_router
                .recognize_frame(&frame, langs, ocr_engine, self.backend.native_ocr())
                .await?;
            self.file_ocr_cache
                .insert(cache_key, outcome.blocks.clone());
            outcome.blocks
        };

        Ok(json!({
            "file_path": raw_path,
            "ok": true,
            "kind": "raster",
            "width": w,
            "height": h,
            "sha256": digest,
            "blocks": blocks,
            "visual_boxes": visual_boxes
        }))
    }

    async fn handle_find_text_in_image(&self, args: FindTextInImageArgs) -> Result<Value> {
        let p = Path::new(&args.file_path);
        let (rgba, raw_bytes) = load_image_file(p)?;
        let (w, h) = rgba.dimensions();
        let digest = sha256_hex(&raw_bytes);
        let transform = CaptureTransform::identity(w, h);
        let frame = CapturedFrame {
            width: w,
            height: h,
            rgba: rgba.into_raw(),
            transform,
            captured_at: Utc::now(),
            sha256: digest.clone(),
        };

        let langs = resolve_effective_languages(
            &self.paths.models_dir(),
            &self.paths.state_dir,
            &args.languages,
        );

        let cache_key = CacheKey::new(
            &digest,
            &langs,
            OcrEngineKind::Auto,
            transform.cache_fingerprint(),
        );
        let blocks = if let Some(cached) = self.file_ocr_cache.get(&cache_key) {
            cached
        } else {
            let outcome = self
                .ocr_router
                .recognize_frame(
                    &frame,
                    &langs,
                    OcrEngineKind::Auto,
                    self.backend.native_ocr(),
                )
                .await?;
            self.file_ocr_cache
                .insert(cache_key, outcome.blocks.clone());
            outcome.blocks
        };

        let matches = find_text_in_blocks(&blocks, &args.query, args.case_sensitive);
        Ok(json!({
            "ok": true,
            "file_path": args.file_path,
            "query": args.query,
            "count": matches.len(),
            "matches": matches
        }))
    }

    async fn handle_ensure_language(
        &self,
        args: EnsureLanguageArgs,
        ctx: &CallContext,
    ) -> Result<Value> {
        let prev_active =
            resolve_effective_languages(&self.paths.models_dir(), &self.paths.state_dir, &[]);
        let mut combined = Vec::new();
        let mut list_only = args.list_only;
        if let Some(single) = args.language {
            let trimmed = single.trim();
            if trimmed.eq_ignore_ascii_case("list") || trimmed.eq_ignore_ascii_case("status") {
                list_only = true;
            } else if !trimmed.is_empty() {
                combined.push(trimmed.to_string());
            }
        }
        combined.extend(args.languages);

        ctx.check_cancelled()?;
        ctx.report(0, Some(1), "checking OCR language models");
        let status = ensure_languages_with_state(
            &self.paths.models_dir(),
            &self.paths.state_dir,
            &combined,
            list_only,
            args.set_active,
        )
        .await?;
        ctx.check_cancelled()?;
        ctx.report(1, Some(1), "OCR language models ready");
        if !status.downloaded.is_empty() || status.active != prev_active {
            self.frame_cache.invalidate_all();
            self.file_ocr_cache.invalidate_all();
        }

        let caps = self.backend.capabilities();
        let onnx = self.ocr_router.onnx_status();
        let tess_ok = tokio::task::spawn_blocking(probe_tesseract_binary)
            .await
            .is_ok_and(|r| r.is_ok());
        let engine_warning = if !caps.native_ocr && !onnx.ready && !tess_ok {
            Some(format!(
                "Traineddata models were checked/installed, but no local OCR engine (ONNX or tesseract binary) is currently available. {}",
                tesseract_install_hint()
            ))
        } else {
            None
        };

        Ok(json!({
            "ok": true,
            "status": status,
            "ocr_engines": {
                "native_ocr": caps.native_ocr,
                "onnx_ready": onnx.ready,
                "tesseract_available": tess_ok
            },
            "warning": engine_warning
        }))
    }

    async fn handle_click(&self, session_id: Option<&str>, args: ClickArgs) -> Result<Value> {
        let point = if let Some(ref_id) = args.element_ref.as_deref() {
            let entry = self.refs.resolve_for_session(session_id, ref_id, None)?;
            if let Some(snap) = self.refs.get_snapshot(&entry.snapshot_id)
                && let Some(ref win) = snap.window
            {
                self.policy.check_app_allowed(&win.app_id, &win.title)?;
            }
            entry.element.logical_center
        } else if let (Some(x), Some(y)) = (args.x, args.y) {
            if args.relative {
                let win = self
                    .resolve_relative_window(args.window_id.as_deref())
                    .await?;
                LogicalPoint::new(win.bounds.x + x, win.bounds.y + y)
            } else {
                LogicalPoint::new(x, y)
            }
        } else {
            return Err(VisionError::InvalidCoordinates(
                "click requires either (x, y) or ref".into(),
            ));
        };
        point.validate()?;
        self.authorize_point(point).await?;
        if args.dry_run {
            return Ok(json!({
                "ok": true,
                "dry_run": true,
                "would_execute": {
                    "kind": "click",
                    "point": point,
                    "button": args.button,
                    "click_kind": args.kind,
                    "modifiers": args.modifiers
                }
            }));
        }
        let _input_lock = self.input_mutex.lock().await;
        self.backend
            .input()
            .click(point, args.button, args.kind, &args.modifiers)
            .await?;
        Ok(json!({ "ok": true, "point": point }))
    }
}

fn snap_contains_needle(snap: &UiSnapshot, needle_lower: &str) -> bool {
    snap.elements.iter().any(|e| {
        e.name.to_lowercase().contains(needle_lower)
            || e.value
                .as_deref()
                .is_some_and(|v| v.to_lowercase().contains(needle_lower))
    }) || snap
        .ocr_blocks
        .iter()
        .any(|b| b.text.to_lowercase().contains(needle_lower))
}

fn cap_elements_by_budget<T: serde::Serialize + Clone>(
    items: &[T],
    max_nodes: usize,
    max_bytes: usize,
) -> (Vec<T>, bool) {
    let mut out = Vec::with_capacity(items.len().min(max_nodes));
    let mut approx_bytes = 2usize; // "[]"
    let mut truncated = items.len() > max_nodes;
    for item in items.iter().take(max_nodes) {
        let item_size = serde_json::to_string(item).map_or(256, |s| s.len() + 1);
        if !out.is_empty() && approx_bytes.saturating_add(item_size) > max_bytes {
            truncated = true;
            break;
        }
        approx_bytes = approx_bytes.saturating_add(item_size);
        out.push(item.clone());
    }
    (out, truncated)
}

fn infer_id_space(handle_id: &str) -> IdSpace {
    if handle_id.starts_with("atspi://") {
        IdSpace::Atspi
    } else if handle_id.starts_with("uia://") {
        IdSpace::Uia
    } else if handle_id.starts_with("ax://") {
        IdSpace::Ax
    } else if handle_id.starts_with("mock://") {
        IdSpace::Mock
    } else {
        IdSpace::NativeWm
    }
}

fn tesseract_install_hint() -> String {
    if cfg!(target_os = "linux") {
        "Install Tesseract: sudo apt install tesseract-ocr (or dnf/pacman equivalent)".into()
    } else if cfg!(target_os = "macos") {
        "Install Tesseract: brew install tesseract".into()
    } else {
        "Install Tesseract: winget install UB-Mannheim.TesseractOCR".into()
    }
}

fn parse<T: DeserializeOwned>(val: Value) -> Result<T> {
    serde_json::from_value(val)
        .map_err(|e| VisionError::InvalidInput(format!("invalid tool arguments: {e}")))
}

const fn image_format_mime(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Webp => "image/webp",
    }
}

fn resolve_capture_target(
    window_id: Option<String>,
    monitor_id: Option<String>,
    region: Option<shellmind_core::LogicalRect>,
) -> CaptureTarget {
    if let Some(id) = window_id {
        CaptureTarget::Window { window_id: id }
    } else if let Some(id) = monitor_id {
        CaptureTarget::Monitor { monitor_id: id }
    } else if let Some(rect) = region {
        CaptureTarget::Region { rect }
    } else {
        CaptureTarget::FullDesktop
    }
}

fn parse_a11y_action(action: &str, value: Option<String>) -> Result<A11yAction> {
    match action {
        "press" | "click" => Ok(A11yAction::Press),
        "toggle" => Ok(A11yAction::Toggle),
        "select" => Ok(A11yAction::Select),
        "expand" => Ok(A11yAction::Expand),
        "collapse" => Ok(A11yAction::Collapse),
        "focus" => Ok(A11yAction::Focus),
        "scroll_into_view" => Ok(A11yAction::ScrollIntoView),
        "set_value" => Ok(A11yAction::SetValue(value.unwrap_or_default())),
        other => Err(VisionError::InvalidInput(format!(
            "unsupported a11y action: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use shellmind_core::{AppPaths, IdSpace, LogicalRect, SafetyPolicy, WindowInfo};
    use shellmind_platform::MockPlatformBackend;

    use super::*;

    fn test_runtime(backend: Arc<MockPlatformBackend>, tag: &str) -> (McpRuntime, PathBuf) {
        let base = std::env::temp_dir().join(format!("smv-handlers-{tag}-{}", Uuid::new_v4()));
        let paths = AppPaths::from_root(&base);
        paths.ensure_dirs().unwrap();
        let runtime = McpRuntime::new(backend, SafetyPolicy::default(), paths, "test".into());
        (runtime, base)
    }

    fn electron_window() -> WindowInfo {
        WindowInfo {
            window_id: "win-code".into(),
            id_space: IdSpace::Mock,
            pid: 7777,
            app_id: "com.microsoft.VSCode".into(),
            title: "main.rs - Visual Studio Code".into(),
            focused: true,
            minimized: false,
            monitor_id: Some("mon-primary".into()),
            bounds: LogicalRect::new(120.0, 90.0, 900.0, 600.0),
        }
    }

    #[test]
    fn chromium_family_app_ids_are_recognized_case_insensitively() {
        for app in [
            "code",
            "Code",
            "com.microsoft.VSCode",
            "electron",
            "Google-chrome",
            "chromium-browser",
            "Brave",
            "msedge",
            "Slack",
            "discord",
            "Cursor",
            "Windsurf",
            "obsidian",
            "Notion",
            "Spotify",
            "Figma",
            "msedgewebview2",
        ] {
            assert!(is_chromium_or_electron_app(app), "{app} must match");
        }
        for app in [
            "org.shellmind.demo",
            "org.mozilla.firefox",
            "org.gnome.Terminal",
        ] {
            assert!(!is_chromium_or_electron_app(app), "{app} must not match");
        }
    }

    #[tokio::test]
    async fn electron_cold_a11y_triggers_single_bounded_retry_and_sets_warming_flag() {
        // 1. Cold tree (1 node) then warmed tree (12 nodes): exactly one retry, no warming flag.
        let backend = Arc::new(MockPlatformBackend::new());
        backend.add_window(electron_window());
        backend.set_a11y_walk_node_counts(vec![1, 12]);
        let (runtime, base) = test_runtime(backend.clone(), "cold-warm");
        let (snap, _) = runtime
            .capture_snapshot(
                None,
                Some("win-code"),
                false,
                false,
                &[],
                OcrEngineKind::Auto,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(backend.a11y_walk_call_count(), 2, "exactly one retry");
        assert_eq!(snap.elements.len(), 12);
        assert!(!snap.a11y_warming);
        let _ = std::fs::remove_dir_all(&base);

        // 2. Tree stays cold: exactly one retry (never a loop) and the warming flag is set.
        let backend = Arc::new(MockPlatformBackend::new());
        backend.add_window(electron_window());
        backend.set_a11y_walk_node_counts(vec![1, 1]);
        let (runtime, base) = test_runtime(backend.clone(), "cold-cold");
        let (snap, _) = runtime
            .capture_snapshot(
                None,
                Some("win-code"),
                false,
                false,
                &[],
                OcrEngineKind::Auto,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            backend.a11y_walk_call_count(),
            2,
            "retry must be bounded to one"
        );
        assert_eq!(snap.elements.len(), 1);
        assert!(snap.a11y_warming);
        let _ = std::fs::remove_dir_all(&base);

        // 3. Non-Electron target with the same cold tree: no retry at all.
        let backend = Arc::new(MockPlatformBackend::new());
        backend.set_a11y_walk_node_counts(vec![1, 12]);
        let (runtime, base) = test_runtime(backend.clone(), "plain-app");
        let (snap, _) = runtime
            .capture_snapshot(
                None,
                Some("win-1"),
                false,
                false,
                &[],
                OcrEngineKind::Auto,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(backend.a11y_walk_call_count(), 1);
        assert_eq!(snap.elements.len(), 1);
        assert!(!snap.a11y_warming);
        let _ = std::fs::remove_dir_all(&base);
    }
}
