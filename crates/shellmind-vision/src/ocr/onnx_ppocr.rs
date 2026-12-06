//! Tier-2 Cross-Platform ONNX PP-OCR Engine (`ort` with `load-dynamic` — zero static binary bloat).
//!
//! Dynamically loads `libonnxruntime.{so,dylib}` / `onnxruntime.dll` from
//! [`AppPaths::onnx_runtime_dir`] (or `ORT_DYLIB_PATH` / system library directories) and runs:
//! 1. **DBNet text detection** (`det.onnx`) -> probability map -> connected-component bounding boxes.
//! 2. **SVTR/CRNN text recognition** (`rec.onnx` + `keys.txt`) -> CTC greedy decoding -> `OcrBlock`s.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::imageops::FilterType;
use image::{ImageBuffer, Rgba};
use ndarray::{Array4, ArrayView2};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use parking_lot::Mutex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{
    AppPaths, CapturedFrame, OcrBlock, OcrWord, PhysicalRect, Result, VisionError,
};

const DBNET_MAX_SIDE: u32 = 960;
const DBNET_THRESH: f32 = 0.30;
const DBNET_BOX_THRESH: f32 = 0.50;
const DBNET_MIN_AREA: usize = 12;
const REC_TARGET_HEIGHT: u32 = 48;
const REC_MAX_WIDTH: u32 = 640;

static ORT_ENV: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();

/// Runtime readiness status for the optional Tier-2 ONNX PP-OCR engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnnxEngineStatus {
    pub ready: bool,
    pub runtime_installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_path: Option<String>,
    pub models_dir: String,
    pub det_model_present: bool,
    pub rec_model_present: bool,
    pub keys_present: bool,
}

struct LoadedPpOcr {
    det: Session,
    rec: Session,
    keys: Vec<String>,
}

/// Dynamically loaded ONNX Runtime PP-OCRv4/v5 engine.
pub struct OnnxPpOcrEngine {
    paths: AppPaths,
    loaded: Mutex<Option<LoadedPpOcr>>,
}

impl std::fmt::Debug for OnnxPpOcrEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnnxPpOcrEngine")
            .field("paths", &self.paths)
            .field("loaded", &self.loaded.lock().is_some())
            .finish()
    }
}

