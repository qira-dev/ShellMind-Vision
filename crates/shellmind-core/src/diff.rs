use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coords::LogicalRect;
use crate::model::{A11yRole, UiElement, UiSnapshot};

/// Description of a single changed element between two snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ElementChange {
    pub ref_id: String,
    pub role: A11yRole,
    pub name: String,
    pub changes: Vec<String>,
}

/// Structural, textual, and coarse visual delta between two `UiSnapshot`s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiDiff {
    pub from_snapshot_id: String,
    pub to_snapshot_id: String,
    pub changed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pixel_changed: bool,
    /// Percent of the 16x9 visual grid that changed when both snapshots carried thumbnails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_changed_pct: Option<f32>,
    /// Merged logical rectangles covering visibly changed 16x9 grid cells.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visual_changed_regions: Vec<LogicalRect>,
    pub added_elements: Vec<UiElement>,
    pub removed_elements: Vec<UiElement>,
    pub modified_elements: Vec<ElementChange>,
    pub text_added: Vec<String>,
    pub text_removed: Vec<String>,
}

/// Visual diff grid: 16 columns x 9 rows over the 160x90 thumbnail.
pub const VISUAL_DIFF_GRID_COLS: u32 = 16;
/// Visual diff grid rows.
pub const VISUAL_DIFF_GRID_ROWS: u32 = 9;
/// Per-cell mean-absolute-luma threshold that marks a cell as visibly changed.
pub const VISUAL_DIFF_CELL_THRESHOLD: f64 = 12.0;

/// Compares two snapshot thumbnails cell-by-cell on a 16x9 grid, returning the changed
/// percentage and merged logical regions. Returns `(None, [])` when thumbnails are missing or
/// dimensionally incompatible.
fn compute_visual_diff(prev: &UiSnapshot, curr: &UiSnapshot) -> (Option<f32>, Vec<LogicalRect>) {
    let (Some(a), Some(b)) = (&prev.frame_thumb, &curr.frame_thumb) else {
        return (None, Vec::new());
    };
    if a.width != b.width || a.height != b.height || a.width == 0 || a.height == 0 {
        return (None, Vec::new());
    }
    let bounds = prev.transform.logical_bounds();
    let mut regions = Vec::new();
    let mut changed_cells = 0_u32;
    for row in 0..VISUAL_DIFF_GRID_ROWS {
        let mut run_start: Option<u32> = None;
        for col in 0..=VISUAL_DIFF_GRID_COLS {
            let changed = col < VISUAL_DIFF_GRID_COLS
                && match (
                    a.cell_mean(col, row, VISUAL_DIFF_GRID_COLS, VISUAL_DIFF_GRID_ROWS),
                    b.cell_mean(col, row, VISUAL_DIFF_GRID_COLS, VISUAL_DIFF_GRID_ROWS),
                ) {
                    (Some(mean_a), Some(mean_b)) => {
                        (mean_a - mean_b).abs() >= VISUAL_DIFF_CELL_THRESHOLD
                    }
                    _ => false,
                };
            if changed {
                changed_cells += 1;
                run_start.get_or_insert(col);
            } else if let Some(start) = run_start.take() {
                let x0 =
                    bounds.x + bounds.width * f64::from(start) / f64::from(VISUAL_DIFF_GRID_COLS);
                let x1 =
                    bounds.x + bounds.width * f64::from(col) / f64::from(VISUAL_DIFF_GRID_COLS);
                let y0 =
                    bounds.y + bounds.height * f64::from(row) / f64::from(VISUAL_DIFF_GRID_ROWS);
                let y1 = bounds.y
                    + bounds.height * f64::from(row + 1) / f64::from(VISUAL_DIFF_GRID_ROWS);
                regions.push(LogicalRect::new(
                    x0,
                    y0,
                    (x1 - x0).max(1.0),
                    (y1 - y0).max(1.0),
                ));
            }
        }
    }
    let total_cells =
        f32::from(u16::try_from(VISUAL_DIFF_GRID_COLS * VISUAL_DIFF_GRID_ROWS).unwrap_or(u16::MAX));
    let pct = if changed_cells == 0 {
        0.0
    } else {
        changed_cells as f32 * 100.0 / total_cells
    };
    (Some(pct), regions)
}

fn base_identity_key(el: &UiElement) -> String {
    if let Some(handle) = &el.native_handle {
        return format!("h:{}:{}:{:?}", handle.pid, handle.handle_id, el.role);
    }
    format!(
        "e:{:?}:{:?}:{}:{},{},{}x{}",
        el.source,
        el.role,
        el.name,
        el.logical_bbox.x.round() as i64,
        el.logical_bbox.y.round() as i64,
        el.logical_bbox.width.round() as i64,
        el.logical_bbox.height.round() as i64
    )
}

