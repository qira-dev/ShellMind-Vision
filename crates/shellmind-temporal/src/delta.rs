//! Exact `move_rects` -> `dirty_rects` compositor and bounded dirty-rect coalescing.
//!
//! **Ordering invariant:** Hardware `move_rects` MUST always be applied **before**
//! `dirty_rects` (Windows DXGI / macOS / Wayland contract).

use shellmind_core::{PhysicalRect, Result, VisionError};
use shellmind_platform::MoveRect;

/// Maximum width of a blinking text caret ignored by the stability gate (locked `tmp_11`).
pub const BLINK_CARET_MAX_W_PX: u32 = 4;

/// Maximum height of a blinking text caret ignored by the stability gate (locked `tmp_11`).
pub const BLINK_CARET_MAX_H_PX: u32 = 24;

/// Maximum bounding-box merge waste ratio cap (locked `tmp_45`: 1.3-1.5).
pub const DIRTY_MERGE_MAX_WASTE_RATIO: f64 = 1.4;

/// Compact frame geometry layout passed to [`apply_move_and_dirty_rects`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bytes_per_pixel: usize,
}

/// Reconstructs `dst` from `prev` and `curr_dirty_src` by applying **`move_rects` FIRST**
/// (reading from immutable `prev` so overlapping copies never corrupt), then overlaying `dirty_rects`.
pub fn apply_move_and_dirty_rects(
    prev: &[u8],
    curr_dirty_src: &[u8],
    dst: &mut [u8],
    layout: FrameLayout,
    move_rects: &[MoveRect],
    dirty_rects: &[PhysicalRect],
) -> Result<()> {
    let FrameLayout {
        width,
        height,
        stride,
        bytes_per_pixel,
    } = layout;
    let required = stride
        .checked_mul(height as usize)
        .ok_or_else(|| VisionError::PayloadTooLarge("frame buffer size overflow".into()))?;
    if prev.len() < required || curr_dirty_src.len() < required || dst.len() < required {
        return Err(VisionError::InvalidInput(
            "buffer too small for declared frame dimensions and stride".into(),
        ));
    }

    dst[..required].copy_from_slice(&prev[..required]);

    // Step 1: Apply all move_rects strictly BEFORE dirty_rects, reading from immutable `prev`.
    for mv in move_rects {
        let rw = mv.dst_rect.width.min(width);
        let rh = mv.dst_rect.height.min(height);
        for row in 0..rh {
            let src_y = i64::from(mv.src_point.y) + i64::from(row);
            let dst_y = i64::from(mv.dst_rect.y) + i64::from(row);
            if src_y < 0 || dst_y < 0 || src_y >= i64::from(height) || dst_y >= i64::from(height) {
                continue;
            }
            let src_x0 = i64::from(mv.src_point.x);
            let dst_x0 = i64::from(mv.dst_rect.x);
            if src_x0 < 0 || dst_x0 < 0 {
                continue;
            }
            let max_w = i64::from(width)
                .saturating_sub(src_x0)
                .min(i64::from(width).saturating_sub(dst_x0))
                .min(i64::from(rw));
            if max_w <= 0 {
                continue;
            }
            let row_bytes = (max_w as usize) * bytes_per_pixel;
            let src_off = (src_y as usize) * stride + (src_x0 as usize) * bytes_per_pixel;
            let dst_off = (dst_y as usize) * stride + (dst_x0 as usize) * bytes_per_pixel;
            dst[dst_off..dst_off + row_bytes].copy_from_slice(&prev[src_off..src_off + row_bytes]);
        }
    }

    // Step 2: Overlay dirty_rects strictly AFTER move_rects.
    for rect in dirty_rects {
        let x0 = i64::from(rect.x).clamp(0, i64::from(width));
        let y0 = i64::from(rect.y).clamp(0, i64::from(height));
        let x1 = (i64::from(rect.x) + i64::from(rect.width)).clamp(0, i64::from(width));
        let y1 = (i64::from(rect.y) + i64::from(rect.height)).clamp(0, i64::from(height));
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let row_bytes = ((x1 - x0) as usize) * bytes_per_pixel;
        for y in y0..y1 {
            let off = (y as usize) * stride + (x0 as usize) * bytes_per_pixel;
            dst[off..off + row_bytes].copy_from_slice(&curr_dirty_src[off..off + row_bytes]);
        }
    }

    Ok(())
}

