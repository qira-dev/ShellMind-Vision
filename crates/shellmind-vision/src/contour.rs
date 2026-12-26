use image::RgbaImage;
use shellmind_core::{CaptureTransform, PhysicalRect, VisualBox};

use crate::preprocess::rec709_saturation_channel;

/// Pure-Rust fast UI component & icon contour detector.
///
/// Uses gradient edge energy on the Rec.709+saturation channel and connected-component
/// grid clustering to locate salient visual buttons/icons on non-accessible canvases
/// without requiring external ML weights.
pub fn detect_visual_boxes(img: &RgbaImage, transform: &CaptureTransform) -> Vec<VisualBox> {
    let (w, h) = img.dimensions();
    if w < 16 || h < 16 {
        return Vec::new();
    }

    let gray = rec709_saturation_channel(img);

    // Downsample edge energy onto a 4x4 cell grid for O(N) sub-5ms detection.
    let cell = 4_u32;
    let gw = (w / cell) as usize;
    let gh = (h / cell) as usize;
    if gw < 3 || gh < 3 {
        return Vec::new();
    }

    let mut active = vec![false; gw * gh];
    let edge_threshold = 28_i32;

    for gy in 0..gh {
        for gx in 0..gw {
            let mut hits = 0_u32;
            let x0 = (gx as u32) * cell;
            let y0 = (gy as u32) * cell;
            for dy in 0..cell {
                let y = (y0 + dy).min(h - 2).max(1);
                for dx in 0..cell {
                    let x = (x0 + dx).min(w - 2).max(1);
                    let grad_x = i32::from(gray.get_pixel(x + 1, y)[0])
                        - i32::from(gray.get_pixel(x - 1, y)[0]);
                    let grad_y = i32::from(gray.get_pixel(x, y + 1)[0])
                        - i32::from(gray.get_pixel(x, y - 1)[0]);
                    if grad_x.abs() + grad_y.abs() >= edge_threshold {
                        hits += 1;
                    }
                }
            }
            if hits >= 2 {
                active[gy * gw + gx] = true;
            }
        }
    }

    // BFS connected components across active cells.
    let mut visited = vec![false; gw * gh];
    let mut boxes = Vec::new();
    let mut queue = std::collections::VecDeque::new();

    for gy in 0..gh {
        for gx in 0..gw {
            let idx = gy * gw + gx;
            if !active[idx] || visited[idx] {
                continue;
            }
            visited[idx] = true;
            queue.push_back((gx, gy));

            let mut min_x = gx;
            let mut max_x = gx;
            let mut min_y = gy;
            let mut max_y = gy;
            let mut count = 0_usize;

            while let Some((cx, cy)) = queue.pop_front() {
                count += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let neighbors = [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ];
                for (nx, ny) in neighbors {
                    if nx < gw && ny < gh {
                        let nidx = ny * gw + nx;
                        if active[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let px_x = (min_x as u32) * cell;
            let px_y = (min_y as u32) * cell;
            let px_w = ((max_x - min_x + 1) as u32) * cell;
            let px_h = ((max_y - min_y + 1) as u32) * cell;

            // Filter tiny noise (< 12x12) and full-frame borders (> 90% of frame).
            let too_small = px_w < 12 || px_h < 12;
            let too_large = px_w > (w * 9 / 10) && px_h > (h * 9 / 10);
            if too_small || too_large {
                continue;
            }

            let area_cells = ((max_x - min_x + 1) * (max_y - min_y + 1)) as f32;
            let fill_ratio = (count as f32 / area_cells).clamp(0.1, 1.0);
            let image_bbox = PhysicalRect::new(px_x as i32, px_y as i32, px_w, px_h);
            let logical_bbox = transform.physical_to_logical_rect(image_bbox);

            boxes.push(VisualBox {
                label: format!("ui_box_{}", boxes.len() + 1),
                confidence: (0.5 + fill_ratio * 0.45).min(0.95),
                logical_bbox,
                image_bbox,
            });
        }
    }

    boxes
}

/// Minimum connected-component icon size in physical pixels (locked `m4_03`: 6-8 px).
pub const MIN_ICON_SIZE_PX: u32 = 6;

/// Minimum standalone 1px divider length in physical pixels (locked `geo_33`: 12-32 px).
pub const MIN_DIVIDER_LEN_PX: u32 = 12;

/// Maximum raw visual components emitted per frame (locked `geo_13`).
pub const MAX_RAW_COMPONENTS_PER_FRAME: usize = 1024;

/// Maximum visual containment nesting depth (locked `geo_14`).
pub const MAX_CONTAINMENT_DEPTH: usize = 16;

/// Default dirty-rect ROI halo expansion in physical pixels (locked `geo_27`: 4-16 px).
pub const DIRTY_ROI_HALO_PX: u32 = 8;

/// Packed 1-bit edge map storing one edge bit per pixel (locked `geo_45`).
#[derive(Debug, Clone)]
pub struct EdgeBitset {
    width: usize,
    height: usize,
    words: Vec<u64>,
}

impl EdgeBitset {
    /// Allocates a zeroed 1-bit edge map for `width x height` pixels.
    #[must_use]
    pub fn new(width: usize, height: usize) -> Self {
        let bits = width.saturating_mul(height);
        let word_count = bits.div_ceil(64);
        Self {
            width,
            height,
            words: vec![0u64; word_count],
        }
    }

    /// Sets the edge bit at `(x, y)`.
    pub fn set(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            let idx = y * self.width + x;
            self.words[idx / 64] |= 1u64 << (idx % 64);
        }
    }

    /// Returns `true` if the edge bit at `(x, y)` is set.
    #[must_use]
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.width && y < self.height {
            let idx = y * self.width + x;
            (self.words[idx / 64] & (1u64 << (idx % 64))) != 0
        } else {
            false
        }
    }
}

/// Pure-Rust native 1px exact Scharr/Sobel contour & divider detector (v5.0 M4).
///
/// Uses a packed 1-bit [`EdgeBitset`] (`geo_45`) and **8-connectivity** BFS (`geo_11`)
/// to preserve thin 1px dividers (`>= 12 px`) and small icons (`>= 6x6 px`).
/// Caps emitted boxes at [`MAX_RAW_COMPONENTS_PER_FRAME`] (`1024`).
#[must_use]
pub fn detect_visual_boxes_1px(img: &RgbaImage, transform: &CaptureTransform) -> Vec<VisualBox> {
    let (w, h) = img.dimensions();
    if w < 3 || h < 3 {
        return Vec::new();
    }
    let uw = w as usize;
    let uh = h as usize;
    let gray = rec709_saturation_channel(img);
    let mut edges = EdgeBitset::new(uw, uh);
    // Scharr-weighted threshold comparable to v4 Sobel edge energy.
    let scharr_threshold = 96_i32;

    for y in 1..(h - 1) {
        for x in 1..(w - 1) {
            let tl = i32::from(gray.get_pixel(x - 1, y - 1)[0]);
            let tc = i32::from(gray.get_pixel(x, y - 1)[0]);
            let tr = i32::from(gray.get_pixel(x + 1, y - 1)[0]);
            let ml = i32::from(gray.get_pixel(x - 1, y)[0]);
            let mr = i32::from(gray.get_pixel(x + 1, y)[0]);
            let bl = i32::from(gray.get_pixel(x - 1, y + 1)[0]);
            let bc = i32::from(gray.get_pixel(x, y + 1)[0]);
            let br = i32::from(gray.get_pixel(x + 1, y + 1)[0]);

            let gx = 3 * (tr - tl) + 10 * (mr - ml) + 3 * (br - bl);
            let gy = 3 * (bl - tl) + 10 * (bc - tc) + 3 * (br - tr);
            if gx.abs() + gy.abs() >= scharr_threshold {
                edges.set(x as usize, y as usize);
            }
        }
    }

    let mut visited = EdgeBitset::new(uw, uh);
    let mut queue = std::collections::VecDeque::new();
    let mut boxes = Vec::new();

    for y in 1..(uh - 1) {
        for x in 1..(uw - 1) {
            if !edges.get(x, y) || visited.get(x, y) {
                continue;
            }
            visited.set(x, y);
            queue.push_back((x, y));

            let mut min_x = x;
            let mut max_x = x;
            let mut min_y = y;
            let mut max_y = y;
            let mut count = 0_usize;

            while let Some((cx, cy)) = queue.pop_front() {
                count += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                // 8-connectivity (locked `geo_11`).
                let y_lo = cy.saturating_sub(1);
                let y_hi = (cy + 1).min(uh - 1);
                let x_lo = cx.saturating_sub(1);
                let x_hi = (cx + 1).min(uw - 1);
                for ny in y_lo..=y_hi {
                    for nx in x_lo..=x_hi {
                        if (nx != cx || ny != cy) && edges.get(nx, ny) && !visited.get(nx, ny) {
                            visited.set(nx, ny);
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let px_w = (max_x - min_x + 1) as u32;
            let px_h = (max_y - min_y + 1) as u32;
            let is_icon = px_w >= MIN_ICON_SIZE_PX && px_h >= MIN_ICON_SIZE_PX;
            let is_horiz_divider = px_w >= MIN_DIVIDER_LEN_PX && px_h <= 4;
            let is_vert_divider = px_h >= MIN_DIVIDER_LEN_PX && px_w <= 4;
            let too_large = px_w > (w * 9 / 10) && px_h > (h * 9 / 10);
            if (!is_icon && !is_horiz_divider && !is_vert_divider) || too_large {
                continue;
            }

            let area = ((px_w as f32) * (px_h as f32)).max(1.0);
            let density = (count as f32 / area).clamp(0.05, 1.0);
            let image_bbox = PhysicalRect::new(min_x as i32, min_y as i32, px_w, px_h);
            let logical_bbox = transform.physical_to_logical_rect(image_bbox);
            let label = if is_horiz_divider || is_vert_divider {
                format!("divider_{}", boxes.len() + 1)
            } else {
                format!("ui_box_{}", boxes.len() + 1)
            };

            boxes.push(VisualBox {
                label,
                confidence: (0.55 + density * 0.40).min(0.95),
                logical_bbox,
                image_bbox,
            });
            if boxes.len() >= MAX_RAW_COMPONENTS_PER_FRAME {
                return boxes;
            }
        }
    }

    boxes
}

/// Auto-dispatches between the native 1px contour detector and the legacy 4x4 grid detector
/// honoring the runtime kill-switch `SHELLMIND_CONTOUR_MODE=4x4`.
#[must_use]
pub fn detect_visual_boxes_auto(img: &RgbaImage, transform: &CaptureTransform) -> Vec<VisualBox> {
    if std::env::var("SHELLMIND_CONTOUR_MODE").is_ok_and(|v| v.eq_ignore_ascii_case("4x4")) {
        detect_visual_boxes(img, transform)
    } else {
        detect_visual_boxes_1px(img, transform)
    }
}

/// ROI-scoped 1px contour detection expanding `roi` by [`DIRTY_ROI_HALO_PX`].
/// Falls back to full-frame detection when the expanded ROI covers >= 50% of the frame (`geo_40`).
#[must_use]
pub fn detect_visual_boxes_1px_roi(
    img: &RgbaImage,
    roi: PhysicalRect,
    transform: &CaptureTransform,
) -> Vec<VisualBox> {
    let (w, h) = img.dimensions();
    let pad = i64::from(DIRTY_ROI_HALO_PX);
    let x0 = (i64::from(roi.x) - pad).clamp(0, i64::from(w));
    let y0 = (i64::from(roi.y) - pad).clamp(0, i64::from(h));
    let x1 = (i64::from(roi.x) + i64::from(roi.width) + pad).clamp(0, i64::from(w));
    let y1 = (i64::from(roi.y) + i64::from(roi.height) + pad).clamp(0, i64::from(h));
    let rw = (x1 - x0).max(0) as u32;
    let rh = (y1 - y0).max(0) as u32;
    let frame_area = (u64::from(w) * u64::from(h)).max(1);
    let roi_area = u64::from(rw) * u64::from(rh);
    if rw < 3 || rh < 3 || roi_area * 2 >= frame_area {
        return detect_visual_boxes_1px(img, transform);
    }

    let sub = image::imageops::crop_imm(img, x0 as u32, y0 as u32, rw, rh).to_image();
    let mut boxes = detect_visual_boxes_1px(&sub, transform);
    for b in &mut boxes {
        b.image_bbox.x += x0 as i32;
        b.image_bbox.y += y0 as i32;
        b.logical_bbox = transform.physical_to_logical_rect(b.image_bbox);
    }
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn detects_distinct_buttons_on_canvas() {
        let mut img = RgbaImage::from_pixel(240, 120, Rgba([24, 24, 28, 255]));
        // Draw two distinct high-contrast buttons.
        for y in 20..52 {
            for x in 20..96 {
                img.put_pixel(x, y, Rgba([52, 130, 246, 255]));
            }
            for x in 130..210 {
                img.put_pixel(x, y, Rgba([34, 197, 94, 255]));
            }
        }
        let tf = CaptureTransform::identity(240, 120);
        let boxes = detect_visual_boxes(&img, &tf);
        assert_eq!(boxes.len(), 2);
    }

    #[test]
    fn detector_1px_finds_thin_divider_and_small_10px_icon() {
        let mut img = RgbaImage::from_pixel(160, 100, Rgba([250, 250, 250, 255]));
        // Draw a 1px horizontal divider across x=20..120 at y=30.
        for x in 20..120 {
            img.put_pixel(x, 30, Rgba([20, 20, 20, 255]));
        }
        // Draw a compact 10x10 icon at (40, 60).
        for y in 60..70 {
            for x in 40..50 {
                img.put_pixel(x, y, Rgba([10, 90, 220, 255]));
            }
        }
        let tf = CaptureTransform::identity(160, 100);
        let boxes = detect_visual_boxes_1px(&img, &tf);
        assert!(
            boxes.iter().any(|b| b.label.starts_with("divider_")),
            "expected divider in {boxes:?}"
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.image_bbox.width >= 10 && b.image_bbox.height >= 10),
            "expected 10x10 icon in {boxes:?}"
        );
    }
}
