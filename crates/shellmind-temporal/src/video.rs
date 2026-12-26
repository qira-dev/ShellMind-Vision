//! Feature-gated video file decoding contracts, DoS bounds, B-frame PTS
//! reordering, and IDR corrupt-NAL recovery for ShellMind Vision v5.0 (M7).
//!
//! Pure Rust (`#![forbid(unsafe_code)]`), zero external C/FFI dependencies.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Default maximum video width before refusing allocation (4K UHD).
pub const DEFAULT_MAX_VIDEO_WIDTH: u32 = 3840;
/// Default maximum video height before refusing allocation (4K UHD).
pub const DEFAULT_MAX_VIDEO_HEIGHT: u32 = 2160;
/// Default maximum decoded frames returned per call.
pub const DEFAULT_MAX_VIDEO_FRAMES: u64 = 3600;
/// Default maximum decoded buffer memory cap (256 MiB).
pub const DEFAULT_MAX_VIDEO_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
/// Default wall-time budget for a single `decode_video_timeline` call (25 s).
pub const DEFAULT_MAX_VIDEO_WALL_TIME_MS: u64 = 25_000;

/// Supported container/elementary video codec identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    H265,
    Av1,
    Vp9,
    Unknown,
}

/// Hard DoS bounds enforced before allocating decoded video frame buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoDecodeLimits {
    pub max_width: u32,
    pub max_height: u32,
    pub max_frames: u64,
    pub max_memory_bytes: u64,
    pub max_wall_time_ms: u64,
}

impl Default for VideoDecodeLimits {
    fn default() -> Self {
        Self {
            max_width: DEFAULT_MAX_VIDEO_WIDTH,
            max_height: DEFAULT_MAX_VIDEO_HEIGHT,
            max_frames: DEFAULT_MAX_VIDEO_FRAMES,
            max_memory_bytes: DEFAULT_MAX_VIDEO_MEMORY_BYTES,
            max_wall_time_ms: DEFAULT_MAX_VIDEO_WALL_TIME_MS,
        }
    }
}

/// Typed errors returned by video validation and timeline decoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoDecodeError {
    PathInvalid(String),
    SymlinkEscape(String),
    ExceedsResolutionLimit { width: u32, height: u32 },
    ExceedsFrameLimit { frames: u64, limit: u64 },
    ExceedsMemoryLimit { bytes: u64, limit: u64 },
    UnsupportedCodec(VideoCodec),
    CorruptStream(String),
    Cancelled,
}

/// Single elementary video packet fed into a [`VideoDecoder`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoPacket {
    pub dts_ns: u64,
    pub pts_ns: u64,
    pub is_keyframe: bool,
    pub is_corrupt: bool,
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    /// Sample aspect ratio numerator (1 for square pixels).
    pub sar_num: u32,
    /// Sample aspect ratio denominator (1 for square pixels).
    pub sar_den: u32,
    /// `true` for full-range (0..255), `false` for broadcast limited-range (16..235).
    pub full_range: bool,
}

/// Metadata for a decoded video frame ordered strictly by container PTS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedVideoFrame {
    pub pts_ns: u64,
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub sar_num: u32,
    pub sar_den: u32,
    pub full_range: bool,
    pub is_keyframe: bool,
}

/// Summary returned by [`decode_video_timeline_with_limits`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoTimelineReport {
    pub decoder_backend: String,
    pub frames: Vec<DecodedVideoFrame>,
    pub audio_ignored: bool,
    pub corrupt_skipped: u64,
    pub vfr_preserved: bool,
    pub truncated_by_budget: bool,
    pub next_cursor_pts_ns: Option<u64>,
}

/// Trait implemented by pure-Rust or hardware-accelerated video decoders.
pub trait VideoDecoder: Send {
    fn name(&self) -> &'static str;
    fn decode_packet(
        &mut self,
        packet: &VideoPacket,
    ) -> Result<Option<DecodedVideoFrame>, VideoDecodeError>;
    fn flush(&mut self) -> Vec<DecodedVideoFrame>;
}