impl OnnxPpOcrEngine {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            loaded: Mutex::new(None),
        }
    }

    pub fn models_subdir(&self) -> PathBuf {
        self.paths.models_dir().join("onnx_ppocr")
    }

    /// Inspects whether both the ONNX Runtime shared library and PP-OCR models are installed.
    pub fn status(&self) -> OnnxEngineStatus {
        let runtime_path = find_onnx_runtime_dylib(&self.paths.onnx_runtime_dir());
        let model_dir = self.models_subdir();
        let det_present = model_dir.join("det.onnx").is_file();
        let rec_present = model_dir.join("rec.onnx").is_file();
        let keys_present = model_dir.join("keys.txt").is_file();
        let runtime_installed = runtime_path.is_some();
        OnnxEngineStatus {
            ready: runtime_installed && det_present && rec_present && keys_present,
            runtime_installed,
            runtime_path: runtime_path.map(|p| p.display().to_string()),
            models_dir: model_dir.display().to_string(),
            det_model_present: det_present,
            rec_model_present: rec_present,
            keys_present,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.status().ready
    }

    /// Returns true only when the installed PP-OCR `keys.txt` dictionary actually covers the
    /// script of every requested language (prevents English PP-OCR from silently dropping Bengali/Indic!).
    pub fn covers_languages(&self, languages: &[String]) -> bool {
        let keys_path = self.models_subdir().join("keys.txt");
        let Ok(content) = fs::read_to_string(&keys_path) else {
            return false;
        };
        keys_cover_languages(&content, languages)
    }

    fn ensure_loaded(&self) -> Result<()> {
        let mut guard = self.loaded.lock();
        if guard.is_some() {
            return Ok(());
        }

        let runtime_path =
            find_onnx_runtime_dylib(&self.paths.onnx_runtime_dir()).ok_or_else(|| {
                VisionError::OcrEngineFailed(format!(
                    "ONNX Runtime shared library not found in '{}' (or ORT_DYLIB_PATH); install via `shellmind-vision engine install`",
                    self.paths.onnx_runtime_dir().display()
                ))
            })?;

        let model_dir = self.models_subdir();
        let det_path = model_dir.join("det.onnx");
        let rec_path = model_dir.join("rec.onnx");
        let keys_path = model_dir.join("keys.txt");

        if !det_path.is_file() || !rec_path.is_file() || !keys_path.is_file() {
            return Err(VisionError::OcrEngineFailed(format!(
                "ONNX PP-OCR models incomplete in '{}' (require det.onnx, rec.onnx, keys.txt); install via `shellmind-vision engine install`",
                model_dir.display()
            )));
        }

        let env_res = ORT_ENV.get_or_init(|| {
            ort::init_from(&runtime_path)
                .map_err(|e| {
                    format!(
                        "failed loading ONNX Runtime '{}': {e}",
                        runtime_path.display()
                    )
                })?
                .with_name("shellmind-vision-ocr")
                .build()
                .map_err(|e| format!("failed initializing ONNX Runtime environment: {e}"))
        });
        let env = match env_res {
            Ok(env) => env,
            Err(msg) => return Err(VisionError::OcrEngineFailed(msg.clone())),
        };

        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));
        let mut det_builder = Session::builder(env)
            .map_err(|e| {
                VisionError::OcrEngineFailed(format!("DBNet session builder failed: {e}"))
            })?
            .with_intra_threads(threads)
            .map_err(|e| {
                VisionError::OcrEngineFailed(format!("DBNet threads config failed: {e}"))
            })?;
        let det = det_builder.commit_from_file(&det_path).map_err(|e| {
            VisionError::OcrEngineFailed(format!(
                "failed loading DBNet detector '{}': {e}",
                det_path.display()
            ))
        })?;

        let mut rec_builder = Session::builder(env)
            .map_err(|e| {
                VisionError::OcrEngineFailed(format!("PP-OCR rec session builder failed: {e}"))
            })?
            .with_intra_threads(threads)
            .map_err(|e| {
                VisionError::OcrEngineFailed(format!("PP-OCR rec threads config failed: {e}"))
            })?;
        let rec = rec_builder.commit_from_file(&rec_path).map_err(|e| {
            VisionError::OcrEngineFailed(format!(
                "failed loading PP-OCR recognizer '{}': {e}",
                rec_path.display()
            ))
        })?;

        let keys_raw = fs::read_to_string(&keys_path).map_err(|e| {
            VisionError::OcrEngineFailed(format!("failed reading '{}': {e}", keys_path.display()))
        })?;
        let keys: Vec<String> = keys_raw
            .lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect();
        if keys.is_empty() {
            return Err(VisionError::OcrEngineFailed(format!(
                "PP-OCR dictionary '{}' is empty",
                keys_path.display()
            )));
        }

        *guard = Some(LoadedPpOcr { det, rec, keys });
        Ok(())
    }

    /// Runs DBNet detection + SVTR/CRNN recognition on an in-memory [`CapturedFrame`].
    pub fn recognize_blocking(&self, frame: &CapturedFrame) -> Result<Vec<OcrBlock>> {
        self.ensure_loaded()?;

        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(
            frame.width,
            frame.height,
            frame.rgba.clone(),
        )
        .ok_or_else(|| {
            VisionError::Internal("invalid RGBA frame dimensions for ONNX OCR".into())
        })?;

        // 1. Preprocess for DBNet (scale to <= DBNET_MAX_SIDE, align to multiple of 32).
        let (det_w, det_h) = compute_dbnet_dims(frame.width, frame.height);
        let resized = image::imageops::resize(&img, det_w, det_h, FilterType::Triangle);
        let det_tensor = rgba_to_dbnet_nchw(&resized);

        let mut guard = self.loaded.lock();
        let state = guard.as_mut().ok_or_else(|| {
            VisionError::OcrEngineFailed("ONNX PP-OCR session not initialized".into())
        })?;

        let det_input = Tensor::from_array(det_tensor).map_err(|e| {
            VisionError::OcrEngineFailed(format!("DBNet input tensor creation failed: {e}"))
        })?;
        let det_outputs = state
            .det
            .run(ort::inputs![det_input])
            .map_err(|e| VisionError::OcrEngineFailed(format!("DBNet inference failed: {e}")))?;

        let prob_view = det_outputs[0].try_extract_array::<f32>().map_err(|e| {
            VisionError::OcrEngineFailed(format!("DBNet output extraction failed: {e}"))
        })?;
        let shape = prob_view.shape();
        if shape.len() < 2 {
            return Err(VisionError::OcrEngineFailed(format!(
                "unexpected DBNet output shape: {shape:?}"
            )));
        }
        let map_h = shape[shape.len() - 2];
        let map_w = shape[shape.len() - 1];
        let flat: Vec<f32> = prob_view.iter().copied().collect();
        let prob_2d =
            ArrayView2::from_shape((map_h, map_w), &flat[..map_h * map_w]).map_err(|e| {
                VisionError::OcrEngineFailed(format!("DBNet probability map reshape failed: {e}"))
            })?;
        drop(det_outputs);

        let boxes = extract_dbnet_boxes(
            &prob_2d,
            frame.width,
            frame.height,
            DBNET_THRESH,
            DBNET_BOX_THRESH,
        );
        let mut blocks = Vec::with_capacity(boxes.len());

        // 2. Recognize each detected text region.
        for phys_bbox in boxes {
            let crop_x = phys_bbox.x.max(0) as u32;
            let crop_y = phys_bbox.y.max(0) as u32;
            let crop_w = phys_bbox
                .width
                .min(frame.width.saturating_sub(crop_x))
                .max(1);
            let crop_h = phys_bbox
                .height
                .min(frame.height.saturating_sub(crop_y))
                .max(1);
            let sub = image::imageops::crop_imm(&img, crop_x, crop_y, crop_w, crop_h).to_image();

            let aspect = f64::from(crop_w) / f64::from(crop_h.max(1));
            let rec_w =
                ((aspect * f64::from(REC_TARGET_HEIGHT)).ceil() as u32).clamp(8, REC_MAX_WIDTH);
            let rec_img =
                image::imageops::resize(&sub, rec_w, REC_TARGET_HEIGHT, FilterType::Triangle);
            let rec_tensor = rgba_to_rec_nchw(&rec_img);

            let rec_input = Tensor::from_array(rec_tensor).map_err(|e| {
                VisionError::OcrEngineFailed(format!("PP-OCR rec tensor creation failed: {e}"))
            })?;
            let rec_outputs = state.rec.run(ort::inputs![rec_input]).map_err(|e| {
                VisionError::OcrEngineFailed(format!("PP-OCR rec inference failed: {e}"))
            })?;
            let logits = rec_outputs[0].try_extract_array::<f32>().map_err(|e| {
                VisionError::OcrEngineFailed(format!("PP-OCR rec output extraction failed: {e}"))
            })?;
            let rshape = logits.shape();
            if rshape.len() < 2 {
                continue;
            }
            let timesteps = rshape[rshape.len() - 2];
            let classes = rshape[rshape.len() - 1];
            let rflat: Vec<f32> = logits.iter().copied().collect();
            let seq_2d =
                ArrayView2::from_shape((timesteps, classes), &rflat[..timesteps * classes])
                    .map_err(|e| {
                        VisionError::OcrEngineFailed(format!("PP-OCR logits reshape failed: {e}"))
                    })?;

            let (text, confidence) = ctc_greedy_decode(&seq_2d, &state.keys);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }

            let logical_bbox = frame.transform.physical_to_logical_rect(phys_bbox);
            let words = synthesize_proportional_words(trimmed, confidence, phys_bbox, frame);
            blocks.push(OcrBlock {
                text: trimmed.to_string(),
                text_raw: text,
                confidence,
                image_bbox: phys_bbox,
                logical_bbox,
                words,
            });
        }

        Ok(blocks)
    }
}

