use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use parking_lot::RwLock;
use shellmind_core::{
    A11yNode, A11yRole, A11yState, AppInfo, CaptureTransform, CapturedFrame, CheckStatus,
    DoctorCheck, DoctorReport, ElementFingerprint, IdSpace, LogicalPoint, LogicalRect, MonitorInfo,
    NativeHandle, OcrBlock, OcrWord, PhysicalRect, RefRegistry, Result, VisionError, WindowInfo,
    sha256_hex,
};

use crate::{
    A11yAction, A11yWalkOptions, A11yWalkResult, AccessibilityProvider, AppLauncher, CaptureTarget,
    ClickKind, ClipboardContent, ClipboardProvider, InputInjector, KeyChord, Modifier,
    MonitorProvider, MouseButton, NativeOcrEngine, PlatformBackend, PlatformCapabilities,
    ScreenCapturer, StreamCapabilities, StreamCapturer, StreamFrame, WindowManager,
};

/// Deterministic in-memory [`PlatformBackend`] simulating 2 monitors (1x primary + 1.5x HiDPI
/// negative-origin secondary), 3 windows, an accessibility tree with a password field, RAM RGBA
/// captures, stateful input recording, clipboard, and mock native OCR.
#[derive(Debug)]
pub struct MockPlatformBackend {
    monitors: Vec<MonitorInfo>,
    windows: RwLock<Vec<WindowInfo>>,
    a11y_root: RwLock<A11yNode>,
    clipboard: RwLock<String>,
    clipboard_image: RwLock<Option<(u32, u32, String)>>,
    clipboard_concealed: RwLock<bool>,
    input_log: RwLock<Vec<String>>,
    allowlisted_apps: Vec<AppInfo>,
    frame_fill_byte: RwLock<u8>,
    input_delay: RwLock<Duration>,
    occluded_window_capture: RwLock<bool>,
    a11y_walk_overrides: RwLock<Option<Vec<usize>>>,
    a11y_walk_calls: AtomicUsize,
}

