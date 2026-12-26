//! Deterministic Vision, SVG Engine (`roxmltree` + `kurbo`), Script-Aware Hybrid OCR,
//! Pure-Rust UI Contour Detector, Set-of-Mark Renderer, and Tri-Layer Fusion engine.

pub mod calibration;
pub mod contour;
pub mod fusion;
pub mod occlusion;
pub mod ocr;
pub mod preprocess;
pub mod simd;
pub mod som;
pub mod svg;

pub use calibration::{
    BucketThresholds, CalibrationBucket, CalibrationTable, DEFAULT_DELTA, DEFAULT_RISK_ALPHA,
    DriftMonitor, EVIDENCE_CROP_PADDING_PX, MAX_ACQUIRE_CROPS_PER_FRAME, MAX_RETRIES_PER_ELEMENT,
    MIN_CLEAN_SAMPLES_PER_BUCKET, PER_CROP_OCR_TIMEOUT_MS, clopper_pearson_upper_bound,
    verify_horizontal_relation_flip,
};
pub use contour::{
    DIRTY_ROI_HALO_PX, EdgeBitset, MAX_CONTAINMENT_DEPTH, MAX_RAW_COMPONENTS_PER_FRAME,
    MIN_DIVIDER_LEN_PX, MIN_ICON_SIZE_PX, detect_visual_boxes, detect_visual_boxes_1px,
    detect_visual_boxes_1px_roi, detect_visual_boxes_auto,
};
pub use fusion::{
    FusionV5Output, crop_lossless_png_evidence, flatten_a11y_to_elements, fuse_tri_layer,
    fuse_tri_layer_v5, is_strict_token, merge_ocr_elements, merge_visual_boxes,
};
pub use occlusion::{
    ALIGNMENT_DRIFT_WARN_PX, OcclusionDag, alignment_drift_px, build_occlusion_dag, overlap_ratio,
};
pub use ocr::models::{
    LanguageModelSpec, LanguageStatus, MAX_AUTO_ACTIVE_LANGUAGES, MIN_TRAINEDDATA_BYTES,
    OCR_SCRIPT_PACKS, OcrScriptPack, OnnxRuntimeSpec, allowlisted_languages,
    compute_auto_language_combo, ensure_languages, ensure_languages_with_state,
    install_onnx_ppocr_models, install_onnx_runtime, install_script_pack, list_installed_languages,
    onnx_engine_status, onnx_runtime_spec, parse_language_tokens, pinned_script_packs,
    resolve_effective_languages, select_script_pack,
};
pub use ocr::onnx_ppocr::{COREML_MODEL_FORMAT, max_confidence_drift};
pub use ocr::tesseract::probe_tesseract_binary;
pub use ocr::{
    OcrConsensusOutcome, OcrOutcome, OcrRouter, OnnxEngineStatus, OnnxPpOcrEngine, TextMatch,
    find_text_in_blocks, normalize_lang_code,
};
pub use preprocess::{
    DARK_MODE_MEDIAN_LUMA_THRESHOLD, OcrPreprocessResult, SMALL_CROP_MAX_DIM,
    SMALL_CROP_UPSCALE_FACTOR, decode_image_bytes, encode_rgba, frame_rgba_slice, frame_to_rgba,
    load_image_file, preprocess_for_ocr, preprocess_for_tesseract, rec709_saturation_channel,
    unsharp_mask_3x3,
};
pub use simd::{
    Align64, DIRTY_TILE_SIZE, SCRGB_SDR_WHITE_203_NITS, SimdLevel, active_simd_level,
    bgra_row_to_luma, diff_dirty_tiles_16x16, frame_to_luma_into, pq_10bit_to_nits_lut,
    rgb_to_luma_bt709_q16, rgba_row_to_luma, sanitize_scrgb_channel, srgb_to_linear_u16_lut,
    tile_hash_64,
};
pub use som::{render_som_overlay, render_som_overlay_png};
pub use svg::{
    SvgInspection, SvgShapeItem, SvgTextItem, SvgViewBox, inspect_svg_file, inspect_svg_str,
};
