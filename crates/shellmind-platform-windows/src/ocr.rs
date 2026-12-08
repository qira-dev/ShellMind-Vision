#![allow(unsafe_code)]

use async_trait::async_trait;
use shellmind_core::{CapturedFrame, OcrBlock, OcrWord, PhysicalRect, Result, VisionError};
use shellmind_platform::NativeOcrEngine;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

use crate::mapping::iso639_2_to_winrt_bcp47;

/// RAII COM MTA apartment guard: calls `CoInitializeEx(COINIT_MULTITHREADED)`, fails explicitly on
/// `RPC_E_CHANGED_MODE`, and calls `CoUninitialize()` on drop when initialized.
struct ComMtaGuard {
    needs_uninit: bool,
}

impl ComMtaGuard {
    fn enter() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Err(VisionError::OcrEngineFailed(
                "COM apartment mismatch (RPC_E_CHANGED_MODE) on WinRT OCR thread".into(),
            ));
        }
        if hr.is_err() {
            return Err(VisionError::OcrEngineFailed(format!(
                "CoInitializeEx(COINIT_MULTITHREADED) failed: {hr:?}"
            )));
        }
        Ok(Self { needs_uninit: true })
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.needs_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Hardware-accelerated WinRT `Windows.Media.Ocr.OcrEngine` adapter.
/// Reports exact `AvailableRecognizerLanguages()` so `OcrRouter` automatically falls back
/// to ONNX/Tesseract for scripts not installed in Windows (e.g., Bengali/Indic).
#[derive(Debug, Default)]
pub struct WinRtOcrEngine;

impl WinRtOcrEngine {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl NativeOcrEngine for WinRtOcrEngine {
    fn engine_name(&self) -> &'static str {
        "windows-winrt-ocr"
    }

    fn supported_languages(&self) -> Vec<String> {
        let handle = std::thread::spawn(|| {
            let Ok(_com) = ComMtaGuard::enter() else {
                return Vec::new();
            };
            let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for lang in langs {
                if let Ok(tag) = lang.LanguageTag() {
                    let s = tag.to_string().to_ascii_lowercase();
                    if s.starts_with("en") && !out.iter().any(|x| x == "eng") {
                        out.push("eng".to_string());
                    }
                    if !out.iter().any(|x| x == &s) {
                        out.push(s);
                    }
                }
            }
            out
        });
        handle.join().unwrap_or_default()
    }

    async fn recognize(
        &self,
        frame: &CapturedFrame,
        languages: &[String],
    ) -> Result<Vec<OcrBlock>> {
        let frame_clone = frame.clone();
        let langs: Vec<String> = if languages.is_empty() {
            vec!["eng".to_string()]
        } else {
            languages.to_vec()
        };

        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("smv-winrt-ocr".into())
            .spawn(move || {
                let res = recognize_blocking(&frame_clone, &langs);
                let _ = tx.send(res);
            })
            .map_err(|e| {
                VisionError::OcrEngineFailed(format!("WinRT OCR thread spawn failed: {e}"))
            })?;

        tokio::time::timeout(std::time::Duration::from_secs(30), rx)
            .await
            .map_err(|_| VisionError::OcrEngineFailed("WinRT OCR timed out after 30s".into()))?
            .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT OCR channel failed: {e}")))?
    }
}

fn create_engine_for_language(lang_code: &str) -> Result<OcrEngine> {
    let bcp47 = iso639_2_to_winrt_bcp47(lang_code);
    let bcp_lc = bcp47.to_ascii_lowercase();
    let prefix = bcp_lc.split('-').next().unwrap_or(&bcp_lc);

    // Prefer an exact installed recognizer language from AvailableRecognizerLanguages so region
    // subtags (e.g., `en-US`, `bn-BD`, `zh-Hans-CN`) resolve cleanly without silent profile fallback.
    if let Ok(available) = OcrEngine::AvailableRecognizerLanguages() {
        for avail in available {
            if let Ok(tag) = avail.LanguageTag() {
                let tag_lc = tag.to_string().to_ascii_lowercase();
                let matches_lang = tag_lc == bcp_lc
                    || tag_lc.starts_with(&format!("{bcp_lc}-"))
                    || tag_lc == prefix
                    || tag_lc.starts_with(&format!("{prefix}-"));
                if matches_lang
                    && OcrEngine::IsLanguageSupported(&avail).unwrap_or(false)
                    && let Ok(engine) = OcrEngine::TryCreateFromLanguage(&avail)
                {
                    return Ok(engine);
                }
            }
        }
    }

    let lang = Language::CreateLanguage(&HSTRING::from(bcp47)).map_err(|e| {
        VisionError::OcrEngineFailed(format!(
            "WinRT Language::CreateLanguage('{bcp47}') failed: {e}"
        ))
    })?;
    if !OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
        return Err(VisionError::OcrEngineFailed(format!(
            "WinRT OcrEngine language '{bcp47}' (from '{lang_code}') is not installed on this Windows host"
        )));
    }
    OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| {
        VisionError::OcrEngineFailed(format!(
            "WinRT OcrEngine::TryCreateFromLanguage('{bcp47}') failed: {e}"
        ))
    })
}

