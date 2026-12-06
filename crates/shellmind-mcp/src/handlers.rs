use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use shellmind_core::{
    AppPaths, CacheKey, CaptureTransform, CapturedFrame, ElementFingerprint, FileOcrCache,
    FrameCache, IdSpace, LogicalPoint, NativeHandle, OcrBlock, OcrEngineKind, RefRegistry, Result,
    SafetyPolicy, UiSnapshot, VisionError, compute_ui_diff, sha256_hex,
};
use shellmind_platform::{
    A11yAction, A11yWalkOptions, CaptureTarget, ClickKind, KeyChord, MouseButton, PlatformBackend,
};
use shellmind_vision::{
    OcrRouter, detect_visual_boxes, encode_rgba, ensure_languages_with_state, find_text_in_blocks,
    frame_to_rgba, fuse_tri_layer, inspect_svg_file, load_image_file, render_som_overlay_png,
    resolve_effective_languages,
};
use uuid::Uuid;

use crate::schemas::{
    A11yInvokeNodeArgs, ActArgs, BatchActionsArgs, ClickArgs, ClipboardReadArgs,
    ClipboardWriteArgs, DeepA11yTreeArgs, DragArgs, EnsureLanguageArgs, FillArgs,
    FindTextInImageArgs, GetUiDiffArgs, InspectImageOcrArgs, InspectSvgArgs, LaunchAppArgs,
    MoveWindowArgs, ObserveUiArgs, PressKeyArgs, QueryUiArgs, ResizeWindowArgs,
    ScreenshotAndOcrArgs, ScreenshotArgs, ScrollArgs, TypeTextArgs, WaitForArgs, WindowIdArgs,
};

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
}

