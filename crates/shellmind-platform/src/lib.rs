//! OS-agnostic async [`PlatformBackend`] trait contract implemented identically
//! by Linux, Windows, macOS, and the deterministic [`MockPlatformBackend`].

pub mod mock;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{
    A11yNode, AppInfo, CapturedFrame, DoctorReport, ElementFingerprint, LogicalPoint, LogicalRect,
    MonitorInfo, NativeHandle, OcrBlock, PhysicalPoint, PhysicalRect, PixelBuffer, Result,
    WindowInfo,
};

pub use mock::{MockPlatformBackend, MockStreamCapturer};

/// Structured capability advertisement returned by each platform backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlatformCapabilities {
    pub os: String,
    pub display_server: String,
    pub zero_copy_capture: bool,
    pub occluded_window_capture: bool,
    pub background_a11y_invoke: bool,
    pub native_ocr: bool,
    pub native_ocr_languages: Vec<String>,
    pub unicode_input: bool,
    pub clipboard_image: bool,
}

/// Target selector for screen or window capture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTarget {
    FullDesktop,
    Monitor { monitor_id: String },
    Window { window_id: String },
    Region { rect: LogicalRect },
}

/// Options bounding an accessibility tree walk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct A11yWalkOptions {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub deadline_ms: u64,
    pub per_call_timeout_ms: u64,
}

impl Default for A11yWalkOptions {
    fn default() -> Self {
        Self {
            max_depth: 12,
            max_nodes: 500,
            deadline_ms: 2500,
            per_call_timeout_ms: 500,
        }
    }
}

/// Result of an accessibility tree walk, including partial-walk metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct A11yWalkResult {
    pub root: A11yNode,
    pub node_count: usize,
    pub truncated: bool,
    pub timed_out: bool,
}

/// Semantic native accessibility action executed without moving the physical cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum A11yAction {
    Press,
    Toggle,
    Select,
    Expand,
    Collapse,
    Focus,
    SetValue(String),
    ScrollIntoView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClickKind {
    Single,
    Double,
    Triple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    /// Cross-OS primary modifier: `Cmd` on macOS, `Ctrl` on Linux/Windows.
    Mod,
    Ctrl,
    Shift,
    Alt,
    Super,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeyChord {
    #[serde(default)]
    pub modifiers: Vec<Modifier>,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipboardContent {
    Text {
        text: String,
    },
    ImagePng {
        width: u32,
        height: u32,
        png_base64: String,
    },
    /// The OS reports a password-manager concealment marker on the clipboard
    /// (`org.nspasteboard.ConcealedType` / `TransientType`, Windows
    /// `ExcludeClipboardContentFromMonitorProcessing`, Linux `x-kde-passwordManagerHint`).
    /// Contents are never readable by this process.
    Concealed,
    Empty,
}

#[async_trait]
pub trait MonitorProvider: Send + Sync {
    async fn list_monitors(&self) -> Result<Vec<MonitorInfo>>;
}

#[async_trait]
pub trait WindowManager: Send + Sync {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>>;
    async fn focused_window(&self) -> Result<Option<WindowInfo>>;
    async fn activate_window(&self, window_id: &str) -> Result<()>;
    async fn move_window(&self, window_id: &str, x: f64, y: f64) -> Result<()>;
    async fn resize_window(&self, window_id: &str, width: f64, height: f64) -> Result<()>;
    async fn close_window(&self, window_id: &str) -> Result<()>;
}

#[async_trait]
pub trait ScreenCapturer: Send + Sync {
    async fn capture(&self, target: CaptureTarget) -> Result<CapturedFrame>;
}

/// Capabilities advertised by an optional zero-copy [`StreamCapturer`] backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StreamCapabilities {
    pub active_backend: String,
    pub supports_hdr: bool,
    pub supports_move_rects: bool,
    pub supports_dirty_rects: bool,
    pub supports_zero_copy: bool,
    pub supports_explicit_sync: bool,
}

/// Hardware-reported copied-region delta (always applied strictly before `dirty_rects`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct MoveRect {
    pub src_point: PhysicalPoint,
    pub dst_rect: PhysicalRect,
}

/// Single streamed zero-copy frame paired with hardware delta rects and timestamps.
#[derive(Debug, Clone)]
pub struct StreamFrame {
    pub buffer: PixelBuffer,
    pub move_rects: Vec<MoveRect>,
    pub dirty_rects: Vec<PhysicalRect>,
}

/// Optional continuous stream capture interface alongside single-shot [`ScreenCapturer`].
#[async_trait]
pub trait StreamCapturer: Send + Sync {
    fn stream_capabilities(&self) -> StreamCapabilities;
    async fn next_frame(&self, timeout_ms: u64) -> Result<Option<StreamFrame>>;
}

#[async_trait]
pub trait AccessibilityProvider: Send + Sync {
    async fn walk_tree(
        &self,
        window_id: Option<&str>,
        options: &A11yWalkOptions,
    ) -> Result<A11yWalkResult>;

    async fn invoke_node(
        &self,
        handle: &NativeHandle,
        fingerprint: &ElementFingerprint,
        action: A11yAction,
    ) -> Result<()>;
}

#[async_trait]
pub trait InputInjector: Send + Sync {
    async fn click(
        &self,
        point: LogicalPoint,
        button: MouseButton,
        kind: ClickKind,
        modifiers: &[Modifier],
    ) -> Result<()>;

    async fn move_cursor(&self, point: LogicalPoint) -> Result<()>;

    async fn drag(
        &self,
        from: LogicalPoint,
        to: LogicalPoint,
        button: MouseButton,
        duration_ms: u64,
    ) -> Result<()>;

    async fn scroll(&self, point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()>;

    async fn type_text(&self, text: &str) -> Result<()>;

    async fn press_key(&self, chord: &KeyChord) -> Result<()>;
}

#[async_trait]
pub trait AppLauncher: Send + Sync {
    async fn list_apps(&self) -> Result<Vec<AppInfo>>;
    async fn launch_app(&self, app_id: &str, timeout_ms: u64) -> Result<WindowInfo>;
}

#[async_trait]
pub trait ClipboardProvider: Send + Sync {
    async fn read(&self, max_bytes: usize) -> Result<ClipboardContent>;
    async fn write_text(&self, text: &str) -> Result<()>;
}

#[async_trait]
pub trait NativeOcrEngine: Send + Sync {
    fn engine_name(&self) -> &str;
    fn supported_languages(&self) -> Vec<String>;
    async fn recognize(&self, frame: &CapturedFrame, languages: &[String])
    -> Result<Vec<OcrBlock>>;
}

/// Top-level unified platform backend implemented by each OS crate.
#[async_trait]
pub trait PlatformBackend: Send + Sync {
    fn capabilities(&self) -> PlatformCapabilities;
    fn monitors(&self) -> &dyn MonitorProvider;
    fn windows(&self) -> &dyn WindowManager;
    fn capture(&self) -> &dyn ScreenCapturer;
    fn a11y(&self) -> &dyn AccessibilityProvider;
    fn input(&self) -> &dyn InputInjector;
    fn launcher(&self) -> &dyn AppLauncher;
    fn clipboard(&self) -> &dyn ClipboardProvider;
    fn native_ocr(&self) -> Option<&dyn NativeOcrEngine>;
    async fn doctor(&self) -> DoctorReport;
}
