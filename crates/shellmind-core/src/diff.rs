use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{A11yRole, UiElement, UiSnapshot};

/// Description of a single changed element between two snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ElementChange {
    pub ref_id: String,
    pub role: A11yRole,
    pub name: String,
    pub changes: Vec<String>,
}

/// Structural & textual delta between two `UiSnapshot`s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiDiff {
    pub from_snapshot_id: String,
    pub to_snapshot_id: String,
    pub changed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pixel_changed: bool,
    pub added_elements: Vec<UiElement>,
    pub removed_elements: Vec<UiElement>,
    pub modified_elements: Vec<ElementChange>,
    pub text_added: Vec<String>,
    pub text_removed: Vec<String>,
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

    let changed = pixel_changed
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
        };
        let diff = compute_ui_diff(&s1, &s2);
        assert!(diff.changed);
        assert_eq!(diff.removed_elements.len(), 1);
    }
}
