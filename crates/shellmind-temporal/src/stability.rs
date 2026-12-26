//! Stream stability state machine blocking premature OCR on mid-animation frames.

use shellmind_core::{MotionVector, PhysicalRect, StabilityState};

use crate::delta::is_blinking_caret_only;
use crate::motion::is_coherent_scroll;

/// Default quiet window before transitioning back to [`StabilityState::Settled`]
/// (locked `m5_07`: 100-200 ms).
pub const DEFAULT_SETTLE_QUIET_NS: u64 = 150_000_000;

/// Deterministic stability gate tracking when a desktop surface has stopped animating.
#[derive(Debug, Clone)]
pub struct StabilityGate {
    state: StabilityState,
    quiet_window_ns: u64,
    last_change_ns: u64,
}

impl Default for StabilityGate {
    fn default() -> Self {
        Self::new(DEFAULT_SETTLE_QUIET_NS)
    }
}

impl StabilityGate {
    /// Creates a new gate using `quiet_window_ns` (nanoseconds).
    #[must_use]
    pub const fn new(quiet_window_ns: u64) -> Self {
        Self {
            state: StabilityState::Settled,
            quiet_window_ns,
            last_change_ns: 0,
        }
    }

    /// Updates state from a frame's timestamp, dirty rects, and motion vectors.
    pub fn observe_frame(
        &mut self,
        presentation_ns: u64,
        dirty_rects: &[PhysicalRect],
        motion_vectors: &[MotionVector],
    ) -> StabilityState {
        let has_meaningful_change = !dirty_rects.is_empty() && !is_blinking_caret_only(dirty_rects);
        if has_meaningful_change {
            self.last_change_ns = presentation_ns;
            self.state = if is_coherent_scroll(motion_vectors) {
                StabilityState::Scrolling
            } else {
                StabilityState::Transitioning
            };
        } else if presentation_ns.saturating_sub(self.last_change_ns) >= self.quiet_window_ns {
            self.state = StabilityState::Settled;
        }
        self.state
    }

    /// Returns the current [`StabilityState`].
    #[must_use]
    pub const fn state(&self) -> StabilityState {
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stability_gate_ignores_caret_and_settles_after_quiet_window() {
        let mut gate = StabilityGate::new(150_000_000);
        let modal = [PhysicalRect::new(100, 100, 300, 200)];
        let caret = [PhysicalRect::new(50, 50, 2, 18)];

        assert_eq!(
            gate.observe_frame(1_000_000_000, &modal, &[]),
            StabilityState::Transitioning
        );
        // Blinking caret alone must not keep pushing the animation timer.
        assert_eq!(
            gate.observe_frame(1_050_000_000, &caret, &[]),
            StabilityState::Transitioning
        );
        assert_eq!(
            gate.observe_frame(1_160_000_000, &caret, &[]),
            StabilityState::Settled
        );
    }
}
