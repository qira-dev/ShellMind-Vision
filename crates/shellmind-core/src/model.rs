use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coords::{CaptureTransform, LogicalPoint, LogicalRect, PhysicalRect, WindowRect};

/// Namespace identifying where a `window_id` originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IdSpace {
    NativeWm,
    Atspi,
    Uia,
    Ax,
    Mock,
}

/// Cross-platform window metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WindowInfo {
    /// Canonical window identifier (opaque string, e.g., X11 XID, HWND hex, CGWindowID).
    pub window_id: String,
    pub id_space: IdSpace,
    pub pid: u32,
    pub app_id: String,
    pub title: String,
    pub focused: bool,
    pub minimized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_id: Option<String>,
    pub bounds: LogicalRect,
}

/// Running or launchable desktop application entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppInfo {
    pub app_id: String,
    pub name: String,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
}

/// Normalized cross-OS accessibility role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum A11yRole {
    Window,
    Application,
    Panel,
    Button,
    TextInput,
    PasswordInput,
    CheckBox,
    RadioButton,
    ComboBox,
    MenuItem,
    Menu,
    Tab,
    TabList,
    Link,
    Label,
    Heading,
    List,
    ListItem,
    Tree,
    TreeItem,
    Table,
    Cell,
    ScrollBar,
    Slider,
    Image,
    Document,
    Toolbar,
    Dialog,
    Alert,
    Unknown,
}

impl A11yRole {
    /// Returns true if this role typically accepts direct user interaction.
    pub const fn is_interactive(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::TextInput
                | Self::PasswordInput
                | Self::CheckBox
                | Self::RadioButton
                | Self::ComboBox
                | Self::MenuItem
                | Self::Tab
                | Self::Link
                | Self::ListItem
                | Self::TreeItem
                | Self::Slider
        )
    }

    /// Returns true if this role represents a structural layout container rather than a leaf control.
    pub const fn is_container(self) -> bool {
        matches!(
            self,
            Self::Window
                | Self::Application
                | Self::Panel
                | Self::Document
                | Self::Toolbar
                | Self::TabList
                | Self::List
                | Self::Table
                | Self::Tree
                | Self::Dialog
                | Self::Menu
                | Self::Unknown
        )
    }
}

/// Normalized accessibility states.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct A11yState {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub expanded: Option<bool>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub password: bool,
}

/// Native OS handle allowing silent background invocation without cursor hijacking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NativeHandle {
    pub id_space: IdSpace,
    pub handle_id: String,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_actions: Vec<String>,
}

/// Node in an OS accessibility tree (AT-SPI2 / Win32 UIA / macOS AX).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct A11yNode {
    pub uid: String,
    pub role: A11yRole,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub states: A11yState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<LogicalRect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_handle: Option<NativeHandle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Self>,
}

/// OCR engine tier selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OcrEngineKind {
    #[default]
    Auto,
    Native,
    Onnx,
    Tesseract,
    Mock,
}

/// Word-level OCR detection with canonical logical & physical coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrWord {
    pub text: String,
    pub text_raw: String,
    pub confidence: f32,
    pub logical_bbox: LogicalRect,
    pub image_bbox: PhysicalRect,
}

/// Line or block-level OCR detection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrBlock {
    pub text: String,
    pub text_raw: String,
    pub confidence: f32,
    pub logical_bbox: LogicalRect,
    pub image_bbox: PhysicalRect,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<OcrWord>,
}

/// Visually detected UI component or icon box (contour or ONNX detector).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VisualBox {
    pub label: String,
    pub confidence: f32,
    pub logical_bbox: LogicalRect,
    pub image_bbox: PhysicalRect,
}

/// Provenance of a fused `UiElement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElementSource {
    A11yAndOcr,
    A11y,
    Ocr,
    VisualIcon,
}

/// Unified actionable element in a semantic UI snapshot (referenced as `@e1`, `@e2`, ...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiElement {
    /// Short monotonic ref (e.g. `@e1`).
    pub ref_id: String,
    pub source: ElementSource,
    pub role: A11yRole,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub states: A11yState,
    pub logical_bbox: LogicalRect,
    pub logical_center: LogicalPoint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_bbox: Option<WindowRect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_bbox: Option<PhysicalRect>,
    pub confidence: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_handle: Option<NativeHandle>,
}

/// Complete fused observation snapshot of a window or desktop region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiSnapshot {
    pub snapshot_id: String,
    pub captured_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowInfo>,
    pub transform: CaptureTransform,
    pub elements: Vec<UiElement>,
    pub ocr_blocks: Vec<OcrBlock>,
    /// Optional SHA-256 digest of the captured pixel buffer for pure-visual change detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_sha256: Option<String>,
    pub truncated: bool,
    pub timed_out: bool,
    /// True when the target is an Electron/Chromium app whose accessibility tree is still
    /// warming up after a cold start (the single bounded adaptive retry was exhausted and the
    /// tree remained near-empty).
    #[serde(default, skip_serializing_if = "is_false")]
    pub a11y_warming: bool,
}

