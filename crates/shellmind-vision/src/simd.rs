//! Deterministic pure-Rust SIMD/vectorized pixel, HDR transfer, and exact `16x16`
//! dirty-rect diffing kernels for ShellMind Vision v5.0 (M2).
//!
//! Zero inline `asm!`, zero forced AVX-512 (avoids Intel frequency downclocking),
//! mandatory NEON target on `aarch64`, and exact integer hot paths for bit-exact
//! cross-OS determinism.

use std::sync::OnceLock;

use shellmind_core::{AlphaMode, PhysicalRect, PixelFormat};

/// Cache-line (64-byte) aligned wrapper for reusable scratch buffers (locked `m2_04`).
#[repr(C, align(64))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Align64<T>(pub T);

/// Detected SIMD execution tier cached once per process (locked `os_38`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimdLevel {
    Avx2,
    Sse42,
    Neon,
    Scalar,
}

impl SimdLevel {
    /// Human-readable label for `shellmind doctor` and telemetry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Avx2 => "avx2",
            Self::Sse42 => "sse4.2",
            Self::Neon => "neon",
            Self::Scalar => "scalar",
        }
    }
}

/// Returns the active SIMD tier, detected once at startup and cached in a `OnceLock`.
#[must_use]
pub fn active_simd_level() -> SimdLevel {
    static LEVEL: OnceLock<SimdLevel> = OnceLock::new();
    *LEVEL.get_or_init(detect_simd_level)
}

fn detect_simd_level() -> SimdLevel {
    #[cfg(target_arch = "aarch64")]
    {
        SimdLevel::Neon
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            SimdLevel::Avx2
        } else if std::arch::is_x86_feature_detected!("sse4.2") {
            SimdLevel::Sse42
        } else {
            SimdLevel::Scalar
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64")))]
    {
        SimdLevel::Scalar
    }
}

/// Exact BT.709 Q16 fixed-point integer luma conversion (locked `opt_16`):
/// `(13933 * R + 46871 * G + 4732 * B + 32768) >> 16`.
#[inline]
#[must_use]
pub const fn rgb_to_luma_bt709_q16(r: u8, g: u8, b: u8) -> u8 {
    let y =
        (13_933u32 * (r as u32) + 46_871u32 * (g as u32) + 4_732u32 * (b as u32) + 32_768u32) >> 16;
    if y > 255 { 255 } else { y as u8 }
}

/// Converts a single RGBA8 row into BT.709 Q16 luma directly into `dst` (zero heap alloc).
pub fn rgba_row_to_luma(src: &[u8], dst: &mut [u8]) {
    let pixels = (src.len() / 4).min(dst.len());
    let mut i = 0;
    // Process 8 pixels per loop body to enable clean LLVM auto-vectorization on AVX2/NEON.
    while i + 8 <= pixels {
        let s = &src[i * 4..(i + 8) * 4];
        let d = &mut dst[i..i + 8];
        for p in 0..8 {
            d[p] = rgb_to_luma_bt709_q16(s[p * 4], s[p * 4 + 1], s[p * 4 + 2]);
        }
        i += 8;
    }
    while i < pixels {
        let off = i * 4;
        dst[i] = rgb_to_luma_bt709_q16(src[off], src[off + 1], src[off + 2]);
        i += 1;
    }
}

/// Converts a single BGRA8 row into BT.709 Q16 luma directly without swizzling (locked `m2_07`).
pub fn bgra_row_to_luma(src: &[u8], dst: &mut [u8]) {
    let pixels = (src.len() / 4).min(dst.len());
    let mut i = 0;
    while i + 8 <= pixels {
        let s = &src[i * 4..(i + 8) * 4];
        let d = &mut dst[i..i + 8];
        for p in 0..8 {
            d[p] = rgb_to_luma_bt709_q16(s[p * 4 + 2], s[p * 4 + 1], s[p * 4]);
        }
        i += 8;
    }
    while i < pixels {
        let off = i * 4;
        dst[i] = rgb_to_luma_bt709_q16(src[off + 2], src[off + 1], src[off]);
        i += 1;
    }
}

/// Converts an entire strided RGBA8 or BGRA8 frame into a tightly packed luma buffer,
/// reusing the caller-supplied `dst` buffer (steady-state zero allocation).
pub fn frame_to_luma_into(
    src: &[u8],
    width: u32,
    height: u32,
    stride_bytes: usize,
    format: PixelFormat,
    dst: &mut [u8],
) -> bool {
    let Ok(w) = usize::try_from(width) else {
        return false;
    };
    let Ok(h) = usize::try_from(height) else {
        return false;
    };
    let Some(row_bytes) = w.checked_mul(4) else {
        return false;
    };
    let Some(total_px) = w.checked_mul(h) else {
        return false;
    };
    if stride_bytes < row_bytes || dst.len() < total_px {
        return false;
    }
    if h > 0
        && (h - 1)
            .saturating_mul(stride_bytes)
            .saturating_add(row_bytes)
            > src.len()
    {
        return false;
    }

    match format {
        PixelFormat::Rgba8Unorm => {
            for y in 0..h {
                let s_off = y * stride_bytes;
                let d_off = y * w;
                rgba_row_to_luma(&src[s_off..s_off + row_bytes], &mut dst[d_off..d_off + w]);
            }
            true
        }
        PixelFormat::Bgra8Unorm => {
            for y in 0..h {
                let s_off = y * stride_bytes;
                let d_off = y * w;
                bgra_row_to_luma(&src[s_off..s_off + row_bytes], &mut dst[d_off..d_off + w]);
            }
            true
        }
        _ => false,
    }
}

/// Exact 256-entry sRGB-to-linear `u16` lookup table `[0 ..= 65535]` (locked `opt_28`).
#[must_use]
pub fn srgb_to_linear_u16_lut() -> &'static [u16; 256] {
    static LUT: OnceLock<[u16; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u16; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let s = (i as f64) / 255.0;
            let lin = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                *slot = (lin.clamp(0.0, 1.0) * 65_535.0 + 0.5) as u16;
            }
        }
        table
    })
}

