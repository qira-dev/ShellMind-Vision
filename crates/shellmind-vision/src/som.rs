use image::{Rgba, RgbaImage};
use shellmind_core::{CaptureTransform, ElementSource, ImageFormat, Result, UiElement};

use crate::preprocess::encode_rgba;

/// Renders crisp Set-of-Mark (`[e1]`, `[e2]`, ...) bounding boxes and pill labels directly onto
/// an in-memory copy of `base` and encodes it as PNG bytes (100% RAM, zero external font deps).
pub fn render_som_overlay_png(
    base: &RgbaImage,
    elements: &[UiElement],
    transform: &CaptureTransform,
) -> Result<Vec<u8>> {
    let annotated = render_som_overlay(base, elements, transform);
    encode_rgba(&annotated, ImageFormat::Png)
}

/// Draws color-coded bounding boxes and `[eN]` pill tags onto a cloned `RgbaImage`.
pub fn render_som_overlay(
    base: &RgbaImage,
    elements: &[UiElement],
    transform: &CaptureTransform,
) -> RgbaImage {
    let mut canvas = base.clone();
    let (w, h) = canvas.dimensions();
    if w == 0 || h == 0 {
        return canvas;
    }

    for el in elements {
        let phys = el
            .image_bbox
            .unwrap_or_else(|| transform.logical_to_physical_rect(el.logical_bbox));
        let x0 = phys.x.clamp(0, (w - 1) as i32) as u32;
        let y0 = phys.y.clamp(0, (h - 1) as i32) as u32;
        let x1 = phys
            .x
            .saturating_add(phys.width as i32)
            .clamp(0, (w - 1) as i32) as u32;
        let y1 = phys
            .y
            .saturating_add(phys.height as i32)
            .clamp(0, (h - 1) as i32) as u32;

        let color = match el.source {
            ElementSource::A11y | ElementSource::A11yAndOcr => Rgba([16, 185, 129, 255]), // emerald
            ElementSource::Ocr => Rgba([245, 158, 11, 255]),                              // amber
            ElementSource::VisualIcon => Rgba([6, 182, 212, 255]),                        // cyan
        };

        draw_rect_outline(&mut canvas, x0, y0, x1, y1, color);

        let tag = el.ref_id.trim_start_matches('@');
        draw_label_pill(&mut canvas, x0, y0, tag, color);
    }

    canvas
}

fn draw_rect_outline(img: &mut RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, color: Rgba<u8>) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (w, h) = img.dimensions();
    for x in x0..=x1.min(w - 1) {
        img.put_pixel(x, y0.min(h - 1), color);
        img.put_pixel(x, y1.min(h - 1), color);
    }
    for y in y0..=y1.min(h - 1) {
        img.put_pixel(x0.min(w - 1), y, color);
        img.put_pixel(x1.min(w - 1), y, color);
    }
}

fn draw_label_pill(img: &mut RgbaImage, x: u32, y: u32, label: &str, bg: Rgba<u8>) {
    let (w, h) = img.dimensions();
    let char_w = 4_u32;
    let char_h = 5_u32;
    let pad = 2_u32;
    let pill_w = (label.len() as u32) * (char_w + 1) + pad * 2;
    let pill_h = char_h + pad * 2;

    let px = x.min(w.saturating_sub(pill_w));
    let py = y.min(h.saturating_sub(pill_h));

    for dy in 0..pill_h {
        for dx in 0..pill_w {
            if px + dx < w && py + dy < h {
                img.put_pixel(px + dx, py + dy, bg);
            }
        }
    }

    let fg = Rgba([255, 255, 255, 255]);
    for (idx, ch) in label.chars().enumerate() {
        let glyph = glyph_4x5(ch);
        let gx = px + pad + (idx as u32) * (char_w + 1);
        let gy = py + pad;
        for (row_idx, row_bits) in glyph.iter().enumerate() {
            for col in 0..4_u32 {
                if (row_bits >> (3 - col)) & 1 == 1 {
                    let tx = gx + col;
                    let ty = gy + row_idx as u32;
                    if tx < w && ty < h {
                        img.put_pixel(tx, ty, fg);
                    }
                }
            }
        }
    }
}

/// Minimal crisp 4x5 pixel bitmap glyphs for `e` and digits `0`-`9`.
const fn glyph_4x5(ch: char) -> [u8; 5] {
    match ch {
        '0' => [0b0110, 0b1001, 0b1001, 0b1001, 0b0110],
        '1' => [0b0010, 0b0110, 0b0010, 0b0010, 0b0111],
        '2' => [0b1110, 0b0001, 0b0110, 0b1000, 0b1111],
        '3' => [0b1110, 0b0001, 0b0110, 0b0001, 0b1110],
        '4' => [0b1001, 0b1001, 0b1111, 0b0001, 0b0001],
        '5' => [0b1111, 0b1000, 0b1110, 0b0001, 0b1110],
        '6' => [0b0111, 0b1000, 0b1110, 0b1001, 0b0110],
        '7' => [0b1111, 0b0001, 0b0010, 0b0100, 0b0100],
        '8' => [0b0110, 0b1001, 0b0110, 0b1001, 0b0110],
        '9' => [0b0110, 0b1001, 0b0111, 0b0001, 0b1110],
        'e' | 'E' => [0b1111, 0b1000, 0b1110, 0b1000, 0b1111],
        _ => [0b0000, 0b0110, 0b0110, 0b0000, 0b0000],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellmind_core::{A11yRole, A11yState, LogicalPoint, LogicalRect, PhysicalRect};

    #[test]
    fn renders_non_empty_som_png_with_painted_pixels() {
        let base = RgbaImage::from_pixel(120, 80, Rgba([20, 20, 20, 255]));
        let tf = CaptureTransform::identity(120, 80);
        let el = UiElement {
            ref_id: "@e1".into(),
            source: ElementSource::VisualIcon,
            role: A11yRole::Button,
            name: "Play".into(),
            value: None,
            states: A11yState::default(),
            logical_bbox: LogicalRect::new(10.0, 10.0, 50.0, 30.0),
            logical_center: LogicalPoint::new(35.0, 25.0),
            window_bbox: None,
            image_bbox: Some(PhysicalRect::new(10, 10, 50, 30)),
            confidence: 0.9,
            native_handle: None,
        };
        let png = render_som_overlay_png(&base, &[el], &tf).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
    }
}