/// Converts RGBA8 -> BGRA8 and proportionally downscales if either dimension exceeds `max_dim`.
/// Returns `(bgra_bytes, scaled_w, scaled_h, scale_x_to_orig, scale_y_to_orig)`.
fn prepare_bgra_bitmap_bytes(
    rgba: &[u8],
    src_width: u32,
    src_height: u32,
    max_dim: u32,
) -> (Vec<u8>, u32, u32, f64, f64) {
    let cap = max_dim.max(64);
    if src_width <= cap && src_height <= cap {
        let mut bgra = rgba.to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        return (bgra, src_width, src_height, 1.0, 1.0);
    }

    let ratio = f64::from(cap) / f64::from(src_width.max(src_height));
    let out_width = ((f64::from(src_width) * ratio).floor() as u32).clamp(1, cap);
    let out_height = ((f64::from(src_height) * ratio).floor() as u32).clamp(1, cap);
    let mut bgra = vec![0_u8; (out_width as usize) * (out_height as usize) * 4];
    for y in 0..out_height {
        let sy = ((u64::from(y) * u64::from(src_height)) / u64::from(out_height)) as usize;
        for x in 0..out_width {
            let sx = ((u64::from(x) * u64::from(src_width)) / u64::from(out_width)) as usize;
            let src_idx = (sy * (src_width as usize) + sx) * 4;
            let dst_idx = ((y as usize) * (out_width as usize) + (x as usize)) * 4;
            if src_idx + 3 < rgba.len() {
                bgra[dst_idx] = rgba[src_idx + 2]; // B
                bgra[dst_idx + 1] = rgba[src_idx + 1]; // G
                bgra[dst_idx + 2] = rgba[src_idx]; // R
                bgra[dst_idx + 3] = 255; // A
            }
        }
    }
    let sx = f64::from(src_width) / f64::from(out_width);
    let sy = f64::from(src_height) / f64::from(out_height);
    (bgra, out_width, out_height, sx, sy)
}

fn recognize_blocking(frame: &CapturedFrame, languages: &[String]) -> Result<Vec<OcrBlock>> {
    let _com = ComMtaGuard::enter()?;

    let mut engines = Vec::with_capacity(languages.len());
    for lang_code in languages {
        engines.push(create_engine_for_language(lang_code)?);
    }

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600);
    let (bgra, bitmap_width, bitmap_height, scale_x, scale_y) =
        prepare_bgra_bitmap_bytes(&frame.rgba, frame.width, frame.height, max_dim);

    let writer = DataWriter::new()
        .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT DataWriter failed: {e}")))?;
    writer
        .WriteBytes(&bgra)
        .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT WriteBytes failed: {e}")))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT DetachBuffer failed: {e}")))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        bitmap_width as i32,
        bitmap_height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| {
        VisionError::OcrEngineFailed(format!("WinRT SoftwareBitmap(Bgra8) failed: {e}"))
    })?;

    let mut all_blocks: Vec<OcrBlock> = Vec::new();

    for engine in &engines {
        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT RecognizeAsync failed: {e}")))?
            .get()
            .map_err(|e| {
                VisionError::OcrEngineFailed(format!("WinRT RecognizeAsync wait failed: {e}"))
            })?;

        let lines = result
            .Lines()
            .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT Lines failed: {e}")))?;

        for line in lines {
            let line_text = line.Text().map(|s| s.to_string()).unwrap_or_default();
            let mut words = Vec::new();
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;

            if let Ok(win_words) = line.Words() {
                for w in win_words {
                    let text = w.Text().map(|s| s.to_string()).unwrap_or_default();
                    let Ok(rect) = w.BoundingRect() else {
                        continue;
                    };
                    let image_bbox = PhysicalRect::new(
                        (f64::from(rect.X) * scale_x).round() as i32,
                        (f64::from(rect.Y) * scale_y).round() as i32,
                        (f64::from(rect.Width) * scale_x).round().max(1.0) as u32,
                        (f64::from(rect.Height) * scale_y).round().max(1.0) as u32,
                    );
                    min_x = min_x.min(image_bbox.x);
                    min_y = min_y.min(image_bbox.y);
                    max_x = max_x.max(image_bbox.x + image_bbox.width as i32);
                    max_y = max_y.max(image_bbox.y + image_bbox.height as i32);
                    let logical_bbox = frame.transform.physical_to_logical_rect(image_bbox);
                    words.push(OcrWord {
                        text: text.clone(),
                        text_raw: text,
                        // Windows.Media.Ocr does not expose per-word confidence; 1.0 denotes
                        // native recognition without synthetic discount.
                        confidence: 1.0,
                        logical_bbox,
                        image_bbox,
                    });
                }
            }

            if words.is_empty() {
                continue;
            }
            let image_bbox = PhysicalRect::new(
                min_x,
                min_y,
                (max_x - min_x).max(1) as u32,
                (max_y - min_y).max(1) as u32,
            );
            let logical_bbox = frame.transform.physical_to_logical_rect(image_bbox);

            // Deduplicate overlapping identical lines when running multi-language WinRT passes.
            let is_dup = all_blocks.iter().any(|existing| {
                existing.text == line_text && existing.logical_bbox.iou(logical_bbox) >= 0.5
            });
            if !is_dup {
                all_blocks.push(OcrBlock {
                    text: line_text.clone(),
                    text_raw: line_text,
                    confidence: 1.0,
                    logical_bbox,
                    image_bbox,
                    words,
                });
            }
        }
    }

    Ok(all_blocks)
}