impl Default for MockPlatformBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockPlatformBackend {
    pub fn new() -> Self {
        let monitors = vec![
            MonitorInfo {
                id: "mon-primary".into(),
                name: "Primary 1080p".into(),
                primary: true,
                logical_bounds: LogicalRect::new(0.0, 0.0, 1920.0, 1080.0),
                physical_width: 1920,
                physical_height: 1080,
                dpi_scale: 1.0,
            },
            MonitorInfo {
                id: "mon-left-hidpi".into(),
                name: "Left 4K 150%".into(),
                primary: false,
                logical_bounds: LogicalRect::new(-1920.0, 0.0, 1920.0, 1080.0),
                physical_width: 2880,
                physical_height: 1620,
                dpi_scale: 1.5,
            },
        ];

        let windows = vec![
            WindowInfo {
                window_id: "win-1".into(),
                id_space: IdSpace::Mock,
                pid: 1001,
                app_id: "org.shellmind.demo".into(),
                title: "ShellMind Demo App".into(),
                focused: true,
                minimized: false,
                monitor_id: Some("mon-primary".into()),
                bounds: LogicalRect::new(100.0, 80.0, 800.0, 600.0),
            },
            WindowInfo {
                window_id: "win-2".into(),
                id_space: IdSpace::Mock,
                pid: 1002,
                app_id: "org.mozilla.firefox".into(),
                title: "Documentation - Firefox".into(),
                focused: false,
                minimized: false,
                monitor_id: Some("mon-left-hidpi".into()),
                bounds: LogicalRect::new(-1800.0, 100.0, 1200.0, 800.0),
            },
            WindowInfo {
                window_id: "win-3".into(),
                id_space: IdSpace::Mock,
                pid: 1003,
                app_id: "org.gnome.Terminal".into(),
                title: "Terminal".into(),
                focused: false,
                minimized: true,
                monitor_id: Some("mon-primary".into()),
                bounds: LogicalRect::new(200.0, 200.0, 720.0, 480.0),
            },
        ];

        let a11y_root = A11yNode {
            uid: "root-win-1".into(),
            role: A11yRole::Window,
            name: "ShellMind Demo App".into(),
            value: None,
            description: None,
            states: A11yState {
                enabled: true,
                visible: true,
                focused: true,
                ..Default::default()
            },
            bounds: Some(LogicalRect::new(100.0, 80.0, 800.0, 600.0)),
            native_handle: Some(NativeHandle {
                id_space: IdSpace::Mock,
                handle_id: "mock://win-1".into(),
                pid: 1001,
                supported_actions: vec!["focus".into()],
            }),
            children: vec![
                A11yNode {
                    uid: "input-user".into(),
                    role: A11yRole::TextInput,
                    name: "Username".into(),
                    value: Some(String::new()),
                    description: Some("Enter username".into()),
                    states: A11yState {
                        enabled: true,
                        visible: true,
                        editable: true,
                        ..Default::default()
                    },
                    bounds: Some(LogicalRect::new(140.0, 160.0, 300.0, 36.0)),
                    native_handle: Some(NativeHandle {
                        id_space: IdSpace::Mock,
                        handle_id: "mock://win-1/input-user".into(),
                        pid: 1001,
                        supported_actions: vec!["focus".into(), "set_value".into()],
                    }),
                    children: vec![],
                },
                A11yNode {
                    uid: "input-pass".into(),
                    role: A11yRole::PasswordInput,
                    name: "Password".into(),
                    value: Some("top-secret-password".into()),
                    description: None,
                    states: A11yState {
                        enabled: true,
                        visible: true,
                        editable: true,
                        password: true,
                        ..Default::default()
                    },
                    bounds: Some(LogicalRect::new(140.0, 220.0, 300.0, 36.0)),
                    native_handle: Some(NativeHandle {
                        id_space: IdSpace::Mock,
                        handle_id: "mock://win-1/input-pass".into(),
                        pid: 1001,
                        supported_actions: vec!["focus".into(), "set_value".into()],
                    }),
                    children: vec![],
                },
                A11yNode {
                    uid: "btn-sign-in".into(),
                    role: A11yRole::Button,
                    name: "Sign In".into(),
                    value: None,
                    description: None,
                    states: A11yState {
                        enabled: true,
                        visible: true,
                        ..Default::default()
                    },
                    bounds: Some(LogicalRect::new(140.0, 280.0, 120.0, 40.0)),
                    native_handle: Some(NativeHandle {
                        id_space: IdSpace::Mock,
                        handle_id: "mock://win-1/btn-sign-in".into(),
                        pid: 1001,
                        supported_actions: vec!["press".into(), "focus".into()],
                    }),
                    children: vec![],
                },
            ],
        };

        let allowlisted_apps = vec![
            AppInfo {
                app_id: "org.shellmind.demo".into(),
                name: "ShellMind Demo App".into(),
                running: true,
                pid: Some(1001),
                executable: Some("/usr/bin/shellmind-demo".into()),
            },
            AppInfo {
                app_id: "org.gnome.Calculator".into(),
                name: "Calculator".into(),
                running: false,
                pid: None,
                executable: Some("/usr/bin/gnome-calculator".into()),
            },
        ];

        Self {
            monitors,
            windows: RwLock::new(windows),
            a11y_root: RwLock::new(a11y_root),
            clipboard: RwLock::new(String::new()),
            clipboard_image: RwLock::new(None),
            clipboard_concealed: RwLock::new(false),
            input_log: RwLock::new(Vec::new()),
            allowlisted_apps,
            frame_fill_byte: RwLock::new(240),
            input_delay: RwLock::new(Duration::ZERO),
            occluded_window_capture: RwLock::new(true),
            a11y_walk_overrides: RwLock::new(None),
            a11y_walk_calls: AtomicUsize::new(0),
        }
    }

    pub fn input_log(&self) -> Vec<String> {
        self.input_log.read().clone()
    }

    /// Adds a window to the mock desktop (useful for policy & multi-window tests).
    pub fn add_window(&self, window: WindowInfo) {
        let mut wins = self.windows.write();
        if window.focused {
            for w in wins.iter_mut() {
                w.focused = false;
            }
        }
        wins.push(window);
    }

