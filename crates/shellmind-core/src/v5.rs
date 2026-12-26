//! Zero-copy frame metadata, provenance, BCEA 3-way verdict, occlusion DAG,
//! temporal event, and closed-loop `ActionProof` contracts for ShellMind Vision v5.0.
//!
//! All types in this module are strictly additive and do not alter v4.0 schemas.

#![forbid(unsafe_code)]

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::coords::{LogicalRect, PhysicalRect};
use crate::error::{Result, VisionError};
use crate::model::ImageFormat;

/// Hard single-frame pixel allocation safety cap (512 MiB; locked `os_45`).
pub const MAX_SINGLE_FRAME_BYTES: usize = 512 * 1024 * 1024;

/// Default minimum unoccluded fraction before a target is marked occluded (locked `m4_08`).
pub const DEFAULT_CLICKABLE_VISIBLE_RATIO: f32 = 0.50;

/// Default pre-click TOCTOU harmless pixel-area delta tolerance (locked `act_02`).
pub const DEFAULT_TOCTOU_TOLERANCE_RATIO: f32 = 0.15;

/// Native pixel encoding carried by a captured or decoded frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    Bgra8Unorm,
    Rgba8Unorm,
    Rgba16FloatScRgb,
    YCbCr444P10BiPlanar,
    Nv12,
    I420,
}

impl PixelFormat {
    /// Bytes per pixel for packed formats, or minimum row stride bytes per pixel
    /// (luma plane = 1 byte/px, or 2 bytes/px for 10-bit bi-planar) for planar formats.
    #[must_use]
    pub const fn min_bytes_per_pixel(self) -> usize {
        match self {
            Self::Bgra8Unorm | Self::Rgba8Unorm => 4,
            Self::Rgba16FloatScRgb => 8,
            Self::YCbCr444P10BiPlanar => 2,
            Self::Nv12 | Self::I420 => 1,
        }
    }

    /// Returns `true` for packed single-plane formats where `stride_bytes * height`
    /// equals the total required buffer length.
    #[must_use]
    pub const fn is_packed(self) -> bool {
        matches!(
            self,
            Self::Bgra8Unorm | Self::Rgba8Unorm | Self::Rgba16FloatScRgb
        )
    }
}

/// Color-space and transfer-function tag for physically accurate luminance conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    Srgb,
    DisplayP3,
    DisplayP3Pq,
    Bt2100Pq,
    ScRgbLinear,
}

/// Alpha channel interpretation for desktop compositor textures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    #[default]
    Opaque,
    Premultiplied,
    Straight,
}

/// Hardware-grounded metadata describing a single captured or decoded frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FrameMeta {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: usize,
    pub pixel_format: PixelFormat,
    pub color_space: ColorSpace,
    #[serde(default)]
    pub alpha_mode: AlphaMode,
    /// `false` when a platform (e.g. Linux Wayland without `color-management-v1`)
    /// fell back to `ColorSpace::Srgb` without compositor confirmation.
    #[serde(default = "default_true")]
    pub color_space_verified: bool,
    /// Monotonic hardware presentation timestamp in nanoseconds.
    pub presentation_ns: u64,
    /// `true` if `presentation_ns` was synthesized (e.g. DXGI `LastPresentTime == 0`).
    #[serde(default)]
    pub present_is_synthetic: bool,
    /// Explicit display rotation in degrees: strictly `0`, `90`, `180`, or `270`.
    pub rotation_deg: u16,
    /// Fixed-point horizontal DPI scale in milli-units (e.g. `2000` = `2.0x`).
    pub dpi_scale_x: u32,
    /// Fixed-point vertical DPI scale in milli-units (e.g. `1500` = `1.5x`).
    pub dpi_scale_y: u32,
    /// Monotonic epoch incremented on display DPI/HDR/geometry reset.
    #[serde(default)]
    pub frame_epoch: u64,
    /// `true` when blockiness/lossy codec artifacts are suspected.
    #[serde(default)]
    pub compression_suspect: bool,
}

const fn default_true() -> bool {
    true
}

impl FrameMeta {
    /// Returns horizontal DPI scale as `f64`.
    #[must_use]
    pub fn dpi_scale_x_f64(&self) -> f64 {
        f64::from(self.dpi_scale_x) / 1000.0
    }

    /// Returns vertical DPI scale as `f64`.
    #[must_use]
    pub fn dpi_scale_y_f64(&self) -> f64 {
        f64::from(self.dpi_scale_y) / 1000.0
    }