/// Discovers the ONNX Runtime dynamic library from `ORT_DYLIB_PATH`, `onnx_runtime_dir`, or system paths.
pub fn find_onnx_runtime_dylib(onnx_runtime_dir: &Path) -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Some(found) = scan_dir_for_ort(onnx_runtime_dir) {
        return Some(found);
    }

    // Standard system library directories (matches both unversioned and versioned `.so.*` / `.dylib`).
    let sys_dirs: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/lib", "/usr/local/lib"]
    } else if cfg!(target_os = "linux") {
        &[
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
            "/usr/local/lib",
        ]
    } else {
        &[]
    };
    for dir in sys_dirs {
        if let Some(found) = scan_dir_for_ort(Path::new(dir)) {
            return Some(found);
        }
    }

    None
}

fn scan_dir_for_ort(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }

    let exact_names: &[&str] = if cfg!(target_os = "windows") {
        &["onnxruntime.dll"]
    } else if cfg!(target_os = "macos") {
        &["libonnxruntime.dylib"]
    } else {
        &["libonnxruntime.so", "libonnxruntime.so.1"]
    };
    for name in exact_names {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
    }

    // Match versioned libraries like `libonnxruntime.so.1.23.2` or `libonnxruntime.1.20.1.dylib`.
    let mut matches: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if let Some(fname) = p.file_name().and_then(|f| f.to_str()) {
                let is_ort = (cfg!(target_os = "linux")
                    && (fname == "libonnxruntime.so" || fname.starts_with("libonnxruntime.so.")))
                    || (cfg!(target_os = "macos")
                        && fname.starts_with("libonnxruntime")
                        && !fname.contains("providers")
                        && Path::new(fname)
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("dylib")))
                    || (cfg!(target_os = "windows")
                        && fname.eq_ignore_ascii_case("onnxruntime.dll"));
                if is_ort {
                    matches.push(p);
                }
            }
        }
    }
    matches.sort();
    matches.pop()
}