    /// Flags the mock clipboard as carrying a password-manager concealment marker. When set,
    /// `read` reports `ClipboardContent::Concealed` and never exposes contents.
    pub fn set_clipboard_concealed(&self, concealed: bool) {
        *self.clipboard_concealed.write() = concealed;
    }

    /// Places an image on the mock clipboard (`png_base64` must be a valid PNG for OCR paths).
    /// Clears any previously set clipboard text.
    pub fn set_clipboard_image(&self, width: u32, height: u32, png_base64: String) {
        *self.clipboard.write() = String::new();
        *self.clipboard_image.write() = Some((width, height, png_base64));
    }

    /// Clears mock clipboard contents (text and image).
    pub fn clear_clipboard(&self) {
        *self.clipboard.write() = String::new();
        *self.clipboard_image.write() = None;
    }

    /// Mutates the synthetic pixel fill byte so subsequent captures produce a distinct frame SHA-256.
    pub fn set_frame_fill_byte(&self, byte: u8) {
        *self.frame_fill_byte.write() = byte;
    }

    /// Adds a deterministic delay to every hardware `drag`, emitting `drag_begin`/`drag_end`
    /// log markers so tests can assert global input serialization without real timings.
    pub fn set_input_delay(&self, delay: Duration) {
        *self.input_delay.write() = delay;
    }

    /// Overrides the advertised `occluded_window_capture` capability (default: `true`).
    pub fn set_occluded_window_capture(&self, advertised: bool) {
        *self.occluded_window_capture.write() = advertised;
    }

    /// Overrides the accessibility node count returned by successive `walk_tree` calls.
    /// Each call consumes the next entry; the final entry repeats for any further calls.
    pub fn set_a11y_walk_node_counts(&self, counts: Vec<usize>) {
        *self.a11y_walk_overrides.write() = Some(counts);
        self.a11y_walk_calls.store(0, Ordering::SeqCst);
    }

    /// Number of `walk_tree` calls observed since construction or the last override reset.
    pub fn a11y_walk_call_count(&self) -> usize {
        self.a11y_walk_calls.load(Ordering::SeqCst)
    }
}

/// Builds a synthetic window tree with exactly `node_count` nodes (root + `Button` leaves).
fn synthetic_a11y_root(node_count: usize) -> A11yNode {
    let mut children = Vec::with_capacity(node_count.saturating_sub(1));
    for i in 0..node_count.saturating_sub(1) {
        children.push(A11yNode {
            uid: format!("synthetic-btn-{i}"),
            role: A11yRole::Button,
            name: format!("Action {i}"),
            value: None,
            description: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            bounds: Some(LogicalRect::new(
                20.0,
                20.0 + f64::from(i as u32) * 24.0,
                120.0,
                20.0,
            )),
            native_handle: None,
            children: vec![],
        });
    }
    A11yNode {
        uid: "synthetic-root".into(),
        role: A11yRole::Window,
        name: "Synthetic Window".into(),
        value: None,
        description: None,
        states: A11yState {
            enabled: true,
            visible: true,
            focused: true,
            ..Default::default()
        },
        bounds: Some(LogicalRect::new(0.0, 0.0, 800.0, 600.0)),
        native_handle: None,
        children,
    }
}

fn find_and_mutate_node(
    node: &mut A11yNode,
    handle_id: &str,
    fingerprint: &ElementFingerprint,
    action: &A11yAction,
) -> Option<Result<()>> {
    if node
        .native_handle
        .as_ref()
        .is_some_and(|h| h.handle_id == handle_id)
    {
        let live_pid = node.native_handle.as_ref().map(|h| h.pid);
        if let Err(err) =
            RefRegistry::verify_fingerprint_with_pid(fingerprint, &node.name, node.role, live_pid)
        {
            return Some(Err(err));
        }
        match action {
            A11yAction::SetValue(val) => node.value = Some(val.clone()),
            A11yAction::Focus => node.states.focused = true,
            A11yAction::Toggle => {
                let next = !node.states.checked.unwrap_or(false);
                node.states.checked = Some(next);
            }
            A11yAction::Expand => node.states.expanded = Some(true),
            A11yAction::Collapse => node.states.expanded = Some(false),
            A11yAction::Select => node.states.selected = Some(true),
            A11yAction::Press | A11yAction::ScrollIntoView => {}
        }
        return Some(Ok(()));
    }
    for child in &mut node.children {
        if let Some(res) = find_and_mutate_node(child, handle_id, fingerprint, action) {
            return Some(res);
        }
    }
    None
}

