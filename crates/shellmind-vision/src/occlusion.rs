//! Z-order and clipping Occlusion DAG builder for ShellMind Vision v5.0.
//!
//! Computes deterministic directed `OcclusionEdge` relations (`front_ref` covers `back_ref`)
//! and proves whether a UI element meets the clickability visibility threshold
//! (`DEFAULT_CLICKABLE_VISIBLE_RATIO = 0.50`, locked `m4_08`).
//!
//! On platforms where global inter-window Z-order is hidden (e.g. Linux Wayland),
//! inter-window overlaps are explicitly flagged `ZOrderConfidence::ZOrderUnavailable`
//! rather than guessed.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use shellmind_core::{
    A11yRole, DEFAULT_CLICKABLE_VISIBLE_RATIO, LogicalRect, OcclusionEdge, UiElement,
    ZOrderConfidence,
};

/// Default A11y vs visual bbox alignment drift flag threshold in logical px (locked `geo_36`).
pub const ALIGNMENT_DRIFT_WARN_PX: f64 = 4.0;

/// Directed Z-order occlusion graph and per-element unoccluded visibility ratios.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OcclusionDag {
    pub edges: Vec<OcclusionEdge>,
    pub visible_ratio_by_ref: BTreeMap<String, f32>,
}

impl OcclusionDag {
    /// Returns the estimated unoccluded visible fraction in `[0.0, 1.0]` for `element_ref`.
    /// Defaults to `1.0` when no occluding edge targets `element_ref`.
    #[must_use]
    pub fn visible_ratio(&self, element_ref: &str) -> f32 {
        self.visible_ratio_by_ref
            .get(element_ref)
            .copied()
            .unwrap_or(1.0)
    }

    /// Returns `true` when `element_ref` has at least `min_visible_ratio` unoccluded area.
    #[must_use]
    pub fn is_clickable(&self, element_ref: &str, min_visible_ratio: f32) -> bool {
        self.visible_ratio(element_ref) >= min_visible_ratio
    }

    /// Convenience helper using [`DEFAULT_CLICKABLE_VISIBLE_RATIO`] (`0.50`, locked `m4_08`).
    #[must_use]
    pub fn is_clickable_default(&self, element_ref: &str) -> bool {
        self.is_clickable(element_ref, DEFAULT_CLICKABLE_VISIBLE_RATIO)
    }
}

/// Computes the intersection area ratio of `front` covering `back`, clamped to `[0.0, 1.0]`.
#[must_use]
pub fn overlap_ratio(front: LogicalRect, back: LogicalRect) -> f32 {
    let back_area = back.area();
    if !back_area.is_finite() || back_area <= 0.0 {
        return 0.0;
    }
    let ix0 = front.x.max(back.x);
    let iy0 = front.y.max(back.y);
    let ix1 = front.right().min(back.right());
    let iy1 = front.bottom().min(back.bottom());
    let iw = (ix1 - ix0).max(0.0);
    let ih = (iy1 - iy0).max(0.0);
    let inter = iw * ih;
    if !inter.is_finite() || inter <= 0.0 {
        return 0.0;
    }
    (inter / back_area).clamp(0.0, 1.0) as f32
}

/// Computes maximum axis-aligned edge drift in logical pixels between two bounding boxes
/// (used to flag A11y-vs-visual bbox mismatch above [`ALIGNMENT_DRIFT_WARN_PX`]).
#[must_use]
pub fn alignment_drift_px(a: LogicalRect, b: LogicalRect) -> f64 {
    let dx0 = (a.x - b.x).abs();
    let dy0 = (a.y - b.y).abs();
    let dx1 = (a.right() - b.right()).abs();
    let dy1 = (a.bottom() - b.bottom()).abs();
    dx0.max(dy0).max(dx1).max(dy1)
}

