//! Bayes-Optimal Selective Risk (BCEA) calibration, exact Clopper-Pearson upper bounds,
//! per-script calibration buckets, drift monitoring, and horizontal-flip spatial verification.
//!
//! Reference: `docs/v5/BLUEPRINT.md` (I2), `docs/v5/DECISIONS_LOCK.md` (`m3_06`, `bcea_03`,
//! `m3_15`, `m3_19`, `bcea_17`, `bcea_35`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::{LogicalRect, Result, VerificationVerdict, VisionError};

/// Default target selective risk upper bound `alpha` (locked `m3_06`: 1%-5%).
pub const DEFAULT_RISK_ALPHA: f64 = 0.05;

/// Default confidence failure budget `delta` (locked `bcea_03`).
pub const DEFAULT_DELTA: f64 = 0.01;

/// Minimum clean samples (`k = 0, delta = 0.01`) per bucket for `< 5%` risk (locked `bcea_03`).
pub const MIN_CLEAN_SAMPLES_PER_BUCKET: u64 = 90;

/// Lossless PNG crop padding in physical pixels for `AcquireCrop` (locked `m3_15`: 8-12 px).
pub const EVIDENCE_CROP_PADDING_PX: u32 = 10;

/// Maximum `AcquireCrop` retries per frame (locked `m3_19`: 8-12).
pub const MAX_ACQUIRE_CROPS_PER_FRAME: usize = 10;

/// Maximum retries per single stubborn element (locked `bcea_17`: 1-2).
pub const MAX_RETRIES_PER_ELEMENT: usize = 2;

/// Per-crop OCR timeout ceiling in milliseconds (locked `bcea_35`).
pub const PER_CROP_OCR_TIMEOUT_MS: u64 = 1000;

/// Per-script / per-display-mode calibration bucket preventing desktop distribution shift.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationBucket {
    Latin,
    Indic,
    Cjk,
    Hdr,
}

impl CalibrationBucket {
    /// Selects the calibration bucket from requested OCR language codes and HDR flag.
    #[must_use]
    pub fn select(languages: &[String], is_hdr: bool) -> Self {
        if is_hdr {
            return Self::Hdr;
        }
        for lang in languages {
            let l = lang.to_ascii_lowercase();
            if matches!(
                l.as_str(),
                "ben"
                    | "bn"
                    | "hin"
                    | "hi"
                    | "tam"
                    | "ta"
                    | "tel"
                    | "te"
                    | "mar"
                    | "mr"
                    | "guj"
                    | "gu"
                    | "kan"
                    | "kn"
                    | "mal"
                    | "ml"
                    | "pan"
                    | "pa"
                    | "urd"
                    | "ur"
            ) {
                return Self::Indic;
            }
            if matches!(
                l.as_str(),
                "chi_sim" | "chi_tra" | "zh" | "jpn" | "ja" | "kor" | "ko" | "tha" | "th"
            ) {
                return Self::Cjk;
            }
        }
        Self::Latin
    }
}

/// Thresholds calibrated for a single [`CalibrationBucket`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BucketThresholds {
    /// Lower pre-acquisition threshold: scores below `tau_minus` abstain immediately.
    pub tau_minus: f32,
    /// Upper pre-acquisition threshold: scores at or above `tau_plus` verify immediately.
    pub tau_plus: f32,
    /// Folded post-acquisition threshold applied **strictly** after zoomed crop re-scoring.
    pub tau_post_crop: f32,
    /// Target risk upper bound `alpha` in `(0.0, 1.0)`.
    pub alpha_target: f64,
    /// Confidence parameter `delta` in `(0.0, 1.0)`.
    pub delta: f64,
    /// Number of candidate thresholds tested (Bonferroni correction `delta / num_lambdas`).
    pub num_lambdas: u32,
    /// Calibration sample count `n`.
    pub sample_count: u64,
    /// Observed calibration error count `k`.
    pub error_count: u64,
}

impl Default for BucketThresholds {
    fn default() -> Self {
        Self {
            tau_minus: 0.55,
            tau_plus: 0.90,
            tau_post_crop: 0.85,
            alpha_target: DEFAULT_RISK_ALPHA,
            delta: DEFAULT_DELTA,
            num_lambdas: 8,
            sample_count: 0,
            error_count: 0,
        }
    }
}