fn index_elements(elements: &[UiElement]) -> BTreeMap<String, &UiElement> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut map: BTreeMap<String, &UiElement> = BTreeMap::new();
    for el in elements {
        let base = base_identity_key(el);
        let occ = counts.entry(base.clone()).or_insert(0);
        let key = if *occ == 0 {
            base
        } else {
            format!("{base}#{}", *occ)
        };
        *occ += 1;
        map.insert(key, el);
    }
    map
}

/// Computes a deterministic structural, textual, and frame-hash delta between `prev` and `curr`.
pub fn compute_ui_diff(prev: &UiSnapshot, curr: &UiSnapshot) -> UiDiff {
    let prev_map = index_elements(&prev.elements);
    let curr_map = index_elements(&curr.elements);

    let mut added_elements = Vec::new();
    let mut removed_elements = Vec::new();
    let mut modified_elements = Vec::new();

    for (key, curr_el) in &curr_map {
        match prev_map.get(key) {
            None => added_elements.push((*curr_el).clone()),
            Some(prev_el) => {
                let mut diffs = Vec::new();
                if prev_el.name != curr_el.name {
                    diffs.push(format!("name: {:?} -> {:?}", prev_el.name, curr_el.name));
                }
                if prev_el.value != curr_el.value {
                    diffs.push(format!("value: {:?} -> {:?}", prev_el.value, curr_el.value));
                }
                if prev_el.states != curr_el.states {
                    diffs.push("states changed".into());
                }
                let dx = (prev_el.logical_center.x - curr_el.logical_center.x).abs();
                let dy = (prev_el.logical_center.y - curr_el.logical_center.y).abs();
                if dx > 2.0 || dy > 2.0 {
                    diffs.push(format!(
                        "moved: ({:.0},{:.0}) -> ({:.0},{:.0})",
                        prev_el.logical_center.x,
                        prev_el.logical_center.y,
                        curr_el.logical_center.x,
                        curr_el.logical_center.y
                    ));
                }
                if !diffs.is_empty() {
                    modified_elements.push(ElementChange {
                        ref_id: curr_el.ref_id.clone(),
                        role: curr_el.role,
                        name: curr_el.name.clone(),
                        changes: diffs,
                    });
                }
            }
        }
    }

    for (key, prev_el) in &prev_map {
        if !curr_map.contains_key(key) {
            removed_elements.push((*prev_el).clone());
        }
    }

    let prev_texts: BTreeSet<&str> = prev.ocr_blocks.iter().map(|b| b.text.as_str()).collect();
    let curr_texts: BTreeSet<&str> = curr.ocr_blocks.iter().map(|b| b.text.as_str()).collect();

    let text_added: Vec<String> = curr_texts
        .difference(&prev_texts)
        .map(|s| (*s).to_string())
        .collect();
    let text_removed: Vec<String> = prev_texts
        .difference(&curr_texts)
        .map(|s| (*s).to_string())
        .collect();

    let pixel_changed = match (&prev.frame_sha256, &curr.frame_sha256) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    };
    let (visual_changed_pct, visual_changed_regions) = compute_visual_diff(prev, curr);

    let changed = pixel_changed
        || !visual_changed_regions.is_empty()
        || !added_elements.is_empty()
        || !removed_elements.is_empty()
        || !modified_elements.is_empty()
        || !text_added.is_empty()
        || !text_removed.is_empty();

    UiDiff {
        from_snapshot_id: prev.snapshot_id.clone(),
        to_snapshot_id: curr.snapshot_id.clone(),
        changed,
        pixel_changed,
        visual_changed_pct,
        visual_changed_regions,
        added_elements,
        removed_elements,
        modified_elements,
        text_added,
        text_removed,
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::coords::{CaptureTransform, LogicalPoint, LogicalRect};
    use crate::model::{A11yState, ElementSource, IdSpace, NativeHandle};

    fn el(ref_id: &str, handle: &str, name: &str, val: Option<&str>) -> UiElement {
        UiElement {
            ref_id: ref_id.into(),
            source: ElementSource::A11y,
            role: A11yRole::TextInput,
            name: name.into(),
            value: val.map(String::from),
            states: A11yState {
                enabled: true,
                visible: true,
                editable: true,
                ..Default::default()
            },
            logical_bbox: LogicalRect::new(0.0, 0.0, 200.0, 32.0),
            logical_center: LogicalPoint::new(100.0, 16.0),
            window_bbox: None,
            image_bbox: None,
            confidence: 1.0,
            native_handle: Some(NativeHandle {
                id_space: IdSpace::Mock,
                handle_id: handle.into(),
                pid: 100,
                supported_actions: vec!["set_value".into()],
            }),
        }
    }

    #[test]
    fn detects_added_removed_and_modified_elements() {
        let s1 = UiSnapshot {
            snapshot_id: "s1".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(1920, 1080),
            elements: vec![
                el("@e1", "n1", "Username", Some("")),
                el("@e2", "n2", "OldField", None),
            ],
            ocr_blocks: vec![],
            frame_sha256: Some("hash-1".into()),
            truncated: false,
            timed_out: false,
            a11y_warming: false,
            frame_thumb: None,
        };
        let s2 = UiSnapshot {
            snapshot_id: "s2".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(1920, 1080),
            elements: vec![
                el("@e1", "n1", "Username", Some("alice")),
                el("@e3", "n3", "Submit", None),
            ],
            ocr_blocks: vec![],
            frame_sha256: Some("hash-2".into()),
            truncated: false,
            timed_out: false,
            a11y_warming: false,
            frame_thumb: None,
        };

        let diff = compute_ui_diff(&s1, &s2);
        assert!(diff.changed);
        assert!(diff.pixel_changed);
        assert_eq!(diff.added_elements.len(), 1);
        assert_eq!(diff.removed_elements.len(), 1);
        assert_eq!(diff.modified_elements.len(), 1);
        assert_eq!(diff.modified_elements[0].name, "Username");
    }

    #[test]
    fn duplicate_close_labels_do_not_collapse_in_diff() {
        let make_label = |ref_id: &str, x: f64, y: f64| UiElement {
            ref_id: ref_id.into(),
            source: ElementSource::Ocr,
            role: A11yRole::Label,
            name: "10 USD".into(),
            value: None,
            states: A11yState::default(),
            logical_bbox: LogicalRect::new(x, y, 40.0, 12.0),
            logical_center: LogicalPoint::new(x + 20.0, y + 6.0),
            window_bbox: None,
            image_bbox: None,
            confidence: 0.9,
            native_handle: None,
        };
        let s1 = UiSnapshot {
            snapshot_id: "s1".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(1920, 1080),
            elements: vec![make_label("@e1", 10.0, 4.0), make_label("@e2", 16.0, 4.0)],
            ocr_blocks: vec![],
            frame_sha256: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
            frame_thumb: None,
        };
        let s2 = UiSnapshot {
            snapshot_id: "s2".into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(1920, 1080),
            elements: vec![make_label("@e1", 10.0, 4.0)],
            ocr_blocks: vec![],
            frame_sha256: None,
            truncated: false,
            timed_out: false,
            a11y_warming: false,
            frame_thumb: None,
        };
        let diff = compute_ui_diff(&s1, &s2);
        assert!(diff.changed);
        assert_eq!(diff.removed_elements.len(), 1);
    }

    #[test]
    fn visual_pixel_diff_detects_canvas_change_when_a11y_is_unchanged() {
        use crate::model::FrameThumbnail;

        let make_snap = |id: &str, luma: Vec<u8>| UiSnapshot {
            snapshot_id: id.into(),
            captured_at: Utc::now(),
            window: None,
            transform: CaptureTransform::identity(320, 180),
            elements: vec![el("@e1", "n1", "Canvas", None)],
            ocr_blocks: vec![],
            frame_sha256: None,
            frame_thumb: Some(FrameThumbnail {
                width: 16,
                height: 9,
                luma,
            }),
            truncated: false,
            timed_out: false,
            a11y_warming: false,
        };

        let base = vec![200_u8; 16 * 9];
        let mut changed = base.clone();
        for y in 4..9 {
            for x in 8..16 {
                changed[y * 16 + x] = 20;
            }
        }

        let prev = make_snap("s1", base.clone());
        let curr = make_snap("s2", changed);
        let diff = compute_ui_diff(&prev, &curr);
        // A11y elements are identical and no frame hash exists, yet the canvas pixels moved.
        assert!(diff.added_elements.is_empty() && diff.removed_elements.is_empty());
        assert!(!diff.pixel_changed);
        assert!(
            diff.changed,
            "visual region change must mark the diff as changed"
        );
        assert!(diff.visual_changed_pct.is_some_and(|pct| pct > 0.0));
        assert_ne!(diff.visual_changed_regions.len(), 0);
        assert!(
            diff.visual_changed_regions
                .iter()
                .all(|r| r.width >= 1.0 && r.height >= 1.0)
        );

        // Identical thumbnails: measurable but zero-percent visual diff.
        let same = compute_ui_diff(&prev, &make_snap("s3", base));
        assert_eq!(same.visual_changed_pct, Some(0.0));
        assert_eq!(same.visual_changed_regions.len(), 0);
        assert!(!same.changed);

        // Missing thumbnails: visual diff is simply unavailable.
        let mut no_thumb = prev.clone();
        no_thumb.frame_thumb = None;
        let unavailable = compute_ui_diff(&prev, &no_thumb);
        assert_eq!(unavailable.visual_changed_pct, None);
        assert_eq!(unavailable.visual_changed_regions.len(), 0);
    }
}
