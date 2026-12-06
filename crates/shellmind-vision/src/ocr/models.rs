use std::fs;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{Result, VisionError, sha256_hex};

use crate::ocr::normalize_lang_code;

/// Pinned language model descriptor for SHA-256-verified atomic downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageModelSpec {
    pub code: String,
    pub display_name: String,
    pub filename: String,
    pub url: String,
    /// Optional pinned SHA-256 hex digest (when present, download MUST match verbatim).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Summary returned by `ensure_language`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageStatus {
    pub installed: Vec<String>,
    pub downloaded: Vec<String>,
    pub models_dir: String,
}

/// Returns the allowlisted tessdata_fast language catalog.
pub fn allowlisted_languages() -> Vec<LanguageModelSpec> {
    let base = "https://github.com/tesseract-ocr/tessdata_fast/raw/4.1.0";
    let entries = [
        ("eng", "English"),
        ("ben", "Bengali"),
        ("hin", "Hindi"),
        ("ara", "Arabic"),
        ("jpn", "Japanese"),
        ("kor", "Korean"),
        ("chi_sim", "Chinese (Simplified)"),
        ("chi_tra", "Chinese (Traditional)"),
        ("deu", "German"),
        ("fra", "French"),
        ("spa", "Spanish"),
        ("rus", "Russian"),
    ];
    entries
        .into_iter()
        .map(|(code, name)| LanguageModelSpec {
            code: code.into(),
            display_name: name.into(),
            filename: format!("{code}.traineddata"),
            url: format!("{base}/{code}.traineddata"),
            sha256: None,
        })
        .collect()
}

/// Lists all `.traineddata` language codes currently installed in `models_dir`.
pub fn list_installed_languages(models_dir: &Path) -> Vec<String> {
    let mut langs = Vec::new();
    if let Ok(entries) = fs::read_dir(models_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("traineddata")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                langs.push(stem.to_string());
            }
        }
    }
    langs.sort();
    langs.dedup();
    langs
}

/// Ensures every requested allowlisted language model exists in `models_dir`, downloading missing
/// models over HTTPS with atomic `.tmp` rename (and SHA-256 verification when pinned).
pub async fn ensure_languages(
    models_dir: &Path,
    requested: &[String],
    list_only: bool,
) -> Result<LanguageStatus> {
    fs::create_dir_all(models_dir)?;

    if list_only || requested.is_empty() {
        return Ok(LanguageStatus {
            installed: list_installed_languages(models_dir),
            downloaded: Vec::new(),
            models_dir: models_dir.display().to_string(),
        });
    }

    let catalog = allowlisted_languages();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    let mut downloaded = Vec::new();

    for raw in requested {
        let code = normalize_lang_code(raw);
        let spec = catalog.iter().find(|s| s.code == code).ok_or_else(|| {
            VisionError::InvalidInput(format!(
                "language '{raw}' ('{code}') is not in the allowlisted model catalog"
            ))
        })?;

        let dest = models_dir.join(&spec.filename);
        if dest.is_file() {
            continue;
        }

        let resp = client.get(&spec.url).send().await.map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed to download '{}': {e}", spec.url))
        })?;
        if !resp.status().is_success() {
            return Err(VisionError::OcrEngineFailed(format!(
                "model download '{}' returned HTTP {}",
                spec.url,
                resp.status()
            )));
        }
        let bytes = resp.bytes().await.map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed reading model stream: {e}"))
        })?;

        if let Some(expected_sha) = &spec.sha256 {
            let actual_sha = sha256_hex(&bytes);
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                return Err(VisionError::OcrEngineFailed(format!(
                    "SHA-256 mismatch for {}: expected {}, got {}",
                    spec.filename, expected_sha, actual_sha
                )));
            }
        }

        let tmp = dest.with_extension("traineddata.tmp");
        fs::write(&tmp, &bytes)?;
        fs::rename(&tmp, &dest)?;
        downloaded.push(code);
    }

    Ok(LanguageStatus {
        installed: list_installed_languages(models_dir),
        downloaded,
        models_dir: models_dir.display().to_string(),
    })
}
