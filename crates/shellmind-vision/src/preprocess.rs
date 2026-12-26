use std::io::Cursor;
use std::path::Path;

use image::ImageEncoder;
use image::Limits;
use image::codecs::png::{CompressionType, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, ImageFormat as ImgFmt, ImageReader, Luma, RgbaImage};
use shellmind_core::policy::{MAX_IMAGE_BYTES, read_regular_file_bounded};
use shellmind_core::{CapturedFrame, ImageFormat, Result, VisionError};

/// Maximum decoded image edge dimension allowed (prevents decompression memory bombs).
pub const MAX_DECODED_IMAGE_DIM: u32 = 16_384;

/// Maximum decoded image pixel allocation budget (256 MiB).
pub const MAX_DECODED_IMAGE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Median-luminance threshold below which a crop is treated as dark mode and polarity-inverted
/// (Tesseract's LSTM recognizer expects dark text on a light background).
pub const DARK_MODE_MEDIAN_LUMA_THRESHOLD: u8 = 110;

/// Crops whose longest edge is below this many pixels are 2x-upscaled before Tesseract runs.
pub const SMALL_CROP_MAX_DIM: u32 = 600;

/// Upscaling factor applied to small UI crops / low-resolution screenshots.
pub const SMALL_CROP_UPSCALE_FACTOR: f64 = 2.0;

/// Deterministic Tesseract preprocessing result, including the geometric rescaling needed to
/// map Tesseract's coordinate space back onto the original captured frame.
#[derive(Debug, Clone)]
pub struct OcrPreprocessResult {
    /// Sharpened grayscale image actually fed to Tesseract.
    pub gray: GrayImage,
    /// Factor by which the grayscale image was upscaled relative to the source frame.
    pub scale_factor: f64,
    /// True when dark-mode polarity inversion was applied.
    pub inverted: bool,
}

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

/// Zero-copy validated slice borrow over a `CapturedFrame`'s RGBA bytes (avoids ~33 MiB 4K clone).
///
/// # Errors
///
/// Returns [`VisionError::Internal`] if `frame.rgba.len()` does not match `width * height * 4`.
pub fn frame_rgba_slice(frame: &CapturedFrame) -> Result<&[u8]> {
    let expected = usize::try_from(frame.width)
        .ok()
        .and_then(|w| {
            usize::try_from(frame.height)
                .ok()
                .and_then(|h| w.checked_mul(h))
        })
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| {
            VisionError::PayloadTooLarge("frame RGBA dimensions overflow usize".into())
        })?;
    if frame.rgba.len() != expected {
        return Err(VisionError::Internal(format!(
            "invalid RGBA buffer length {} for {}x{} (expected {expected})",
            frame.rgba.len(),
            frame.width,
            frame.height
        )));
    }
    Ok(&frame.rgba)
}

/// Converts a `CapturedFrame` into an owned `RgbaImage`.
pub fn frame_to_rgba(frame: &CapturedFrame) -> Result<RgbaImage> {
    let raw = frame_rgba_slice(frame)?;
    RgbaImage::from_raw(frame.width, frame.height, raw.to_vec()).ok_or_else(|| {
        VisionError::Internal(format!(
            "invalid RGBA buffer length {} for {}x{}",
            frame.rgba.len(),
            frame.width,
            frame.height
        ))
    })
}

/// Encodes an `RgbaImage` directly in RAM to PNG, JPEG, or WebP bytes.
///
/// PNG uses the fast profile (`CompressionType::Fast` + `FilterType::Sub`), which encodes
/// 4K frames 3-4x faster than the default high-compression profile while remaining fully
/// lossless and decoder-compatible.
pub fn encode_rgba(img: &RgbaImage, format: ImageFormat) -> Result<Vec<u8>> {
    match format {
        ImageFormat::Png => {
            let mut buf = Cursor::new(Vec::new());
            PngEncoder::new_with_quality(
                &mut buf,
                CompressionType::Fast,
                image::codecs::png::FilterType::Sub,
            )
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| VisionError::Internal(format!("PNG encode failed: {e}")))?;
            Ok(buf.into_inner())
        }
        ImageFormat::Jpeg => {
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(img.clone())
                .to_rgb8()
                .write_to(&mut buf, ImgFmt::Jpeg)
                .map_err(|e| VisionError::Internal(format!("JPEG encode failed: {e}")))?;
            Ok(buf.into_inner())
        }
        ImageFormat::Webp => {
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(img.clone())
                .write_to(&mut buf, ImgFmt::WebP)
                .map_err(|e| VisionError::Internal(format!("WebP encode failed: {e}")))?;
            Ok(buf.into_inner())
        }
    }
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

/// Computes a stride-sampled median luminance of a grayscale image (O(pixels / stride²), no sort).
fn sampled_median_luma(gray: &GrayImage, stride: u32) -> u8 {
    let stride = stride.max(1);
    let (w, h) = gray.dimensions();
    let mut histogram = [0_u32; 256];
    let mut samples = 0_u32;
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            histogram[usize::from(gray.get_pixel(x, y)[0])] += 1;
            samples += 1;
            x += stride;
        }
        y += stride;
    }
    if samples == 0 {
        return u8::MAX;
    }
    let midpoint = samples / 2;
    let mut cumulative = 0_u32;
    for (luma, count) in histogram.iter().enumerate() {
        cumulative += count;
        if cumulative > midpoint {
            return luma as u8;
        }
    }
    u8::MAX
}