impl fmt::Debug for McpRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpRuntime")
            .field("policy", &self.policy)
            .field("paths", &self.paths)
            .field("binary_sha256", &self.binary_sha256)
            .finish_non_exhaustive()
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
        Self {
            backend,
            refs: RefRegistry::default(),
            policy,
            frame_cache: FrameCache::default(),
            file_ocr_cache: FileOcrCache::default(),
            ocr_router,
            paths,
            binary_sha256,
        }
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Value> {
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
                let latest = self.refs.latest_snapshot();
                Ok(serde_json::to_value(latest).unwrap_or(Value::Null))
            }
            "vision://capabilities" => {
                let caps = self.backend.capabilities();
                Ok(serde_json::to_value(caps).unwrap_or(Value::Null))
            }
            other => Err(VisionError::NotFound(format!(
                "unknown resource URI: {other}"
            ))),
        }
    }

    pub async fn call_tool(&self, name: &str, args: Value) -> Result<Value> {
        let canonical = match name {
            "deep_atspi_tree" => "deep_a11y_tree",
            "atspi_invoke_node" => "a11y_invoke_node",
            other => other,
        };

        match canonical {
            // Category A
            "observe_ui" => self.handle_observe_ui(parse(args)?).await,
            "query_ui" => self.handle_query_ui(parse(args)?).await,
            "wait_for" => self.handle_wait_for(parse(args)?).await,
            "get_ui_diff" => self.handle_get_ui_diff(&parse(args)?),
            // Category B
            "act" => self.handle_act(parse(args)?).await,
            "fill" => self.handle_fill(parse(args)?).await,
            "batch_actions" => self.handle_batch_actions(parse(args)?).await,
            // Category C
            "screenshot_and_ocr" => self.handle_screenshot_and_ocr(parse(args)?).await,
            "inspect_image_ocr" => self.handle_inspect_image_ocr(parse(args)?).await,
            "find_text_in_image" => self.handle_find_text_in_image(parse(args)?).await,
            "inspect_svg" => {
                let a: InspectSvgArgs = parse(args)?;
                let res = inspect_svg_file(Path::new(&a.file_path), a.include_shapes)?;
                Ok(json!({ "ok": true, "svg": res }))
            }
            "screenshot" => self.handle_screenshot(parse(args)?).await,
            "ensure_language" => self.handle_ensure_language(parse(args)?).await,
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
                let window = self
                    .backend
                    .launcher()
                    .launch_app(&a.app_id, a.timeout_ms)
                    .await?;
                Ok(json!({ "ok": true, "window": window }))
            }
            "activate_window" => {
                let a: WindowIdArgs = parse(args)?;
                self.check_window_policy(&a.window_id).await?;
                self.backend.windows().activate_window(&a.window_id).await?;
                Ok(json!({ "ok": true, "window_id": a.window_id }))
            }
            "move_window" => {
                let a: MoveWindowArgs = parse(args)?;
                self.check_window_policy(&a.window_id).await?;
                self.backend
                    .windows()
                    .move_window(&a.window_id, a.x, a.y)
                    .await?;
                Ok(json!({ "ok": true, "window_id": a.window_id, "x": a.x, "y": a.y }))
            }
            "resize_window" => {
                let a: ResizeWindowArgs = parse(args)?;
                self.check_window_policy(&a.window_id).await?;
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
                self.check_window_policy(&a.window_id).await?;
                self.backend.windows().close_window(&a.window_id).await?;
                Ok(json!({ "ok": true, "window_id": a.window_id }))
            }
            // Category E
            "click" => self.handle_click(parse(args)?).await,
            "drag" => {
                let a: DragArgs = parse(args)?;
                self.backend
                    .input()
                    .drag(
                        LogicalPoint::new(a.from_x, a.from_y),
                        LogicalPoint::new(a.to_x, a.to_y),
                        a.button,
                        a.duration_ms,
                    )
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "scroll" => {
                let a: ScrollArgs = parse(args)?;
                self.backend
                    .input()
                    .scroll(LogicalPoint::new(a.x, a.y), a.delta_x, a.delta_y)
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "type_text" => {
                let a: TypeTextArgs = parse(args)?;
                self.backend.input().type_text(&a.text).await?;
                Ok(json!({ "ok": true, "chars": a.text.chars().count() }))
            }
            "press_key" => {
                let a: PressKeyArgs = parse(args)?;
                let chord = KeyChord {
                    modifiers: a.modifiers,
                    key: a.key,
                };
                self.backend.input().press_key(&chord).await?;
                Ok(json!({ "ok": true, "chord": chord }))
            }
            // Category F
            "clipboard_read" => {
                let a: ClipboardReadArgs = parse(args)?;
                let cap = a
                    .max_bytes
                    .unwrap_or(self.policy.max_clipboard_bytes)
                    .min(self.policy.max_clipboard_bytes);
                let content = self.backend.clipboard().read(cap).await?;
                Ok(json!({ "ok": true, "clipboard": content }))
            }
            "clipboard_write" => {
                let a: ClipboardWriteArgs = parse(args)?;
                self.backend.clipboard().write_text(&a.text).await?;
                Ok(json!({ "ok": true }))
            }
            "deep_a11y_tree" => {
                let a: DeepA11yTreeArgs = parse(args)?;
                let mut opts = A11yWalkOptions::default();
                if let Some(d) = a.max_depth {
                    opts.max_depth = d;
                }
                if let Some(n) = a.max_nodes {
                    opts.max_nodes = n;
                }
                if let Some(ms) = a.deadline_ms {
                    opts.deadline_ms = ms;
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
                let handle = NativeHandle {
                    id_space: IdSpace::NativeWm,
                    handle_id: a.handle_id,
                    pid: a.pid,
                    supported_actions: vec![],
                };
                let fp = ElementFingerprint {
                    expected_name: a.expect_name,
                    expected_role: a.expect_role,
                    pid: Some(a.pid),
                };
                let action = parse_a11y_action(&a.action, a.value)?;
                self.backend
                    .a11y()
                    .invoke_node(&handle, &fp, action)
                    .await?;
                Ok(json!({ "ok": true }))
            }
            // Category G
            "doctor" => {
                let report = self.backend.doctor().await;
                Ok(serde_json::to_value(report).unwrap_or(Value::Null))
            }
            unknown => Err(VisionError::InvalidInput(format!(
                "unknown tool: {unknown}"
            ))),
        }
    }

    async fn check_window_policy(&self, window_id: &str) -> Result<()> {
        let windows = self.backend.windows().list_windows().await?;
        if let Some(win) = windows.iter().find(|w| w.window_id == window_id) {
            self.policy.check_app_allowed(&win.app_id, &win.title)?;
        }
        Ok(())
    }

    async fn capture_snapshot(
        &self,
        window_id: Option<&str>,
        include_ocr: bool,
        include_pixels: bool,
        languages: &[String],
        ocr_engine: OcrEngineKind,
    ) -> Result<(UiSnapshot, Option<CapturedFrame>)> {
        let target_window = match window_id {
            Some(id) => self
                .backend
                .windows()
                .list_windows()
                .await?
                .into_iter()
                .find(|w| w.window_id == id),
            None => self.backend.windows().focused_window().await?,
        };

        let need_frame = include_ocr || include_pixels;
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

        let mut walk = self
            .backend
            .a11y()
            .walk_tree(window_id, &A11yWalkOptions::default())
            .await?;
        self.policy.redact_a11y_node(&mut walk.root);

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

        let snapshot = UiSnapshot {
            snapshot_id: format!("snap-{}", Uuid::new_v4().simple()),
            captured_at: Utc::now(),
            window: target_window,
            transform,
            elements,
            ocr_blocks,
            truncated: walk.truncated,
            timed_out: walk.timed_out,
        };
        self.refs.register_snapshot(snapshot.clone());
        Ok((snapshot, frame))
    }

    async fn handle_observe_ui(&self, args: ObserveUiArgs) -> Result<Value> {
        let (snapshot, frame) = self
            .capture_snapshot(
                args.window_id.as_deref(),
                args.include_ocr,
                args.include_som_image,
                &args.languages,
                args.ocr_engine,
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

        let som_image_png_base64 = if args.include_som_image
            && let Some(ref f) = frame
        {
            let rgba = frame_to_rgba(f)?;
            let png = render_som_overlay_png(&rgba, &snapshot.elements, &f.transform)?;
            Some(base64::engine::general_purpose::STANDARD.encode(png))
        } else {
            None
        };

        Ok(json!({
            "ok": true,
            "snapshot_id": snapshot.snapshot_id,
            "window": snapshot.window,
            "compact": compact,
            "diff": diff,
            "elements": snapshot.elements,
            "som_image_png_base64": som_image_png_base64,
            "truncated": snapshot.truncated,
            "timed_out": snapshot.timed_out
        }))
    }

    async fn handle_query_ui(&self, args: QueryUiArgs) -> Result<Value> {
        let (snapshot, _) = self
            .capture_snapshot(
                args.window_id.as_deref(),
                false,
                false,
                &[],
                OcrEngineKind::Auto,
            )
            .await?;

        let name_pat = args.name_contains.as_deref().map(str::to_lowercase);
        let text_pat = args.text_contains.as_deref().map(str::to_lowercase);

        let matches: Vec<_> = snapshot
            .elements
            .into_iter()
            .filter(|el| args.role.is_none_or(|r| el.role == r))
            .filter(|el| args.focused_only.is_none_or(|f| el.states.focused == f))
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

        Ok(json!({
            "ok": true,
            "snapshot_id": snapshot.snapshot_id,
            "count": matches.len(),
            "matches": matches
        }))
    }

    async fn handle_wait_for(&self, args: WaitForArgs) -> Result<Value> {
        let start = Instant::now();
        let deadline = Duration::from_millis(args.timeout_ms.max(50));
        let poll = Duration::from_millis(args.poll_interval_ms.clamp(25, 1000));
        let needle = args.target.as_deref().unwrap_or("").to_lowercase();
        let initial_snap = self.refs.latest_snapshot();

        loop {
            let (snap, _) = self
                .capture_snapshot(
                    args.window_id.as_deref(),
                    false,
                    false,
                    &[],
                    OcrEngineKind::Auto,
                )
                .await?;
            let matched = match args.condition.as_str() {
                "element_appears" | "text_appears" => snap.elements.iter().any(|e| {
                    e.name.to_lowercase().contains(&needle)
                        || e.value
                            .as_deref()
                            .is_some_and(|v| v.to_lowercase().contains(&needle))
                }),
                "text_disappears" => !snap.elements.iter().any(|e| {
                    e.name.to_lowercase().contains(&needle)
                        || e.value
                            .as_deref()
                            .is_some_and(|v| v.to_lowercase().contains(&needle))
                }),
                "window_opens" => self
                    .backend
                    .windows()
                    .list_windows()
                    .await?
                    .iter()
                    .any(|w| w.title.to_lowercase().contains(&needle)),
                "screen_changes" => initial_snap
                    .as_ref()
                    .is_some_and(|prev| compute_ui_diff(prev, &snap).changed),
                other => {
                    return Err(VisionError::InvalidInput(format!(
                        "unsupported wait_for condition: {other}"
                    )));
                }
            };

            if matched {
                return Ok(json!({
                    "ok": true,
                    "condition": args.condition,
                    "elapsed_ms": start.elapsed().as_millis() as u64,
                    "snapshot_id": snap.snapshot_id
                }));
            }

            if start.elapsed() >= deadline {
                return Err(VisionError::Timeout(format!(
                    "wait_for({}) timed out after {}ms",
                    args.condition, args.timeout_ms
                )));
            }
            tokio::time::sleep(poll).await;
        }
    }

    fn handle_get_ui_diff(&self, args: &GetUiDiffArgs) -> Result<Value> {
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
                .latest_snapshot()
                .ok_or_else(|| VisionError::NotFound("no latest snapshot available".into()))?,
        };
        let diff = compute_ui_diff(&prev, &curr);
        Ok(json!({ "ok": true, "diff": diff }))
    }

    async fn handle_act(&self, args: ActArgs) -> Result<Value> {
        let entry = self
            .refs
            .resolve(&args.element_ref, args.snapshot_id.as_deref())?;
        let prev_snap = self.refs.get_snapshot(&entry.snapshot_id);

        let mut used_background = false;
        if args.background
            && let Some(handle) = &entry.element.native_handle
            && let Ok(a11y_action) = parse_a11y_action(&args.action, None)
        {
            self.backend
                .a11y()
                .invoke_node(handle, &entry.fingerprint, a11y_action)
                .await?;
            used_background = true;
        }

        if !used_background {
            let pt = entry.element.logical_center;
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
                other => {
                    return Err(VisionError::InvalidInput(format!(
                        "action '{other}' requires a native accessibility handle"
                    )));
                }
            }
        }

        let diff = if args.verify {
            let (post, _) = self
                .capture_snapshot(None, false, false, &[], OcrEngineKind::Auto)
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

    async fn handle_fill(&self, args: FillArgs) -> Result<Value> {
        let entry = self
            .refs
            .resolve(&args.element_ref, args.snapshot_id.as_deref())?;
        let prev_snap = self.refs.get_snapshot(&entry.snapshot_id);

        let mut used_background = false;
        if args.background
            && let Some(handle) = &entry.element.native_handle
        {
            self.backend
                .a11y()
                .invoke_node(
                    handle,
                    &entry.fingerprint,
                    A11yAction::SetValue(args.text.clone()),
                )
                .await?;
            used_background = true;
        }

        if !used_background {
            self.backend
                .input()
                .click(
                    entry.element.logical_center,
                    MouseButton::Left,
                    ClickKind::Single,
                    &[],
                )
                .await?;
            self.backend.input().type_text(&args.text).await?;
        }

        let diff = if args.verify {
            let (post, _) = self
                .capture_snapshot(None, false, false, &[], OcrEngineKind::Auto)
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

    async fn handle_batch_actions(&self, args: BatchActionsArgs) -> Result<Value> {
        let mut results = Vec::with_capacity(args.steps.len());
        for (idx, step) in args.steps.into_iter().enumerate() {
            if step.tool == "batch_actions" {
                return Err(VisionError::InvalidInput(
                    "nested batch_actions calls are forbidden".into(),
                ));
            }
            match Box::pin(self.call_tool(&step.tool, step.args)).await {
                Ok(res) => {
                    results
                        .push(json!({ "step": idx, "tool": step.tool, "ok": true, "result": res }));
                }
                Err(err) => {
                    if args.abort_on_error {
                        return Err(err);
                    }
                    results.push(json!({
                        "step": idx,
                        "tool": step.tool,
                        "ok": false,
                        "error": err.to_payload()
                    }));
                }
            }
        }
        Ok(json!({ "ok": true, "steps": results }))
    }

    async fn handle_screenshot(&self, args: ScreenshotArgs) -> Result<Value> {
        let target = resolve_capture_target(args.window_id, args.monitor_id, args.region);
        let frame = self.backend.capture().capture(target).await?;
        let rgba = frame_to_rgba(&frame)?;
        let encoded = encode_rgba(&rgba, args.format)?;
        let image_base64 = base64::engine::general_purpose::STANDARD.encode(&encoded);
        Ok(json!({
            "ok": true,
            "width": frame.width,
            "height": frame.height,
            "format": args.format,
            "sha256": frame.sha256,
            "transform": frame.transform,
            "bytes": encoded.len(),
            "image_base64": image_base64
        }))
    }

    async fn handle_screenshot_and_ocr(&self, args: ScreenshotAndOcrArgs) -> Result<Value> {
        let target = resolve_capture_target(args.window_id, args.monitor_id, args.region);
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

    async fn handle_inspect_image_ocr(&self, args: InspectImageOcrArgs) -> Result<Value> {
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

        let langs = resolve_effective_languages(
            &self.paths.models_dir(),
            &self.paths.state_dir,
            &args.languages,
        );

        let mut results = Vec::with_capacity(paths_to_scan.len());
        for raw_path in paths_to_scan {
            let p = Path::new(&raw_path);
            if p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
            {
                let svg = inspect_svg_file(p, true)?;
                results.push(json!({
                    "file_path": raw_path,
                    "kind": "svg",
                    "svg": svg
                }));
                continue;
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

            let cache_key = CacheKey::new(
                &digest,
                &langs,
                args.ocr_engine,
                transform.cache_fingerprint(),
            );
            let blocks = if let Some(cached) = self.file_ocr_cache.get(&cache_key) {
                cached
            } else {
                let outcome = self
                    .ocr_router
                    .recognize_frame(&frame, &langs, args.ocr_engine, self.backend.native_ocr())
                    .await?;
                self.file_ocr_cache
                    .insert(cache_key, outcome.blocks.clone());
                outcome.blocks
            };

            results.push(json!({
                "file_path": raw_path,
                "kind": "raster",
                "width": w,
                "height": h,
                "sha256": digest,
                "blocks": blocks,
                "visual_boxes": visual_boxes
            }));
        }

        Ok(json!({ "ok": true, "results": results }))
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

    async fn handle_ensure_language(&self, args: EnsureLanguageArgs) -> Result<Value> {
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

        let status = ensure_languages_with_state(
            &self.paths.models_dir(),
            &self.paths.state_dir,
            &combined,
            list_only,
            args.set_active,
        )
        .await?;
        if !status.downloaded.is_empty() || status.active != prev_active {
            self.frame_cache.invalidate_all();
            self.file_ocr_cache.invalidate_all();
        }
        Ok(json!({ "ok": true, "status": status }))
    }

    async fn handle_click(&self, args: ClickArgs) -> Result<Value> {
        let point = if let Some(ref_id) = args.element_ref.as_deref() {
            self.refs.resolve(ref_id, None)?.element.logical_center
        } else if let (Some(x), Some(y)) = (args.x, args.y) {
            LogicalPoint::new(x, y)
        } else {
            return Err(VisionError::InvalidCoordinates(
                "click requires either (x, y) or ref".into(),
            ));
        };
        self.backend
            .input()
            .click(point, args.button, args.kind, &args.modifiers)
            .await?;
        Ok(json!({ "ok": true, "point": point }))
    }
}

fn parse<T: DeserializeOwned>(val: Value) -> Result<T> {
    serde_json::from_value(val)
        .map_err(|e| VisionError::InvalidInput(format!("invalid tool arguments: {e}")))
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
