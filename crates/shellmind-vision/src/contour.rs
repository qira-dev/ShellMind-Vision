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
}