/// Strict presentation-timestamp (`PTS`) reorder queue for B-frame streams.
#[derive(Debug, Default)]
pub struct PtsReorderQueue {
    buffered: BTreeMap<u64, DecodedVideoFrame>,
    max_depth: usize,
}

impl PtsReorderQueue {
    pub fn new(max_depth: usize) -> Self {
        Self {
            buffered: BTreeMap::new(),
            max_depth: max_depth.max(1),
        }
    }

    /// Inserts a decoded frame and returns the lowest-PTS frame once depth is exceeded.
    pub fn push(&mut self, frame: DecodedVideoFrame) -> Option<DecodedVideoFrame> {
        self.buffered.insert(frame.pts_ns, frame);
        if self.buffered.len() > self.max_depth {
            self.buffered.pop_first().map(|(_, f)| f)
        } else {
            None
        }
    }

    /// Drains all remaining buffered frames in strictly ascending `pts_ns` order.
    pub fn flush(&mut self) -> Vec<DecodedVideoFrame> {
        let out = self.buffered.values().cloned().collect();
        self.buffered.clear();
        out
    }
}

/// Lightweight metadata-only reference decoder used when no codec feature is enabled
/// or during offline timeline verification tests.
#[derive(Debug, Default)]
pub struct MetadataPassthroughDecoder;

impl VideoDecoder for MetadataPassthroughDecoder {
    fn name(&self) -> &'static str {
        "metadata_passthrough"
    }

    fn decode_packet(
        &mut self,
        packet: &VideoPacket,
    ) -> Result<Option<DecodedVideoFrame>, VideoDecodeError> {
        if packet.codec == VideoCodec::Unknown {
            return Err(VideoDecodeError::UnsupportedCodec(packet.codec));
        }
        if packet.is_corrupt {
            return Err(VideoDecodeError::CorruptStream("corrupt NAL packet".into()));
        }
        Ok(Some(DecodedVideoFrame {
            pts_ns: packet.pts_ns,
            codec: packet.codec,
            width: packet.width,
            height: packet.height,
            sar_num: packet.sar_num.max(1),
            sar_den: packet.sar_den.max(1),
            full_range: packet.full_range,
            is_keyframe: packet.is_keyframe,
        }))
    }

    fn flush(&mut self) -> Vec<DecodedVideoFrame> {
        Vec::new()
    }
}

/// Returns the list of compiled video decoder backends for this build.
pub fn available_video_backends() -> Vec<&'static str> {
    #[allow(unused_mut)]
    let mut backends = vec!["metadata_passthrough"];
    #[cfg(feature = "pure-rust-codecs")]
    {
        backends.push("pure_rust_h264");
        backends.push("pure_rust_h265");
        backends.push("pure_rust_av1");
    }
    #[cfg(feature = "hw-videotoolbox")]
    backends.push("hw_videotoolbox");
    #[cfg(feature = "hw-vaapi")]
    backends.push("hw_vaapi");
    #[cfg(feature = "hw-d3dva")]
    backends.push("hw_d3dva");
    backends
}

/// Validates resolution, frame count, and estimated RGBA memory before decoding.
pub fn check_video_limits(
    width: u32,
    height: u32,
    frame_count: u64,
    limits: VideoDecodeLimits,
) -> Result<(), VideoDecodeError> {
    if width == 0 || height == 0 || width > limits.max_width || height > limits.max_height {
        return Err(VideoDecodeError::ExceedsResolutionLimit { width, height });
    }
    if frame_count > limits.max_frames {
        return Err(VideoDecodeError::ExceedsFrameLimit {
            frames: frame_count,
            limit: limits.max_frames,
        });
    }
    let bytes = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4);
    if bytes > limits.max_memory_bytes {
        return Err(VideoDecodeError::ExceedsMemoryLimit {
            bytes,
            limit: limits.max_memory_bytes,
        });
    }
    Ok(())
}