fn count_nodes(node: &A11yNode) -> usize {
    1 + node.children.iter().map(count_nodes).sum::<usize>()
}

#[async_trait]
impl MonitorProvider for MockPlatformBackend {
    async fn list_monitors(&self) -> Result<Vec<MonitorInfo>> {
        Ok(self.monitors.clone())
    }
}

#[async_trait]
impl WindowManager for MockPlatformBackend {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.windows.read().clone())
    }

    async fn focused_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.windows.read().iter().find(|w| w.focused).cloned())
    }

    async fn activate_window(&self, window_id: &str) -> Result<()> {
        let mut wins = self.windows.write();
        if !wins.iter().any(|w| w.window_id == window_id) {
            return Err(VisionError::WindowNotFound(window_id.into()));
        }
        for w in wins.iter_mut() {
            w.focused = w.window_id == window_id;
            if w.focused {
                w.minimized = false;
            }
        }
        Ok(())
    }

    async fn move_window(&self, window_id: &str, x: f64, y: f64) -> Result<()> {
        LogicalPoint::new(x, y).validate()?;
        let mut wins = self.windows.write();
        let win = wins
            .iter_mut()
            .find(|w| w.window_id == window_id)
            .ok_or_else(|| VisionError::WindowNotFound(window_id.into()))?;
        win.bounds.x = x;
        win.bounds.y = y;
        Ok(())
    }

    async fn resize_window(&self, window_id: &str, width: f64, height: f64) -> Result<()> {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return Err(VisionError::InvalidCoordinates(
                "window width and height must be positive finite numbers".into(),
            ));
        }
        let mut wins = self.windows.write();
        let win = wins
            .iter_mut()
            .find(|w| w.window_id == window_id)
            .ok_or_else(|| VisionError::WindowNotFound(window_id.into()))?;
        win.bounds.width = width;
        win.bounds.height = height;
        Ok(())
    }

    async fn close_window(&self, window_id: &str) -> Result<()> {
        let mut wins = self.windows.write();
        let before = wins.len();
        wins.retain(|w| w.window_id != window_id);
        if wins.len() == before {
            return Err(VisionError::WindowNotFound(window_id.into()));
        }
        Ok(())
    }
}

#[async_trait]
impl ScreenCapturer for MockPlatformBackend {
    async fn capture(&self, target: CaptureTarget) -> Result<CapturedFrame> {
        let (region, scale) = match target {
            CaptureTarget::FullDesktop => (LogicalRect::new(0.0, 0.0, 1920.0, 1080.0), 1.0),
            CaptureTarget::Monitor { monitor_id } => {
                let mon = self
                    .monitors
                    .iter()
                    .find(|m| m.id == monitor_id)
                    .ok_or_else(|| VisionError::NotFound(format!("monitor '{monitor_id}'")))?;
                (mon.logical_bounds, mon.dpi_scale)
            }
            CaptureTarget::Window { window_id } => {
                let win = self
                    .windows
                    .read()
                    .iter()
                    .find(|w| w.window_id == window_id)
                    .cloned()
                    .ok_or_else(|| VisionError::WindowNotFound(window_id))?;
                let scale = win
                    .monitor_id
                    .as_deref()
                    .and_then(|id| self.monitors.iter().find(|m| m.id == id))
                    .map_or(1.0, |m| m.dpi_scale);
                (win.bounds, scale)
            }
            CaptureTarget::Region { rect } => {
                rect.validate()?;
                (rect, 1.0)
            }
        };

        let width = ((region.width * scale).round() as u32).clamp(1, 320);
        let height = ((region.height * scale).round() as u32).clamp(1, 180);
        let fill = *self.frame_fill_byte.read();
        let rgba = vec![fill; (width as usize) * (height as usize) * 4];
        let sha256 = sha256_hex(&rgba);
        let transform = CaptureTransform::from_region(region, width, height, scale)?;

        Ok(CapturedFrame {
            width,
            height,
            rgba,
            transform,
            captured_at: Utc::now(),
            sha256,
        })
    }
}

