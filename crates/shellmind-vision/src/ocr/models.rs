use std::fs;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{AppPaths, Result, VisionError, sha256_hex};

use crate::ocr::normalize_lang_code;
use crate::ocr::onnx_ppocr::{OnnxEngineStatus, OnnxPpOcrEngine};

/// Minimum valid size for a Tesseract `.traineddata` model file (guards against HTML error pages).
pub const MIN_TRAINEDDATA_BYTES: usize = 10_000;

/// Maximum number of languages combined automatically in default/auto OCR mode
/// (prevents accuracy degradation and RAM bloat when many or all 124 languages are installed).
pub const MAX_AUTO_ACTIVE_LANGUAGES: usize = 3;

const ACTIVE_LANGUAGES_FILENAME: &str = "active_languages.json";

/// Pinned language model descriptor for integrity-verified atomic downloads.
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

/// Summary returned by `ensure_language` and `shellmind-vision lang`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageStatus {
    pub default_language: String,
    pub active: Vec<String>,
    pub installed: Vec<String>,
    pub downloaded: Vec<String>,
    pub catalog_total: usize,
    pub models_dir: String,
}

/// Complete allowlisted Tesseract `tessdata_fast` 4.1.0 catalog (124 ISO-639-2/script models).
pub fn allowlisted_languages() -> Vec<LanguageModelSpec> {
    let base = "https://github.com/tesseract-ocr/tessdata_fast/raw/4.1.0";
    let entries: &[(&str, &str)] = &[
        ("afr", "Afrikaans"),
        ("amh", "Amharic"),
        ("ara", "Arabic"),
        ("asm", "Assamese"),
        ("aze", "Azerbaijani"),
        ("aze_cyrl", "Azerbaijani (Cyrillic)"),
        ("bel", "Belarusian"),
        ("ben", "Bengali"),
        ("bod", "Tibetan"),
        ("bos", "Bosnian"),
        ("bre", "Breton"),
        ("bul", "Bulgarian"),
        ("cat", "Catalan"),
        ("ceb", "Cebuano"),
        ("ces", "Czech"),
        ("chi_sim", "Chinese (Simplified)"),
        ("chi_sim_vert", "Chinese (Simplified, Vertical)"),
        ("chi_tra", "Chinese (Traditional)"),
        ("chi_tra_vert", "Chinese (Traditional, Vertical)"),
        ("chr", "Cherokee"),
        ("cos", "Corsican"),
        ("cym", "Welsh"),
        ("dan", "Danish"),
        ("deu", "German"),
        ("div", "Dhivehi"),
        ("dzo", "Dzongkha"),
        ("ell", "Greek"),
        ("eng", "English"),
        ("enm", "English (Middle)"),
        ("epo", "Esperanto"),
        ("est", "Estonian"),
        ("eus", "Basque"),
        ("fao", "Faroese"),
        ("fas", "Persian"),
        ("fil", "Filipino"),
        ("fin", "Finnish"),
        ("fra", "French"),
        ("frk", "German (Fraktur)"),
        ("frm", "French (Middle)"),
        ("fry", "Western Frisian"),
        ("gla", "Scottish Gaelic"),
        ("gle", "Irish"),
        ("glg", "Galician"),
        ("grc", "Greek (Ancient)"),
        ("guj", "Gujarati"),
        ("hat", "Haitian Creole"),
        ("heb", "Hebrew"),
        ("hin", "Hindi"),
        ("hrv", "Croatian"),
        ("hun", "Hungarian"),
        ("hye", "Armenian"),
        ("iku", "Inuktitut"),
        ("ind", "Indonesian"),
        ("isl", "Icelandic"),
        ("ita", "Italian"),
        ("ita_old", "Italian (Old)"),
        ("jav", "Javanese"),
        ("jpn", "Japanese"),
        ("jpn_vert", "Japanese (Vertical)"),
        ("kan", "Kannada"),
        ("kat", "Georgian"),
        ("kat_old", "Georgian (Old)"),
        ("kaz", "Kazakh"),
        ("khm", "Khmer"),
        ("kir", "Kyrgyz"),
        ("kmr", "Kurmanji Kurdish"),
        ("kor", "Korean"),
        ("kor_vert", "Korean (Vertical)"),
        ("lao", "Lao"),
        ("lat", "Latin"),
        ("lav", "Latvian"),
        ("lit", "Lithuanian"),
        ("ltz", "Luxembourgish"),
        ("mal", "Malayalam"),
        ("mar", "Marathi"),
        ("mkd", "Macedonian"),
        ("mlt", "Maltese"),
        ("mon", "Mongolian"),
        ("mri", "Maori"),
        ("msa", "Malay"),
        ("mya", "Burmese"),
        ("nep", "Nepali"),
        ("nld", "Dutch"),
        ("nor", "Norwegian"),
        ("oci", "Occitan"),
        ("ori", "Odia"),
        ("osd", "Orientation & Script Detection"),
        ("pan", "Punjabi"),
        ("pol", "Polish"),
        ("por", "Portuguese"),
        ("pus", "Pashto"),
        ("que", "Quechua"),
        ("ron", "Romanian"),
        ("rus", "Russian"),
        ("san", "Sanskrit"),
        ("sin", "Sinhala"),
        ("slk", "Slovak"),
        ("slv", "Slovenian"),
        ("snd", "Sindhi"),
        ("spa", "Spanish"),
        ("spa_old", "Spanish (Old)"),
        ("sqi", "Albanian"),
        ("srp", "Serbian"),
        ("srp_latn", "Serbian (Latin)"),
        ("sun", "Sundanese"),
        ("swa", "Swahili"),
        ("swe", "Swedish"),
        ("syr", "Syriac"),
        ("tam", "Tamil"),
        ("tat", "Tatar"),
        ("tel", "Telugu"),
        ("tgk", "Tajik"),
        ("tha", "Thai"),
        ("tir", "Tigrinya"),
        ("ton", "Tongan"),
        ("tur", "Turkish"),
        ("uig", "Uyghur"),
        ("ukr", "Ukrainian"),
        ("urd", "Urdu"),
        ("uzb", "Uzbek"),
        ("uzb_cyrl", "Uzbek (Cyrillic)"),
        ("vie", "Vietnamese"),
        ("yid", "Yiddish"),
        ("yor", "Yoruba"),
    ];
    entries
        .iter()
        .map(|&(code, name)| LanguageModelSpec {
            code: code.into(),
            display_name: name.into(),
            filename: format!("{code}.traineddata"),
            url: format!("{base}/{code}.traineddata"),
            sha256: None,
        })
        .collect()
}

