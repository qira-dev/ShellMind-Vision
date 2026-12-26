pub mod models;
pub mod onnx_ppocr;
pub mod tesseract;

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{
    AppPaths, CapturedFrame, ConflictRecord, LogicalPoint, LogicalRect, OcrBlock, OcrCandidate,
    OcrEngineKind, Result, VerificationVerdict, VisionError,
};
use shellmind_platform::NativeOcrEngine;

use crate::calibration::{CalibrationBucket, CalibrationTable};

pub use onnx_ppocr::{OnnxEngineStatus, OnnxPpOcrEngine};

/// Result of a routed OCR pass including provenance (`engine_used`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrOutcome {
    pub engine_used: OcrEngineKind,
    pub engine_name: String,
    pub languages: Vec<String>,
    pub blocks: Vec<OcrBlock>,
}

/// Result of dual-engine BCEA consensus OCR execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrConsensusOutcome {
    pub primary: OcrOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secondary: Option<OcrOutcome>,
    pub verdict: VerificationVerdict,
    pub engine_agreed: bool,
    pub conflicts: Vec<ConflictRecord>,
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
/// 2. Tier 2 — Dynamically loaded ONNX PP-OCRv4/v5 (`ort` `load-dynamic`) when runtime & models exist.
/// 3. Tier 3 — Tesseract fallback (123+ languages) with bounded concurrency and explicit error reporting.
#[derive(Debug)]
pub struct OcrRouter {
    paths: AppPaths,
    onnx: Arc<OnnxPpOcrEngine>,
    tesseract: tesseract::TesseractFallback,
}

impl OcrRouter {
    pub fn new(paths: AppPaths) -> Self {
        let onnx = Arc::new(OnnxPpOcrEngine::new(paths.clone()));
        Self {
            paths,
            onnx,
            tesseract: tesseract::TesseractFallback::new(2),
        }
    }