#[async_trait]
impl AccessibilityProvider for MockPlatformBackend {
    async fn walk_tree(
        &self,
        _window_id: Option<&str>,
        _options: &A11yWalkOptions,
    ) -> Result<A11yWalkResult> {
        let call_index = self.a11y_walk_calls.fetch_add(1, Ordering::SeqCst);
        let override_count = self.a11y_walk_overrides.read().as_ref().map(|counts| {
            counts
                .get(call_index)
                .copied()
                .or_else(|| counts.last().copied())
                .unwrap_or(1)
        });
        if let Some(count) = override_count {
            let root = synthetic_a11y_root(count.max(1));
            return Ok(A11yWalkResult {
                node_count: count_nodes(&root),
                root,
                truncated: false,
                timed_out: false,
            });
        }
        let root = self.a11y_root.read().clone();
        let node_count = count_nodes(&root);
        Ok(A11yWalkResult {
            root,
            node_count,
            truncated: false,
            timed_out: false,
        })
    }

    async fn invoke_node(
        &self,
        handle: &NativeHandle,
        fingerprint: &ElementFingerprint,
        action: A11yAction,
    ) -> Result<()> {
        let mut root = self.a11y_root.write();
        match find_and_mutate_node(&mut root, &handle.handle_id, fingerprint, &action) {
            Some(res) => res,
            None => Err(VisionError::StaleElementRef(format!(
                "mock node '{}' not found",
                handle.handle_id
            ))),
        }
    }
}

#[async_trait]
impl InputInjector for MockPlatformBackend {
    async fn click(
        &self,
        point: LogicalPoint,
        button: MouseButton,
        kind: ClickKind,
        modifiers: &[Modifier],
    ) -> Result<()> {
        point.validate()?;
        self.input_log.write().push(format!(
            "click({:.1},{:.1},{button:?},{kind:?},{modifiers:?})",
            point.x, point.y
        ));
        Ok(())
    }

    async fn move_cursor(&self, point: LogicalPoint) -> Result<()> {
        point.validate()?;
        self.input_log
            .write()
            .push(format!("move_cursor({:.1},{:.1})", point.x, point.y));
        Ok(())
    }

    async fn drag(
        &self,
        from: LogicalPoint,
        to: LogicalPoint,
        button: MouseButton,
        duration_ms: u64,
    ) -> Result<()> {
        from.validate()?;
        to.validate()?;
        self.input_log.write().push(format!(
            "drag_begin({:.1},{:.1}->{:.1},{:.1},{button:?},{duration_ms}ms)",
            from.x, from.y, to.x, to.y
        ));
        let delay = *self.input_delay.read();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        self.input_log.write().push(format!(
            "drag_end({:.1},{:.1}->{:.1},{:.1},{button:?},{duration_ms}ms)",
            from.x, from.y, to.x, to.y
        ));
        Ok(())
    }

    async fn scroll(&self, point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
        point.validate()?;
        self.input_log.write().push(format!(
            "scroll({:.1},{:.1},dx={delta_x:.1},dy={delta_y:.1})",
            point.x, point.y
        ));
        Ok(())
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        self.input_log.write().push(format!("type_text({text:?})"));
        Ok(())
    }

    async fn press_key(&self, chord: &KeyChord) -> Result<()> {
        self.input_log
            .write()
            .push(format!("press_key({:?}+{})", chord.modifiers, chord.key));
        Ok(())
    }
}

#[async_trait]
impl AppLauncher for MockPlatformBackend {
    async fn list_apps(&self) -> Result<Vec<AppInfo>> {
        Ok(self.allowlisted_apps.clone())
    }

    async fn launch_app(&self, app_id: &str, _timeout_ms: u64) -> Result<WindowInfo> {
        let app = self
            .allowlisted_apps
            .iter()
            .find(|a| a.app_id == app_id)
            .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;

        let new_win = WindowInfo {
            window_id: format!("win-launched-{}", app.app_id),
            id_space: IdSpace::Mock,
            pid: 2000,
            app_id: app.app_id.clone(),
            title: app.name.clone(),
            focused: true,
            minimized: false,
            monitor_id: Some("mon-primary".into()),
            bounds: LogicalRect::new(150.0, 150.0, 640.0, 480.0),
        };
        self.windows.write().push(new_win.clone());
        Ok(new_win)
    }
}