/// Exact 1024-entry 10-bit PQ ST.2084 EOTF lookup table returning normalized luminance
/// in `[0.0 ..= 10_000.0]` cd/m² (locked `opt_29`).
#[must_use]
pub fn pq_10bit_to_nits_lut() -> &'static [f32; 1024] {
    static LUT: OnceLock<[f32; 1024]> = OnceLock::new();
    LUT.get_or_init(|| {
        const M1: f64 = 2610.0 / 16_384.0;
        const M2: f64 = (2523.0 / 4096.0) * 128.0;
        const C1: f64 = 3424.0 / 4096.0;
        const C2: f64 = (2413.0 / 4096.0) * 32.0;
        const C3: f64 = (2392.0 / 4096.0) * 32.0;
        let mut table = [0.0f32; 1024];
        for (i, slot) in table.iter_mut().enumerate() {
            let v = (i as f64) / 1023.0;
            let vp = v.powf(1.0 / M2);
            let num = (vp - C1).max(0.0);
            let den = (C2 - C3 * vp).max(1e-12);
            let nits = (num / den).powf(1.0 / M1) * 10_000.0;
            #[allow(clippy::cast_possible_truncation)]
            {
                *slot = nits.clamp(0.0, 10_000.0) as f32;
            }
        }
        table
    })
}

/// Default Windows scRGB SDR reference white (`203 cd/m² / 80 cd/m² = 2.5375`; locked `m2_14`).
pub const SCRGB_SDR_WHITE_203_NITS: f32 = 2.5375;

/// Sanitizes non-finite scRGB linear channel values and maps `0 .. sdr_white` to `[0.0 ..= 1.0]`.
/// Returns `(normalized_value, was_non_finite)`.
#[inline]
#[must_use]
pub fn sanitize_scrgb_channel(value: f32, sdr_white: f32) -> (f32, bool) {
    if !value.is_finite() {
        return (0.0, true);
    }
    let white = if sdr_white.is_finite() && sdr_white > 0.0 {
        sdr_white
    } else {
        SCRGB_SDR_WHITE_203_NITS
    };
    ((value / white).clamp(0.0, 1.0), false)
}