    /// Returns readiness status of the dynamically loaded Tier-2 ONNX PP-OCR engine.
    pub fn onnx_status(&self) -> OnnxEngineStatus {
        self.onnx.status()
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
            let bcp = iso639_2_to_primary_bcp47(&norm);
            supported.iter().any(|sup| {
                sup == &norm
                    || sup.starts_with(&format!("{norm}-"))
                    || sup == bcp
                    || sup.starts_with(&format!("{bcp}-"))
            })
        })
    }

    async fn run_onnx(&self, frame: &CapturedFrame, languages: &[String]) -> Result<Vec<OcrBlock>> {
        let engine = self.onnx.clone();
        let frame_clone = frame.clone();
        let langs = languages.to_vec();
        tokio::task::spawn_blocking(move || {
            engine.recognize_blocking_for_languages(&frame_clone, &langs)
        })
        .await
        .map_err(|e| VisionError::OcrEngineFailed(format!("ONNX OCR task join failed: {e}")))?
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
            OcrEngineKind::Onnx => {
                if !self.onnx.covers_languages(&langs) {
                    return Err(VisionError::OcrEngineFailed(format!(
                        "installed ONNX PP-OCR dictionary does not cover requested languages {langs:?}"
                    )));
                }
                let blocks = self.run_onnx(frame, &langs).await?;
                Ok(OcrOutcome {
                    engine_used: OcrEngineKind::Onnx,
                    engine_name: "onnx-ppocr".into(),
                    languages: langs,
                    blocks,
                })
            }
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
                            tracing::warn!(
                                "native OCR failed, falling back to ONNX/Tesseract: {err}"
                            );
                        }
                    }
                }

                // Tier 2: Dynamically loaded ONNX PP-OCR ONLY when installed AND its dictionary
                // covers every requested script (never drops Bengali/Indic on English-only models!).
                if self.onnx.is_ready() && self.onnx.covers_languages(&langs) {
                    match self.run_onnx(frame, &langs).await {
                        Ok(blocks) => {
                            return Ok(OcrOutcome {
                                engine_used: OcrEngineKind::Onnx,
                                engine_name: "onnx-ppocr".into(),
                                languages: langs,
                                blocks,
                            });
                        }
                        Err(err) => {
                            tracing::warn!("ONNX PP-OCR failed, falling back to Tesseract: {err}");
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

    /// Executes BCEA-gated consensus OCR: runs the primary routed engine first and, when
    /// any block score falls inside the borderline `[tau_minus, tau_plus)` band, automatically
    /// invokes an independent secondary engine (ONNX or Tesseract) to verify or emit conflicts.
    pub async fn recognize_frame_with_consensus(
        &self,
        frame: &CapturedFrame,
        languages: &[String],
        preferred: OcrEngineKind,
        native: Option<&dyn NativeOcrEngine>,
        calibration: &CalibrationTable,
        is_hdr: bool,
    ) -> Result<OcrConsensusOutcome> {
        let primary = self
            .recognize_frame(frame, languages, preferred, native)
            .await?;
        let bucket = CalibrationBucket::select(&primary.languages, is_hdr);
        let th = calibration.thresholds_for(bucket);

        let needs_consensus = primary.blocks.iter().any(|b| {
            matches!(
                th.evaluate_verdict(b.confidence, false),
                VerificationVerdict::AcquireCrop
            )
        });
        if !needs_consensus {
            let all_ok = primary.blocks.iter().all(|b| b.confidence >= th.tau_plus);
            let verdict = if all_ok {
                VerificationVerdict::Verified
            } else {
                VerificationVerdict::Abstain
            };
            return Ok(OcrConsensusOutcome {
                primary,
                secondary: None,
                verdict,
                engine_agreed: true,
                conflicts: Vec::new(),
            });
        }

        // Select a second independent engine distinct from primary.
        let secondary = match primary.engine_used {
            OcrEngineKind::Native => {
                if self.onnx.is_ready() && self.onnx.covers_languages(&primary.languages) {
                    self.run_onnx(frame, &primary.languages)
                        .await
                        .ok()
                        .map(|blocks| OcrOutcome {
                            engine_used: OcrEngineKind::Onnx,
                            engine_name: "onnx-ppocr".into(),
                            languages: primary.languages.clone(),
                            blocks,
                        })
                } else {
                    self.tesseract
                        .recognize_frame(frame, &primary.languages, &self.paths.models_dir())
                        .await
                        .ok()
                        .map(|blocks| OcrOutcome {
                            engine_used: OcrEngineKind::Tesseract,
                            engine_name: "tesseract".into(),
                            languages: primary.languages.clone(),
                            blocks,
                        })
                }
            }
            OcrEngineKind::Onnx => self
                .tesseract
                .recognize_frame(frame, &primary.languages, &self.paths.models_dir())
                .await
                .ok()
                .map(|blocks| OcrOutcome {
                    engine_used: OcrEngineKind::Tesseract,
                    engine_name: "tesseract".into(),
                    languages: primary.languages.clone(),
                    blocks,
                }),
            OcrEngineKind::Tesseract | OcrEngineKind::Auto | OcrEngineKind::Mock => {
                if self.onnx.is_ready() && self.onnx.covers_languages(&primary.languages) {
                    self.run_onnx(frame, &primary.languages)
                        .await
                        .ok()
                        .map(|blocks| OcrOutcome {
                            engine_used: OcrEngineKind::Onnx,
                            engine_name: "onnx-ppocr".into(),
                            languages: primary.languages.clone(),
                            blocks,
                        })
                } else {
                    None
                }
            }
        };

        let mut conflicts = Vec::new();
        let mut agreed = true;
        if let Some(sec) = &secondary {
            for (idx, p_block) in primary.blocks.iter().enumerate() {
                if let Some(s_block) = sec
                    .blocks
                    .iter()
                    .find(|sb| sb.logical_bbox.iou(p_block.logical_bbox) >= 0.35)
                    && !p_block
                        .text
                        .trim()
                        .eq_ignore_ascii_case(s_block.text.trim())
                {
                    agreed = false;
                    conflicts.push(ConflictRecord {
                        element_ref: format!("@ocr{}", idx + 1),
                        a11y_text: None,
                        ocr_candidates: vec![
                            OcrCandidate {
                                engine: primary.engine_name.clone(),
                                text: p_block.text.clone(),
                                score: Some(p_block.confidence),
                            },
                            OcrCandidate {
                                engine: sec.engine_name.clone(),
                                text: s_block.text.clone(),
                                score: Some(s_block.confidence),
                            },
                        ],
                        evidence_crop: None,
                        subtype: Some("engine_disagreement".into()),
                    });
                }
            }
        }

        let verdict = match (&secondary, agreed) {
            (Some(_), true) => VerificationVerdict::Verified,
            (Some(_), false) | (None, _) => VerificationVerdict::Abstain,
        };

        Ok(OcrConsensusOutcome {
            primary,
            secondary,
            verdict,
            engine_agreed: agreed,
            conflicts,
        })
    }
}

/// Canonicalizes decomposed Unicode sequences (Bengali/Devanagari nuktas, two-part Indic
/// vowels, and common macOS NFD Latin accents) into composed NFC form before substring matching.
fn canonicalize_for_match(raw: &str, case_sensitive: bool) -> String {
    let base = if case_sensitive {
        raw.to_string()
    } else {
        raw.to_lowercase()
    };
    let chars: Vec<char> = base.chars().collect();
    let mut out = String::with_capacity(base.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if i + 1 < chars.len() {
            let next = chars[i + 1];
            let composed = match (ch, next) {
                // Bengali nukta & two-part vowel signs
                ('\u{09A1}', '\u{09BC}') => Some('\u{09DC}'), // ড + ় -> ড়
                ('\u{09A2}', '\u{09BC}') => Some('\u{09DD}'), // ঢ + ় -> ঢ়
                ('\u{09AF}', '\u{09BC}') => Some('\u{09DF}'), // য + ় -> য়
                ('\u{09C7}', '\u{09BE}') => Some('\u{09CB}'), // ে + া -> ো
                ('\u{09C7}', '\u{09D7}') => Some('\u{09CC}'), // ে + ৗ -> ৌ
                // Devanagari common nukta compositions
                ('\u{0915}', '\u{093C}') => Some('\u{0958}'),
                ('\u{0916}', '\u{093C}') => Some('\u{0959}'),
                ('\u{0917}', '\u{093C}') => Some('\u{095A}'),
                ('\u{091C}', '\u{093C}') => Some('\u{095B}'),
                ('\u{0921}', '\u{093C}') => Some('\u{095C}'),
                ('\u{0922}', '\u{093C}') => Some('\u{095D}'),
                ('\u{092B}', '\u{093C}') => Some('\u{095E}'),
                ('\u{092F}', '\u{093C}') => Some('\u{095F}'),
                // Common macOS NFD Latin combining acute / grave / diaeresis / tilde / cedilla
                ('a', '\u{0301}') => Some('á'),
                ('e', '\u{0301}') => Some('é'),
                ('i', '\u{0301}') => Some('í'),
                ('o', '\u{0301}') => Some('ó'),
                ('u', '\u{0301}') => Some('ú'),
                ('a', '\u{0300}') => Some('à'),
                ('e', '\u{0300}') => Some('è'),
                ('a', '\u{0308}') => Some('ä'),
                ('o', '\u{0308}') => Some('ö'),
                ('u', '\u{0308}') => Some('ü'),
                ('n', '\u{0303}') => Some('ñ'),
                ('c', '\u{0327}') => Some('ç'),
                _ => None,
            };
            if let Some(c) = composed {
                out.push(c);
                i += 2;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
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
        .map(|t| canonicalize_for_match(t, case_sensitive))
        .collect();

    let mut matches = Vec::new();
    let needle_full = canonicalize_for_match(trimmed, case_sensitive);
    let needle_compact: String = needle_full.split_whitespace().collect();

    for block in blocks {
        let mut matched_in_block = false;
        if !block.words.is_empty() && !query_tokens.is_empty() {
            let n = query_tokens.len();
            if block.words.len() >= n {
                for start in 0..=(block.words.len() - n) {
                    let slice = &block.words[start..start + n];
                    let is_match = if n == 1 {
                        let hay = canonicalize_for_match(&slice[0].text, case_sensitive);
                        hay.contains(&query_tokens[0])
                    } else {
                        slice.iter().zip(&query_tokens).all(|(w, qt)| {
                            let hay = canonicalize_for_match(&w.text, case_sensitive);
                            hay.contains(qt.as_str())
                        })
                    };

                    if is_match {
                        matched_in_block = true;
                        matches.push(build_word_slice_match(slice));
                    }
                }
            }
        }

        // Fallback for space-less scripts (CJK/Japanese/Thai) or per-character word segmentation
        // where a multi-character query spans adjacent words (e.g., query "你好" vs words ["你", "好"]).
        if !matched_in_block {
            if !block.words.is_empty() && !needle_compact.is_empty() {
                let mut concat = String::new();
                let mut word_spans: Vec<(usize, usize, usize)> =
                    Vec::with_capacity(block.words.len());
                for (idx, w) in block.words.iter().enumerate() {
                    let norm_w: String = canonicalize_for_match(&w.text, case_sensitive)
                        .split_whitespace()
                        .collect();
                    let start_b = concat.len();
                    concat.push_str(&norm_w);
                    let end_b = concat.len();
                    word_spans.push((start_b, end_b, idx));
                }
                if let Some(pos) = concat.find(&needle_compact) {
                    let match_end = pos + needle_compact.len();
                    let covering: Vec<usize> = word_spans
                        .iter()
                        .filter(|&&(s, e, _)| e > pos && s < match_end)
                        .map(|&(_, _, idx)| idx)
                        .collect();
                    if let (Some(&first), Some(&last)) = (covering.first(), covering.last()) {
                        let slice = &block.words[first..=last];
                        matches.push(build_word_slice_match(slice));
                        matched_in_block = true;
                    }
                }
            }

            if !matched_in_block {
                let hay = canonicalize_for_match(&block.text, case_sensitive);
                let hay_compact: String = hay.split_whitespace().collect();
                if hay.contains(&needle_full)
                    || (!needle_compact.is_empty() && hay_compact.contains(&needle_compact))
                {
                    matches.push(TextMatch {
                        matched_text: block.text.clone(),
                        confidence: block.confidence,
                        match_bbox: block.logical_bbox,
                        match_center: block.logical_bbox.center(),
                    });
                }
            }
        }
    }

    matches
}

fn build_word_slice_match(slice: &[shellmind_core::OcrWord]) -> TextMatch {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut conf_sum = 0.0_f32;
    let mut text_parts = Vec::with_capacity(slice.len());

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
    TextMatch {
        matched_text: text_parts.join(" "),
        confidence: conf_sum / (slice.len().max(1) as f32),
        match_bbox: bbox,
        match_center: bbox.center(),
    }
}

pub fn normalize_lang_code(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" | "en-us" | "en-gb" | "english" => "eng".into(),
        "bn" | "bn-bd" | "bn-in" | "bengali" | "bangla" => "ben".into(),
        "hi" | "hi-in" | "hindi" => "hin".into(),
        "ja" | "ja-jp" | "japanese" => "jpn".into(),
        "ko" | "ko-kr" | "korean" => "kor".into(),
        "zh" | "zh-cn" | "zh-sg" | "zh-my" | "zh-hans" | "chinese" => "chi_sim".into(),
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" => "chi_tra".into(),
        "ar" | "ar-sa" | "arabic" => "ara".into(),
        "de" | "de-de" | "german" => "deu".into(),
        "fr" | "fr-fr" | "french" => "fra".into(),
        "es" | "es-es" | "spanish" => "spa".into(),
        "it" | "it-it" | "italian" => "ita".into(),
        "pt" | "pt-br" | "pt-pt" | "portuguese" => "por".into(),
        "ru" | "ru-ru" | "russian" => "rus".into(),
        "uk" | "uk-ua" | "ukrainian" => "ukr".into(),
        "th" | "th-th" | "thai" => "tha".into(),
        "vi" | "vi-vn" | "vietnamese" => "vie".into(),
        "tr" | "tr-tr" | "turkish" => "tur".into(),
        "pl" | "pl-pl" | "polish" => "pol".into(),
        "nl" | "nl-nl" | "dutch" => "nld".into(),
        "ur" | "ur-pk" | "urdu" => "urd".into(),
        "ta" | "ta-in" | "tamil" => "tam".into(),
        "te" | "te-in" | "telugu" => "tel".into(),
        "mr" | "marathi" => "mar".into(),
        "gu" | "gujarati" => "guj".into(),
        "kn" | "kannada" => "kan".into(),
        "ml" | "malayalam" => "mal".into(),
        "pa" | "punjabi" => "pan".into(),
        "he" | "he-il" | "hebrew" => "heb".into(),
        "el" | "el-gr" | "greek" => "ell".into(),
        "fa" | "fa-ir" | "persian" | "farsi" => "fas".into(),
        "id" | "id-id" | "indonesian" => "ind".into(),
        "ms" | "ms-my" | "malay" => "msa".into(),
        "sv" | "sv-se" | "swedish" => "swe".into(),
        "nb" | "no" | "norwegian" => "nor".into(),
        "da" | "da-dk" | "danish" => "dan".into(),
        "fi" | "fi-fi" | "finnish" => "fin".into(),
        "cs" | "cs-cz" | "czech" => "ces".into(),
        "ro" | "ro-ro" | "romanian" => "ron".into(),
        "hu" | "hu-hu" | "hungarian" => "hun".into(),
        other => other.to_string(),
    }
}

pub fn iso639_2_to_primary_bcp47(iso: &str) -> &str {
    match iso {
        "eng" => "en",
        "ben" => "bn",
        "hin" => "hi",
        "jpn" | "jpn_vert" => "ja",
        "kor" | "kor_vert" => "ko",
        "chi_sim" | "chi_sim_vert" => "zh-hans",
        "chi_tra" | "chi_tra_vert" => "zh-hant",
        "ara" => "ar",
        "deu" => "de",
        "fra" => "fr",
        "spa" => "es",
        "ita" => "it",
        "por" => "pt",
        "rus" => "ru",
        "ukr" => "uk",
        "tha" => "th",
        "vie" => "vi",
        "tur" => "tr",
        "pol" => "pl",
        "nld" => "nl",
        "urd" => "ur",
        "tam" => "ta",
        "tel" => "te",
        "mar" => "mr",
        "guj" => "gu",
        "kan" => "kn",
        "mal" => "ml",
        "pan" => "pa",
        "heb" => "he",
        "ell" => "el",
        "fas" => "fa",
        "ind" => "id",
        "msa" => "ms",
        "swe" => "sv",
        "nor" => "nb",
        "dan" => "da",
        "fin" => "fi",
        "ces" => "cs",
        "ron" => "ro",
        "hun" => "hu",
        "cat" => "ca",
        "hrv" => "hr",
        "slk" => "sk",
        "slv" => "sl",
        "bul" => "bg",
        "srp" => "sr",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use shellmind_core::{OcrWord, PhysicalRect};

    use super::*;

    #[test]
    fn find_text_in_blocks_matches_spaceless_cjk_split_across_words() {
        let block = OcrBlock {
            text: "你 好 世界".into(),
            text_raw: "你 好 世界".into(),
            confidence: 0.95,
            logical_bbox: LogicalRect::new(10.0, 20.0, 90.0, 20.0),
            image_bbox: PhysicalRect::new(10, 20, 90, 20),
            words: vec![
                OcrWord {
                    text: "你".into(),
                    text_raw: "你".into(),
                    confidence: 0.96,
                    logical_bbox: LogicalRect::new(10.0, 20.0, 20.0, 20.0),
                    image_bbox: PhysicalRect::new(10, 20, 20, 20),
                },
                OcrWord {
                    text: "好".into(),
                    text_raw: "好".into(),
                    confidence: 0.94,
                    logical_bbox: LogicalRect::new(32.0, 20.0, 20.0, 20.0),
                    image_bbox: PhysicalRect::new(32, 20, 20, 20),
                },
                OcrWord {
                    text: "世界".into(),
                    text_raw: "世界".into(),
                    confidence: 0.95,
                    logical_bbox: LogicalRect::new(56.0, 20.0, 40.0, 20.0),
                    image_bbox: PhysicalRect::new(56, 20, 40, 20),
                },
            ],
        };

        let found = find_text_in_blocks(&[block], "你好", false);
        assert_eq!(found.len(), 1);
        assert!((found[0].match_bbox.x - 10.0).abs() < 1e-6);
        assert!((found[0].match_bbox.right() - 52.0).abs() < 1e-6);
    }
}
