pub mod models;
pub mod tesseract;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{
    AppPaths, CapturedFrame, LogicalPoint, LogicalRect, OcrBlock, OcrEngineKind, Result,
    VisionError,
};
use shellmind_platform::NativeOcrEngine;

/// Result of a routed OCR pass including provenance (`engine_used`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrOutcome {
    pub engine_used: OcrEngineKind,
    pub engine_name: String,
    pub languages: Vec<String>,
    pub blocks: Vec<OcrBlock>,
}

/// Exact word-span match returned by `find_text_in_image`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TextMatch {
    pub matched_text: String,
    pub confidence: f32,
    pub match_bbox: LogicalRect,
    pub match_center: LogicalPoint,
}

/// Script-aware 3-Tier Hybrid OCR Router:
/// 1. Tier 1 — OS-Native OCR (`VNRecognizeTextRequest` / `Windows.Media.Ocr`) **only** when
///    `supported_languages()` covers **every** requested language (never silently drops Bengali/Indic!).
/// 2. Tier 2 — Dynamically loaded ONNX PP-OCRv5/v6 (when runtime & models are installed in cache).
/// 3. Tier 3 — Tesseract fallback (123+ languages) with bounded concurrency and explicit error reporting.
#[derive(Debug)]
pub struct OcrRouter {
    paths: AppPaths,
    tesseract: tesseract::TesseractFallback,
}

impl OcrRouter {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            tesseract: tesseract::TesseractFallback::new(2),
        }
    }

    /// Returns true if `native` explicitly supports every language in `requested`.
    pub fn native_covers_all(native: &dyn NativeOcrEngine, requested: &[String]) -> bool {
        let supported: Vec<String> = native
            .supported_languages()
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        requested.iter().all(|lang| {
            let norm = normalize_lang_code(lang);
            supported
                .iter()
                .any(|sup| sup == &norm || sup.starts_with(&format!("{norm}-")))
        })
    }

    /// Executes OCR on an in-memory `CapturedFrame` using the script-aware routing contract.
    pub async fn recognize_frame(
        &self,
        frame: &CapturedFrame,
        languages: &[String],
        preferred: OcrEngineKind,
        native: Option<&dyn NativeOcrEngine>,
    ) -> Result<OcrOutcome> {
        let langs: Vec<String> = if languages.is_empty() {
            vec!["eng".to_string()]
        } else {
            languages.iter().map(|l| normalize_lang_code(l)).collect()
        };

        match preferred {
            OcrEngineKind::Native => {
                let engine = native.ok_or_else(|| {
                    VisionError::OcrEngineFailed(
                        "native OCR requested, but no OS-native OCR engine is available".into(),
                    )
                })?;
                if !Self::native_covers_all(engine, &langs) {
                    return Err(VisionError::OcrEngineFailed(format!(
                        "native OCR '{}' does not support all requested languages {:?} (supported: {:?})",
                        engine.engine_name(),
                        langs,
                        engine.supported_languages()
                    )));
                }
                let blocks = engine.recognize(frame, &langs).await?;
                Ok(OcrOutcome {
                    engine_used: OcrEngineKind::Native,
                    engine_name: engine.engine_name().to_string(),
                    languages: langs,
                    blocks,
                })
            }
            OcrEngineKind::Onnx => Err(VisionError::OcrEngineFailed(format!(
                "ONNX PP-OCR runtime/models not installed in '{}' — install via `ensure_language` or use `ocr_engine: \"auto\"`",
                self.paths.onnx_runtime_dir().display()
            ))),
            OcrEngineKind::Tesseract => {
                let blocks = self
                    .tesseract
                    .recognize_frame(frame, &langs, &self.paths.models_dir())
                    .await?;
                Ok(OcrOutcome {
                    engine_used: OcrEngineKind::Tesseract,
                    engine_name: "tesseract".into(),
                    languages: langs,
                    blocks,
                })
            }
            OcrEngineKind::Auto | OcrEngineKind::Mock => {
                // Tier 1: Native OS OCR ONLY when it covers all requested scripts.
                if let Some(engine) = native
                    && Self::native_covers_all(engine, &langs)
                {
                    match engine.recognize(frame, &langs).await {
                        Ok(blocks) => {
                            return Ok(OcrOutcome {
                                engine_used: OcrEngineKind::Native,
                                engine_name: engine.engine_name().to_string(),
                                languages: langs,
                                blocks,
                            });
                        }
                        Err(err) => {
                            tracing::warn!("native OCR failed, falling back to Tesseract: {err}");
                        }
                    }
                }

                // Tier 3: Tesseract fallback (reports explicit OCR_ENGINE_FAILED if unavailable).
                let blocks = self
                    .tesseract
                    .recognize_frame(frame, &langs, &self.paths.models_dir())
                    .await
                    .map_err(|tess_err| {
                        VisionError::OcrEngineFailed(format!(
                            "no installed OCR engine could process languages {langs:?}: {tess_err}"
                        ))
                    })?;
                Ok(OcrOutcome {
                    engine_used: OcrEngineKind::Tesseract,
                    engine_name: "tesseract".into(),
                    languages: langs,
                    blocks,
                })
            }
        }
    }
}