    /// Validates dimensions, rotation, DPI scales, and checked stride/buffer bounds.
    ///
    /// # Errors
    ///
    /// Returns [`VisionError::InvalidInput`] or [`VisionError::PayloadTooLarge`] if any
    /// invariant is violated or arithmetic overflows.
    pub fn validate(&self, buffer_len: usize) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            return Err(VisionError::InvalidInput(
                "frame width and height must be non-zero".into(),
            ));
        }
        if !matches!(self.rotation_deg, 0 | 90 | 180 | 270) {
            return Err(VisionError::InvalidInput(format!(
                "invalid rotation_deg {}; expected 0, 90, 180, or 270",
                self.rotation_deg
            )));
        }
        if self.dpi_scale_x == 0 || self.dpi_scale_y == 0 {
            return Err(VisionError::InvalidInput(
                "dpi_scale_x and dpi_scale_y must be non-zero milli-units".into(),
            ));
        }

        let width = usize::try_from(self.width)
            .map_err(|_| VisionError::PayloadTooLarge("frame width overflows usize".into()))?;
        let height = usize::try_from(self.height)
            .map_err(|_| VisionError::PayloadTooLarge("frame height overflows usize".into()))?;
        let min_row_bytes = width
            .checked_mul(self.pixel_format.min_bytes_per_pixel())
            .ok_or_else(|| VisionError::PayloadTooLarge("row byte size overflow".into()))?;

        if self.stride_bytes < min_row_bytes {
            return Err(VisionError::InvalidInput(format!(
                "stride_bytes {} is smaller than minimum row size {}",
                self.stride_bytes, min_row_bytes
            )));
        }

        let required_plane_bytes = self
            .stride_bytes
            .checked_mul(height)
            .ok_or_else(|| VisionError::PayloadTooLarge("frame byte size overflow".into()))?;

        if required_plane_bytes > MAX_SINGLE_FRAME_BYTES || buffer_len > MAX_SINGLE_FRAME_BYTES {
            return Err(VisionError::PayloadTooLarge(format!(
                "frame exceeds MAX_SINGLE_FRAME_BYTES ({MAX_SINGLE_FRAME_BYTES})"
            )));
        }
        if buffer_len < required_plane_bytes {
            return Err(VisionError::InvalidInput(format!(
                "buffer_len {buffer_len} is smaller than required bytes {required_plane_bytes}"
            )));
        }
        Ok(())
    }
}

/// Zero-copy reference-counted pixel buffer paired with validated [`FrameMeta`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelBuffer {
    meta: FrameMeta,
    bytes: Arc<[u8]>,
}

impl PixelBuffer {
    /// Creates a new validated zero-copy pixel buffer.
    ///
    /// # Errors
    ///
    /// Returns an error if `meta.validate(bytes.len())` fails.
    pub fn new(meta: FrameMeta, bytes: Arc<[u8]>) -> Result<Self> {
        meta.validate(bytes.len())?;
        Ok(Self { meta, bytes })
    }

    /// Returns the validated frame metadata.
    #[must_use]
    pub const fn meta(&self) -> &FrameMeta {
        &self.meta
    }

    /// Returns a borrowed slice view over the backing pixel bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns a lightweight zero-copy borrowed [`FrameView`].
    #[must_use]
    pub fn as_view(&self) -> FrameView<'_> {
        FrameView {
            meta: &self.meta,
            data: &self.bytes,
        }
    }

    /// Returns the byte length of the backing buffer.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Returns `true` if the backing buffer is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Borrowed zero-copy view over a frame's metadata and pixel bytes.
#[derive(Debug, Clone, Copy)]
pub struct FrameView<'a> {
    pub meta: &'a FrameMeta,
    pub data: &'a [u8],
}

impl<'a> FrameView<'a> {
    /// Constructs a validated borrowed frame view.
    ///
    /// # Errors
    ///
    /// Returns an error if `meta.validate(data.len())` fails.
    pub fn new(meta: &'a FrameMeta, data: &'a [u8]) -> Result<Self> {
        meta.validate(data.len())?;
        Ok(Self { meta, data })
    }
}

/// Provenance classification for a perceived UI element in v5.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ElementSourceV5 {
    A11yNative,
    A11yAndOcrVerified,
    OcrConsensus,
    OcrSingleEngine,
    VisualContour1px,
    Conflict,
}

/// Strict 3-way BCEA calibrated decision gate verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerificationVerdict {
    Verified,
    AcquireCrop,
    Abstain,
}

/// Lossless PNG evidence crop proving a conflict, abstention, or action outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EvidenceCrop {
    pub image_bbox: PhysicalRect,
    pub logical_bbox: LogicalRect,
    pub format: ImageFormat,
    pub png_sha256: String,
    pub reason: String,
}