/// Lists all valid (non-corrupt, `>= 10_000` bytes) `.traineddata` language codes in `models_dir`.
pub fn list_installed_languages(models_dir: &Path) -> Vec<String> {
    let mut langs = Vec::new();
    if let Ok(entries) = fs::read_dir(models_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("traineddata")
                && path
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() >= MIN_TRAINEDDATA_BYTES as u64)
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

/// Parses raw language tokens (supporting `"ben"`, `"ben+eng"`, `"ben,hin"`, `"bn"`, etc.)
/// into normalized deduplicated language codes.
pub fn parse_language_tokens(inputs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in inputs {
        for piece in raw.split(['+', ',', ' ']) {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = normalize_lang_code(trimmed);
            if !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

fn active_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(ACTIVE_LANGUAGES_FILENAME)
}

fn load_persisted_active_languages(state_dir: &Path) -> Option<Vec<String>> {
    let raw = fs::read_to_string(active_file_path(state_dir)).ok()?;
    let parsed: Vec<String> = serde_json::from_str(&raw).ok()?;
    let cleaned: Vec<String> = parse_language_tokens(&parsed)
        .into_iter()
        .filter(|l| l != "auto" && l != "osd" && l != "equ" && l != "all")
        .take(MAX_AUTO_ACTIVE_LANGUAGES)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn save_persisted_active_languages(state_dir: &Path, langs: &[String]) -> Result<()> {
    fs::create_dir_all(state_dir)?;
    let path = active_file_path(state_dir);
    let tmp = state_dir.join(format!("{ACTIVE_LANGUAGES_FILENAME}.tmp"));
    let json = serde_json::to_string_pretty(langs)
        .map_err(|e| VisionError::Internal(format!("serialize active languages failed: {e}")))?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Computes the active automatic language combo for OCR when no explicit `languages` are passed:
/// - Fresh install (no extra models) -> `["eng"]` (keeps English default & OS-native OCR fast path!)
/// - After provisioning secondary language(s) via `ensure_language` -> e.g. `["ben", "eng"]`
/// - Strictly capped at `<= 3` languages so installing `"all"` never degrades OCR accuracy.
pub fn compute_auto_language_combo(models_dir: &Path, state_dir: &Path) -> Vec<String> {
    let installed: Vec<String> = list_installed_languages(models_dir)
        .into_iter()
        .filter(|l| l != "osd" && l != "equ")
        .collect();

    if let Some(persisted) = load_persisted_active_languages(state_dir) {
        let valid: Vec<String> = persisted
            .into_iter()
            .filter(|l| l == "eng" || installed.iter().any(|ins| ins == l))
            .take(MAX_AUTO_ACTIVE_LANGUAGES)
            .collect();
        if !valid.is_empty() {
            return valid;
        }
    }

    // No persisted preference yet: auto-include installed secondary models alongside `eng`
    // (prioritizing `ben` if installed, capped at 3 models total).
    let mut chosen = Vec::new();
    if installed.iter().any(|l| l == "ben") {
        chosen.push("ben".to_string());
    }
    for lang in &installed {
        if lang != "ben" && lang != "eng" && chosen.len() < (MAX_AUTO_ACTIVE_LANGUAGES - 1) {
            chosen.push(lang.clone());
        }
    }
    chosen.push("eng".to_string());
    chosen
}

/// Resolves the effective language list for any OCR operation (`observe_ui`, `screenshot_and_ocr`,
/// `inspect_image_ocr`, `find_text_in_image`).
///
/// Explicit non-empty `requested` languages (other than `"auto"`) always take precedence;
/// empty or `["auto"]` delegates to [`compute_auto_language_combo`].
pub fn resolve_effective_languages(
    models_dir: &Path,
    state_dir: &Path,
    requested: &[String],
) -> Vec<String> {
    let explicit: Vec<String> = parse_language_tokens(requested)
        .into_iter()
        .filter(|l| l != "auto" && l != "list" && l != "status")
        .collect();
    if !explicit.is_empty() {
        return explicit;
    }
    compute_auto_language_combo(models_dir, state_dir)
}

/// Builds the next active language combo when `ensure_language` installs/selects `requested_codes`.
fn compute_next_active_combo(
    requested_codes: &[String],
    was_all: bool,
    current_active: &[String],
) -> Vec<String> {
    if was_all {
        // Installing all 124 languages must NEVER activate all 124 simultaneously!
        // Keep current active combo (at most 3 models, always including `eng`).
        let mut kept: Vec<String> = current_active
            .iter()
            .filter(|l| l.as_str() != "osd" && l.as_str() != "equ")
            .take(MAX_AUTO_ACTIVE_LANGUAGES)
            .cloned()
            .collect();
        if kept.is_empty() {
            kept.push("eng".to_string());
        }
        return kept;
    }

    let usable: Vec<String> = requested_codes
        .iter()
        .filter(|l| l.as_str() != "osd" && l.as_str() != "equ")
        .cloned()
        .collect();

    if usable.is_empty() {
        return if current_active.is_empty() {
            vec!["eng".to_string()]
        } else {
            current_active.to_vec()
        };
    }

    // Explicit English-only resets back to `["eng"]` (re-enabling fast OS-native OCR on macOS/Windows).
    if usable.len() == 1 && usable[0] == "eng" {
        return vec!["eng".to_string()];
    }

    // Activate newly requested secondary language(s) alongside `eng`, capped at MAX_AUTO_ACTIVE_LANGUAGES.
    let mut next = Vec::new();
    for lang in &usable {
        if lang != "eng" && !next.contains(lang) && next.len() < (MAX_AUTO_ACTIVE_LANGUAGES - 1) {
            next.push(lang.clone());
        }
    }
    if !next.contains(&"eng".to_string()) {
        next.push("eng".to_string());
    }
    next
}

/// Attempts to copy a valid system `eng.traineddata` into `models_dir` before falling back to HTTPS.
fn try_copy_system_eng(models_dir: &Path) -> bool {
    let dest = models_dir.join("eng.traineddata");
    if dest
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() >= MIN_TRAINEDDATA_BYTES as u64)
    {
        return true;
    }
    let system_candidates = [
        "/usr/share/tesseract-ocr/5/tessdata/eng.traineddata",
        "/usr/share/tesseract-ocr/4.00/tessdata/eng.traineddata",
        "/usr/share/tessdata/eng.traineddata",
        "/opt/homebrew/share/tessdata/eng.traineddata",
        "/usr/local/share/tessdata/eng.traineddata",
    ];
    for candidate in system_candidates {
        let src = Path::new(candidate);
        if src
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() >= MIN_TRAINEDDATA_BYTES as u64)
        {
            let tmp = dest.with_extension("traineddata.tmp");
            if fs::copy(src, &tmp).is_ok() && fs::rename(&tmp, &dest).is_ok() {
                return true;
            }
            let _ = fs::remove_file(&tmp);
        }
    }
    false
}

/// Ensures requested allowlisted language models exist in `models_dir`, ensures companion
/// `eng.traineddata` is present whenever a non-English language is provisioned (so `TESSDATA_PREFIX`
/// never breaks combined `<lang>+eng` OCR), and persists the active auto-selected language combo.
pub async fn ensure_languages_with_state(
    models_dir: &Path,
    state_dir: &Path,
    requested: &[String],
    list_only: bool,
    set_active: bool,
) -> Result<LanguageStatus> {
    fs::create_dir_all(models_dir)?;
    fs::create_dir_all(state_dir)?;

    let catalog = allowlisted_languages();
    let catalog_total = catalog.len();
    let tokens = parse_language_tokens(requested);
    let is_list_req =
        list_only || tokens.is_empty() || tokens.iter().all(|t| t == "list" || t == "status");

    if is_list_req {
        return Ok(LanguageStatus {
            default_language: "eng".into(),
            active: compute_auto_language_combo(models_dir, state_dir),
            installed: list_installed_languages(models_dir),
            downloaded: Vec::new(),
            catalog_total,
            models_dir: models_dir.display().to_string(),
        });
    }

    let was_all = tokens.iter().any(|t| t == "all");
    let mut expanded: Vec<String> = if was_all {
        catalog.iter().map(|c| c.code.clone()).collect()
    } else {
        tokens
            .iter()
            .filter(|t| t.as_str() != "list" && t.as_str() != "status" && t.as_str() != "auto")
            .cloned()
            .collect()
    };

    // Validate all requested codes BEFORE downloading anything.
    for code in &expanded {
        if !catalog.iter().any(|s| s.code == *code) {
            return Err(VisionError::InvalidInput(format!(
                "language '{code}' is not in the {catalog_total}-entry allowlisted tessdata_fast catalog"
            )));
        }
    }

    // Companion `eng.traineddata` invariant: whenever any non-English model is provisioned,
    // make sure `eng.traineddata` is also available in `models_dir` so combined `ben+eng` with
    // `TESSDATA_PREFIX=models_dir` never fails due to a missing `eng.traineddata`.
    let has_non_eng = expanded
        .iter()
        .any(|c| c != "eng" && c != "osd" && c != "equ");
    if has_non_eng && !try_copy_system_eng(models_dir) && !expanded.iter().any(|c| c == "eng") {
        expanded.push("eng".to_string());
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    let mut downloaded = Vec::new();

    for code in &expanded {
        let Some(spec) = catalog.iter().find(|s| s.code == *code) else {
            continue;
        };

        let dest = models_dir.join(&spec.filename);
        if dest
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() >= MIN_TRAINEDDATA_BYTES as u64)
        {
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

        if bytes.len() < MIN_TRAINEDDATA_BYTES {
            return Err(VisionError::OcrEngineFailed(format!(
                "downloaded '{}' is too small ({} bytes < {}); refusing corrupt payload",
                spec.filename,
                bytes.len(),
                MIN_TRAINEDDATA_BYTES
            )));
        }

        let actual_sha = sha256_hex(&bytes);
        if let Some(expected_sha) = &spec.sha256
            && !actual_sha.eq_ignore_ascii_case(expected_sha)
        {
            return Err(VisionError::OcrEngineFailed(format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                spec.filename, expected_sha, actual_sha
            )));
        }

        let tmp = dest.with_extension("traineddata.tmp");
        fs::write(&tmp, &bytes)?;
        fs::rename(&tmp, &dest)?;

        // Persist SHA-256 verification receipt alongside the installed model.
        let sha_path = models_dir.join(format!("{}.sha256", spec.filename));
        let _ = fs::write(sha_path, format!("{actual_sha}  {}\n", spec.filename));

        downloaded.push(code.clone());
    }

    if set_active {
        let current = compute_auto_language_combo(models_dir, state_dir);
        let next_active = compute_next_active_combo(&tokens, was_all, &current);
        save_persisted_active_languages(state_dir, &next_active)?;
    }

    Ok(LanguageStatus {
        default_language: "eng".into(),
        active: compute_auto_language_combo(models_dir, state_dir),
        installed: list_installed_languages(models_dir),
        downloaded,
        catalog_total,
        models_dir: models_dir.display().to_string(),
    })
}

/// Convenience wrapper for callers that only pass `models_dir` (stores active state alongside `models_dir`).
pub async fn ensure_languages(
    models_dir: &Path,
    requested: &[String],
    list_only: bool,
) -> Result<LanguageStatus> {
    ensure_languages_with_state(models_dir, models_dir, requested, list_only, true).await
}

/// Returns current ONNX PP-OCR runtime & model readiness status.
pub fn onnx_engine_status(paths: &AppPaths) -> OnnxEngineStatus {
    OnnxPpOcrEngine::new(paths.clone()).status()
}

/// Installs or verifies the optional ONNX PP-OCR model bundle (`det.onnx`, `rec.onnx`, `keys.txt`)
/// from allowlisted HTTPS endpoints into `paths.models_dir().join("onnx_ppocr")`.
pub async fn install_onnx_ppocr_models(
    paths: &AppPaths,
    det_url: &str,
    rec_url: &str,
    keys_url: &str,
) -> Result<OnnxEngineStatus> {
    let model_dir = paths.models_dir().join("onnx_ppocr");
    fs::create_dir_all(&model_dir)?;
    fs::create_dir_all(paths.onnx_runtime_dir())?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(|e| VisionError::Internal(format!("HTTP client init failed: {e}")))?;

    for (filename, url, min_bytes) in [
        ("det.onnx", det_url, 10_000_usize),
        ("rec.onnx", rec_url, 10_000_usize),
        ("keys.txt", keys_url, 64_usize),
    ] {
        let dest = model_dir.join(filename);
        if dest.is_file() {
            continue;
        }
        if !url.starts_with("https://") {
            return Err(VisionError::InvalidInput(format!(
                "refusing non-HTTPS model URL for {filename}: {url}"
            )));
        }
        let resp = client.get(url).send().await.map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed downloading {filename} from '{url}': {e}"))
        })?;
        if !resp.status().is_success() {
            return Err(VisionError::OcrEngineFailed(format!(
                "download '{url}' returned HTTP {}",
                resp.status()
            )));
        }
        let bytes = resp.bytes().await.map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed reading {filename} stream: {e}"))
        })?;
        if bytes.len() < min_bytes {
            return Err(VisionError::OcrEngineFailed(format!(
                "downloaded {filename} is unexpectedly small ({} bytes)",
                bytes.len()
            )));
        }
        let tmp = model_dir.join(format!("{filename}.tmp"));
        fs::write(&tmp, &bytes)?;
        fs::rename(&tmp, &dest)?;
        let digest = sha256_hex(&bytes);
        let _ = fs::write(
            model_dir.join(format!("{filename}.sha256")),
            format!("{digest}  {filename}\n"),
        );
    }

    Ok(onnx_engine_status(paths))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn write_dummy_model(dir: &Path, code: &str) {
        fs::create_dir_all(dir).unwrap();
        let bytes = vec![0x42_u8; MIN_TRAINEDDATA_BYTES + 128];
        fs::write(dir.join(format!("{code}.traineddata")), bytes).unwrap();
    }

    #[test]
    fn allowlisted_catalog_has_over_120_unique_tessdata_fast_languages() {
        let catalog = allowlisted_languages();
        assert!(catalog.len() >= 123, "got {}", catalog.len());

        let mut seen = HashSet::new();
        for entry in &catalog {
            assert!(
                seen.insert(entry.code.as_str()),
                "duplicate language code: {}",
                entry.code
            );
            assert!(entry.url.starts_with("https://"));
            assert!(entry.filename.ends_with(".traineddata"));
        }

        for required in [
            "eng", "ben", "hin", "ara", "jpn", "kor", "chi_sim", "chi_tra", "urd", "tam", "tha",
            "vie", "rus", "deu", "fra", "spa",
        ] {
            assert!(seen.contains(required), "missing required lang {required}");
        }
    }

    #[test]
    fn gate0_language_defaults_to_eng_auto_activates_secondary_and_caps_at_three() {
        let base = std::env::temp_dir().join(format!(
            "smv-lang-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let models = base.join("models");
        let state = base.join("state");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&state).unwrap();

        // 1. Fresh install -> strictly English default.
        assert_eq!(
            resolve_effective_languages(&models, &state, &[]),
            vec!["eng".to_string()]
        );

        // 2. User installs `ben` + `eng` -> auto combo activates `["ben", "eng"]`.
        write_dummy_model(&models, "eng");
        write_dummy_model(&models, "ben");
        assert_eq!(
            resolve_effective_languages(&models, &state, &[]),
            vec!["ben".to_string(), "eng".to_string()]
        );

        // 3. Even if 5 languages are installed on disk, auto combo is strictly capped at <= 3.
        write_dummy_model(&models, "hin");
        write_dummy_model(&models, "jpn");
        write_dummy_model(&models, "ara");
        let auto_capped = resolve_effective_languages(&models, &state, &[]);
        assert_eq!(auto_capped.len(), MAX_AUTO_ACTIVE_LANGUAGES);
        assert_eq!(auto_capped[0], "ben");
        assert_eq!(auto_capped.last().map(String::as_str), Some("eng"));

        // 4. Persisted reset to English-only returns `["eng"]`.
        save_persisted_active_languages(&state, &["eng".to_string()]).unwrap();
        assert_eq!(
            resolve_effective_languages(&models, &state, &[]),
            vec!["eng".to_string()]
        );

        // 5. Explicit `+`-separated override always wins.
        assert_eq!(
            resolve_effective_languages(&models, &state, &["bn+en".to_string()]),
            vec!["ben".to_string(), "eng".to_string()]
        );

        // 6. `"all"` keeps active combo bounded to <= 3.
        let after_all =
            compute_next_active_combo(&["all".to_string()], true, &["ben".into(), "eng".into()]);
        assert_eq!(after_all, vec!["ben".to_string(), "eng".to_string()]);

        let _ = fs::remove_dir_all(&base);
    }
}