/// Serde helper: omits boolean fields that are `false` from serialized snapshots.
#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(b: &bool) -> bool {
    !*b
}

/// Output encoding format for compact agent snapshots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompactFormat {
    #[default]
    Yaml,
    Json,
}

/// Token-budgeted representation of a `UiSnapshot` optimized for LLM context windows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CompactSnapshot {
    pub snapshot_id: String,
    pub total_elements: usize,
    pub included_elements: usize,
    pub truncated: bool,
    pub format: CompactFormat,
    pub body: String,
}

impl UiSnapshot {
    /// Produces a token-budgeted YAML or JSON summary prioritizing viewport-visible interactive elements.
    pub fn to_compact(
        &self,
        format: CompactFormat,
        max_nodes: usize,
        max_output_bytes: usize,
    ) -> CompactSnapshot {
        let viewport = self.transform.logical_bounds();

        // Score elements: viewport-visible interactive elements first, then visible labeled, then others.
        let mut indices: Vec<usize> = (0..self.elements.len()).collect();
        indices.sort_by_key(|&idx| {
            let el = &self.elements[idx];
            let in_view = viewport.intersection(el.logical_bbox).is_some();
            let interactive = el.role.is_interactive();
            let priority = match (in_view, interactive, el.states.focused) {
                (true, true, true) => 0_u8,
                (true, true, false) => 1_u8,
                (true, false, _) => 2_u8,
                (false, true, _) => 3_u8,
                (false, false, _) => 4_u8,
            };
            (priority, idx)
        });

        let limit = max_nodes.min(indices.len());
        let mut selected: Vec<&UiElement> = indices[..limit]
            .iter()
            .map(|&idx| &self.elements[idx])
            .collect();
        let mut truncated = self.truncated || selected.len() < self.elements.len();

        let serialize_subset = |items: &[&UiElement]| -> String {
            #[derive(Serialize)]
            struct CompactEntry<'a> {
                r: &'a str,
                role: A11yRole,
                name: &'a str,
                #[serde(skip_serializing_if = "Option::is_none")]
                val: Option<&'a str>,
                #[serde(skip_serializing_if = "is_false")]
                focused: bool,
                xy: [i64; 2],
            }

            let entries: Vec<CompactEntry<'_>> = items
                .iter()
                .map(|el| CompactEntry {
                    r: &el.ref_id,
                    role: el.role,
                    name: &el.name,
                    val: el.value.as_deref(),
                    focused: el.states.focused,
                    xy: [
                        el.logical_center.x.round() as i64,
                        el.logical_center.y.round() as i64,
                    ],
                })
                .collect();

            match format {
                CompactFormat::Yaml => {
                    serde_yaml::to_string(&entries).unwrap_or_else(|_| "[]\n".into())
                }
                CompactFormat::Json => {
                    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into())
                }
            }
        };

        let mut body = serialize_subset(&selected);
        while body.len() > max_output_bytes && !selected.is_empty() {
            let next_len = selected.len() / 2;
            selected.truncate(next_len);
            truncated = true;
            body = serialize_subset(&selected);
        }

        CompactSnapshot {
            snapshot_id: self.snapshot_id.clone(),
            total_elements: self.elements.len(),
            included_elements: selected.len(),
            truncated,
            format,
            body,
        }
    }
}

/// Supported image encoding formats for screenshots and inspection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
}

/// In-memory captured frame (100% RAM, zero disk writes).
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    /// Raw RGBA8 pixel buffer (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    pub transform: CaptureTransform,
    pub captured_at: DateTime<Utc>,
    pub sha256: String,
}

/// Health status of a single diagnostic check in `doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DoctorReport {
    pub ok: bool,
    pub os: String,
    pub arch: String,
    pub backend: String,
    pub checks: Vec<DoctorCheck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_snapshot_enforces_byte_and_node_budget() {
        let mut elements = Vec::new();
        for i in 0..50 {
            elements.push(UiElement {
                ref_id: format!("@e{}", i + 1),
                source: ElementSource::A11y,
                role: if i % 5 == 0 {
                    A11yRole::Button
                } else {
                    A11yRole::Label
                },
                name: format!("Element number {i} with descriptive text"),
                value: None,
                states: A11yState {
                    enabled: true,
                    visible: true,
                    focused: i == 10,
                    ..Default::default()
                },
                logical_bbox: LogicalRect::new(10.0, f64::from(i) * 20.0, 200.0, 18.0),
                logical_center: LogicalPoint::new(110.0, f64::from(i) * 20.0 + 9.0),
                window_bbox: None,
                image_bbox: None,
                confidence: 1.0,
                native_handle: None,
            });
        }

        let snap = UiSnapshot {
            snapshot_id: "snap-1".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(1920, 1080),
            elements,
            ocr_blocks: vec![],
            frame_sha256: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
        };

        let compact = snap.to_compact(CompactFormat::Yaml, 20, 512);
        assert!(compact.truncated);
        assert!(compact.body.len() <= 512);
        assert!(compact.included_elements <= 20);
        // Focused button (@e11) must be prioritized first!
        assert!(compact.body.contains("@e11"));
    }
}