impl BucketThresholds {
    /// Computes the exact Clopper-Pearson upper bound for this bucket.
    #[must_use]
    pub fn upper_risk_bound(&self) -> f64 {
        clopper_pearson_upper_bound(
            self.error_count,
            self.sample_count,
            self.delta,
            self.num_lambdas.max(1),
        )
    }

    /// Evaluates the 3-way BCEA gate for a pre-acquisition or post-acquisition score.
    ///
    /// **Invariant:** Post-acquisition zoomed crop scores are evaluated against `tau_post_crop`
    /// and never against pre-acquisition thresholds (`arXiv:2606.16667v4`).
    #[must_use]
    pub fn evaluate_verdict(&self, score: f32, crop_acquired: bool) -> VerificationVerdict {
        if !score.is_finite() {
            return VerificationVerdict::Abstain;
        }
        if crop_acquired {
            if score >= self.tau_post_crop {
                VerificationVerdict::Verified
            } else {
                VerificationVerdict::Abstain
            }
        } else if score >= self.tau_plus {
            VerificationVerdict::Verified
        } else if score >= self.tau_minus {
            VerificationVerdict::AcquireCrop
        } else {
            VerificationVerdict::Abstain
        }
    }
}

/// Deterministic calibration table keyed by [`CalibrationBucket`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CalibrationTable {
    pub buckets: BTreeMap<CalibrationBucket, BucketThresholds>,
}

impl Default for CalibrationTable {
    fn default() -> Self {
        let mut buckets = BTreeMap::new();
        buckets.insert(CalibrationBucket::Latin, BucketThresholds::default());
        buckets.insert(
            CalibrationBucket::Indic,
            BucketThresholds {
                tau_minus: 0.50,
                tau_plus: 0.92,
                tau_post_crop: 0.87,
                ..BucketThresholds::default()
            },
        );
        buckets.insert(
            CalibrationBucket::Cjk,
            BucketThresholds {
                tau_minus: 0.52,
                tau_plus: 0.92,
                tau_post_crop: 0.87,
                ..BucketThresholds::default()
            },
        );
        buckets.insert(
            CalibrationBucket::Hdr,
            BucketThresholds {
                tau_minus: 0.58,
                tau_plus: 0.93,
                tau_post_crop: 0.88,
                ..BucketThresholds::default()
            },
        );
        Self { buckets }
    }
}

impl CalibrationTable {
    /// Parses a calibration table from JSON, validating all thresholds are finite and ordered.
    ///
    /// # Errors
    ///
    /// Returns [`VisionError::InvalidInput`] on invalid JSON or malformed threshold ordering.
    pub fn from_json_str(raw: &str) -> Result<Self> {
        let table: Self = serde_json::from_str(raw)
            .map_err(|e| VisionError::InvalidInput(format!("invalid calibration JSON: {e}")))?;
        for (bucket, th) in &table.buckets {
            if !th.tau_minus.is_finite()
                || !th.tau_plus.is_finite()
                || !th.tau_post_crop.is_finite()
                || th.tau_minus < 0.0
                || th.tau_plus > 1.0
                || th.tau_minus > th.tau_plus
            {
                return Err(VisionError::InvalidInput(format!(
                    "invalid thresholds for calibration bucket {bucket:?}"
                )));
            }
        }
        Ok(table)
    }

    /// Returns thresholds for `bucket`, falling back to [`BucketThresholds::default`].
    #[must_use]
    pub fn thresholds_for(&self, bucket: CalibrationBucket) -> BucketThresholds {
        self.buckets.get(&bucket).cloned().unwrap_or_default()
    }
}

/// Runtime distribution-shift drift monitor for a single calibration bucket.
#[derive(Debug, Clone, Default)]
pub struct DriftMonitor {
    observed: u64,
    errors: u64,
}

impl DriftMonitor {
    /// Records one verified outcome (`is_error = true` on contradiction/failure).
    pub fn record(&mut self, is_error: bool) {
        self.observed = self.observed.saturating_add(1);
        if is_error {
            self.errors = self.errors.saturating_add(1);
        }
    }

    /// Returns total recorded samples.
    #[must_use]
    pub const fn observed(&self) -> u64 {
        self.observed
    }

    /// Returns total recorded errors.
    #[must_use]
    pub const fn errors(&self) -> u64 {
        self.errors
    }

    /// Returns `true` when enough samples exist and the empirical error rate exceeds `bound`.
    #[must_use]
    pub fn drift_detected(&self, allowed_risk_bound: f64) -> bool {
        if self.observed < 20 {
            return false;
        }
        let empirical = (self.errors as f64) / (self.observed as f64);
        empirical > allowed_risk_bound
    }
}

