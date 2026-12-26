use shellmind_core::{
    A11yNode, A11yRole, A11yState, CaptureTransform, CapturedFrame, ConflictRecord, ElementSource,
    EvidenceCrop, ImageFormat, OcrBlock, OcrCandidate, PhysicalRect, SafetyPolicy, UiElement,
    VisualBox, sha256_hex,
};

use crate::calibration::{BucketThresholds, EVIDENCE_CROP_PADDING_PX, MAX_ACQUIRE_CROPS_PER_FRAME};
use crate::preprocess::{encode_rgba, frame_rgba_slice};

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

/// Output of v5.0 conflict-preserving Tri-Layer Fusion.
///
/// Unlike v4 [`fuse_tri_layer`], disagreements between Accessibility text and live OCR
/// are **never** silently dropped; they produce explicit [`ConflictRecord`] entries and
/// lossless PNG [`EvidenceCrop`] artifacts (suppressing password fields).
#[derive(Debug, Clone, PartialEq)]
pub struct FusionV5Output {
    pub elements: Vec<UiElement>,
    pub conflicts: Vec<ConflictRecord>,
    pub evidence_crops: Vec<EvidenceCrop>,
}

/// Returns `true` when `text` contains punctuation/tokens where a single dropped character
/// changes meaning (URLs, file paths, digits, or code symbols; locked `bcea_14`).
#[must_use]
pub fn is_strict_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("://")
        || text.chars().any(|c| {
            c.is_ascii_digit() || matches!(c, '/' | '\\' | ':' | '=' | ';' | '@' | '$' | '%')
        })
}

/// Encodes a padded lossless PNG evidence crop from `frame` and returns its [`EvidenceCrop`]
/// with SHA-256 digest. Returns `None` if frame bounds or encoding fail (never panics).
#[must_use]
pub fn crop_lossless_png_evidence(
    frame: &CapturedFrame,
    image_bbox: PhysicalRect,
    reason: &str,
) -> Option<EvidenceCrop> {
    let rgba = frame_rgba_slice(frame).ok()?;
    let pad = i64::from(EVIDENCE_CROP_PADDING_PX);
    let max_w = i64::from(frame.width);
    let max_h = i64::from(frame.height);
    let x0 = (i64::from(image_bbox.x) - pad).clamp(0, max_w);
    let y0 = (i64::from(image_bbox.y) - pad).clamp(0, max_h);
    let x1 = (i64::from(image_bbox.x) + i64::from(image_bbox.width) + pad).clamp(0, max_w);
    let y1 = (i64::from(image_bbox.y) + i64::from(image_bbox.height) + pad).clamp(0, max_h);
    let w = u32::try_from(x1.saturating_sub(x0)).ok()?;
    let h = u32::try_from(y1.saturating_sub(y0)).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    let x0_usize = usize::try_from(x0).ok()?;
    let y0_usize = usize::try_from(y0).ok()?;
    let src_stride = usize::try_from(frame.width).ok()?.checked_mul(4)?;
    let dst_row = usize::try_from(w).ok()?.checked_mul(4)?;
    let h_usize = usize::try_from(h).ok()?;
    let dst_len = dst_row.checked_mul(h_usize)?;
    let mut crop_rgba = vec![0u8; dst_len];
    for row in 0..h_usize {
        let src_start = y0_usize
            .checked_add(row)?
            .checked_mul(src_stride)?
            .checked_add(x0_usize.checked_mul(4)?)?;
        let src_end = src_start.checked_add(dst_row)?;
        let dst_start = row.checked_mul(dst_row)?;
        let dst_end = dst_start.checked_add(dst_row)?;
        crop_rgba[dst_start..dst_end].copy_from_slice(rgba.get(src_start..src_end)?);
    }
    let img = image::RgbaImage::from_raw(w, h, crop_rgba)?;
    let png_bytes = encode_rgba(&img, ImageFormat::Png).ok()?;
    let sha = sha256_hex(&png_bytes);
    let phys = PhysicalRect::new(i32::try_from(x0).ok()?, i32::try_from(y0).ok()?, w, h);
    let logical = frame.transform.physical_to_logical_rect(phys);
    EvidenceCrop::new_lossless_png(phys, logical, sha, reason.to_string()).ok()
}