impl EvidenceCrop {
    /// Constructs a validated lossless PNG evidence crop.
    ///
    /// # Errors
    ///
    /// Returns [`VisionError::InvalidInput`] if `png_sha256` is not 64 lowercase hex chars.
    pub fn new_lossless_png(
        image_bbox: PhysicalRect,
        logical_bbox: LogicalRect,
        png_sha256: String,
        reason: String,
    ) -> Result<Self> {
        if !is_valid_sha256_hex(&png_sha256) {
            return Err(VisionError::InvalidInput(
                "EvidenceCrop png_sha256 must be 64 lowercase hex characters".into(),
            ));
        }
        Ok(Self {
            image_bbox,
            logical_bbox,
            format: ImageFormat::Png,
            png_sha256,
            reason,
        })
    }
}

/// Individual OCR engine reading recorded inside a [`ConflictRecord`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcrCandidate {
    pub engine: String,
    pub text: String,
    /// `None` when the underlying engine omits a calibrated confidence score.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
}

/// Explicit disagreement record replacing silent drops during A11y/OCR fusion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConflictRecord {
    pub element_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub a11y_text: Option<String>,
    pub ocr_candidates: Vec<OcrCandidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_crop: Option<EvidenceCrop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
}

/// Honesty tag describing how an occlusion edge's Z-order was established.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ZOrderConfidence {
    #[default]
    Verified,
    /// Used on Wayland for inter-window overlaps where global Z-order is hidden.
    ZOrderUnavailable,
    VisualOnly,
    CornerOverlapOnly,
}

/// Directed edge in the Z-order / clipping Occlusion DAG (`front_ref` covers `back_ref`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OcclusionEdge {
    pub front_ref: String,
    pub back_ref: String,
    pub occluded_ratio: f32,
    #[serde(default)]
    pub z_confidence: ZOrderConfidence,
}

impl OcclusionEdge {
    /// Constructs a validated occlusion edge rejecting `NaN`, `Inf`, or out-of-range ratios.
    ///
    /// # Errors
    ///
    /// Returns [`VisionError::InvalidInput`] if `occluded_ratio` is not finite or outside `[0.0, 1.0]`.
    pub fn new(
        front_ref: String,
        back_ref: String,
        occluded_ratio: f32,
        z_confidence: ZOrderConfidence,
    ) -> Result<Self> {
        if !occluded_ratio.is_finite() || !(0.0..=1.0).contains(&occluded_ratio) {
            return Err(VisionError::InvalidInput(format!(
                "occluded_ratio must be finite within [0.0, 1.0], got {occluded_ratio}"
            )));
        }
        Ok(Self {
            front_ref,
            back_ref,
            occluded_ratio,
            z_confidence,
        })
    }
}

/// Stability classification of a desktop or video stream over time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StabilityState {
    Settled,
    Transitioning,
    Scrolling,
    VideoPlaying,
    GlobalSettledExceptVideo,
}

/// Rigid translation vector produced by hardware `move_rects` or SIMD block-matching SAD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MotionVector {
    pub rect: PhysicalRect,
    pub dx_px: f32,
    pub dy_px: f32,
    pub confidence: f32,
}

/// Deterministic timeline event emitted by `shellmind-temporal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TemporalEvent {
    pub seq: u64,
    pub start_ns: u64,
    pub end_ns: u64,
    pub stability: StabilityState,
    pub move_rects: Vec<MotionVector>,
    pub dirty_rects: Vec<PhysicalRect>,
    /// Strictly deterministic rule-generated delta description (never LLM-generated).
    pub summary: String,
    pub keyframe_sha256: String,
    pub evidence_crops: Vec<EvidenceCrop>,
}

/// Terminal outcome of a closed-loop mutating action check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    VerifiedChanged,
    NoVisibleChange,
    TimeoutUnsettled,
    TargetStale,
    TargetOccluded,
}

/// Closed-loop verification proof attached to every mutating input or A11y action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActionProof {
    pub outcome: ActionOutcome,
    pub pre_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_hash: Option<String>,
    pub dirty_rects: Vec<PhysicalRect>,
    pub active_window_changed: bool,
    #[serde(default)]
    pub observed_motion_during_drag: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_crop: Option<EvidenceCrop>,
}