#[async_trait]
impl ClipboardProvider for MockPlatformBackend {
    async fn read(&self, max_bytes: usize) -> Result<ClipboardContent> {
        if *self.clipboard_concealed.read() {
            return Ok(ClipboardContent::Concealed);
        }
        if let Some((width, height, png_base64)) = self.clipboard_image.read().clone() {
            if png_base64.len() > max_bytes {
                return Err(VisionError::PayloadTooLarge(format!(
                    "clipboard image {} bytes exceeds cap {}",
                    png_base64.len(),
                    max_bytes
                )));
            }
            return Ok(ClipboardContent::ImagePng {
                width,
                height,
                png_base64,
            });
        }
        let text = self.clipboard.read().clone();
        if text.is_empty() {
            return Ok(ClipboardContent::Empty);
        }
        if text.len() > max_bytes {
            return Err(VisionError::PayloadTooLarge(format!(
                "clipboard text {} bytes exceeds cap {}",
                text.len(),
                max_bytes
            )));
        }
        Ok(ClipboardContent::Text { text })
    }

    async fn write_text(&self, text: &str) -> Result<()> {
        *self.clipboard.write() = text.to_string();
        Ok(())
    }
}

#[async_trait]
impl NativeOcrEngine for MockPlatformBackend {
    fn engine_name(&self) -> &'static str {
        "mock-native-ocr"
    }

    fn supported_languages(&self) -> Vec<String> {
        vec!["eng".into()]
    }

    async fn recognize(
        &self,
        frame: &CapturedFrame,
        _languages: &[String],
    ) -> Result<Vec<OcrBlock>> {
        let image_bbox = PhysicalRect::new(10, 10, 80, 20);
        let logical_bbox = frame.transform.physical_to_logical_rect(image_bbox);
        Ok(vec![OcrBlock {
            text: "Sign In".into(),
            text_raw: "Sign In".into(),
            confidence: 0.99,
            logical_bbox,
            image_bbox,
            words: vec![
                OcrWord {
                    text: "Sign".into(),
                    text_raw: "Sign".into(),
                    confidence: 0.99,
                    logical_bbox,
                    image_bbox,
                },
                OcrWord {
                    text: "In".into(),
                    text_raw: "In".into(),
                    confidence: 0.99,
                    logical_bbox,
                    image_bbox,
                },
            ],
        }])
    }
}

#[async_trait]
impl PlatformBackend for MockPlatformBackend {
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            os: "mock".into(),
            display_server: "mock".into(),
            zero_copy_capture: true,
            occluded_window_capture: *self.occluded_window_capture.read(),
            background_a11y_invoke: true,
            native_ocr: true,
            native_ocr_languages: vec!["eng".into()],
            unicode_input: true,
            clipboard_image: true,
        }
    }

    fn monitors(&self) -> &dyn MonitorProvider {
        self
    }

    fn windows(&self) -> &dyn WindowManager {
        self
    }

    fn capture(&self) -> &dyn ScreenCapturer {
        self
    }

    fn a11y(&self) -> &dyn AccessibilityProvider {
        self
    }

    fn input(&self) -> &dyn InputInjector {
        self
    }

    fn launcher(&self) -> &dyn AppLauncher {
        self
    }

    fn clipboard(&self) -> &dyn ClipboardProvider {
        self
    }

    fn native_ocr(&self) -> Option<&dyn NativeOcrEngine> {
        Some(self)
    }

    async fn doctor(&self) -> DoctorReport {
        DoctorReport {
            ok: true,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            backend: "mock".into(),
            checks: vec![DoctorCheck {
                name: "mock_backend".into(),
                status: CheckStatus::Ok,
                detail: "Deterministic MockPlatformBackend active (2 monitors, 3 windows)".into(),
                remediation: None,
            }],
        }
    }
}

