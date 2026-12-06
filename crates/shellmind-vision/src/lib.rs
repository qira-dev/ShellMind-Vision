//! Deterministic Vision, SVG Engine (`roxmltree` + `kurbo`), Script-Aware Hybrid OCR,
//! Pure-Rust UI Contour Detector, Set-of-Mark Renderer, and Tri-Layer Fusion engine.

pub mod contour;
pub mod fusion;
pub mod ocr;
pub mod preprocess;
pub mod som;
pub mod svg;

pub use contour::detect_visual_boxes;
pub use fusion::{
    flatten_a11y_to_elements, fuse_tri_layer, merge_ocr_elements, merge_visual_boxes,
};
pub use ocr::models::{
    LanguageModelSpec, LanguageStatus, allowlisted_languages, ensure_languages,
    list_installed_languages,
};
pub use ocr::{OcrOutcome, OcrRouter, TextMatch, find_text_in_blocks, normalize_lang_code};
pub use preprocess::{
    decode_image_bytes, encode_rgba, frame_to_rgba, load_image_file, preprocess_for_ocr,
    rec709_saturation_channel, unsharp_mask_3x3,
};
pub use som::{render_som_overlay, render_som_overlay_png};
pub use svg::{
    SvgInspection, SvgShapeItem, SvgTextItem, SvgViewBox, inspect_svg_file, inspect_svg_str,
};
