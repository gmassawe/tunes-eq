//! Real-time safe sample sanitization (NaN/Inf clamping and denormal flushing).

/// Subnormal / denormal flush threshold for `f32` audio samples.
const DENORMAL_THRESHOLD_F32: f32 = 1.0e-24;
/// Subnormal / denormal flush threshold for `f64` filter state.
pub const DENORMAL_THRESHOLD_F64: f64 = 1.0e-30;
/// Safety hard ceiling to prevent non-finite or wildly exploding values from hitting hardware.
const HARD_SAFETY_CEILING: f32 = 16.0; // +24 dBFS absolute runaway guard

/// Sanitizes an `f32` audio sample in-place without branches that allocate or panic.
/// Returns `(sanitized_sample, was_non_finite)`.
#[inline]
pub fn sanitize_f32(sample: f32) -> (f32, bool) {
    if !sample.is_finite() {
        return (0.0, true);
    }
    if sample.abs() < DENORMAL_THRESHOLD_F32 {
        return (0.0, false);
    }
    if sample > HARD_SAFETY_CEILING {
        return (HARD_SAFETY_CEILING, false);
    }
    if sample < -HARD_SAFETY_CEILING {
        return (-HARD_SAFETY_CEILING, false);
    }
    (sample, false)
}

/// Flushes denormals and non-finite values in `f64` biquad filter state.
#[inline]
pub fn flush_denormal_f64(value: f64) -> f64 {
    if !value.is_finite() || value.abs() < DENORMAL_THRESHOLD_F64 {
        0.0
    } else {
        value
    }
}

/// Converts decibels to linear amplitude gain.
#[inline]
pub fn db_to_linear(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Converts linear amplitude to decibels (clamped at -144.0 dBFS for zero).
#[inline]
pub fn linear_to_db(linear: f64) -> f64 {
    let abs = linear.abs();
    if abs <= 1.0e-7_f64 {
        -144.0
    } else {
        20.0 * abs.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_handles_nan_inf_denormal_and_normal() {
        assert_eq!(sanitize_f32(f32::NAN), (0.0, true));
        assert_eq!(sanitize_f32(f32::INFINITY), (0.0, true));
        assert_eq!(sanitize_f32(f32::NEG_INFINITY), (0.0, true));
        assert_eq!(sanitize_f32(1.0e-38), (0.0, false));
        assert_eq!(sanitize_f32(0.5), (0.5, false));
        assert_eq!(sanitize_f32(-0.75), (-0.75, false));
        assert_eq!(sanitize_f32(100.0), (HARD_SAFETY_CEILING, false));
    }

    #[test]
    fn db_linear_roundtrip_is_accurate() {
        for db in [-24.0, -12.0, -6.0, 0.0, 6.0, 12.0] {
            let lin = db_to_linear(db);
            let back = linear_to_db(lin);
            assert!((back - db).abs() < 1e-12);
        }
    }
}