/// Returns `true` when `dirty_rects` contains only a tiny blinking text-cursor-sized rect.
#[must_use]
pub fn is_blinking_caret_only(dirty_rects: &[PhysicalRect]) -> bool {
    !dirty_rects.is_empty()
        && dirty_rects
            .iter()
            .all(|r| r.width <= BLINK_CARET_MAX_W_PX && r.height <= BLINK_CARET_MAX_H_PX)
}

/// Coalesces adjacent/overlapping dirty rects only when the merged bounding-box area does
/// not exceed `max_waste_ratio` times the sum of individual areas (`tmp_45`).
#[must_use]
pub fn merge_dirty_rects_bounded(
    rects: &[PhysicalRect],
    max_waste_ratio: f64,
) -> Vec<PhysicalRect> {
    let mut out = rects.to_vec();
    let ratio_cap = max_waste_ratio.max(1.0);
    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        'outer: for i in 0..out.len() {
            for j in (i + 1)..out.len() {
                let a = out[i];
                let b = out[j];
                let union = rect_union(a, b);
                let area_sum = (u64::from(a.width) * u64::from(a.height)
                    + u64::from(b.width) * u64::from(b.height))
                .max(1);
                let union_area = u64::from(union.width) * u64::from(union.height);
                if (union_area as f64) <= (area_sum as f64) * ratio_cap {
                    out[i] = union;
                    out.remove(j);
                    merged_any = true;
                    break 'outer;
                }
            }
        }
    }
    out
}

fn rect_union(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (i64::from(a.x) + i64::from(a.width)).max(i64::from(b.x) + i64::from(b.width));
    let y1 = (i64::from(a.y) + i64::from(a.height)).max(i64::from(b.y) + i64::from(b.height));
    PhysicalRect::new(
        x0,
        y0,
        (x1 - i64::from(x0)).max(0) as u32,
        (y1 - i64::from(y0)).max(0) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_rects_apply_strictly_before_dirty_rects() {
        let w = 8u32;
        let h = 2u32;
        let bpp = 4usize;
        let stride = (w as usize) * bpp;
        let mut prev = vec![0u8; stride * (h as usize)];
        // Row 0, x=0 has red pixel (255,0,0,255)
        prev[0] = 255;
        prev[3] = 255;

        let mut curr_dirty = prev.clone();
        // Dirty rect overwrites destination (x=2,y=0) with green (0,255,0,255)
        curr_dirty[2 * 4] = 0;
        curr_dirty[2 * 4 + 1] = 255;
        curr_dirty[2 * 4 + 3] = 255;

        let mut dst = vec![0u8; prev.len()];
        let moves = vec![MoveRect {
            src_point: shellmind_core::PhysicalPoint::new(0, 0),
            dst_rect: PhysicalRect::new(2, 0, 1, 1),
        }];
        let dirties = vec![PhysicalRect::new(2, 0, 1, 1)];
        apply_move_and_dirty_rects(
            &prev,
            &curr_dirty,
            &mut dst,
            FrameLayout {
                width: w,
                height: h,
                stride,
                bytes_per_pixel: bpp,
            },
            &moves,
            &dirties,
        )
        .unwrap();

        // Dirty green must win over moved red because dirty_rects apply AFTER move_rects.
        assert_eq!(&dst[8..12], &[0, 255, 0, 255]);
    }

    #[test]
    fn blinking_caret_filter_and_bounded_merge() {
        assert!(is_blinking_caret_only(&[PhysicalRect::new(10, 10, 2, 18)]));
        assert!(!is_blinking_caret_only(&[PhysicalRect::new(
            10, 10, 40, 20
        )]));

        let adjacent = [
            PhysicalRect::new(0, 0, 10, 10),
            PhysicalRect::new(10, 0, 10, 10),
        ];
        assert_eq!(
            merge_dirty_rects_bounded(&adjacent, DIRTY_MERGE_MAX_WASTE_RATIO).len(),
            1
        );

        let far = [
            PhysicalRect::new(0, 0, 10, 10),
            PhysicalRect::new(500, 500, 10, 10),
        ];
        assert_eq!(
            merge_dirty_rects_bounded(&far, DIRTY_MERGE_MAX_WASTE_RATIO).len(),
            2
        );
    }
}
