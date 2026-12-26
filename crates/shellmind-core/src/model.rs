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

/// Coarse luma thumbnail (at most 160x90 = 14.4 KB) used for lightweight visual pixel diffs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameThumbnail {
    pub width: u32,
    pub height: u32,
    /// Row-major luma samples (`width * height` bytes).
    pub luma: Vec<u8>,
}

impl FrameThumbnail {
    pub const MAX_WIDTH: u32 = 160;
    pub const MAX_HEIGHT: u32 = 90;

    /// Box-downsamples a raw RGBA8 frame to at most [`Self::MAX_WIDTH`]x[`Self::MAX_HEIGHT`]
    /// luma samples. Returns `None` for empty or malformed buffers.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if rgba.len() < expected {
            return None;
        }
        let scale = (f64::from(width) / f64::from(Self::MAX_WIDTH))
            .max(f64::from(height) / f64::from(Self::MAX_HEIGHT))
            .max(1.0);
        let tw = ((f64::from(width) / scale).round() as u32).clamp(1, Self::MAX_WIDTH);
        let th = ((f64::from(height) / scale).round() as u32).clamp(1, Self::MAX_HEIGHT);
        let mut luma = Vec::with_capacity((tw as usize) * (th as usize));
        let (src_w, src_h) = (width as usize, height as usize);
        for ty in 0..th as usize {
            let y0 = ty * src_h / th as usize;
            let y1 = (((ty + 1) * src_h / th as usize).max(y0 + 1)).min(src_h);
            for tx in 0..tw as usize {
                let x0 = tx * src_w / tw as usize;
                let x1 = (((tx + 1) * src_w / tw as usize).max(x0 + 1)).min(src_w);
                let mut sum = 0_u64;
                let mut count = 0_u64;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let idx = (y * src_w + x) * 4;
                        let r = u64::from(rgba[idx]);
                        let g = u64::from(rgba[idx + 1]);
                        let b = u64::from(rgba[idx + 2]);
                        sum += (2126 * r + 7152 * g + 722 * b) / 10_000;
                        count += 1;
                    }
                }
                luma.push((sum / count.max(1)) as u8);
            }
        }
        Some(Self {
            width: tw,
            height: th,
            luma,
        })
    }

    /// Mean luma of one cell in a `cols`x`rows` grid over this thumbnail.
    pub fn cell_mean(&self, cell_x: u32, cell_y: u32, cols: u32, rows: u32) -> Option<f64> {
        if cols == 0 || rows == 0 || self.width == 0 || self.height == 0 {
            return None;
        }
        let x0 = (u64::from(cell_x) * u64::from(self.width) / u64::from(cols)) as usize;
        let x1 = (((u64::from(cell_x + 1) * u64::from(self.width) / u64::from(cols)) as usize)
            .max(x0 + 1))
        .min(self.width as usize);
        let y0 = (u64::from(cell_y) * u64::from(self.height) / u64::from(rows)) as usize;
        let y1 = (((u64::from(cell_y + 1) * u64::from(self.height) / u64::from(rows)) as usize)
            .max(y0 + 1))
        .min(self.height as usize);
        let mut sum = 0_u64;
        let mut count = 0_u64;
        for y in y0..y1 {
            for x in x0..x1 {
                sum += u64::from(*self.luma.get(y * self.width as usize + x)?);
                count += 1;
            }
        }
        (count > 0).then_some(sum as f64 / count as f64)
    }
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
    /// Coarse in-RAM luma thumbnail (<= 160x90) powering visual pixel-region diffs. Never
    /// serialized so full-frame data can never leak into agent context.
    #[serde(skip)]
    pub frame_thumb: Option<FrameThumbnail>,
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
    /// Number of unnamed structural wrapper containers dropped by tiered pruning.
    pub omitted_wrappers: usize,
    pub truncated: bool,
    pub format: CompactFormat,
    pub body: String,
}

/// One compact element row emitted inside a compact snapshot body.
#[derive(Debug, Clone, Serialize)]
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

impl<'a> CompactEntry<'a> {
    fn from_element(el: &'a UiElement) -> Self {
        Self {
            r: &el.ref_id,
            role: el.role,
            name: &el.name,
            val: el.value.as_deref(),
            focused: el.states.focused,
            xy: [
                el.logical_center.x.round() as i64,
                el.logical_center.y.round() as i64,
            ],
        }
    }
}

/// Semantic landmark group emitted for YAML compact bodies.
#[derive(Debug, Clone, Serialize)]
struct CompactLandmark<'a> {
    kind: &'static str,
    name: &'a str,
    elements: Vec<CompactEntry<'a>>,
}

/// Top-level YAML compact body: ungrouped reading-order elements plus landmark groups.
#[derive(Debug, Clone, Serialize)]
struct CompactYamlBody<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    landmarks: Vec<CompactLandmark<'a>>,
    elements: Vec<CompactEntry<'a>>,
}