/// Checks whether a PP-OCR `keys.txt` character dictionary contains glyphs for every requested script.
pub fn keys_cover_languages(keys_content: &str, languages: &[String]) -> bool {
    if keys_content.is_empty() {
        return false;
    }
    languages.iter().all(|lang| match lang.as_str() {
        "eng" | "fra" | "deu" | "spa" | "ita" | "por" | "nld" | "pol" | "tur" | "ind" | "msa"
        | "swe" | "nor" | "dan" | "fin" | "ces" | "ron" | "vie" | "cat" | "hrv" | "slk" | "slv"
        | "est" | "lav" | "lit" | "hun" => keys_content.chars().any(|c| c.is_ascii_alphabetic()),
        "ben" | "asm" => keys_content
            .chars()
            .any(|c| ('\u{0980}'..='\u{09FF}').contains(&c)),
        "hin" | "mar" | "nep" | "san" => keys_content
            .chars()
            .any(|c| ('\u{0900}'..='\u{097F}').contains(&c)),
        "ara" | "fas" | "urd" | "pus" | "snd" | "uig" => keys_content
            .chars()
            .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
        "chi_sim" | "chi_tra" | "chi_sim_vert" | "chi_tra_vert" => keys_content
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
        "jpn" | "jpn_vert" => keys_content
            .chars()
            .any(|c| ('\u{3040}'..='\u{30FF}').contains(&c)),
        "kor" | "kor_vert" => keys_content
            .chars()
            .any(|c| ('\u{AC00}'..='\u{D7AF}').contains(&c)),
        "rus" | "ukr" | "bul" | "srp" | "bel" | "mkd" | "kaz" | "kir" => keys_content
            .chars()
            .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)),
        "tha" => keys_content
            .chars()
            .any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
        "tam" => keys_content
            .chars()
            .any(|c| ('\u{0B80}'..='\u{0BFF}').contains(&c)),
        "tel" => keys_content
            .chars()
            .any(|c| ('\u{0C00}'..='\u{0C7F}').contains(&c)),
        "guj" => keys_content
            .chars()
            .any(|c| ('\u{0A80}'..='\u{0AFF}').contains(&c)),
        "kan" => keys_content
            .chars()
            .any(|c| ('\u{0C80}'..='\u{0CFF}').contains(&c)),
        "mal" => keys_content
            .chars()
            .any(|c| ('\u{0D00}'..='\u{0D7F}').contains(&c)),
        "pan" => keys_content
            .chars()
            .any(|c| ('\u{0A00}'..='\u{0A7F}').contains(&c)),
        "heb" | "yid" => keys_content
            .chars()
            .any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)),
        "ell" | "grc" => keys_content
            .chars()
            .any(|c| ('\u{0370}'..='\u{03FF}').contains(&c)),
        _ => false,
    })
}

