//! Pure-Rust block-based SAD motion-vector estimation & scroll coherence check.

use shellmind_core::{MotionVector, PhysicalRect};

/// Default SAD search radius in pixels (locked `tmp_07`: ±32-64 px).
pub const DEFAULT_SAD_SEARCH_RANGE_PX: i32 = 32;

/// Fraction of motion vectors that must agree in direction to classify as scrolling (`tmp_09`).
pub const SCROLL_COHERENCE_THRESHOLD: f32 = 0.65;

/// Estimates block motion vectors for `dirty_rects` by searching `prev_luma` around
/// each rect inside `[-search_range, +search_range]`.
#[must_use]
pub fn estimate_motion_vectors(
    prev_luma: &[u8],
    curr_luma: &[u8],
    width: u32,
    height: u32,
    rects: &[PhysicalRect],
    search_range: i32,
) -> Vec<MotionVector> {
    let w = width as usize;
    let h = height as usize;
    if prev_luma.len() < w * h || curr_luma.len() < w * h {
        return Vec::new();
    }
    let range = search_range.clamp(0, 64);
    let mut vectors = Vec::with_capacity(rects.len());

    for &rect in rects {
        if rect.width == 0 || rect.height == 0 || rect.x < 0 || rect.y < 0 {
            continue;
        }
        let bx = rect.x;
        let by = rect.y;
        let bw = rect.width.min(width.saturating_sub(bx as u32)) as i32;
        let bh = rect.height.min(height.saturating_sub(by as u32)) as i32;
        if bw <= 0 || bh <= 0 {
            continue;
        }

        let mut best_sad = u64::MAX;
        let mut best_shift_x = 0_i32;
        let mut best_shift_y = 0_i32;
        let step = 4_i32;

        let mut dy = -range;
        while dy <= range {
            let py = by - dy;
            if py >= 0 && py + bh <= height as i32 {
                let mut dx = -range;
                while dx <= range {
                    let px = bx - dx;
                    if px >= 0 && px + bw <= width as i32 {
                        let sad = block_sad(prev_luma, curr_luma, w, (px, py), (bx, by), (bw, bh));
                        if sad < best_sad {
                            best_sad = sad;
                            best_shift_x = dx;
                            best_shift_y = dy;
                        }
                    }
                    dx += step;
                }
            }
            dy += step;
        }

        let max_possible = (u64::from(bw as u32) * u64::from(bh as u32) * 255).max(1);
        let confidence = (1.0 - (best_sad as f32 / max_possible as f32)).clamp(0.0, 1.0);
        vectors.push(MotionVector {
            rect,
            dx_px: best_shift_x as f32,
            dy_px: best_shift_y as f32,
            confidence,
        });
    }

    vectors
}

fn block_sad(
    prev: &[u8],
    curr: &[u8],
    stride: usize,
    prev_origin: (i32, i32),
    curr_origin: (i32, i32),
    size: (i32, i32),
) -> u64 {
    let (px, py) = prev_origin;
    let (cx, cy) = curr_origin;
    let (bw, bh) = size;
    let mut sad = 0_u64;
    for row in 0..bh {
        let p_off = ((py + row) as usize) * stride + (px as usize);
        let c_off = ((cy + row) as usize) * stride + (cx as usize);
        for col in 0..(bw as usize) {
            sad += u64::from(prev[p_off + col].abs_diff(curr[c_off + col]));
        }
    }
    sad
}

/// Returns `true` when at least [`SCROLL_COHERENCE_THRESHOLD`] of non-zero motion vectors
/// share the same dominant vertical or horizontal scroll direction.
#[must_use]
pub fn is_coherent_scroll(vectors: &[MotionVector]) -> bool {
    let moving: Vec<&MotionVector> = vectors
        .iter()
        .filter(|v| v.dx_px.abs() >= 1.0 || v.dy_px.abs() >= 1.0)
        .collect();
    if moving.is_empty() {
        return false;
    }
    let up = moving.iter().filter(|v| v.dy_px < -1.0).count();
    let down = moving.iter().filter(|v| v.dy_px > 1.0).count();
    let left = moving.iter().filter(|v| v.dx_px < -1.0).count();
    let right = moving.iter().filter(|v| v.dx_px > 1.0).count();
    let dominant = up.max(down).max(left).max(right);
    (dominant as f32 / moving.len() as f32) >= SCROLL_COHERENCE_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sad_estimator_detects_vertical_scroll_shift() {
        let w = 32u32;
        let h = 32u32;
        let mut prev = vec![0u8; (w * h) as usize];
        let mut curr = vec![0u8; (w * h) as usize];
        // Draw a bright horizontal bar at y=8..12 in prev, shifted down by +8px to y=16..20 in curr.
        for y in 8..12 {
            for x in 8..24 {
                prev[(y * w + x) as usize] = 240;
                curr[((y + 8) * w + x) as usize] = 240;
            }
        }
        let rect = PhysicalRect::new(8, 16, 16, 4);
        let mv = estimate_motion_vectors(&prev, &curr, w, h, &[rect], 16);
        assert_eq!(mv.len(), 1);
        assert!((mv[0].dy_px - 8.0).abs() < 1e-3);
        assert!(is_coherent_scroll(&mv));
    }
}