/// Interactive-first 3-tier element priority:
/// 1. interactive roles, focused elements, or elements carrying a non-empty value;
/// 2. named/labeled non-container elements (labels, headings, alerts, OCR, visual icons)
///    and named containers;
/// 3. unnamed structural wrapper containers (collapsed/dropped first).
fn element_tier(el: &UiElement) -> u8 {
    let has_value = matches!(el.value.as_deref(), Some(v) if !v.trim().is_empty());
    if el.role.is_interactive() || el.states.focused || has_value {
        1
    } else if el.role.is_container() && el.name.trim().is_empty() {
        3
    } else {
        2
    }
}

/// Reading order key `(y / 12, x)` so rows of widgets read left-to-right.
fn reading_order_key(el: &UiElement) -> (i64, i64) {
    (
        el.logical_center.y.round() as i64 / 12,
        el.logical_center.x.round() as i64,
    )
}

/// Maps container roles to the shallow semantic landmark headers emitted in YAML.
const fn landmark_kind(role: A11yRole) -> Option<&'static str> {
    match role {
        A11yRole::Dialog => Some("dialog"),
        A11yRole::Toolbar => Some("toolbar"),
        A11yRole::Menu => Some("menu"),
        A11yRole::Table => Some("table"),
        _ => None,
    }
}

impl UiSnapshot {
    /// Produces a token-budgeted YAML or JSON summary with interactive-first 3-tier pruning.
    /// Selection prefers interactive/focused/valued elements, then named content, and drops
    /// unnamed structural wrappers first, always preserving keyboard-style reading order.
    pub fn to_compact(
        &self,
        format: CompactFormat,
        max_nodes: usize,
        max_output_bytes: usize,
    ) -> CompactSnapshot {
        let viewport = self.transform.logical_bounds();

        // Priority order: tier, then viewport-visible first, then reading order.
        let mut priority: Vec<usize> = (0..self.elements.len()).collect();
        priority.sort_by_key(|&idx| {
            let el = &self.elements[idx];
            let out_of_view = viewport.intersection(el.logical_bbox).is_none();
            (
                element_tier(el),
                u8::from(out_of_view),
                reading_order_key(el),
                idx,
            )
        });

        let limit = max_nodes.min(priority.len());
        let mut chosen: Vec<usize> = priority[..limit].to_vec();
        let mut truncated = self.truncated || chosen.len() < self.elements.len();

        let render = |indices: &[usize]| -> String {
            let mut reading = indices.to_vec();
            reading.sort_by_key(|&idx| (reading_order_key(&self.elements[idx]), idx));
            let entries: Vec<CompactEntry<'_>> = reading
                .iter()
                .map(|&idx| CompactEntry::from_element(&self.elements[idx]))
                .collect();
            match format {
                CompactFormat::Json => {
                    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into())
                }
                CompactFormat::Yaml => {
                    // Named dialog/toolbar/menu/table containers become shallow landmark
                    // headers; their descendants are grouped beneath them.
                    let landmarks: Vec<(usize, &UiElement)> = reading
                        .iter()
                        .map(|&idx| (idx, &self.elements[idx]))
                        .filter(|(_, el)| {
                            landmark_kind(el.role).is_some() && !el.name.trim().is_empty()
                        })
                        .collect();
                    let mut groups: Vec<CompactLandmark<'_>> = landmarks
                        .iter()
                        .map(|(_, landmark)| CompactLandmark {
                            kind: landmark_kind(landmark.role).unwrap_or("region"),
                            name: &landmark.name,
                            elements: Vec::new(),
                        })
                        .collect();
                    let mut top: Vec<CompactEntry<'_>> = Vec::new();
                    for (_, el) in reading.iter().map(|&idx| (idx, &self.elements[idx])) {
                        let owner = landmarks
                            .iter()
                            .enumerate()
                            .filter(|(_, (_, landmark))| {
                                landmark.logical_bbox.contains_point(el.logical_center)
                                    && (landmark.logical_bbox.area()
                                        >= el.logical_bbox.area() - 1.0
                                        || std::ptr::eq(*landmark, el))
                            })
                            .min_by(|(_, (_, a)), (_, (_, b))| {
                                a.logical_bbox.area().total_cmp(&b.logical_bbox.area())
                            })
                            .map(|(slot, _)| slot);
                        match owner {
                            Some(slot) => {
                                groups[slot].elements.push(CompactEntry::from_element(el));
                            }
                            None => top.push(CompactEntry::from_element(el)),
                        }
                    }
                    let landmarks: Vec<CompactLandmark<'_>> = groups
                        .into_iter()
                        .filter(|group| !group.elements.is_empty())
                        .collect();
                    serde_yaml::to_string(&CompactYamlBody {
                        landmarks,
                        elements: top,
                    })
                    .unwrap_or_else(|_| "elements: []\n".into())
                }
            }
        };

        let mut body = render(&chosen);
        // Byte budget: drop the lowest-priority tail one element at a time (never a blind
        // halving that could discard Tier-1 buttons while keeping empty panels).
        while body.len() > max_output_bytes && !chosen.is_empty() {
            chosen.pop();
            truncated = true;
            body = render(&chosen);
        }

