//! Pure-Rust temporal perception engine for ShellMind Vision v5.0 (M5).
//!
//! Provides a bounded metadata/delta ring buffer, exact `move_rects` -> `dirty_rects`
//! compositor, block-based SAD motion-vector estimation, `StabilityState` gate, and
//! closed-loop `ActionProof` verification.

#![forbid(unsafe_code)]

pub mod delta;
pub mod motion;
pub mod proof;
pub mod ring;
pub mod stability;
pub mod video;

pub use delta::{
    BLINK_CARET_MAX_H_PX, BLINK_CARET_MAX_W_PX, DIRTY_MERGE_MAX_WASTE_RATIO, FrameLayout,
    apply_move_and_dirty_rects, is_blinking_caret_only, merge_dirty_rects_bounded,
};
pub use motion::{
    DEFAULT_SAD_SEARCH_RANGE_PX, SCROLL_COHERENCE_THRESHOLD, estimate_motion_vectors,
    is_coherent_scroll,
};
pub use proof::{DEFAULT_ACTION_PROOF_TIMEOUT_NS, build_action_proof, check_toctou_roi_unchanged};
pub use ring::{
    DEFAULT_RING_CAP_BYTES, DEFAULT_TIMELINE_EVENTS_CAP, MAX_EVIDENCE_CROPS_PER_EVENT,
    TemporalRingBuffer,
};
pub use stability::{DEFAULT_SETTLE_QUIET_NS, StabilityGate};
pub use video::{
    DEFAULT_MAX_VIDEO_FRAMES, DEFAULT_MAX_VIDEO_HEIGHT, DEFAULT_MAX_VIDEO_MEMORY_BYTES,
    DEFAULT_MAX_VIDEO_WALL_TIME_MS, DEFAULT_MAX_VIDEO_WIDTH, DecodedVideoFrame,
    MetadataPassthroughDecoder, PtsReorderQueue, VideoCodec, VideoDecodeError, VideoDecodeLimits,
    VideoDecoder, VideoPacket, VideoTimelineReport, available_video_backends, check_video_limits,
    decode_video_timeline_with_limits, validate_video_path_safe,
};