/// Checks whether a string is a valid 64-character lowercase hexadecimal SHA-256 digest.
#[must_use]
pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_meta(width: u32, height: u32) -> FrameMeta {
        FrameMeta {
            width,
            height,
            stride_bytes: usize::try_from(width).unwrap() * 4,
            pixel_format: PixelFormat::Rgba8Unorm,
            color_space: ColorSpace::Srgb,
            alpha_mode: AlphaMode::Opaque,
            color_space_verified: true,
            presentation_ns: 1_000_000,
            present_is_synthetic: false,
            rotation_deg: 0,
            dpi_scale_x: 2000,
            dpi_scale_y: 1500,
            frame_epoch: 1,
            compression_suspect: false,
        }
    }

    #[test]
    fn frame_meta_validates_rotation_stride_and_dpi() {
        let meta = sample_meta(16, 16);
        assert!(meta.validate(16 * 16 * 4).is_ok());
        assert!((meta.dpi_scale_x_f64() - 2.0).abs() < f64::EPSILON);
        assert!((meta.dpi_scale_y_f64() - 1.5).abs() < f64::EPSILON);

        let mut bad_rot = meta.clone();
        bad_rot.rotation_deg = 45;
        assert!(bad_rot.validate(16 * 16 * 4).is_err());

        let mut bad_stride = meta.clone();
        bad_stride.stride_bytes = 32;
        assert!(bad_stride.validate(16 * 16 * 4).is_err());

        let mut bad_dpi = meta.clone();
        bad_dpi.dpi_scale_x = 0;
        assert!(bad_dpi.validate(16 * 16 * 4).is_err());

        assert!(meta.validate(16).is_err());

        let mut zero_dim = meta;
        zero_dim.width = 0;
        assert!(zero_dim.validate(0).is_err());
    }

    #[test]
    fn pixel_buffer_zero_copy_clone_and_view() {
        let meta = sample_meta(4, 4);
        let buf = PixelBuffer::new(meta, Arc::from(vec![42u8; 4 * 4 * 4])).unwrap();
        let cloned = buf.clone();
        assert_eq!(cloned.len(), 64);
        assert!(!cloned.is_empty());
        assert!(std::ptr::eq(buf.as_slice(), cloned.as_slice()));
        let view = buf.as_view();
        assert_eq!(view.data[0], 42);
    }

    #[test]
    fn occlusion_edge_rejects_nan_and_out_of_range() {
        assert!(
            OcclusionEdge::new("a".into(), "b".into(), 0.5, ZOrderConfidence::Verified).is_ok()
        );
        assert!(
            OcclusionEdge::new("a".into(), "b".into(), f32::NAN, ZOrderConfidence::Verified)
                .is_err()
        );
        assert!(
            OcclusionEdge::new(
                "a".into(),
                "b".into(),
                f32::INFINITY,
                ZOrderConfidence::Verified
            )
            .is_err()
        );
        assert!(
            OcclusionEdge::new("a".into(), "b".into(), 1.01, ZOrderConfidence::Verified).is_err()
        );
        assert!(
            OcclusionEdge::new("a".into(), "b".into(), -0.01, ZOrderConfidence::Verified).is_err()
        );
    }

    #[test]
    fn evidence_crop_and_serde_roundtrip() {
        let sha = "a".repeat(64);
        let crop = EvidenceCrop::new_lossless_png(
            PhysicalRect::new(0, 0, 10, 10),
            LogicalRect::new(0.0, 0.0, 5.0, 5.0),
            sha,
            "a11y_ocr_mismatch".into(),
        )
        .unwrap();
        assert_eq!(crop.format, ImageFormat::Png);
        let json = serde_json::to_string(&crop).unwrap();
        let back: EvidenceCrop = serde_json::from_str(&json).unwrap();
        assert_eq!(crop, back);

        assert!(
            EvidenceCrop::new_lossless_png(
                PhysicalRect::new(0, 0, 10, 10),
                LogicalRect::new(0.0, 0.0, 5.0, 5.0),
                "NOT_A_SHA256".into(),
                "bad".into(),
            )
            .is_err()
        );

        let verdict_json = serde_json::to_string(&VerificationVerdict::AcquireCrop).unwrap();
        assert_eq!(verdict_json, "\"acquire_crop\"");
        let src_json = serde_json::to_string(&ElementSourceV5::Conflict).unwrap();
        assert_eq!(src_json, "\"conflict\"");
        let outcome_json = serde_json::to_string(&ActionOutcome::TargetOccluded).unwrap();
        assert_eq!(outcome_json, "\"target_occluded\"");
    }

    #[test]
    fn frame_meta_rejects_oversized_dimensions() {
        let huge = FrameMeta {
            width: 32_768,
            height: 32_768,
            stride_bytes: 32_768 * 4,
            ..sample_meta(1, 1)
        };
        assert!(huge.validate(0).is_err());
    }
}
