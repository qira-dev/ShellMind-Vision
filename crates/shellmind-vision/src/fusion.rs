use shellmind_core::{
    A11yNode, A11yRole, A11yState, CaptureTransform, ElementSource, OcrBlock, SafetyPolicy,
    UiElement, VisualBox,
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

/// Tri-Layer Fusion Engine:
/// 1. Starts from Layer 1 (Accessibility tree elements).
/// 2. Fuses Layer 2 (OCR blocks): enriches overlapping A11y elements (`A11yAndOcr`) when IoU >= 0.35
///    or center-contained (filling blank A11y names), and appends unmatched OCR blocks.
/// 3. Fuses Layer 3 (Visual contour/icon boxes): appends non-overlapping salient UI/icon regions
///    so canvas/icon-only controls receive deterministic `@eN` handles.
pub fn fuse_tri_layer(
    a11y_root: &A11yNode,
    ocr_blocks: &[OcrBlock],
    visual_boxes: &[VisualBox],
    transform: &CaptureTransform,
    policy: &SafetyPolicy,
) -> Vec<UiElement> {
    let mut elements = flatten_a11y_to_elements(a11y_root, transform, policy);
    merge_ocr_elements(&mut elements, ocr_blocks, transform, 0.35);
    merge_visual_boxes(&mut elements, visual_boxes, transform, 0.30);

    // Re-number refs monotonically `@e1..@eN` after fusion.
    for (idx, el) in elements.iter_mut().enumerate() {
        el.ref_id = format!("@e{}", idx + 1);
    }
    elements
}

/// Fuses OCR blocks into `elements`: enriches overlapping A11y elements and appends unmatched blocks.
pub fn merge_ocr_elements(
    elements: &mut Vec<UiElement>,
    ocr_blocks: &[OcrBlock],
    transform: &CaptureTransform,
    iou_threshold: f64,
) {
    let mut next_idx = elements.len() + 1;
    for block in ocr_blocks {
        let block_center = block.logical_bbox.center();
        if let Some(existing) = elements.iter_mut().find(|el| {
            el.logical_bbox.iou(block.logical_bbox) >= iou_threshold
                || el.logical_bbox.contains_point(block_center)
        }) {
            if existing.source == ElementSource::A11y {
                existing.source = ElementSource::A11yAndOcr;
            }
            if existing.name.trim().is_empty() && !block.text.trim().is_empty() {
                existing.name.clone_from(&block.text);
            }
            continue;
        }

        elements.push(UiElement {
            ref_id: format!("@e{next_idx}"),
            source: ElementSource::Ocr,
            role: A11yRole::Label,
            name: block.text.clone(),
            value: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            logical_bbox: block.logical_bbox,
            logical_center: block_center,
            window_bbox: Some(transform.logical_to_window_rect(block.logical_bbox)),
            image_bbox: Some(block.image_bbox),
            confidence: block.confidence,
            native_handle: None,
        });
        next_idx += 1;
    }
}

/// Appends visually detected icon/component boxes that do not overlap existing A11y/OCR elements.
pub fn merge_visual_boxes(
    elements: &mut Vec<UiElement>,
    visual_boxes: &[VisualBox],
    transform: &CaptureTransform,
    iou_threshold: f64,
) {
    let mut next_idx = elements.len() + 1;
    for vbox in visual_boxes {
        let center = vbox.logical_bbox.center();
        let overlaps = elements.iter().any(|el| {
            el.logical_bbox.iou(vbox.logical_bbox) >= iou_threshold
                || el.logical_bbox.contains_point(center)
        });
        if overlaps {
            continue;
        }
        elements.push(UiElement {
            ref_id: format!("@e{next_idx}"),
            source: ElementSource::VisualIcon,
            role: A11yRole::Image,
            name: vbox.label.clone(),
            value: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            logical_bbox: vbox.logical_bbox,
            logical_center: center,
            window_bbox: Some(transform.logical_to_window_rect(vbox.logical_bbox)),
            image_bbox: Some(vbox.image_bbox),
            confidence: vbox.confidence,
            native_handle: None,
        });
        next_idx += 1;
    }
}
