use std::io::Cursor;
use std::path::Path;

use image::Limits;
use image::{DynamicImage, GrayImage, ImageFormat as ImgFmt, ImageReader, Luma, RgbaImage};
use shellmind_core::policy::{MAX_IMAGE_BYTES, read_regular_file_bounded};
use shellmind_core::{CapturedFrame, ImageFormat, Result, VisionError};

/// Maximum decoded image edge dimension allowed (prevents decompression memory bombs).
pub const MAX_DECODED_IMAGE_DIM: u32 = 16_384;

/// Maximum decoded image pixel allocation budget (256 MiB).
pub const MAX_DECODED_IMAGE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Loads an image file (PNG, JPEG, WebP, BMP, TIFF) via single-open `fstat` & 64 MiB bounded read.
pub fn load_image_file(path: &Path) -> Result<(RgbaImage, Vec<u8>)> {
    let bytes = read_regular_file_bounded(path, MAX_IMAGE_BYTES)?;
    let img = decode_image_bytes(&bytes)?;
    Ok((img.to_rgba8(), bytes))
}

/// Decodes PNG, JPEG, WebP, BMP, or TIFF bytes in RAM with strict dimension & allocation caps.
pub fn decode_image_bytes(bytes: &[u8]) -> Result<DynamicImage> {
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(VisionError::PayloadTooLarge(format!(
            "image payload {} bytes exceeds {} byte limit",
            bytes.len(),
            MAX_IMAGE_BYTES
        )));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| VisionError::InvalidInput(format!("failed to sniff image format: {e}")))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODED_IMAGE_DIM);
    limits.max_image_height = Some(MAX_DECODED_IMAGE_DIM);
    limits.max_alloc = Some(MAX_DECODED_IMAGE_ALLOC_BYTES);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| VisionError::InvalidInput(format!("failed to decode image: {e}")))
}

/// Converts a `CapturedFrame` into an `RgbaImage`.
pub fn frame_to_rgba(frame: &CapturedFrame) -> Result<RgbaImage> {
    RgbaImage::from_raw(frame.width, frame.height, frame.rgba.clone()).ok_or_else(|| {
        VisionError::Internal(format!(
            "invalid RGBA buffer length {} for {}x{}",
            frame.rgba.len(),
            frame.width,
            frame.height
        ))
    })
}

/// Encodes an `RgbaImage` directly in RAM to PNG, JPEG, or WebP bytes.
pub fn encode_rgba(img: &RgbaImage, format: ImageFormat) -> Result<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    let dyn_img = DynamicImage::ImageRgba8(img.clone());
    let target_fmt = match format {
        ImageFormat::Png => ImgFmt::Png,
        ImageFormat::Jpeg => ImgFmt::Jpeg,
        ImageFormat::Webp => ImgFmt::WebP,
    };
    if target_fmt == ImgFmt::Jpeg {
        dyn_img
            .to_rgb8()
            .write_to(&mut buf, target_fmt)
            .map_err(|e| VisionError::Internal(format!("JPEG encode failed: {e}")))?;
    } else {
        dyn_img
            .write_to(&mut buf, target_fmt)
            .map_err(|e| VisionError::Internal(format!("image encode failed: {e}")))?;
    }
    Ok(buf.into_inner())
}

/// Computes a Rec.709 luminance + saturation-preserving contrast map so colored text on
/// colored buttons (e.g., white-on-blue, cyan-on-dark) retains sharp edges without blind
/// global dark-mode inversion.
pub fn rec709_saturation_channel(img: &RgbaImage) -> GrayImage {
    let (w, h) = img.dimensions();
    let mut out = GrayImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels() {
        let red = f32::from(px[0]);
        let green = f32::from(px[1]);
        let blue = f32::from(px[2]);
        let luma = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
        let max_c = red.max(green).max(blue);
        let min_c = red.min(green).min(blue);
        let chroma = max_c - min_c;
        // Blend subtle chroma boost for saturated UI accents while keeping neutral tones intact.
        let blended = (luma * 0.85 + (luma + chroma * 0.35).min(255.0) * 0.15).clamp(0.0, 255.0);
        out.put_pixel(x, y, Luma([blended.round() as u8]));
    }
    out
}

/// Applies a fast 3x3 unsharp mask to sharpen small UI/code fonts before OCR.
pub fn unsharp_mask_3x3(gray: &GrayImage, amount: f32) -> GrayImage {
    let (w, h) = gray.dimensions();
    if w < 3 || h < 3 {
        return gray.clone();
    }
    let mut out = gray.clone();
    let amt = amount.clamp(0.0, 2.5);
    for y in 1..(h - 1) {
        for x in 1..(w - 1) {
            let center = f32::from(gray.get_pixel(x, y)[0]);
            let blur = (f32::from(gray.get_pixel(x - 1, y - 1)[0])
                + f32::from(gray.get_pixel(x, y - 1)[0])
                + f32::from(gray.get_pixel(x + 1, y - 1)[0])
                + f32::from(gray.get_pixel(x - 1, y)[0])
                + center
                + f32::from(gray.get_pixel(x + 1, y)[0])
                + f32::from(gray.get_pixel(x - 1, y + 1)[0])
                + f32::from(gray.get_pixel(x, y + 1)[0])
                + f32::from(gray.get_pixel(x + 1, y + 1)[0]))
                / 9.0;
            let sharpened = (center + amt * (center - blur)).clamp(0.0, 255.0);
            out.put_pixel(x, y, Luma([sharpened.round() as u8]));
        }
    }
    out
}

/// Full deterministic OCR preprocessing pipeline (Rec.709 + saturation channel + 3x3 unsharp mask).
pub fn preprocess_for_ocr(img: &RgbaImage) -> GrayImage {
    let channel = rec709_saturation_channel(img);
    unsharp_mask_3x3(&channel, 0.75)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn encodes_and_decodes_png_jpeg_webp_in_ram() {
        let mut img = RgbaImage::from_pixel(32, 24, Rgba([30, 120, 220, 255]));
        for x in 8..24 {
            img.put_pixel(x, 12, Rgba([255, 255, 255, 255]));
        }
        for fmt in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp] {
            let encoded = encode_rgba(&img, fmt).unwrap();
            assert_ne!(encoded.len(), 0);
            let decoded = decode_image_bytes(&encoded).unwrap();
            assert_eq!(decoded.width(), 32);
            assert_eq!(decoded.height(), 24);
        }
        let prep = preprocess_for_ocr(&img);
        assert_eq!(prep.dimensions(), (32, 24));
    }
}