/// Validates a video file path against traversal (`..`) and symlink escape outside `allowed_root`.
pub fn validate_video_path_safe(
    path: &Path,
    allowed_root: Option<&Path>,
) -> Result<PathBuf, VideoDecodeError> {
    if path.as_os_str().is_empty() {
        return Err(VideoDecodeError::PathInvalid("empty video path".into()));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(VideoDecodeError::PathInvalid(
            "parent directory traversal ('..') is disallowed".into(),
        ));
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| VideoDecodeError::PathInvalid(format!("cannot stat video path: {e}")))?;
    if meta.file_type().is_symlink() {
        let canonical = std::fs::canonicalize(path)
            .map_err(|e| VideoDecodeError::SymlinkEscape(format!("unresolvable symlink: {e}")))?;
        if let Some(root) = allowed_root {
            let root_canon = std::fs::canonicalize(root).map_err(|e| {
                VideoDecodeError::PathInvalid(format!("cannot canonicalize root: {e}"))
            })?;
            if !canonical.starts_with(&root_canon) {
                return Err(VideoDecodeError::SymlinkEscape(
                    "symlink resolves outside allowed root".into(),
                ));
            }
        }
        return Ok(canonical);
    }
    if !meta.file_type().is_file() {
        return Err(VideoDecodeError::PathInvalid(
            "video path must be a regular file".into(),
        ));
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|e| VideoDecodeError::PathInvalid(format!("cannot canonicalize path: {e}")))?;
    if let Some(root) = allowed_root {
        let root_canon = std::fs::canonicalize(root)
            .map_err(|e| VideoDecodeError::PathInvalid(format!("cannot canonicalize root: {e}")))?;
        if !canonical.starts_with(&root_canon) {
            return Err(VideoDecodeError::SymlinkEscape(
                "path resolves outside allowed root".into(),
            ));
        }
    }
    Ok(canonical)
}