/// Conflict-preserving v5.0 Tri-Layer Fusion Engine.
///
/// - Never silently drops conflicting A11y vs OCR readings.
/// - Never trusts A11y `confidence: 1.0` blindly when live OCR contradicts a non-empty name.
/// - Suppresses conflict emission & PNG crops on password fields (`SafetyPolicy`).
#[must_use]
pub fn fuse_tri_layer_v5(
    a11y_root: &A11yNode,
    ocr_blocks: &[OcrBlock],
    visual_boxes: &[VisualBox],
    frame: Option<&CapturedFrame>,
    transform: &CaptureTransform,
    policy: &SafetyPolicy,
    thresholds: &BucketThresholds,
) -> FusionV5Output {
    let mut elements = flatten_a11y_to_elements(a11y_root, transform, policy);
    let mut conflicts = Vec::new();
    let mut evidence_crops = Vec::new();
    let mut next_idx = elements.len() + 1;

    for block in ocr_blocks {
        let block_center = block.logical_bbox.center();
        if let Some(best_idx) = find_best_merge_candidate(&elements, block.logical_bbox, 0.35) {
            let existing = &mut elements[best_idx];
            if existing.role == A11yRole::PasswordInput || existing.states.password {
                continue;
            }
            if existing.source == ElementSource::A11y {
                existing.source = ElementSource::A11yAndOcr;
            }
            let a11y_trimmed = existing.name.trim();
            let ocr_trimmed = block.text.trim();
            if a11y_trimmed.is_empty() && !ocr_trimmed.is_empty() {
                existing.name.clone_from(&block.text);
                existing.confidence = block.confidence;
            } else if !a11y_trimmed.is_empty()
                && !ocr_trimmed.is_empty()
                && !a11y_trimmed.eq_ignore_ascii_case(ocr_trimmed)
            {
                let strict = is_strict_token(a11y_trimmed) || is_strict_token(ocr_trimmed);
                let subtype = if strict {
                    "strict_token_conflict"
                } else {
                    "prose_mismatch"
                };
                // Do not retain blind confidence 1.0 when live pixels contradict A11y DOM.
                existing.confidence = existing.confidence.min(block.confidence.clamp(0.0, 0.5));
                let crop = if evidence_crops.len() < MAX_ACQUIRE_CROPS_PER_FRAME {
                    frame.and_then(|f| {
                        crop_lossless_png_evidence(f, block.image_bbox, "a11y_ocr_mismatch")
                    })
                } else {
                    None
                };
                if let Some(c) = &crop {
                    evidence_crops.push(c.clone());
                }
                conflicts.push(ConflictRecord {
                    element_ref: existing.ref_id.clone(),
                    a11y_text: Some(existing.name.clone()),
                    ocr_candidates: vec![OcrCandidate {
                        engine: "primary".into(),
                        text: block.text.clone(),
                        score: Some(block.confidence),
                    }],
                    evidence_crop: crop,
                    subtype: Some(subtype.into()),
                });
            }
            continue;
        }

        // Unmatched OCR block: check BCEA threshold to flag borderline/low-conf evidence.
        if block.confidence < thresholds.tau_plus
            && evidence_crops.len() < MAX_ACQUIRE_CROPS_PER_FRAME
            && let Some(c) =
                frame.and_then(|f| crop_lossless_png_evidence(f, block.image_bbox, "low_conf_bcea"))
        {
            evidence_crops.push(c);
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

    merge_visual_boxes(&mut elements, visual_boxes, transform, 0.30);

    // Build ref remap so ConflictRecord.element_ref stays synced after monotonic re-numbering.
    for (idx, el) in elements.iter_mut().enumerate() {
        let new_ref = format!("@e{}", idx + 1);
        if el.ref_id != new_ref {
            for conflict in &mut conflicts {
                if conflict.element_ref == el.ref_id {
                    conflict.element_ref.clone_from(&new_ref);
                }
            }
            el.ref_id = new_ref;
        }
    }

    FusionV5Output {
        elements,
        conflicts,
        evidence_crops,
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

    #[test]
    fn fuse_v5_emits_conflict_and_lossless_png_crop_on_stale_a11y_dom() {
        let root = A11yNode {
            uid: "win".into(),
            role: A11yRole::Window,
            name: "Checkout".into(),
            value: None,
            description: None,
            states: A11yState::default(),
            bounds: Some(LogicalRect::new(0.0, 0.0, 200.0, 100.0)),
            native_handle: None,
            children: vec![
                A11yNode {
                    uid: "price".into(),
                    role: A11yRole::Label,
                    name: "$10.00".into(),
                    value: None,
                    description: None,
                    states: A11yState {
                        enabled: true,
                        visible: true,
                        ..Default::default()
                    },
                    bounds: Some(LogicalRect::new(20.0, 20.0, 80.0, 20.0)),
                    native_handle: None,
                    children: vec![],
                },
                A11yNode {
                    uid: "pw".into(),
                    role: A11yRole::PasswordInput,
                    name: "secret".into(),
                    value: None,
                    description: None,
                    states: A11yState {
                        enabled: true,
                        visible: true,
                        password: true,
                        ..Default::default()
                    },
                    bounds: Some(LogicalRect::new(20.0, 60.0, 80.0, 20.0)),
                    native_handle: None,
                    children: vec![],
                },
            ],
        };

        let ocr_blocks = vec![
            OcrBlock {
                text: "$99.00".into(),
                text_raw: "$99.00".into(),
                confidence: 0.94,
                logical_bbox: LogicalRect::new(20.0, 20.0, 80.0, 20.0),
                image_bbox: PhysicalRect::new(20, 20, 80, 20),
                words: vec![],
            },
            // Must NOT emit conflict or crop for password input.
            OcrBlock {
                text: "hunter2".into(),
                text_raw: "hunter2".into(),
                confidence: 0.99,
                logical_bbox: LogicalRect::new(20.0, 60.0, 80.0, 20.0),
                image_bbox: PhysicalRect::new(20, 60, 80, 20),
                words: vec![],
            },
        ];

        let tf = CaptureTransform::identity(200, 100);
        let frame = CapturedFrame {
            width: 200,
            height: 100,
            rgba: vec![200u8; 200 * 100 * 4],
            sha256: "test-frame".into(),
            transform: tf,
            captured_at: chrono::Utc::now(),
        };
        let out = fuse_tri_layer_v5(
            &root,
            &ocr_blocks,
            &[],
            Some(&frame),
            &tf,
            &SafetyPolicy::default(),
            &BucketThresholds::default(),
        );

        assert_eq!(out.conflicts.len(), 1);
        assert_eq!(
            out.conflicts[0].subtype.as_deref(),
            Some("strict_token_conflict")
        );
        assert_eq!(out.conflicts[0].a11y_text.as_deref(), Some("$10.00"));
        assert_eq!(out.conflicts[0].ocr_candidates[0].text, "$99.00");
        assert!(out.conflicts[0].evidence_crop.is_some());
        assert_eq!(out.evidence_crops.len(), 1);

        let label = out
            .elements
            .iter()
            .find(|el| el.role == A11yRole::Label)
            .expect("label present");
        assert!(label.confidence <= 0.5, "conf={}", label.confidence);
    }
}