/// Builds a deterministic [`OcclusionDag`] from an ordered slice of UI elements
/// (front-to-back paint order: **later** indices represent topmost/modal layers).
///
/// Container elements (`Window`, `Panel`, `Document`, etc.) do **not** mark their own
/// descendant controls as occluded simply by enclosing them.
///
/// When `z_order_available` is `false` (e.g. Wayland inter-window queries), edges are
/// emitted with [`ZOrderConfidence::ZOrderUnavailable`] and `visible_ratio_by_ref` is
/// conservatively preserved instead of fabricated.
#[must_use]
pub fn build_occlusion_dag(elements: &[UiElement], z_order_available: bool) -> OcclusionDag {
    let mut edges = Vec::new();
    let mut visible_ratio_by_ref = BTreeMap::new();
    for el in elements {
        visible_ratio_by_ref.insert(el.ref_id.clone(), 1.0_f32);
    }

    let z_conf = if z_order_available {
        ZOrderConfidence::Verified
    } else {
        ZOrderConfidence::ZOrderUnavailable
    };

    for back_idx in 0..elements.len() {
        let back = &elements[back_idx];
        if back.role.is_container() {
            continue;
        }
        let mut max_occluded = 0.0_f32;
        for front in elements.iter().skip(back_idx + 1) {
            // Skip passive layout containers (`Window`/`Panel`/`Document`), but keep
            // foreground overlays (`Dialog`/`Menu`/`Tooltip`) as genuine occluders.
            let is_overlay = matches!(front.role, A11yRole::Dialog | A11yRole::Menu);
            if front.role.is_container() && !is_overlay {
                continue;
            }
            let ratio = overlap_ratio(front.logical_bbox, back.logical_bbox);
            if ratio <= 0.0 {
                continue;
            }
            if let Ok(edge) =
                OcclusionEdge::new(front.ref_id.clone(), back.ref_id.clone(), ratio, z_conf)
            {
                edges.push(edge);
            }
            if z_order_available && ratio > max_occluded {
                max_occluded = ratio;
            }
        }
        if z_order_available && max_occluded > 0.0 {
            visible_ratio_by_ref.insert(back.ref_id.clone(), (1.0 - max_occluded).clamp(0.0, 1.0));
        }
    }

    OcclusionDag {
        edges,
        visible_ratio_by_ref,
    }
}

#[cfg(test)]
mod tests {
    use shellmind_core::{A11yRole, A11yState, ElementSource};

    use super::*;

    fn elem(ref_id: &str, role: A11yRole, rect: LogicalRect) -> UiElement {
        UiElement {
            ref_id: ref_id.into(),
            source: ElementSource::A11y,
            role,
            name: ref_id.into(),
            value: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            logical_bbox: rect,
            logical_center: rect.center(),
            window_bbox: None,
            image_bbox: None,
            confidence: 1.0,
            native_handle: None,
        }
    }

    #[test]
    fn overlapping_modal_blocks_clickability_below_half_visible() {
        let back_btn = elem(
            "@e1",
            A11yRole::Button,
            LogicalRect::new(100.0, 100.0, 100.0, 40.0),
        );
        let modal = elem(
            "@e2",
            A11yRole::Dialog,
            LogicalRect::new(120.0, 90.0, 100.0, 80.0),
        );
        // Intersection is 80x40 = 3200 / 4000 = 0.80 occluded -> 0.20 visible.
        let dag = build_occlusion_dag(&[back_btn, modal], true);
        assert_eq!(dag.edges.len(), 1);
        assert_eq!(dag.edges[0].z_confidence, ZOrderConfidence::Verified);
        assert!((dag.edges[0].occluded_ratio - 0.80).abs() < 1e-4);
        assert!((dag.visible_ratio("@e1") - 0.20).abs() < 1e-4);
        assert!(!dag.is_clickable_default("@e1"));
        assert!(dag.is_clickable_default("@e2"));
    }

    #[test]
    fn wayland_hidden_z_order_flags_unavailable_without_fabricating() {
        let a = elem(
            "@e1",
            A11yRole::Button,
            LogicalRect::new(10.0, 10.0, 80.0, 40.0),
        );
        let b = elem(
            "@e2",
            A11yRole::Button,
            LogicalRect::new(20.0, 10.0, 80.0, 40.0),
        );
        let dag = build_occlusion_dag(&[a, b], false);
        assert_eq!(dag.edges.len(), 1);
        assert_eq!(
            dag.edges[0].z_confidence,
            ZOrderConfidence::ZOrderUnavailable
        );
        assert!((dag.visible_ratio("@e1") - 1.0).abs() < 1e-6);
    }

    #[test]
    fn alignment_drift_matches_max_edge_delta() {
        let a = LogicalRect::new(10.0, 10.0, 50.0, 20.0);
        let b = LogicalRect::new(15.0, 10.0, 50.0, 20.0);
        let drift = alignment_drift_px(a, b);
        assert!((drift - 5.0).abs() < 1e-6);
        assert!(drift > ALIGNMENT_DRIFT_WARN_PX);
    }
}
