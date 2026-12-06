//! Pure-Rust macOS Apple Vision OCR (`VNRecognizeTextRequest` via `objc2-vision`).
//!
//! Operates 100% in RAM (RGBA8 -> PNG bytes -> `NSData` -> `VNImageRequestHandler`),
//! produces line- and word-level bounding boxes flipped from Vision's bottom-left normalized
//! coordinates to ShellMind's top-left physical & logical coordinate spaces.

#![allow(unsafe_code)]

use async_trait::async_trait;
use image::ImageEncoder;
use image::codecs::png::PngEncoder;
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSRange, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};
use shellmind_core::{CapturedFrame, OcrBlock, OcrWord, Result, VisionError};
use shellmind_platform::NativeOcrEngine;

use crate::mapping::{
    map_iso_to_apple_vision_locale, utf16_word_ranges, vision_norm_bbox_to_physical,
};

/// Native macOS Apple Vision OCR engine (`VNRecognizeTextRequest`, Neural Engine accelerated).
#[derive(Debug, Default)]
pub struct AppleVisionOcrEngine;

impl AppleVisionOcrEngine {
    pub fn new() -> Self {
        Self
    }

    fn query_supported_languages() -> Vec<String> {
        objc2::rc::autoreleasepool(|_| {
            let req = VNRecognizeTextRequest::new();
            req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
            let result = unsafe { req.supportedRecognitionLanguagesAndReturnError() };
            match result {
                Ok(arr) => arr.to_vec().into_iter().map(|s| s.to_string()).collect(),
                Err(_) => Vec::new(),
            }
        })
    }

    fn recognize_blocking(frame: &CapturedFrame, languages: &[String]) -> Result<Vec<OcrBlock>> {
        objc2::rc::autoreleasepool(|_| Self::recognize_in_pool(frame, languages))
    }

    fn recognize_in_pool(frame: &CapturedFrame, languages: &[String]) -> Result<Vec<OcrBlock>> {
        let mut png_bytes = Vec::with_capacity((frame.width as usize) * (frame.height as usize));
        PngEncoder::new(&mut png_bytes)
            .write_image(
                &frame.rgba,
                frame.width,
                frame.height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| VisionError::Internal(format!("Apple Vision PNG encode failed: {e}")))?;

        let req = VNRecognizeTextRequest::new();
        req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        req.setUsesLanguageCorrection(true);

        let supported = Self::query_supported_languages();
        if !languages.is_empty() && !supported.is_empty() {
            let mut matched = Vec::new();
            for lang in languages {
                let mapped = map_iso_to_apple_vision_locale(lang);
                if let Some(exact) = supported.iter().find(|s| {
                    s.eq_ignore_ascii_case(&mapped)
                        || s.split('-')
                            .next()
                            .is_some_and(|p| p.eq_ignore_ascii_case(&mapped))
                }) && !matched.contains(exact)
                {
                    matched.push(exact.clone());
                }
            }
            if matched.is_empty() {
                return Err(VisionError::OcrEngineFailed(format!(
                    "Apple Vision OCR does not support any of the requested languages {languages:?}"
                )));
            }
            let ns_langs: Vec<_> = matched.iter().map(|s| NSString::from_str(s)).collect();
            let lang_arr = NSArray::from_retained_slice(&ns_langs);
            req.setRecognitionLanguages(&lang_arr);
        } else {
            req.setAutomaticallyDetectsLanguage(true);
        }

        let ns_data = NSData::with_bytes(&png_bytes);
        let options = NSDictionary::new();
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &ns_data,
            &options,
        );

        let vn_req: &VNRequest = &req;
        let requests = NSArray::from_slice(&[vn_req]);
        handler
            .performRequests_error(&requests)
            .map_err(|err| VisionError::Internal(format!("Apple Vision OCR failed: {err:?}")))?;

        let Some(observations) = req.results() else {
            return Ok(Vec::new());
        };

        let mut blocks = Vec::new();
        for obs in observations.to_vec() {
            let candidates = obs.topCandidates(1);
            let Some(cand) = candidates.to_vec().into_iter().next() else {
                continue;
            };
            let text = cand.string().to_string();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let conf = cand.confidence();
            let obs_bbox = unsafe { obs.boundingBox() };
            let phys_bbox = vision_norm_bbox_to_physical(
                obs_bbox.origin.x,
                obs_bbox.origin.y,
                obs_bbox.size.width,
                obs_bbox.size.height,
                frame.width,
                frame.height,
            );
            let log_bbox = frame.transform.physical_to_logical_rect(phys_bbox);

            let mut words = Vec::new();
            for (word_text, utf16_start, utf16_len) in utf16_word_ranges(&text) {
                let word_phys = unsafe {
                    cand.boundingBoxForRange_error(NSRange::new(utf16_start, utf16_len))
                        .ok()
                        .map(|rect_obs| {
                            let wb = rect_obs.boundingBox();
                            vision_norm_bbox_to_physical(
                                wb.origin.x,
                                wb.origin.y,
                                wb.size.width,
                                wb.size.height,
                                frame.width,
                                frame.height,
                            )
                        })
                }
                .unwrap_or(phys_bbox);
                let word_log = frame.transform.physical_to_logical_rect(word_phys);
                words.push(OcrWord {
                    text: word_text.to_string(),
                    text_raw: word_text.to_string(),
                    confidence: conf,
                    image_bbox: word_phys,
                    logical_bbox: word_log,
                });
            }

            blocks.push(OcrBlock {
                text: trimmed.to_string(),
                text_raw: text,
                confidence: conf,
                image_bbox: phys_bbox,
                logical_bbox: log_bbox,
                words,
            });
        }

        Ok(blocks)
    }
}

#[async_trait]
impl NativeOcrEngine for AppleVisionOcrEngine {
    fn engine_name(&self) -> &'static str {
        "apple-vision-ocr"
    }

    fn supported_languages(&self) -> Vec<String> {
        Self::query_supported_languages()
    }

    async fn recognize(
        &self,
        frame: &CapturedFrame,
        languages: &[String],
    ) -> Result<Vec<OcrBlock>> {
        let frame_clone = frame.clone();
        let langs = languages.to_vec();
        tokio::task::spawn_blocking(move || Self::recognize_blocking(&frame_clone, &langs))
            .await
            .map_err(|e| VisionError::Internal(format!("Apple Vision OCR join failed: {e}")))?
    }
}
