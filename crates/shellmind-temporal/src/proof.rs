//! Closed-loop `ActionProof` verification builder and pre-click TOCTOU guard.

use shellmind_core::{
    ActionOutcome, ActionProof, DEFAULT_TOCTOU_TOLERANCE_RATIO, EvidenceCrop, PhysicalRect,
    StabilityState,
};

/// Default timeout waiting for `StabilityState::Settled` after an action (`m5_13`).
pub const DEFAULT_ACTION_PROOF_TIMEOUT_NS: u64 = 1_500_000_000;

/// Checks whether the pre-click target ROI changed by at most `tolerance_ratio`
/// (`DEFAULT_TOCTOU_TOLERANCE_RATIO = 0.15`, locked `act_02`).
#[must_use]
pub fn check_toctou_roi_unchanged(changed_bytes_ratio: f32, tolerance_ratio: f32) -> bool {
    changed_bytes_ratio.is_finite()
        && tolerance_ratio.is_finite()
        && changed_bytes_ratio <= tolerance_ratio.clamp(0.0, 1.0)
}

/// Builds a deterministic [`ActionProof`] tying pre-action hash to post-action state.
#[must_use]
pub fn build_action_proof(
    pre_hash: String,
    post_hash: Option<String>,
    dirty_rects: Vec<PhysicalRect>,
    final_stability: StabilityState,
    active_window_changed: bool,
    observed_motion_during_drag: bool,
    final_crop: Option<EvidenceCrop>,
) -> ActionProof {
    let outcome = if final_stability != StabilityState::Settled {
        ActionOutcome::TimeoutUnsettled
    } else if active_window_changed
        || observed_motion_during_drag
        || !dirty_rects.is_empty()
        || post_hash
            .as_deref()
            .is_some_and(|post| post != pre_hash.as_str())
    {
        ActionOutcome::VerifiedChanged
    } else {
        ActionOutcome::NoVisibleChange
    };

    ActionProof {
        outcome,
        pre_hash,
        post_hash,
        dirty_rects,
        active_window_changed,
        observed_motion_during_drag,
        final_crop,
    }
}

/// Returns the default TOCTOU tolerance ratio re-exported for callers.
#[must_use]
pub const fn default_toctou_tolerance() -> f32 {
    DEFAULT_TOCTOU_TOLERANCE_RATIO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_op_click_reports_no_visible_change_honestly() {
        let proof = build_action_proof(
            "abc".into(),
            Some("abc".into()),
            vec![],
            StabilityState::Settled,
            false,
            false,
            None,
        );
        assert_eq!(proof.outcome, ActionOutcome::NoVisibleChange);
    }

    #[test]
    fn toctou_guard_tolerates_subtle_hover_and_rejects_large_shift() {
        assert!(check_toctou_roi_unchanged(0.10, default_toctou_tolerance()));
        assert!(!check_toctou_roi_unchanged(
            0.45,
            default_toctou_tolerance()
        ));
    }
}
