use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use shellmind_core::{
    CapturedFrame, ImageFormat, OcrBlock, OcrWord, PhysicalRect, Result, VisionError,
};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::preprocess::{encode_rgba, frame_to_rgba, preprocess_for_tesseract};

/// Hard wall-clock timeout per Tesseract subprocess invocation so corrupt/oversized frames
/// can never wedge the bounded OCR semaphore.
pub const TESSERACT_TIMEOUT: Duration = Duration::from_secs(30);

/// Probes whether the `tesseract` CLI executable is installed and runnable on `PATH`,
/// returning its version banner on success.
pub fn probe_tesseract_binary() -> std::result::Result<String, String> {
    let out = std::process::Command::new("tesseract")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("tesseract binary not found on PATH ({e})"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "tesseract --version exited with {}: {}",
            out.status,
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let first_line = stdout
        .lines()
        .next()
        .unwrap_or("tesseract available")
        .trim()
        .to_string();
    Ok(first_line)
}

/// Bounded async Tesseract fallback engine (Tier 3 for 123+ languages).
/// Always propagates errors explicitly as `OCR_ENGINE_FAILED` (never returns silent empty lists).
#[derive(Debug)]
pub struct TesseractFallback {
    limiter: Arc<Semaphore>,
}

impl TesseractFallback {
    pub fn new(max_concurrency: usize) -> Self {
        Self {
            limiter: Arc::new(Semaphore::new(max_concurrency.max(1))),
        }
    }

    pub async fn recognize_frame(
        &self,
        frame: &CapturedFrame,
        languages: &[String],
        models_dir: &Path,
    ) -> Result<Vec<OcrBlock>> {
        let _permit = self
            .limiter
            .acquire()
            .await
            .map_err(|_| VisionError::OcrEngineFailed("OCR worker pool closed".into()))?;

        let frame_clone = frame.clone();
        let (prep, png_bytes) = tokio::task::spawn_blocking(move || -> Result<_> {
            let rgba = frame_to_rgba(&frame_clone)?;
            let prep = preprocess_for_tesseract(&rgba);
            let gray_rgba = image::DynamicImage::ImageLuma8(prep.gray.clone()).to_rgba8();
            let png_bytes = encode_rgba(&gray_rgba, ImageFormat::Png)?;
            Ok((prep, png_bytes))
        })
        .await
        .map_err(|e| VisionError::OcrEngineFailed(format!("tesseract preprocess join: {e}")))??;

        let lang_arg = languages.join("+");
        let mut cmd = Command::new("tesseract");
        // Use `-c tessedit_create_tsv=1` instead of positional `tsv` config file so self-provisioned
        // `TESSDATA_PREFIX` directories (which hold `.traineddata` files without `configs/tsv`) work reliably.
        cmd.arg("stdin")
            .arg("stdout")
            .arg("-l")
            .arg(&lang_arg)
            .arg("--psm")
            .arg("6")
            .arg("-c")
            .arg("tessedit_create_tsv=1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if models_dir.is_dir() && has_all_traineddata(models_dir, languages) {
            cmd.env("TESSDATA_PREFIX", models_dir);
        }

        let mut child = cmd.spawn().map_err(|e| {
            VisionError::OcrEngineFailed(format!(
                "tesseract executable not available ({e}); install tesseract-ocr or configure ONNX/native OCR"
            ))
        })?;

        let run_future = async move {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(&png_bytes).await?;
                stdin.shutdown().await?;
            }
            child.wait_with_output().await
        };

        let output = tokio::time::timeout(TESSERACT_TIMEOUT, run_future)
            .await
            .map_err(|_| {
                VisionError::OcrEngineFailed(format!(
                    "tesseract timed out after {}s for languages {:?}",
                    TESSERACT_TIMEOUT.as_secs(),
                    languages
                ))
            })??;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(VisionError::OcrEngineFailed(format!(
                "tesseract exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }

        let tsv = String::from_utf8_lossy(&output.stdout);
        Ok(parse_tesseract_tsv_with_scale(
            &tsv,
            frame,
            prep.scale_factor,
        ))
    }
}

fn has_all_traineddata(dir: &Path, languages: &[String]) -> bool {
    !languages.is_empty()
        && languages.iter().all(|lang| {
            let p = dir.join(format!("{lang}.traineddata"));
            p.metadata().is_ok_and(|m| {
                m.is_file() && m.len() >= crate::ocr::models::MIN_TRAINEDDATA_BYTES as u64
            })
        })
}

/// Parses Tesseract TSV output into grouped line `OcrBlock`s with word-level boxes and `text_raw`.
/// Coordinates are assumed to refer to a `1.0x` (non-upscaled) image.
pub fn parse_tesseract_tsv(tsv: &str, frame: &CapturedFrame) -> Vec<OcrBlock> {
    parse_tesseract_tsv_with_scale(tsv, frame, 1.0)
}

/// Parses Tesseract TSV output whose pixel coordinates refer to an image upscaled by
/// `scale_factor` (e.g. `2.0` for small crops), dividing `left`/`top`/`width`/`height` back
/// into the original frame's pixel space before building physical and logical boxes.
pub fn parse_tesseract_tsv_with_scale(
    tsv: &str,
    frame: &CapturedFrame,
    scale_factor: f64,
) -> Vec<OcrBlock> {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    // Group by (block_num, par_num, line_num)
    let mut lines: BTreeMap<(i32, i32, i32), Vec<OcrWord>> = BTreeMap::new();

    for (idx, line) in tsv.lines().enumerate() {
        if idx == 0 {
            continue; // skip header
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let level: i32 = cols[0].parse().unwrap_or(0);
        if level != 5 {
            continue; // word level only
        }
        let raw_text = cols[11];
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            continue;
        }

        let block_num: i32 = cols[2].parse().unwrap_or(0);
        let par_num: i32 = cols[3].parse().unwrap_or(0);
        let line_num: i32 = cols[4].parse().unwrap_or(0);
        let left: i32 = cols[6].parse().unwrap_or(0);
        let top: i32 = cols[7].parse().unwrap_or(0);
        let width: u32 = cols[8].parse().unwrap_or(0);
        let height: u32 = cols[9].parse().unwrap_or(0);
        let conf_raw: f32 = cols[10].parse().unwrap_or(-1.0);
        if conf_raw < 0.0 || width == 0 || height == 0 {
            continue;
        }

        // Tesseract saw the (possibly 2x-upscaled) preprocessed image; map exact boxes back
        // onto the original captured frame before coordinate conversion.
        let image_bbox = PhysicalRect::new(
            (f64::from(left) / scale).round() as i32,
            (f64::from(top) / scale).round() as i32,
            (f64::from(width) / scale).round() as u32,
            (f64::from(height) / scale).round() as u32,
        );
        let logical_bbox = frame.transform.physical_to_logical_rect(image_bbox);
        let word = OcrWord {
            text: trimmed.to_string(),
            text_raw: raw_text.to_string(),
            confidence: (conf_raw / 100.0).clamp(0.0, 1.0),
            logical_bbox,
            image_bbox,
        };
        lines
            .entry((block_num, par_num, line_num))
            .or_default()
            .push(word);
    }

    let mut out = Vec::new();
    for words in lines.into_values() {
        if words.is_empty() {
            continue;
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut conf_sum = 0.0_f32;
        let mut text_parts = Vec::with_capacity(words.len());
        let mut raw_parts = Vec::with_capacity(words.len());

        for w in &words {
            min_x = min_x.min(w.image_bbox.x);
            min_y = min_y.min(w.image_bbox.y);
            max_x = max_x.max(w.image_bbox.x + w.image_bbox.width as i32);
            max_y = max_y.max(w.image_bbox.y + w.image_bbox.height as i32);
            conf_sum += w.confidence;
            text_parts.push(w.text.as_str());
            raw_parts.push(w.text_raw.as_str());
        }

        let image_bbox = PhysicalRect::new(
            min_x,
            min_y,
            (max_x - min_x).max(0) as u32,
            (max_y - min_y).max(0) as u32,
        );
        let logical_bbox = frame.transform.physical_to_logical_rect(image_bbox);
        out.push(OcrBlock {
            text: text_parts.join(" "),
            text_raw: raw_parts.join(" "),
            confidence: conf_sum / (words.len() as f32),
            logical_bbox,
            image_bbox,
            words,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use shellmind_core::CaptureTransform;

    use super::*;

    #[test]
    fn parses_tesseract_tsv_into_word_and_line_blocks() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t20\t40\t60\t20\t96.5\tSave\n\
                   5\t1\t1\t1\t1\t2\t90\t40\t80\t20\t94.5\tChanges\n";
        let frame = CapturedFrame {
            width: 400,
            height: 200,
            rgba: vec![0; 400 * 200 * 4],
            transform: CaptureTransform::identity(400, 200),
            captured_at: Utc::now(),
            sha256: "test".into(),
        };
        let blocks = parse_tesseract_tsv(tsv, &frame);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "Save Changes");
        assert_eq!(blocks[0].words.len(), 2);
        assert_eq!(blocks[0].image_bbox, PhysicalRect::new(20, 40, 150, 20));
    }

    #[test]
    fn tessdata_prefix_guard_rejects_partial_directory() {
        let dir = std::env::temp_dir().join(format!(
            "smv-tess-guard-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ben.traineddata"),
            vec![1_u8; crate::ocr::models::MIN_TRAINEDDATA_BYTES + 64],
        )
        .unwrap();

        // Only `ben` exists, `eng` is missing -> must NOT set TESSDATA_PREFIX for ["ben", "eng"].
        assert!(!has_all_traineddata(
            &dir,
            &["ben".to_string(), "eng".to_string()]
        ));
        assert!(has_all_traineddata(&dir, &["ben".to_string()]));

        // Once companion `eng.traineddata` exists -> safe to use `dir` as TESSDATA_PREFIX.
        std::fs::write(
            dir.join("eng.traineddata"),
            vec![1_u8; crate::ocr::models::MIN_TRAINEDDATA_BYTES + 64],
        )
        .unwrap();
        assert!(has_all_traineddata(
            &dir,
            &["ben".to_string(), "eng".to_string()]
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