fn compute_dbnet_dims(width: u32, height: u32) -> (u32, u32) {
    let max_dim = width.max(height).max(1);
    let scale = if max_dim > DBNET_MAX_SIDE {
        f64::from(DBNET_MAX_SIDE) / f64::from(max_dim)
    } else {
        1.0
    };
    let w = ((f64::from(width) * scale).round() as u32).max(32);
    let h = ((f64::from(height) * scale).round() as u32).max(32);
    let w32 = ((w + 16) / 32).max(1) * 32;
    let h32 = ((h + 16) / 32).max(1) * 32;
    (w32, h32)
}

fn rgba_to_dbnet_nchw(img: &ImageBuffer<Rgba<u8>, Vec<u8>>) -> Array4<f32> {
    let (width, height) = img.dimensions();
    let mut tensor = Array4::<f32>::zeros((1, 3, height as usize, width as usize));
    let mean = [0.485_f32, 0.456_f32, 0.406_f32];
    let std = [0.229_f32, 0.224_f32, 0.225_f32];

    for y in 0..height {
        for x in 0..width {
            let px = img.get_pixel(x, y);
            let red = (f32::from(px[0]) / 255.0 - mean[0]) / std[0];
            let green = (f32::from(px[1]) / 255.0 - mean[1]) / std[1];
            let blue = (f32::from(px[2]) / 255.0 - mean[2]) / std[2];
            tensor[[0, 0, y as usize, x as usize]] = blue;
            tensor[[0, 1, y as usize, x as usize]] = green;
            tensor[[0, 2, y as usize, x as usize]] = red;
        }
    }
    tensor
}

fn rgba_to_rec_nchw(img: &ImageBuffer<Rgba<u8>, Vec<u8>>) -> Array4<f32> {
    let (width, height) = img.dimensions();
    let mut tensor = Array4::<f32>::zeros((1, 3, height as usize, width as usize));
    for y in 0..height {
        for x in 0..width {
            let px = img.get_pixel(x, y);
            let red = (f32::from(px[0]) / 255.0 - 0.5) / 0.5;
            let green = (f32::from(px[1]) / 255.0 - 0.5) / 0.5;
            let blue = (f32::from(px[2]) / 255.0 - 0.5) / 0.5;
            tensor[[0, 0, y as usize, x as usize]] = blue;
            tensor[[0, 1, y as usize, x as usize]] = green;
            tensor[[0, 2, y as usize, x as usize]] = red;
        }
    }
    tensor
}