/// Tile edge size in pixels for exact full-resolution dirty-rect detection (locked `m2_09`).
pub const DIRTY_TILE_SIZE: u32 = 16;

/// Detects exact changed `16x16` pixel tiles between two packed 4-byte-per-pixel frames.
///
/// Guarantees zero missed 1–4px UI changes (toggles, cursors, badges). When `alpha_mode` is
/// [`AlphaMode::Opaque`], the 4th byte is masked out (locked `opt_17`).
#[must_use]
pub fn diff_dirty_tiles_16x16(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
    stride_bytes: usize,
    threshold_lsb: u8,
    alpha_mode: AlphaMode,
) -> Vec<PhysicalRect> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let Ok(w) = usize::try_from(width) else {
        return Vec::new();
    };
    let Ok(h) = usize::try_from(height) else {
        return Vec::new();
    };
    let Some(row_bytes) = w.checked_mul(4) else {
        return Vec::new();
    };
    if stride_bytes < row_bytes {
        return Vec::new();
    }
    let min_len = (h - 1)
        .saturating_mul(stride_bytes)
        .saturating_add(row_bytes);
    if prev.len() < min_len || curr.len() < min_len {
        return Vec::new();
    }

    let check_alpha = alpha_mode != AlphaMode::Opaque;
    let tile = usize::try_from(DIRTY_TILE_SIZE).unwrap_or(16);
    let mut dirty = Vec::new();

    let mut ty = 0;
    while ty < h {
        let th = tile.min(h - ty);
        let mut tx = 0;
        while tx < w {
            let tw = tile.min(w - tx);
            if tile_has_diff(
                prev,
                curr,
                tx,
                ty,
                tw,
                th,
                stride_bytes,
                threshold_lsb,
                check_alpha,
            ) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                dirty.push(PhysicalRect::new(
                    tx as i32, ty as i32, tw as u32, th as u32,
                ));
            }
            tx += tile;
        }
        ty += tile;
    }
    dirty
}

#[allow(clippy::too_many_arguments)]
fn tile_has_diff(
    prev: &[u8],
    curr: &[u8],
    tx: usize,
    ty: usize,
    tw: usize,
    th: usize,
    stride_bytes: usize,
    threshold_lsb: u8,
    check_alpha: bool,
) -> bool {
    for row in 0..th {
        let off = (ty + row) * stride_bytes + tx * 4;
        let len = tw * 4;
        let p = &prev[off..off + len];
        let c = &curr[off..off + len];
        if threshold_lsb == 0 && check_alpha {
            if p != c {
                return true;
            }
            continue;
        }
        for px in 0..tw {
            let o = px * 4;
            if p[o].abs_diff(c[o]) > threshold_lsb
                || p[o + 1].abs_diff(c[o + 1]) > threshold_lsb
                || p[o + 2].abs_diff(c[o + 2]) > threshold_lsb
                || (check_alpha && p[o + 3].abs_diff(c[o + 3]) > threshold_lsb)
            {
                return true;
            }
        }
    }
    false
}