/// Adaptive Tesseract preprocessing:
/// 1. Rec.709 + saturation-preserving grayscale channel.
/// 2. Dark-mode polarity inversion when the sampled median luminance is below
///    [`DARK_MODE_MEDIAN_LUMA_THRESHOLD`] (Tesseract LSTM expects dark-on-light text).
/// 3. `2x` CatmullRom upscaling for small UI crops / low-resolution screenshots
///    (longest edge below [`SMALL_CROP_MAX_DIM`]).
/// 4. 3x3 unsharp mask for crisp small/code fonts.
pub fn preprocess_for_tesseract(img: &RgbaImage) -> OcrPreprocessResult {
    let mut gray = rec709_saturation_channel(img);
    let inverted = sampled_median_luma(&gray, 4) < DARK_MODE_MEDIAN_LUMA_THRESHOLD;
    if inverted {
        for pixel in gray.pixels_mut() {
            pixel[0] = 255 - pixel[0];
        }
    }

    let (w, h) = gray.dimensions();
    let (gray, scale_factor) = if w.max(h) < SMALL_CROP_MAX_DIM && w > 0 && h > 0 {
        (
            image::imageops::resize(
                &gray,
                w.saturating_mul(2),
                h.saturating_mul(2),
                FilterType::CatmullRom,
            ),
            SMALL_CROP_UPSCALE_FACTOR,
        )
    } else {
        (gray, 1.0)
    };

    OcrPreprocessResult {
        gray: unsharp_mask_3x3(&gray, 0.75),
        scale_factor,
        inverted,
    }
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

    #[test]
    fn dark_mode_preprocess_inverts_and_upscales_small_crops_with_exact_box_rescaling() {
        use chrono::Utc;
        use shellmind_core::{CaptureTransform, CapturedFrame, LogicalRect, PhysicalRect};

        use crate::ocr::tesseract::parse_tesseract_tsv_with_scale;

        // 320x200 dark-mode UI crop with a light "text" band (smaller than 600px => 2x upscale).
        let mut img = RgbaImage::from_pixel(320, 200, Rgba([18, 18, 22, 255]));
        for y in 80..100 {
            for x in 40..140 {
                img.put_pixel(x, y, Rgba([235, 235, 235, 255]));
            }
        }

        let prep = preprocess_for_tesseract(&img);
        assert!(prep.inverted, "dark-mode crop must be polarity-inverted");
        assert_eq!(prep.scale_factor, 2.0);
        assert_eq!(prep.gray.dimensions(), (640, 400));
        // Background (18 luma) inverts to near-white; the light band (upscaled 80..280 x
        // 160..200) inverts to dark glyphs.
        assert!(prep.gray.get_pixel(10, 10)[0] > 200);
        assert!(prep.gray.get_pixel(120, 180)[0] < 80);

        // Tesseract boxes are in the 2x preprocessed image and must map back exactly (÷2).
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t40\t20\t100\t30\t97.0\tHello\n";
        let frame = CapturedFrame {
            width: 320,
            height: 200,
            rgba: img.into_raw(),
            transform: CaptureTransform::identity(320, 200),
            captured_at: Utc::now(),
            sha256: "dark-mode-test".into(),
        };
        let blocks = parse_tesseract_tsv_with_scale(tsv, &frame, prep.scale_factor);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].image_bbox, PhysicalRect::new(20, 10, 50, 15));
        assert_eq!(
            blocks[0].logical_bbox,
            LogicalRect::new(20.0, 10.0, 50.0, 15.0)
        );
        assert_eq!(
            blocks[0].words[0].image_bbox,
            PhysicalRect::new(20, 10, 50, 15)
        );

        // Light-mode large crops are neither inverted nor upscaled.
        let light = RgbaImage::from_pixel(800, 600, Rgba([245, 245, 245, 255]));
        let light_prep = preprocess_for_tesseract(&light);
        assert!(!light_prep.inverted);
        assert_eq!(light_prep.scale_factor, 1.0);
        assert_eq!(light_prep.gray.dimensions(), (800, 600));
    }

    #[test]
    fn fast_png_encode_roundtrips_4k_frame_under_slo() {
        use std::time::Instant;

        // 3840x2160 UI-like frame: flat fills, gradient bands, and one high-frequency
        // text row (the expensive case for PNG filtering).
        let mut img = RgbaImage::new(3840, 2160);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let px_val = if (1000..=1100).contains(&y) {
                let v = ((x * 7) ^ (y * 13)) as u8;
                Rgba([v, v.wrapping_add(40), 255 - v, 255])
            } else if y < 1080 {
                Rgba([24 + (y / 24) as u8, 90, 160, 255])
            } else {
                Rgba([240, 242, 245, 255])
            };
            *px = px_val;
        }
        let start = Instant::now();
        let encoded = encode_rgba(&img, ImageFormat::Png).unwrap();
        let elapsed = start.elapsed();
        // Lossless integrity: decode must reproduce exact dimensions.
        let decoded = decode_image_bytes(&encoded).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (3840, 2160));
        // Fast profile SLO: under 1s optimized, 5s in debug builds (CI runs `cargo test`).
        let slo = if cfg!(debug_assertions) { 5.0 } else { 1.0 };
        assert!(
            elapsed.as_secs_f64() < slo,
            "fast PNG 4K encode took {elapsed:?} (SLO < {slo}s)"
        );
    }
}