/// Extracts connected-component bounding boxes from a DBNet `[H, W]` probability map,
/// unclips slightly to restore full glyph bounds, maps back to `orig_w x orig_h`, and
/// orders boxes in top-to-bottom, left-to-right reading order.
pub fn extract_dbnet_boxes(
    prob_map: &ArrayView2<'_, f32>,
    orig_w: u32,
    orig_h: u32,
    thresh: f32,
    box_thresh: f32,
) -> Vec<PhysicalRect> {
    let (map_h, map_w) = prob_map.dim();
    if map_h == 0 || map_w == 0 || orig_w == 0 || orig_h == 0 {
        return Vec::new();
    }

    let mut visited = vec![false; map_h * map_w];
    let mut queue = VecDeque::new();
    let mut boxes = Vec::new();
    let scale_x = f64::from(orig_w) / (map_w as f64);
    let scale_y = f64::from(orig_h) / (map_h as f64);

    for sy in 0..map_h {
        for sx in 0..map_w {
            let idx = sy * map_w + sx;
            if visited[idx] || prob_map[[sy, sx]] < thresh {
                continue;
            }
            visited[idx] = true;
            queue.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut count = 0_usize;
            let mut prob_sum = 0.0_f32;

            while let Some((cx, cy)) = queue.pop_front() {
                count += 1;
                prob_sum += prob_map[[cy, cx]];
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let neighbors = [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ];
                for (nx, ny) in neighbors {
                    if nx < map_w && ny < map_h {
                        let nidx = ny * map_w + nx;
                        if !visited[nidx] && prob_map[[ny, nx]] >= thresh {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            if count < DBNET_MIN_AREA {
                continue;
            }
            let mean_score = prob_sum / (count as f32);
            if mean_score < box_thresh {
                continue;
            }

            let bh = (max_y - min_y + 1) as f64;
            // DBNet shrinks ground-truth polygons; apply gentle unclip margin proportional to height.
            let pad_y = (bh * 0.25).max(1.0);
            let pad_x = (bh * 0.20).max(1.0);

            let x0 = ((min_x as f64 - pad_x).max(0.0) * scale_x).floor() as i32;
            let y0 = ((min_y as f64 - pad_y).max(0.0) * scale_y).floor() as i32;
            let x1 = (((max_x as f64 + 1.0 + pad_x) * scale_x).ceil() as i32).min(orig_w as i32);
            let y1 = (((max_y as f64 + 1.0 + pad_y) * scale_y).ceil() as i32).min(orig_h as i32);
            let rw = (x1 - x0).max(1) as u32;
            let rh = (y1 - y0).max(1) as u32;

            boxes.push(PhysicalRect::new(x0.max(0), y0.max(0), rw, rh));
        }
    }

    // Sort in strict total reading order: quantized 12px row buckets, then left-to-right, then exact y.
    // Using a key tuple guarantees transitivity (prevents Rust driftsort total-order panics).
    boxes.sort_by_key(|b| (b.y.div_euclid(12), b.x, b.y));
    boxes
}

/// Decodes a `[T, C]` PP-OCR recognition sequence via CTC greedy decoding.
/// Index `0` is CTC blank, indices `1..=keys.len()` map to `keys`, and `keys.len() + 1` maps to `' '`.
pub fn ctc_greedy_decode(seq: &ArrayView2<'_, f32>, keys: &[String]) -> (String, f32) {
    let (timesteps, classes) = seq.dim();
    if timesteps == 0 || classes == 0 {
        return (String::new(), 0.0);
    }

    let mut out = String::new();
    let mut conf_sum = 0.0_f32;
    let mut conf_count = 0_usize;
    let mut prev_idx = 0_usize;

    for t in 0..timesteps {
        let row = seq.row(t);
        let mut best_idx = 0_usize;
        let mut best_val = f32::NEG_INFINITY;
        let mut min_val = f32::INFINITY;
        let mut sum_raw = 0.0_f32;

        for (c, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_idx = c;
            }
            if v < min_val {
                min_val = v;
            }
            sum_raw += v;
        }

        // Handle both already-softmaxed probabilities and raw logits.
        let prob = if min_val >= -1e-4 && (0.98..=1.02).contains(&sum_raw) {
            best_val.clamp(0.0, 1.0)
        } else {
            let denom: f32 = row.iter().map(|&v| (v - best_val).exp()).sum();
            if denom > 0.0 {
                (1.0 / denom).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };

        if best_idx != 0 && best_idx != prev_idx {
            if let Some(ch) = keys.get(best_idx - 1) {
                out.push_str(ch);
                conf_sum += prob;
                conf_count += 1;
            } else if best_idx == keys.len() + 1 {
                out.push(' ');
                conf_sum += prob;
                conf_count += 1;
            }
        }
        prev_idx = best_idx;
    }

    let mean_conf = if conf_count > 0 {
        conf_sum / (conf_count as f32)
    } else {
        0.0
    };
    (out, mean_conf)
}

fn synthesize_proportional_words(
    text: &str,
    confidence: f32,
    line_phys: PhysicalRect,
    frame: &CapturedFrame,
) -> Vec<OcrWord> {
    let total_chars = text.chars().count().max(1);
    let mut words = Vec::new();
    let mut char_pos = 0_usize;
    let mut word_start_byte: Option<usize> = None;
    let mut word_start_char = 0_usize;

    for (byte_idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(sb) = word_start_byte.take() {
                let w_str = &text[sb..byte_idx];
                words.push(make_word(
                    w_str,
                    word_start_char,
                    char_pos - word_start_char,
                    total_chars,
                    confidence,
                    line_phys,
                    frame,
                ));
            }
        } else if word_start_byte.is_none() {
            word_start_byte = Some(byte_idx);
            word_start_char = char_pos;
        }
        char_pos += 1;
    }

    if let Some(sb) = word_start_byte {
        let w_str = &text[sb..];
        words.push(make_word(
            w_str,
            word_start_char,
            char_pos - word_start_char,
            total_chars,
            confidence,
            line_phys,
            frame,
        ));
    }
    words
}

fn make_word(
    text: &str,
    start_char: usize,
    len_chars: usize,
    total_chars: usize,
    confidence: f32,
    line_phys: PhysicalRect,
    frame: &CapturedFrame,
) -> OcrWord {
    let x_off =
        ((start_char as f64) / (total_chars as f64) * f64::from(line_phys.width)).round() as i32;
    let w = (((len_chars.max(1) as f64) / (total_chars as f64)) * f64::from(line_phys.width))
        .round()
        .max(1.0) as u32;
    let phys = PhysicalRect::new(line_phys.x + x_off, line_phys.y, w, line_phys.height);
    let log = frame.transform.physical_to_logical_rect(phys);
    OcrWord {
        text: text.to_string(),
        text_raw: text.to_string(),
        confidence,
        image_bbox: phys,
        logical_bbox: log,
    }
}

#[cfg(test)]
mod tests {
    use ndarray::Array2;

    use super::*;

    #[test]
    fn extract_dbnet_boxes_finds_and_orders_two_text_regions() {
        let mut prob = Array2::<f32>::zeros((64, 128));
        // Lower text line: y=44..52, x=10..50
        for y in 44..52 {
            for x in 10..50 {
                prob[[y, x]] = 0.92;
            }
        }
        // Upper text line: y=8..16, x=20..70
        for y in 8..16 {
            for x in 20..70 {
                prob[[y, x]] = 0.95;
            }
        }

        let boxes = extract_dbnet_boxes(&prob.view(), 256, 128, 0.3, 0.5);
        assert_eq!(boxes.len(), 2);
        // Upper line comes first in reading order.
        assert!(boxes[0].y < boxes[1].y);
        assert!(boxes[0].width >= 100);
        assert!(boxes[1].width >= 80);
    }

    #[test]
    fn extract_dbnet_boxes_total_order_never_panics_on_staggered_rows() {
        // Staggered y values (0, 8, 16, 24, 32, ...) that would break non-transitive comparators.
        let mut prob = Array2::<f32>::zeros((160, 200));
        for i in 0..12 {
            let y0 = i * 8 + 2;
            let x0 = ((12 - i) * 11) % 150;
            for y in y0..(y0 + 4) {
                for x in x0..(x0 + 16) {
                    prob[[y, x]] = 0.95;
                }
            }
        }
        let boxes = extract_dbnet_boxes(&prob.view(), 200, 160, 0.3, 0.5);
        assert!(boxes.len() >= 10);
    }

    #[test]
    fn ctc_greedy_decode_collapses_repeats_and_blanks() {
        let keys: Vec<String> = ["H", "E", "L", "O"].into_iter().map(String::from).collect();
        // Sequence: H, H, blank, E, L, L, blank, L, O  -> "HELLO"
        let indices = [1, 1, 0, 2, 3, 3, 0, 3, 4];
        let mut logits = Array2::<f32>::from_elem((indices.len(), keys.len() + 2), -5.0);
        for (t, &idx) in indices.iter().enumerate() {
            logits[[t, idx]] = 5.0;
        }

        let (text, conf) = ctc_greedy_decode(&logits.view(), &keys);
        assert_eq!(text, "HELLO");
        assert!(conf > 0.95);
    }

    #[test]
    fn ctc_greedy_decode_handles_unicode_bengali_dictionary() {
        let keys: Vec<String> = ["ব", "া", "ং", "ল"].into_iter().map(String::from).collect();
        // ব, া, ং, ল, া -> "বাংলা"
        let indices = [1, 2, 3, 4, 0, 2];
        let mut probs = Array2::<f32>::zeros((indices.len(), keys.len() + 2));
        for (t, &idx) in indices.iter().enumerate() {
            probs[[t, idx]] = 1.0;
        }

        let (text, conf) = ctc_greedy_decode(&probs.view(), &keys);
        assert_eq!(text, "বাংলা");
        assert!((conf - 1.0).abs() < 1e-5);
    }
}