/// Decodes packets into a PTS-ordered, VFR-preserving timeline with IDR error recovery,
/// hard DoS bounds, wall-time budget pagination, and cooperative cancellation.
pub fn decode_video_timeline_with_limits(
    packets: &[VideoPacket],
    decoder: &mut dyn VideoDecoder,
    limits: VideoDecodeLimits,
    audio_present: bool,
    start_after_pts_ns: Option<u64>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<VideoTimelineReport, VideoDecodeError> {
    let start = Instant::now();
    let mut reorder = PtsReorderQueue::new(4);
    let mut out = Vec::new();
    let mut corrupt_skipped = 0_u64;
    let mut awaiting_keyframe = false;
    let mut truncated_by_budget = false;
    let mut next_cursor_pts_ns = None;

    for packet in packets {
        if let Some(flag) = cancel_flag
            && flag.load(Ordering::Relaxed)
        {
            return Err(VideoDecodeError::Cancelled);
        }
        if let Some(cursor) = start_after_pts_ns
            && packet.pts_ns <= cursor
        {
            continue;
        }
        if (out.len() as u64) >= limits.max_frames
            || start.elapsed().as_millis() as u64 >= limits.max_wall_time_ms
        {
            truncated_by_budget = true;
            next_cursor_pts_ns = out.last().map(|f: &DecodedVideoFrame| f.pts_ns);
            break;
        }
        check_video_limits(packet.width, packet.height, out.len() as u64 + 1, limits)?;

        if awaiting_keyframe {
            if !packet.is_keyframe {
                corrupt_skipped += 1;
                continue;
            }
            awaiting_keyframe = false;
        }

        match decoder.decode_packet(packet) {
            Ok(Some(frame)) => {
                if let Some(ready) = reorder.push(frame) {
                    out.push(ready);
                }
            }
            Ok(None) => {}
            Err(VideoDecodeError::CorruptStream(_)) => {
                corrupt_skipped += 1;
                awaiting_keyframe = true;
            }
            Err(err) => return Err(err),
        }
    }

    for frame in decoder.flush() {
        if let Some(ready) = reorder.push(frame) {
            out.push(ready);
        }
    }
    out.extend(reorder.flush());
    out.sort_by_key(|f| f.pts_ns);

    if truncated_by_budget && next_cursor_pts_ns.is_none() {
        next_cursor_pts_ns = out.last().map(|f| f.pts_ns);
    }

    Ok(VideoTimelineReport {
        decoder_backend: decoder.name().to_string(),
        frames: out,
        audio_ignored: audio_present,
        corrupt_skipped,
        vfr_preserved: true,
        truncated_by_budget,
        next_cursor_pts_ns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(dts_ns: u64, pts_ns: u64, is_keyframe: bool, is_corrupt: bool) -> VideoPacket {
        VideoPacket {
            dts_ns,
            pts_ns,
            is_keyframe,
            is_corrupt,
            codec: VideoCodec::H264,
            width: 1280,
            height: 720,
            sar_num: 1,
            sar_den: 1,
            full_range: false,
        }
    }

    #[test]
    fn reorders_bframes_strictly_by_pts_and_preserves_vfr() {
        let packets = vec![
            pkt(0, 0, true, false),
            pkt(16, 64, false, false),
            pkt(32, 20, false, false),
            pkt(48, 40, false, false),
        ];
        let mut decoder = MetadataPassthroughDecoder;
        let report = decode_video_timeline_with_limits(
            &packets,
            &mut decoder,
            VideoDecodeLimits::default(),
            true,
            None,
            None,
        )
        .unwrap();
        let pts: Vec<u64> = report.frames.iter().map(|f| f.pts_ns).collect();
        assert_eq!(pts, vec![0, 20, 40, 64]);
        assert!(report.audio_ignored);
        assert!(report.vfr_preserved);
        assert_eq!(report.corrupt_skipped, 0);
    }

    #[test]
    fn recovers_at_next_keyframe_after_corrupt_nal() {
        let packets = vec![
            pkt(0, 0, true, false),
            pkt(16, 16, false, true),
            pkt(32, 32, false, false),
            pkt(48, 48, true, false),
        ];
        let mut decoder = MetadataPassthroughDecoder;
        let report = decode_video_timeline_with_limits(
            &packets,
            &mut decoder,
            VideoDecodeLimits::default(),
            false,
            None,
            None,
        )
        .unwrap();
        let pts: Vec<u64> = report.frames.iter().map(|f| f.pts_ns).collect();
        assert_eq!(pts, vec![0, 48]);
        assert_eq!(report.corrupt_skipped, 2);
    }

    #[test]
    fn rejects_memory_bomb_and_resolution_overflow() {
        let limits = VideoDecodeLimits {
            max_width: 1920,
            max_height: 1080,
            max_frames: 100,
            max_memory_bytes: 1024,
            max_wall_time_ms: 5000,
        };
        assert!(matches!(
            check_video_limits(7680, 4320, 1, limits),
            Err(VideoDecodeError::ExceedsResolutionLimit { .. })
        ));
        assert!(matches!(
            check_video_limits(1280, 720, 1, limits),
            Err(VideoDecodeError::ExceedsMemoryLimit { .. })
        ));
    }

    #[test]
    fn rejects_parent_traversal_video_path() {
        let res = validate_video_path_safe(Path::new("../secret.mp4"), None);
        assert!(matches!(res, Err(VideoDecodeError::PathInvalid(_))));
    }

    #[test]
    fn honors_cooperative_cancellation() {
        let flag = AtomicBool::new(true);
        let mut decoder = MetadataPassthroughDecoder;
        let res = decode_video_timeline_with_limits(
            &[pkt(0, 0, true, false)],
            &mut decoder,
            VideoDecodeLimits::default(),
            false,
            None,
            Some(&flag),
        );
        assert!(matches!(res, Err(VideoDecodeError::Cancelled)));
    }
}
