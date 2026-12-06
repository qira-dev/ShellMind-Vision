//! Deterministic Vision, SVG Engine (`roxmltree` + `kurbo`), Script-Aware Hybrid OCR,
//! Set-of-Mark renderer, and Tri-Layer Fusion engine.
//!
//! Full implementation is scheduled for Phase 2 (`IMPLEMENTATION_PLAN.md`).

use shellmind_core::{
    A11yNode, CaptureTransform, ElementSource, OcrBlock, SafetyPolicy, UiElement,
};

/// Flattens an accessibility tree into canonical [`UiElement`] entries with `@e1..@eN` refs,
/// enforcing [`SafetyPolicy`] password redaction.
pub fn flatten_a11y_to_elements(
    root: &A11yNode,
    transform: &CaptureTransform,
    policy: &SafetyPolicy,
) -> Vec<UiElement> {
    let mut out = Vec::new();
    let mut counter = 1_usize;
    collect_node(root, transform, policy, &mut counter, &mut out);
    out
}

fn collect_node(
    node: &A11yNode,
    transform: &CaptureTransform,
    policy: &SafetyPolicy,
    counter: &mut usize,
    out: &mut Vec<UiElement>,
) {
    if let Some(bbox) = node.bounds {
        let mut el = UiElement {
            ref_id: format!("@e{}", *counter),
            source: ElementSource::A11y,
            role: node.role,
            name: node.name.clone(),
            value: node.value.clone(),
            states: node.states.clone(),
            logical_bbox: bbox,
            logical_center: bbox.center(),
            window_bbox: Some(transform.logical_to_window_rect(bbox)),
            image_bbox: Some(transform.logical_to_physical_rect(bbox)),
            confidence: 1.0,
            native_handle: node.native_handle.clone(),
        };
        policy.redact_element(&mut el);
        *counter += 1;
        out.push(el);
    }
    for child in &node.children {
        collect_node(child, transform, policy, counter, out);
    }
}

/// Appends OCR blocks that do not overlap existing A11y elements above `iou_threshold`.
pub fn merge_ocr_elements(
    elements: &mut Vec<UiElement>,
    ocr_blocks: &[OcrBlock],
    transform: &CaptureTransform,
    iou_threshold: f64,
) {
    let mut next_idx = elements.len() + 1;
    for block in ocr_blocks {
        let overlaps = elements
            .iter()
            .any(|el| el.logical_bbox.iou(block.logical_bbox) >= iou_threshold);
        if !overlaps {
            elements.push(UiElement {
                ref_id: format!("@e{next_idx}"),
                source: ElementSource::Ocr,
                role: shellmind_core::A11yRole::Label,
                name: block.text.clone(),
                value: None,
                states: shellmind_core::A11yState {
                    enabled: true,
                    visible: true,
                    ..Default::default()
                },
                logical_bbox: block.logical_bbox,
                logical_center: block.logical_bbox.center(),
                window_bbox: Some(transform.logical_to_window_rect(block.logical_bbox)),
                image_bbox: Some(block.image_bbox),
                confidence: block.confidence,
                native_handle: None,
            });
            next_idx += 1;
        }
    }
}