/// Exact Clopper-Pearson upper confidence bound with Bonferroni correction `delta / num_lambdas`:
/// `Beta^{-1}_{1 - delta / |Lambda|}(k + 1, n - k)`.
///
/// Explicitly returns `1.0` when `n == 0` or `k >= n` (never divides by zero or guesses low risk).
#[must_use]
pub fn clopper_pearson_upper_bound(k: u64, n: u64, delta: f64, num_lambdas: u32) -> f64 {
    if n == 0 || k >= n || !delta.is_finite() || delta <= 0.0 {
        return 1.0;
    }
    let corrected_delta = (delta / f64::from(num_lambdas.max(1))).clamp(1e-12, 1.0 - 1e-12);
    let target_cdf = 1.0 - corrected_delta;

    // Fast exact closed-form for k == 0: 1 - (delta/|Lambda|)^(1/n).
    if k == 0 {
        return (1.0 - corrected_delta.powf(1.0 / (n as f64))).clamp(0.0, 1.0);
    }

    let a = (k as f64) + 1.0;
    let b = ((n - k) as f64).max(1.0);

    // Monotone bisection on regularized incomplete beta I_x(a, b) = target_cdf.
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    for _ in 0..80 {
        let mid = f64::midpoint(lo, hi);
        if regularized_incomplete_beta(mid, a, b) < target_cdf {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    f64::midpoint(lo, hi).clamp(0.0, 1.0)
}

/// Horizontal-flip spatial-relation check **strictly** for `left_of`/`right_of` geometry.
///
/// **Safety invariant:** Never feed horizontally flipped crops into OCR text recognition
/// (mirroring corrupts glyphs and reverses scripts).
#[must_use]
pub fn verify_horizontal_relation_flip(
    a: LogicalRect,
    b: LogicalRect,
    flipped_a: LogicalRect,
    flipped_b: LogicalRect,
    container_width: f64,
) -> bool {
    if !container_width.is_finite() || container_width <= 0.0 {
        return false;
    }
    let original_left_of = a.center().x < b.center().x;
    let flipped_right_of = flipped_a.center().x > flipped_b.center().x;
    let mirror_x_a = (container_width - a.right() - flipped_a.x).abs();
    let mirror_x_b = (container_width - b.right() - flipped_b.x).abs();
    original_left_of == flipped_right_of && mirror_x_a <= 1.0 && mirror_x_b <= 1.0
}

// --- Pure-Rust regularized incomplete beta I_x(a, b) (Numerical Recipes Lentz CF) ---

fn regularized_incomplete_beta(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let ln_bt = ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln();
    let bt = ln_bt.exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        bt * beta_cf(x, a, b) / a
    } else {
        1.0 - bt * beta_cf(1.0 - x, b, a) / b
    }
}

fn beta_cf(val: f64, alpha: f64, beta: f64) -> f64 {
    const MAX_ITER: usize = 200;
    const EPS: f64 = 1e-14;
    const FPMIN: f64 = 1e-300;

    let qab = alpha + beta;
    let qap = alpha + 1.0;
    let qam = alpha - 1.0;
    let mut cf_c = 1.0_f64;
    let mut cf_d = 1.0 - qab * val / qap;
    if cf_d.abs() < FPMIN {
        cf_d = FPMIN;
    }
    cf_d = 1.0 / cf_d;
    let mut acc = cf_d;

    for m in 1..=MAX_ITER {
        let mf = m as f64;
        let m2 = 2.0 * mf;
        let aa_even = mf * (beta - mf) * val / ((qam + m2) * (alpha + m2));
        cf_d = 1.0 + aa_even * cf_d;
        if cf_d.abs() < FPMIN {
            cf_d = FPMIN;
        }
        cf_c = 1.0 + aa_even / cf_c;
        if cf_c.abs() < FPMIN {
            cf_c = FPMIN;
        }
        cf_d = 1.0 / cf_d;
        acc *= cf_d * cf_c;

        let aa_odd = -(alpha + mf) * (qab + mf) * val / ((alpha + m2) * (qap + m2));
        cf_d = 1.0 + aa_odd * cf_d;
        if cf_d.abs() < FPMIN {
            cf_d = FPMIN;
        }
        cf_c = 1.0 + aa_odd / cf_c;
        if cf_c.abs() < FPMIN {
            cf_c = FPMIN;
        }
        cf_d = 1.0 / cf_d;
        let del = cf_d * cf_c;
        acc *= del;
        if (del - 1.0).abs() < EPS {
            break;
        }
    }
    acc
}

/// Lanczos approximation for `ln(Gamma(x))` accurate to ~1e-12 for `x > 0`.
fn ln_gamma(x: f64) -> f64 {
    const COEFFS: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    let xm = x - 1.0;
    let mut sum = COEFFS[0];
    for (i, &c) in COEFFS.iter().enumerate().skip(1) {
        sum += c / (xm + i as f64);
    }
    let t = xm + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (xm + 0.5) * t.ln() - t + sum.ln()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clopper_pearson_handles_edge_cases_and_clean_sample_bound() {
        assert!((clopper_pearson_upper_bound(0, 0, 0.01, 1) - 1.0).abs() < f64::EPSILON);
        assert!((clopper_pearson_upper_bound(5, 5, 0.01, 1) - 1.0).abs() < f64::EPSILON);
        assert!((clopper_pearson_upper_bound(1, 0, 0.01, 1) - 1.0).abs() < f64::EPSILON);

        // At k=0, n=90, delta=0.01, num_lambdas=1: bound is ~0.0499 (< 5%).
        let bound_90 = clopper_pearson_upper_bound(0, MIN_CLEAN_SAMPLES_PER_BUCKET, 0.01, 1);
        assert!(bound_90 < 0.055 && bound_90 > 0.045, "bound_90={bound_90}");

        // More errors must yield strictly higher upper risk bound.
        let b0 = clopper_pearson_upper_bound(0, 100, 0.01, 4);
        let b2 = clopper_pearson_upper_bound(2, 100, 0.01, 4);
        assert!(b2 > b0, "b2={b2} b0={b0}");
    }

    #[test]
    fn bcea_gate_separates_pre_and_post_acquisition_thresholds() {
        let th = BucketThresholds::default();
        assert_eq!(
            th.evaluate_verdict(0.95, false),
            VerificationVerdict::Verified
        );
        assert_eq!(
            th.evaluate_verdict(0.75, false),
            VerificationVerdict::AcquireCrop
        );
        assert_eq!(
            th.evaluate_verdict(0.40, false),
            VerificationVerdict::Abstain
        );
        assert_eq!(
            th.evaluate_verdict(f32::NAN, false),
            VerificationVerdict::Abstain
        );

        // Post-acquisition never emits AcquireCrop again; only Verified or Abstain.
        assert_eq!(
            th.evaluate_verdict(0.86, true),
            VerificationVerdict::Verified
        );
        assert_eq!(
            th.evaluate_verdict(0.84, true),
            VerificationVerdict::Abstain
        );
    }

    #[test]
    fn calibration_bucket_selection_and_json_validation() {
        assert_eq!(
            CalibrationBucket::select(&["ben".into()], false),
            CalibrationBucket::Indic
        );
        assert_eq!(
            CalibrationBucket::select(&["jpn".into()], false),
            CalibrationBucket::Cjk
        );
        assert_eq!(
            CalibrationBucket::select(&["eng".into()], true),
            CalibrationBucket::Hdr
        );
        assert_eq!(
            CalibrationBucket::select(&["eng".into()], false),
            CalibrationBucket::Latin
        );

        let table = CalibrationTable::default();
        let json = serde_json::to_string(&table).unwrap();
        let parsed = CalibrationTable::from_json_str(&json).unwrap();
        assert_eq!(table, parsed);
    }

    #[test]
    fn horizontal_flip_relation_check_verifies_mirror_symmetry() {
        let a = LogicalRect::new(10.0, 20.0, 40.0, 20.0);
        let b = LogicalRect::new(100.0, 20.0, 40.0, 20.0);
        let flipped_a = LogicalRect::new(150.0, 20.0, 40.0, 20.0);
        let flipped_b = LogicalRect::new(60.0, 20.0, 40.0, 20.0);
        assert!(verify_horizontal_relation_flip(
            a, b, flipped_a, flipped_b, 200.0
        ));
        assert!(!verify_horizontal_relation_flip(a, b, a, b, 200.0));
    }

    #[test]
    fn drift_monitor_flags_excess_error_rate() {
        let mut monitor = DriftMonitor::default();
        for _ in 0..25 {
            monitor.record(false);
        }
        assert!(!monitor.drift_detected(0.05));
        for _ in 0..5 {
            monitor.record(true);
        }
        assert!(monitor.drift_detected(0.05));
    }
}