        let selected_wrappers = chosen
            .iter()
            .filter(|&&idx| element_tier(&self.elements[idx]) == 3)
            .count();
        let total_wrappers = self
            .elements
            .iter()
            .filter(|el| element_tier(el) == 3)
            .count();

        CompactSnapshot {
            snapshot_id: self.snapshot_id.clone(),
            total_elements: self.elements.len(),
            included_elements: chosen.len(),
            omitted_wrappers: total_wrappers.saturating_sub(selected_wrappers),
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
            frame_thumb: None,
        };

        let compact = snap.to_compact(CompactFormat::Yaml, 20, 512);
        assert!(compact.truncated);
        assert!(compact.body.len() <= 512);
        assert!(compact.included_elements <= 20);
        // Focused button (@e11) must be prioritized first!
        assert!(compact.body.contains("@e11"));
    }

    #[test]
    fn compact_pruning_keeps_interactive_buttons_when_2000_empty_panels_exist() {
        let mut elements = Vec::new();
        for i in 0..2000 {
            elements.push(UiElement {
                ref_id: format!("@p{}", i + 1),
                source: ElementSource::A11y,
                role: A11yRole::Panel,
                name: String::new(),
                value: None,
                states: A11yState {
                    enabled: true,
                    visible: true,
                    ..Default::default()
                },
                logical_bbox: LogicalRect::new(0.0, 0.0, 800.0, 600.0),
                logical_center: LogicalPoint::new(10.0, 10.0),
                window_bbox: None,
                image_bbox: None,
                confidence: 1.0,
                native_handle: None,
            });
        }
        // Interactive buttons inserted out of reading order (y: Cancel 100, Apply 200, Save 300).
        for (idx, (name, y)) in [("Save", 300.0_f64), ("Cancel", 100.0), ("Apply", 200.0)]
            .iter()
            .enumerate()
        {
            elements.push(UiElement {
                ref_id: format!("@e{}", idx + 1),
                source: ElementSource::A11y,
                role: A11yRole::Button,
                name: (*name).into(),
                value: None,
                states: A11yState {
                    enabled: true,
                    visible: true,
                    ..Default::default()
                },
                logical_bbox: LogicalRect::new(20.0, *y, 100.0, 30.0),
                logical_center: LogicalPoint::new(70.0, y + 15.0),
                window_bbox: None,
                image_bbox: None,
                confidence: 1.0,
                native_handle: None,
            });
        }

        let snap = UiSnapshot {
            snapshot_id: "snap-wrappers".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(800, 600),
            elements,
            ocr_blocks: vec![],
            frame_sha256: None,
            frame_thumb: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
        };

        let compact = snap.to_compact(CompactFormat::Yaml, 10, 32 * 1024);
        assert!(compact.truncated);
        assert_eq!(compact.included_elements, 10);
        assert!(
            compact.omitted_wrappers >= 1990,
            "unnamed wrappers must be collapsed first (omitted={})",
            compact.omitted_wrappers
        );
        for needle in ["@e1", "@e2", "@e3", "Save", "Cancel", "Apply"] {
            assert!(
                compact.body.contains(needle),
                "interactive element {needle} was pruned: {}",
                compact.body
            );
        }
        // Reading order: Cancel (y=100) before Apply (y=200) before Save (y=300).
        let cancel = compact.body.find("@e2").unwrap();
        let apply = compact.body.find("@e3").unwrap();
        let save = compact.body.find("@e1").unwrap();
        assert!(
            cancel < apply && apply < save,
            "reading order must be preserved: {cancel} < {apply} < {save}"
        );

        // Landmark grouping: a named dialog gets a shallow YAML header with 2-space keys.
        let mut landmark_elements = vec![UiElement {
            ref_id: "@e9".into(),
            source: ElementSource::A11y,
            role: A11yRole::Dialog,
            name: "Save Changes".into(),
            value: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            logical_bbox: LogicalRect::new(100.0, 100.0, 400.0, 300.0),
            logical_center: LogicalPoint::new(300.0, 250.0),
            window_bbox: None,
            image_bbox: None,
            confidence: 1.0,
            native_handle: None,
        }];
        landmark_elements.push(UiElement {
            ref_id: "@e10".into(),
            source: ElementSource::A11y,
            role: A11yRole::Button,
            name: "OK".into(),
            value: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            logical_bbox: LogicalRect::new(400.0, 340.0, 80.0, 28.0),
            logical_center: LogicalPoint::new(440.0, 354.0),
            window_bbox: None,
            image_bbox: None,
            confidence: 1.0,
            native_handle: None,
        });
        let landmark_snap = UiSnapshot {
            snapshot_id: "snap-landmark".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(800, 600),
            elements: landmark_elements,
            ocr_blocks: vec![],
            frame_sha256: None,
            frame_thumb: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
        };
        let grouped = landmark_snap.to_compact(CompactFormat::Yaml, 50, 32 * 1024);
        assert!(grouped.body.contains("landmarks:"));
        assert!(grouped.body.contains("kind: dialog"));
        assert!(grouped.body.contains("name: Save Changes"));
        assert!(grouped.body.contains("@e10"));
    }
}
