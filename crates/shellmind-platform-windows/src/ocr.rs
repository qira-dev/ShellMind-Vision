#![allow(unsafe_code)]

use async_trait::async_trait;
use shellmind_core::{CapturedFrame, OcrBlock, OcrWord, PhysicalRect, Result, VisionError};
use shellmind_platform::NativeOcrEngine;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::core::HSTRING;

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
        let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for lang in langs {
            if let Ok(tag) = lang.LanguageTag() {
                let s = tag.to_string().to_ascii_lowercase();
                if s.starts_with("en") && !out.contains(&"eng".to_string()) {
                    out.push("eng".to_string());
                }
                out.push(s);
            }
        }
        out
    }

    async fn recognize(
        &self,
        frame: &CapturedFrame,
        languages: &[String],
    ) -> Result<Vec<OcrBlock>> {
        let frame_clone = frame.clone();
        let lang_code = languages.first().cloned().unwrap_or_else(|| "en-US".into());

        tokio::task::spawn_blocking(move || recognize_blocking(&frame_clone, &lang_code))
            .await
            .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT OCR join failed: {e}")))?
    }
}

fn recognize_blocking(frame: &CapturedFrame, lang_code: &str) -> Result<Vec<OcrBlock>> {
    let bcp47 = match lang_code {
        "eng" | "en" => "en-US",
        other => other,
    };
    let engine = Language::CreateLanguage(&HSTRING::from(bcp47))
        .ok()
        .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok())
        .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok())
        .ok_or_else(|| {
            VisionError::OcrEngineFailed(format!(
                "WinRT OcrEngine unavailable for language '{bcp47}'"
            ))
        })?;

    let writer = DataWriter::new()
        .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT DataWriter failed: {e}")))?;
    writer
        .WriteBytes(&frame.rgba)
        .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT WriteBytes failed: {e}")))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT DetachBuffer failed: {e}")))?;

    let bitmap = SoftwareBitmap::CreateCopyFromBufferWithAlpha(
        &buffer,
        BitmapPixelFormat::Rgba8,
        frame.width as i32,
        frame.height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| VisionError::OcrEngineFailed(format!("WinRT SoftwareBitmap failed: {e}")))?;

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

    let mut blocks = Vec::new();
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
                    rect.X.round() as i32,
                    rect.Y.round() as i32,
                    rect.Width.round().max(1.0) as u32,
                    rect.Height.round().max(1.0) as u32,
                );
                min_x = min_x.min(image_bbox.x);
                min_y = min_y.min(image_bbox.y);
                max_x = max_x.max(image_bbox.x + image_bbox.width as i32);
                max_y = max_y.max(image_bbox.y + image_bbox.height as i32);
                let logical_bbox = frame.transform.physical_to_logical_rect(image_bbox);
                words.push(OcrWord {
                    text: text.clone(),
                    text_raw: text,
                    confidence: 0.95,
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
        blocks.push(OcrBlock {
            text: line_text.clone(),
            text_raw: line_text,
            confidence: 0.95,
            logical_bbox,
            image_bbox,
            words,
        });
    }

    Ok(blocks)
}
