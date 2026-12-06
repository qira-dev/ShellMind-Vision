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

/// Maximum container-to-item area ratio for point-containment merging onto non-container elements.
const MAX_CONTAINMENT_AREA_RATIO: f64 = 6.0;

/// Finds the best (smallest-area) existing non-container element matching `bbox`.
/// Container roles (`Window`, `Panel`, `Document`, `Application`, etc.) never absorb inner
/// OCR blocks or visual icon boxes via unbounded `contains_point`, preventing Tri-Layer Fusion
/// from silently dropping Layer 2 / Layer 3 elements inside accessible windows.
fn find_best_merge_candidate(
    elements: &[UiElement],
    bbox: shellmind_core::LogicalRect,
    iou_threshold: f64,
) -> Option<usize> {
    let center = bbox.center();
    let item_area = bbox.area().max(1.0);
    let mut best: Option<(usize, f64)> = None;

    for (idx, el) in elements.iter().enumerate() {
        let el_area = el.logical_bbox.area();
        let iou = el.logical_bbox.iou(bbox);
        let matches_iou = iou >= iou_threshold
            && (!el.role.is_container() || el_area <= item_area * MAX_CONTAINMENT_AREA_RATIO);
        let matches_contained = !el.role.is_container()
            && el.logical_bbox.contains_point(center)
            && el_area <= item_area * MAX_CONTAINMENT_AREA_RATIO;

        if (matches_iou || matches_contained)
            && best.is_none_or(|(_, best_area)| el_area < best_area)
        {
            best = Some((idx, el_area));
        }
    }

    best.map(|(idx, _)| idx)
}

/// Fuses OCR blocks into `elements`: enriches tightly-matching leaf A11y elements and appends
/// unmatched OCR blocks as distinct `ElementSource::Ocr` elements.
pub fn merge_ocr_elements(
    elements: &mut Vec<UiElement>,
    ocr_blocks: &[OcrBlock],
    transform: &CaptureTransform,
    iou_threshold: f64,
) {
    let mut next_idx = elements.len() + 1;
    for block in ocr_blocks {
        let block_center = block.logical_bbox.center();
        if let Some(best_idx) =
            find_best_merge_candidate(elements, block.logical_bbox, iou_threshold)
        {
            let existing = &mut elements[best_idx];
            if existing.source == ElementSource::A11y {
                existing.source = ElementSource::A11yAndOcr;
            }
            if existing.role != A11yRole::PasswordInput
                && !existing.states.password
                && existing.name.trim().is_empty()
                && !block.text.trim().is_empty()
            {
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

/// Appends visually detected icon/component boxes that do not overlap existing leaf A11y/OCR elements.
pub fn merge_visual_boxes(
    elements: &mut Vec<UiElement>,
    visual_boxes: &[VisualBox],
    transform: &CaptureTransform,
    iou_threshold: f64,
) {
    let mut next_idx = elements.len() + 1;
    for vbox in visual_boxes {
        let center = vbox.logical_bbox.center();
        if find_best_merge_candidate(elements, vbox.logical_bbox, iou_threshold).is_some() {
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

#[cfg(test)]
mod tests {
    use shellmind_core::{LogicalRect, PhysicalRect};

    use super::*;

    #[test]
    fn container_window_and_panel_do_not_swallow_ocr_or_visual_icons() {
        let root = A11yNode {
            uid: "win".into(),
            role: A11yRole::Window,
            name: "Dashboard".into(),
            value: None,
            description: None,
            states: A11yState {
                enabled: true,
                visible: true,
                ..Default::default()
            },
            bounds: Some(LogicalRect::new(0.0, 0.0, 1280.0, 800.0)),
            native_handle: None,
            children: vec![A11yNode {
                uid: "panel".into(),
                role: A11yRole::Panel,
                name: "MainPanel".into(),
                value: None,
                description: None,
                states: A11yState::default(),
                bounds: Some(LogicalRect::new(0.0, 0.0, 1280.0, 800.0)),
                native_handle: None,
                children: vec![A11yNode {
                    uid: "btn-blank".into(),
                    role: A11yRole::Button,
                    name: String::new(),
                    value: None,
                    description: None,
                    states: A11yState {
                        enabled: true,
                        visible: true,
                        ..Default::default()
                    },
                    bounds: Some(LogicalRect::new(100.0, 100.0, 120.0, 36.0)),
                    native_handle: None,
                    children: vec![],
                }],
            }],
        };

        let ocr_blocks = vec![
            // Overlaps blank button -> should enrich button to A11yAndOcr with name "Deploy"
            OcrBlock {
                text: "Deploy".into(),
                text_raw: "Deploy".into(),
                confidence: 0.96,
                logical_bbox: LogicalRect::new(110.0, 106.0, 90.0, 22.0),
                image_bbox: PhysicalRect::new(110, 106, 90, 22),
                words: vec![],
            },
            // Canvas-only text inside the full-window panel -> MUST be preserved as ElementSource::Ocr
            OcrBlock {
                text: "Revenue $42,000".into(),
                text_raw: "Revenue $42,000".into(),
                confidence: 0.94,
                logical_bbox: LogicalRect::new(500.0, 300.0, 180.0, 24.0),
                image_bbox: PhysicalRect::new(500, 300, 180, 24),
                words: vec![],
            },
        ];

        let visual_boxes = vec![VisualBox {
            label: "gear_icon".into(),
            confidence: 0.88,
            logical_bbox: LogicalRect::new(1180.0, 40.0, 32.0, 32.0),
            image_bbox: PhysicalRect::new(1180, 40, 32, 32),
        }];

        let tf = CaptureTransform::identity(1280, 800);
        let policy = SafetyPolicy::default();
        let fused = fuse_tri_layer(&root, &ocr_blocks, &visual_boxes, &tf, &policy);

        // Button enriched with OCR name
        let btn = fused
            .iter()
            .find(|el| el.role == A11yRole::Button)
            .expect("button present");
        assert_eq!(btn.source, ElementSource::A11yAndOcr);
        assert_eq!(btn.name, "Deploy");

        // Canvas OCR block preserved as distinct element (NOT swallowed by Window/Panel)
        let canvas_ocr = fused
            .iter()
            .find(|el| el.source == ElementSource::Ocr && el.name == "Revenue $42,000");
        assert!(canvas_ocr.is_some(), "OCR element must not be swallowed");

        // Visual icon preserved as distinct element (NOT swallowed by Window/Panel)
        let icon = fused
            .iter()
            .find(|el| el.source == ElementSource::VisualIcon && el.name == "gear_icon");
        assert!(icon.is_some(), "VisualIcon element must not be swallowed");
    }
}