/// Fast deterministic non-crypto 64-bit hash for internal dirty-tile indexing (locked `m2_13`).
///
/// Cryptographic SHA-256 is reserved strictly for `EvidenceCrop` and keyframe provenance.
#[must_use]
pub fn tile_hash_64(bytes: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        hash ^= u64::from_le_bytes(*chunk);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    for &b in remainder {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash ^ (hash >> 33)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align64_wrapper_is_64_byte_aligned() {
        let aligned = Align64([0u8; 16]);
        assert_eq!(std::mem::align_of_val(&aligned), 64);
    }

    #[test]
    fn luma_row_matches_scalar_reference_on_odd_widths() {
        for width in [1usize, 3, 7, 8, 9, 17, 1919, 3841] {
            let mut rgba = vec![0u8; width * 4];
            let mut bgra = vec![0u8; width * 4];
            for x in 0..width {
                let r = ((x * 37) % 256) as u8;
                let g = ((x * 91 + 13) % 256) as u8;
                let b = ((x * 17 + 201) % 256) as u8;
                rgba[x * 4] = r;
                rgba[x * 4 + 1] = g;
                rgba[x * 4 + 2] = b;
                rgba[x * 4 + 3] = 255;
                bgra[x * 4] = b;
                bgra[x * 4 + 1] = g;
                bgra[x * 4 + 2] = r;
                bgra[x * 4 + 3] = 99;
            }
            let mut out_rgba = vec![0u8; width];
            let mut out_bgra = vec![0u8; width];
            rgba_row_to_luma(&rgba, &mut out_rgba);
            bgra_row_to_luma(&bgra, &mut out_bgra);
            assert_eq!(out_rgba, out_bgra, "width={width}");
            for x in 0..width {
                let expected = rgb_to_luma_bt709_q16(rgba[x * 4], rgba[x * 4 + 1], rgba[x * 4 + 2]);
                assert_eq!(out_rgba[x], expected, "width={width} x={x}");
            }
        }
    }

    #[test]
    fn dirty_tile_diff_catches_single_pixel_change_and_masks_opaque_alpha() {
        let w = 35u32;
        let h = 20u32;
        let stride = (w as usize) * 4;
        let prev = vec![10u8; stride * (h as usize)];
        let mut curr = prev.clone();

        // Mutating alpha byte on an opaque frame must NOT mark any dirty tile.
        curr[3] = 250;
        let d_opaque = diff_dirty_tiles_16x16(&prev, &curr, w, h, stride, 0, AlphaMode::Opaque);
        assert_eq!(d_opaque, [] as [PhysicalRect; 0]);

        // Mutating alpha byte on a straight-alpha frame MUST mark tile (0,0).
        let d_alpha = diff_dirty_tiles_16x16(&prev, &curr, w, h, stride, 0, AlphaMode::Straight);
        assert_eq!(d_alpha, vec![PhysicalRect::new(0, 0, 16, 16)]);

        // Mutating a single 1px RGB LSB at (33, 18) must flag only the bottom-right odd tile.
        curr[3] = 10;
        let px_off = 18 * stride + 33 * 4;
        curr[px_off] = 11;
        let d_lsb = diff_dirty_tiles_16x16(&prev, &curr, w, h, stride, 0, AlphaMode::Opaque);
        assert_eq!(d_lsb, vec![PhysicalRect::new(32, 16, 3, 4)]);
    }

    #[test]
    fn srgb_and_pq_luts_and_scrgb_sanitization() {
        let srgb = srgb_to_linear_u16_lut();
        assert_eq!(srgb[0], 0);
        assert_eq!(srgb[255], 65_535);
        assert!(srgb[128] > srgb[64] && srgb[64] > srgb[16]);

        let pq = pq_10bit_to_nits_lut();
        assert!(pq[0] < 0.001);
        assert!(pq[1023] > 9999.0);

        let (v_nan, bad_nan) = sanitize_scrgb_channel(f32::NAN, SCRGB_SDR_WHITE_203_NITS);
        assert!(bad_nan && v_nan == 0.0);
        let (v_inf, bad_inf) = sanitize_scrgb_channel(f32::INFINITY, SCRGB_SDR_WHITE_203_NITS);
        assert!(bad_inf && v_inf == 0.0);
        let (v_sdr, bad_sdr) =
            sanitize_scrgb_channel(SCRGB_SDR_WHITE_203_NITS, SCRGB_SDR_WHITE_203_NITS);
        assert!(!bad_sdr && (v_sdr - 1.0).abs() < 1e-6);
    }

    #[test]
    fn tile_hash_is_deterministic_and_sensitive() {
        let a = vec![1u8; 64];
        let mut b = a.clone();
        assert_eq!(tile_hash_64(&a), tile_hash_64(&b));
        b[31] = 2;
        assert_ne!(tile_hash_64(&a), tile_hash_64(&b));
        assert_ne!(active_simd_level().as_str(), "");
    }
}