/// Searches OCR blocks & word lists for exact or multi-word substring matches, returning
/// canonical `match_bbox` (union of matched word boxes) and `match_center`.
pub fn find_text_in_blocks(
    blocks: &[OcrBlock],
    query: &str,
    case_sensitive: bool,
) -> Vec<TextMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let query_tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(|t| {
            if case_sensitive {
                t.to_string()
            } else {
                t.to_lowercase()
            }
        })
        .collect();

    let mut matches = Vec::new();

    for block in blocks {
        if !block.words.is_empty() && !query_tokens.is_empty() {
            let n = query_tokens.len();
            if block.words.len() >= n {
                for start in 0..=(block.words.len() - n) {
                    let slice = &block.words[start..start + n];
                    let is_match = if n == 1 {
                        let hay = if case_sensitive {
                            slice[0].text.clone()
                        } else {
                            slice[0].text.to_lowercase()
                        };
                        hay.contains(&query_tokens[0])
                    } else {
                        slice.iter().zip(&query_tokens).all(|(w, qt)| {
                            let hay = if case_sensitive {
                                w.text.clone()
                            } else {
                                w.text.to_lowercase()
                            };
                            hay.contains(qt.as_str())
                        })
                    };

                    if is_match {
                        let mut min_x = f64::INFINITY;
                        let mut min_y = f64::INFINITY;
                        let mut max_x = f64::NEG_INFINITY;
                        let mut max_y = f64::NEG_INFINITY;
                        let mut conf_sum = 0.0_f32;
                        let mut text_parts = Vec::with_capacity(n);

                        for w in slice {
                            min_x = min_x.min(w.logical_bbox.x);
                            min_y = min_y.min(w.logical_bbox.y);
                            max_x = max_x.max(w.logical_bbox.right());
                            max_y = max_y.max(w.logical_bbox.bottom());
                            conf_sum += w.confidence;
                            text_parts.push(w.text.as_str());
                        }

                        let bbox = LogicalRect::new(
                            min_x,
                            min_y,
                            (max_x - min_x).max(0.0),
                            (max_y - min_y).max(0.0),
                        );
                        matches.push(TextMatch {
                            matched_text: text_parts.join(" "),
                            confidence: conf_sum / (n as f32),
                            match_bbox: bbox,
                            match_center: bbox.center(),
                        });
                    }
                }
            }
        } else {
            let hay = if case_sensitive {
                block.text.clone()
            } else {
                block.text.to_lowercase()
            };
            let needle = if case_sensitive {
                trimmed.to_string()
            } else {
                trimmed.to_lowercase()
            };
            if hay.contains(&needle) {
                matches.push(TextMatch {
                    matched_text: block.text.clone(),
                    confidence: block.confidence,
                    match_bbox: block.logical_bbox,
                    match_center: block.logical_bbox.center(),
                });
            }
        }
    }

    matches
}

pub fn normalize_lang_code(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" | "en-us" | "en-gb" | "english" => "eng".into(),
        "bn" | "bn-bd" | "bn-in" | "bengali" | "bangla" => "ben".into(),
        "hi" | "hindi" => "hin".into(),
        "ja" | "japanese" => "jpn".into(),
        "zh" | "zh-cn" | "chinese" => "chi_sim".into(),
        "ar" | "arabic" => "ara".into(),
        other => other.to_string(),
    }
}