/// Deterministic in-memory [`StreamCapturer`] for CI tests of temporal pipelines.
#[derive(Debug)]
pub struct MockStreamCapturer {
    frames: RwLock<std::collections::VecDeque<StreamFrame>>,
    capabilities: StreamCapabilities,
}

impl MockStreamCapturer {
    /// Creates a new mock stream yielding `frames` in FIFO order.
    #[must_use]
    pub fn new(frames: impl IntoIterator<Item = StreamFrame>) -> Self {
        Self {
            frames: RwLock::new(frames.into_iter().collect()),
            capabilities: StreamCapabilities {
                active_backend: "mock_stream".into(),
                supports_hdr: true,
                supports_move_rects: true,
                supports_dirty_rects: true,
                supports_zero_copy: true,
                supports_explicit_sync: true,
            },
        }
    }
}

#[async_trait]
impl StreamCapturer for MockStreamCapturer {
    fn stream_capabilities(&self) -> StreamCapabilities {
        self.capabilities.clone()
    }

    async fn next_frame(&self, _timeout_ms: u64) -> Result<Option<StreamFrame>> {
        Ok(self.frames.write().pop_front())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_backend_supports_hidpi_capture_and_silent_a11y_fill() {
        let backend = MockPlatformBackend::new();
        let monitors = backend.monitors().list_monitors().await.unwrap();
        assert_eq!(monitors.len(), 2);
        assert_eq!(monitors[1].dpi_scale, 1.5);
        assert!(monitors[1].logical_bounds.x < 0.0);

        let frame = PlatformBackend::capture(&backend)
            .capture(CaptureTarget::Window {
                window_id: "win-2".into(),
            })
            .await
            .unwrap();
        assert_eq!(frame.transform.monitor_dpi_scale, 1.5);
        assert_ne!(frame.sha256, "");

        let walk = backend
            .a11y()
            .walk_tree(Some("win-1"), &A11yWalkOptions::default())
            .await
            .unwrap();
        assert_eq!(walk.node_count, 4);

        let user_node = &walk.root.children[0];
        let handle = user_node.native_handle.as_ref().unwrap();
        let fp = ElementFingerprint {
            expected_name: "Username".into(),
            expected_role: A11yRole::TextInput,
            pid: Some(1001),
        };
        backend
            .a11y()
            .invoke_node(handle, &fp, A11yAction::SetValue("abdullah".into()))
            .await
            .unwrap();

        let updated = backend
            .a11y()
            .walk_tree(Some("win-1"), &A11yWalkOptions::default())
            .await
            .unwrap();
        assert_eq!(updated.root.children[0].value.as_deref(), Some("abdullah"));

        // Allowlist enforcement
        assert!(
            backend
                .launcher()
                .launch_app("/bin/sh", 1000)
                .await
                .is_err()
        );
        assert!(
            backend
                .launcher()
                .launch_app("org.gnome.Calculator", 1000)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn mock_stream_capturer_emits_deterministic_frames() {
        use shellmind_core::{AlphaMode, ColorSpace, FrameMeta, PixelBuffer, PixelFormat};

        let meta = FrameMeta {
            width: 8,
            height: 8,
            stride_bytes: 32,
            pixel_format: PixelFormat::Rgba8Unorm,
            color_space: ColorSpace::Srgb,
            alpha_mode: AlphaMode::Opaque,
            color_space_verified: true,
            presentation_ns: 100,
            present_is_synthetic: false,
            rotation_deg: 0,
            dpi_scale_x: 1000,
            dpi_scale_y: 1000,
            frame_epoch: 1,
            compression_suspect: false,
        };
        let buf = PixelBuffer::new(meta, std::sync::Arc::from(vec![0u8; 8 * 8 * 4])).unwrap();
        let frame = StreamFrame {
            buffer: buf,
            move_rects: vec![],
            dirty_rects: vec![PhysicalRect::new(0, 0, 4, 4)],
        };
        let stream = MockStreamCapturer::new(vec![frame]);
        assert!(stream.stream_capabilities().supports_dirty_rects);
        assert!(stream.next_frame(100).await.unwrap().is_some());
        assert!(stream.next_frame(100).await.unwrap().is_none());
    }
}
