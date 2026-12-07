use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shellmind_core::{A11yRole, CompactFormat, ImageFormat, LogicalRect, OcrEngineKind};
use shellmind_platform::{ClickKind, Modifier, MouseButton};

/// MCP tool descriptor emitted by `tools/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

fn schema_value<T: JsonSchema>() -> Value {
    serde_json::to_value(schema_for!(T)).unwrap_or_else(|_| serde_json::json!({ "type": "object" }))
}

// ============================================================================
// Category A: High-Level Agent Observation & Grounding
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ObserveUiArgs {
    /// Optional target window_id (defaults to focused window / desktop).
    pub window_id: Option<String>,
    /// Raise/focus the target window before pixel capture when it is minimized or occluded on a
    /// compositor without occluded-window capture (default: fail closed with `WINDOW_OCCLUDED`).
    #[serde(default)]
    pub auto_focus: bool,
    /// Include OCR fusion over captured RAM frame.
    #[serde(default)]
    pub include_ocr: bool,
    /// OCR language codes (e.g. `["eng", "ben"]`).
    #[serde(default)]
    pub languages: Vec<String>,
    /// OCR engine tier (`auto`, `native`, `onnx`, `tesseract`).
    #[serde(default)]
    pub ocr_engine: OcrEngineKind,
    /// Compact output format (`yaml` or `json`).
    #[serde(default)]
    pub format: CompactFormat,
    /// Optional previous snapshot_id to attach a structural UI delta diff.
    pub diff_since_snapshot_id: Option<String>,
    /// Include Set-of-Mark annotated preview image.
    #[serde(default)]
    pub include_som_image: bool,
    /// Optional max elements cap.
    pub max_nodes: Option<usize>,
    /// Include full structured `elements` array alongside compact YAML/JSON (default: `true`,
    /// capped by `max_nodes` and `SafetyPolicy::max_output_bytes`).
    #[serde(default = "default_true")]
    pub include_elements: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct QueryUiArgs {
    pub window_id: Option<String>,
    pub role: Option<A11yRole>,
    pub name_contains: Option<String>,
    pub text_contains: Option<String>,
    pub focused_only: Option<bool>,
    pub visible_only: Option<bool>,
    pub app_id: Option<String>,
    /// Run OCR fusion in addition to A11y tree walk (useful for canvas/terminal UIs).
    #[serde(default)]
    pub include_ocr: bool,
    /// OCR language codes when `include_ocr` is enabled.
    #[serde(default)]
    pub languages: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct WaitForArgs {
    /// Condition kind: `text_appears`, `text_disappears`, `element_appears`, `window_opens`, `screen_changes`.
    pub condition: String,
    /// Target text, element name, or window title substring.
    pub target: Option<String>,
    pub window_id: Option<String>,
    #[serde(default = "default_wait_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
    /// Enable OCR fusion during `text_appears`/`text_disappears` polling.
    #[serde(default)]
    pub include_ocr: bool,
    /// OCR languages when `include_ocr` is enabled.
    #[serde(default)]
    pub languages: Vec<String>,
}

const fn default_wait_timeout_ms() -> u64 {
    5000
}

const fn default_poll_interval_ms() -> u64 {
    150
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetUiDiffArgs {
    pub from_snapshot_id: String,
    pub to_snapshot_id: Option<String>,
}

// ============================================================================
// Category B: Semantic & Background Actions
// ============================================================================

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ActArgs {
    /// Element ref from `observe_ui` (e.g. `@e3`).
    #[serde(rename = "ref")]
    pub element_ref: String,
    /// Action: `click`, `double_click`, `right_click`, `press`, `toggle`, `select`, `expand`, `collapse`, `focus`, `hover`, `scroll_into_view`.
    pub action: String,
    pub snapshot_id: Option<String>,
    /// Prefer silent background A11y invocation (zero cursor hijack).
    #[serde(default = "default_true")]
    pub background: bool,
    /// Capture post-action snapshot & return diff.
    #[serde(default)]
    pub verify: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct FillArgs {
    #[serde(rename = "ref")]
    pub element_ref: String,
    pub text: String,
    pub snapshot_id: Option<String>,
    #[serde(default = "default_true")]
    pub background: bool,
    #[serde(default)]
    pub verify: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BatchStep {
    /// Tool name (`act`, `fill`, `click`, `type_text`, `press_key`, `wait_for`).
    pub tool: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BatchActionsArgs {
    pub steps: Vec<BatchStep>,
    #[serde(default = "default_true")]
    pub abort_on_error: bool,
}

// ============================================================================
// Category C: Deterministic Vision, OCR & SVG Inspection
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ScreenshotAndOcrArgs {
    pub window_id: Option<String>,
    pub monitor_id: Option<String>,
    pub region: Option<LogicalRect>,
    /// Raise/focus the target window before capture when it is minimized or occluded on a
    /// compositor without occluded-window capture (default: fail closed with `WINDOW_OCCLUDED`).
    #[serde(default)]
    pub auto_focus: bool,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub ocr_engine: OcrEngineKind,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct InspectImageOcrArgs {
    pub file_path: Option<String>,
    #[serde(default)]
    pub file_paths: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub ocr_engine: OcrEngineKind,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct FindTextInImageArgs {
    pub file_path: String,
    pub query: String,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct InspectSvgArgs {
    pub file_path: String,
    #[serde(default)]
    pub include_shapes: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ScreenshotArgs {
    pub window_id: Option<String>,
    pub monitor_id: Option<String>,
    pub region: Option<LogicalRect>,
    /// Raise/focus the target window before capture when it is minimized or occluded on a
    /// compositor without occluded-window capture (default: fail closed with `WINDOW_OCCLUDED`).
    #[serde(default)]
    pub auto_focus: bool,
    #[serde(default)]
    pub format: ImageFormat,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct EnsureLanguageArgs {
    /// Single language code or `+`-separated combo (`"ben"`, `"ben+eng"`, `"jpn"`, `"list"`, `"all"`).
    /// Compatible with legacy Gate 0 calls.
    #[serde(default)]
    pub language: Option<String>,
    /// List of ISO-639-2 language codes (e.g. `["ben"]` or `["hin", "eng"]`).
    #[serde(default)]
    pub languages: Vec<String>,
    /// Only list installed and currently active OCR languages without downloading.
    #[serde(default)]
    pub list_only: bool,
    /// Automatically activate provisioned secondary language(s) alongside English (`eng`) for
    /// subsequent OCR calls (default: `true`, capped at <= 3 active languages).
    #[serde(default = "default_true")]
    pub set_active: bool,
}

impl Default for EnsureLanguageArgs {
    fn default() -> Self {
        Self {
            language: None,
            languages: Vec::new(),
            list_only: false,
            set_active: true,
        }
    }
}

// ============================================================================
// Category D: Window, Monitor & Application Lifecycle
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct EmptyArgs {}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct WindowIdArgs {
    pub window_id: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct LaunchAppArgs {
    pub app_id: String,
    #[serde(default = "default_wait_timeout_ms")]
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct MoveWindowArgs {
    pub window_id: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ResizeWindowArgs {
    pub window_id: String,
    pub width: f64,
    pub height: f64,
}

// ============================================================================
// Category E: Low-Level Hardware Input
// ============================================================================

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ClickArgs {
    pub x: Option<f64>,
    pub y: Option<f64>,
    #[serde(rename = "ref")]
    pub element_ref: Option<String>,
    #[serde(default = "default_mouse_left")]
    pub button: MouseButton,
    #[serde(default = "default_click_single")]
    pub kind: ClickKind,
    #[serde(default)]
    pub modifiers: Vec<Modifier>,
}

const fn default_mouse_left() -> MouseButton {
    MouseButton::Left
}

const fn default_click_single() -> ClickKind {
    ClickKind::Single
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct DragArgs {
    pub from_x: f64,
    pub from_y: f64,
    pub to_x: f64,
    pub to_y: f64,
    #[serde(default = "default_mouse_left")]
    pub button: MouseButton,
    #[serde(default = "default_drag_ms")]
    pub duration_ms: u64,
}

const fn default_drag_ms() -> u64 {
    250
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ScrollArgs {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub delta_x: f64,
    #[serde(default)]
    pub delta_y: f64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TypeTextArgs {
    pub text: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PressKeyArgs {
    #[serde(default)]
    pub modifiers: Vec<Modifier>,
    pub key: String,
}

// ============================================================================
// Category F: Clipboard & Deep Accessibility Introspection
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ClipboardReadArgs {
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ClipboardWriteArgs {
    pub text: String,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DeepA11yTreeArgs {
    pub window_id: Option<String>,
    pub max_depth: Option<usize>,
    pub max_nodes: Option<usize>,
    pub deadline_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct A11yInvokeNodeArgs {
    pub handle_id: String,
    pub pid: u32,
    pub expect_name: String,
    pub expect_role: A11yRole,
    /// Action: `press`, `toggle`, `select`, `expand`, `collapse`, `focus`, `set_value`, `scroll_into_view`.
    pub action: String,
    pub value: Option<String>,
}

/// Returns all 32 canonical MCP tool definitions with compile-time `schemars` schemas.
pub fn all_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        // Category A (4)
        ToolDefinition {
            name: "observe_ui".into(),
            description: "Capture window/desktop in RAM + walk native A11y tree + optional OCR fusion, returning compact @e1..@eN refs and optional UI diff.".into(),
            input_schema: schema_value::<ObserveUiArgs>(),
        },
        ToolDefinition {
            name: "query_ui".into(),
            description: "Semantic selector query across live UI returning matching @eN refs.".into(),
            input_schema: schema_value::<QueryUiArgs>(),
        },
        ToolDefinition {
            name: "wait_for".into(),
            description: "Adaptive waiter for text, element, window, or screen changes.".into(),
            input_schema: schema_value::<WaitForArgs>(),
        },
        ToolDefinition {
            name: "get_ui_diff".into(),
            description: "Compute structural and textual delta between two UI snapshots.".into(),
            input_schema: schema_value::<GetUiDiffArgs>(),
        },
        // Category B (3)
        ToolDefinition {
            name: "act".into(),
            description: "Unified semantic action on an @eN ref (prefers silent background A11y invoke before hardware input).".into(),
            input_schema: schema_value::<ActArgs>(),
        },
        ToolDefinition {
            name: "fill".into(),
            description: "Set text into an input @eN ref with password masking and optional post-action verification.".into(),
            input_schema: schema_value::<FillArgs>(),
        },
        ToolDefinition {
            name: "batch_actions".into(),
            description: "Execute a deterministic multi-step action sequence in one MCP roundtrip.".into(),
            input_schema: schema_value::<BatchActionsArgs>(),
        },
        // Category C (6)
        ToolDefinition {
            name: "screenshot_and_ocr".into(),
            description: "Capture RAM frame and run script-aware hybrid OCR with canonical logical bounding boxes.".into(),
            input_schema: schema_value::<ScreenshotAndOcrArgs>(),
        },
        ToolDefinition {
            name: "inspect_image_ocr".into(),
            description: "Run OCR and UI box detection on one or more local image files.".into(),
            input_schema: schema_value::<InspectImageOcrArgs>(),
        },
        ToolDefinition {
            name: "find_text_in_image".into(),
            description: "Locate exact word-span bounding boxes and centers for target substrings in an image.".into(),
            input_schema: schema_value::<FindTextInImageArgs>(),
        },
        ToolDefinition {
            name: "inspect_svg".into(),
            description: "Parse SVG with roxmltree+kurbo returning viewBox-mapped text and shape bounding boxes.".into(),
            input_schema: schema_value::<InspectSvgArgs>(),
        },
        ToolDefinition {
            name: "screenshot".into(),
            description: "Capture desktop, monitor, window, or region in RAM as PNG/JPEG/WebP.".into(),
            input_schema: schema_value::<ScreenshotArgs>(),
        },
        ToolDefinition {
            name: "ensure_language".into(),
            description: "Gate 0 language manager: English (eng) is default; list, download (124+ languages), and auto-activate secondary OCR languages (e.g. 'ben', 'hin', 'jpn', 'all') with zero daemon restart.".into(),
            input_schema: schema_value::<EnsureLanguageArgs>(),
        },
        // Category D (9)
        ToolDefinition {
            name: "list_monitors".into(),
            description: "List connected monitors with logical bounds, physical pixels, and DPI scale.".into(),
            input_schema: schema_value::<EmptyArgs>(),
        },
        ToolDefinition {
            name: "list_windows".into(),
            description: "List visible windows with canonical window_id, pid, app_id, title, and logical bounds.".into(),
            input_schema: schema_value::<EmptyArgs>(),
        },
        ToolDefinition {
            name: "focused_window".into(),
            description: "Return metadata for the currently focused window.".into(),
            input_schema: schema_value::<EmptyArgs>(),
        },
        ToolDefinition {
            name: "list_apps".into(),
            description: "List running GUI applications and allowlisted launchable apps.".into(),
            input_schema: schema_value::<EmptyArgs>(),
        },
        ToolDefinition {
            name: "launch_app".into(),
            description: "Launch an allowlisted installed application and wait for its new window.".into(),
            input_schema: schema_value::<LaunchAppArgs>(),
        },
        ToolDefinition {
            name: "activate_window".into(),
            description: "Focus and unminimize a target window.".into(),
            input_schema: schema_value::<WindowIdArgs>(),
        },
        ToolDefinition {
            name: "move_window".into(),
            description: "Move a window to validated logical coordinates.".into(),
            input_schema: schema_value::<MoveWindowArgs>(),
        },
        ToolDefinition {
            name: "resize_window".into(),
            description: "Resize a window in validated logical dimensions.".into(),
            input_schema: schema_value::<ResizeWindowArgs>(),
        },
        ToolDefinition {
            name: "close_window".into(),
            description: "Gracefully close a target window (enforcing safety policy).".into(),
            input_schema: schema_value::<WindowIdArgs>(),
        },
        // Category E (5)
        ToolDefinition {
            name: "click".into(),
            description: "Hardware mouse click at logical (x, y) or @eN ref.".into(),
            input_schema: schema_value::<ClickArgs>(),
        },
        ToolDefinition {
            name: "drag".into(),
            description: "Interpolated mouse drag between two logical points.".into(),
            input_schema: schema_value::<DragArgs>(),
        },
        ToolDefinition {
            name: "scroll".into(),
            description: "Horizontal/vertical scroll at logical coordinates.".into(),
            input_schema: schema_value::<ScrollArgs>(),
        },
        ToolDefinition {
            name: "type_text".into(),
            description: "Lossless Unicode text typing (English, Bengali, CJK, Emoji).".into(),
            input_schema: schema_value::<TypeTextArgs>(),
        },
        ToolDefinition {
            name: "press_key".into(),
            description: "Send normalized cross-OS key chords (Mod+ maps to Cmd on macOS, Ctrl on Linux/Windows).".into(),
            input_schema: schema_value::<PressKeyArgs>(),
        },
        // Category F (4)
        ToolDefinition {
            name: "clipboard_read".into(),
            description: "Read clipboard text or image metadata with size cap.".into(),
            input_schema: schema_value::<ClipboardReadArgs>(),
        },
        ToolDefinition {
            name: "clipboard_write".into(),
            description: "Write text to the OS clipboard.".into(),
            input_schema: schema_value::<ClipboardWriteArgs>(),
        },
        ToolDefinition {
            name: "deep_a11y_tree".into(),
            description: "Bounded native accessibility tree walk (AT-SPI2 / Win32 UIA / macOS AX).".into(),
            input_schema: schema_value::<DeepA11yTreeArgs>(),
        },
        ToolDefinition {
            name: "a11y_invoke_node".into(),
            description: "Invoke a native accessibility node directly with stale-node fingerprint verification.".into(),
            input_schema: schema_value::<A11yInvokeNodeArgs>(),
        },
        // Category G (1)
        ToolDefinition {
            name: "doctor".into(),
            description: "Run live OS/compositor, permission, capture, OCR, and DPI self-diagnostics.".into(),
            input_schema: schema_value::<EmptyArgs>(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_32_tools_have_non_empty_typed_schemas() {
        let tools = all_tool_definitions();
        assert_eq!(tools.len(), 32);
        for tool in &tools {
            assert_ne!(tool.name, "");
            assert_ne!(tool.description, "");
            assert!(
                tool.input_schema.get("type").is_some(),
                "tool {} missing JSON schema type",
                tool.name
            );
        }
    }
}
