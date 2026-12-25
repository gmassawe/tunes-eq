//! Mathematically verified second-order IIR biquad filters (RBJ Audio EQ Cookbook)
//! using `f64` Transposed Direct Form II state and per-sample coefficient smoothing.

use std::f64::consts::PI;

use tunes_common::eq::{FilterType, MAX_NYQUIST_RATIO, MAX_Q, MIN_FREQ_HZ, MIN_Q};

use crate::sanitize::{db_to_linear, flush_denormal_f64};

/// Normalized biquad transfer function coefficients:
/// `H(z) = (b0 + b1*z^-1 + b2*z^-2) / (1 + a1*z^-1 + a2*z^-2)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Computes normalized RBJ Audio EQ Cookbook coefficients validated against `sample_rate_hz`.
    pub fn design(
        filter_type: FilterType,
        enabled: bool,
        frequency_hz: f64,
        gain_db: f64,
        q: f64,
        sample_rate_hz: u32,
    ) -> Self {
        if !enabled || sample_rate_hz == 0 {
            return Self::IDENTITY;
        }
        if !frequency_hz.is_finite() || !gain_db.is_finite() || !q.is_finite() {
            return Self::IDENTITY;
        }

        // Transparent neutral optimization for gain-based filters at 0 dB.
        if matches!(
            filter_type,
            FilterType::Peaking | FilterType::LowShelf | FilterType::HighShelf
        ) && gain_db.abs() < 1.0e-6
        {
            return Self::IDENTITY;
        }

        let fs = f64::from(sample_rate_hz);
        let fc = frequency_hz.clamp(MIN_FREQ_HZ, fs * MAX_NYQUIST_RATIO);
        let q_clamped = q.clamp(MIN_Q, MAX_Q);

        let omega = 2.0 * PI * fc / fs;
        let sin_w = omega.sin();
        let cos_w = omega.cos();
        let alpha = sin_w / (2.0 * q_clamped);
        let a_amp = 10.0_f64.powf(gain_db / 40.0); // sqrt(10^(gain_db/20))

        let (b0, b1, b2, a0, a1, a2) = match filter_type {
            FilterType::Peaking => (
                1.0 + alpha * a_amp,
                -2.0 * cos_w,
                1.0 - alpha * a_amp,
                1.0 + alpha / a_amp,
                -2.0 * cos_w,
                1.0 - alpha / a_amp,
            ),
            FilterType::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a_amp.sqrt() * alpha;
                (
                    a_amp * ((a_amp + 1.0) - (a_amp - 1.0) * cos_w + two_sqrt_a_alpha),
                    2.0 * a_amp * ((a_amp - 1.0) - (a_amp + 1.0) * cos_w),
                    a_amp * ((a_amp + 1.0) - (a_amp - 1.0) * cos_w - two_sqrt_a_alpha),
                    (a_amp + 1.0) + (a_amp - 1.0) * cos_w + two_sqrt_a_alpha,
                    -2.0 * ((a_amp - 1.0) + (a_amp + 1.0) * cos_w),
                    (a_amp + 1.0) + (a_amp - 1.0) * cos_w - two_sqrt_a_alpha,
                )
            }
            FilterType::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a_amp.sqrt() * alpha;
                (
                    a_amp * ((a_amp + 1.0) + (a_amp - 1.0) * cos_w + two_sqrt_a_alpha),
                    -2.0 * a_amp * ((a_amp - 1.0) + (a_amp + 1.0) * cos_w),
                    a_amp * ((a_amp + 1.0) + (a_amp - 1.0) * cos_w - two_sqrt_a_alpha),
                    (a_amp + 1.0) - (a_amp - 1.0) * cos_w + two_sqrt_a_alpha,
                    2.0 * ((a_amp - 1.0) - (a_amp + 1.0) * cos_w),
                    (a_amp + 1.0) - (a_amp - 1.0) * cos_w - two_sqrt_a_alpha,
                )
            }
            FilterType::LowPass => (
                (1.0 - cos_w) * 0.5,
                1.0 - cos_w,
                (1.0 - cos_w) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            FilterType::HighPass => (
                (1.0 + cos_w) * 0.5,
                -(1.0 + cos_w),
                (1.0 + cos_w) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
            FilterType::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w, 1.0 - alpha),
            FilterType::Notch => (
                1.0,
                -2.0 * cos_w,
                1.0,
                1.0 + alpha,
                -2.0 * cos_w,
                1.0 - alpha,
            ),
        };

        if !a0.is_finite() || a0.abs() < 1.0e-18 {
            return Self::IDENTITY;
        }

        let inv_a0 = 1.0 / a0;
        let out = Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        };

        if out.is_stable() {
            out
        } else {
            Self::IDENTITY
        }
    }

    /// Checks Jury stability criterion for a second-order denominator `1 + a1*z^-1 + a2*z^-2`:
    /// `|a2| < 1` and `|a1| < 1 + a2`.
    #[inline]
    pub fn is_stable(&self) -> bool {
        self.b0.is_finite()
            && self.b1.is_finite()
            && self.b2.is_finite()
            && self.a1.is_finite()
            && self.a2.is_finite()
            && self.a2.abs() < 1.0
            && self.a1.abs() < (1.0 + self.a2)
    }

    /// Evaluates complex transfer function squared magnitude `|H(e^{j*omega})|^2` at `freq_hz`.
    #[inline]
    pub fn magnitude_squared(&self, freq_hz: f64, sample_rate_hz: u32) -> f64 {
        if sample_rate_hz == 0 {
            return 1.0;
        }
        let omega = 2.0 * PI * freq_hz / f64::from(sample_rate_hz);
        let cos1 = omega.cos();
        let sin1 = omega.sin();
        let cos2 = (2.0 * omega).cos();
        let sin2 = (2.0 * omega).sin();

        let num_re = self.b0 + self.b1 * cos1 + self.b2 * cos2;
        let num_im = -(self.b1 * sin1 + self.b2 * sin2);
        let den_re = 1.0 + self.a1 * cos1 + self.a2 * cos2;
        let den_im = -(self.a1 * sin1 + self.a2 * sin2);

        let num_sq = num_re * num_re + num_im * num_im;
        let den_sq = den_re * den_re + den_im * den_im;
        if den_sq <= 1.0e-30 {
            1.0
        } else {
            num_sq / den_sq
        }
    }

    #[inline]
    pub fn is_identity(&self) -> bool {
        (self.b0 - 1.0).abs() < 1.0e-12
            && self.b1.abs() < 1.0e-12
            && self.b2.abs() < 1.0e-12
            && self.a1.abs() < 1.0e-12
            && self.a2.abs() < 1.0e-12
    }
}

/// Real-time `f64` Transposed Direct Form II biquad section with per-sample coefficient smoothing.
#[derive(Debug, Clone, Copy)]
pub struct SmoothedBiquad {
    current: BiquadCoeffs,
    target: BiquadCoeffs,
    step: BiquadCoeffs,
    remaining_steps: u32,
    is_identity_cached: bool,
    z1: f64,
    z2: f64,
}

impl Default for SmoothedBiquad {
    fn default() -> Self {
        Self::new()
    }
}

impl SmoothedBiquad {
    pub fn new() -> Self {
        Self {
            current: BiquadCoeffs::IDENTITY,
            target: BiquadCoeffs::IDENTITY,
            step: BiquadCoeffs {
                b0: 0.0,
                b1: 0.0,
                b2: 0.0,
                a1: 0.0,
                a2: 0.0,
            },
            remaining_steps: 0,
            is_identity_cached: true,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// Sets new target coefficients with linear per-sample interpolation over `ramp_samples`.
    #[inline]
    pub fn set_target(&mut self, target: BiquadCoeffs, ramp_samples: u32) {
        let safe_target = if target.is_stable() {
            target
        } else {
            BiquadCoeffs::IDENTITY
        };

        if ramp_samples <= 1 {
            self.current = safe_target;
            self.target = safe_target;
            self.remaining_steps = 0;
            self.is_identity_cached = safe_target.is_identity();
            if self.is_identity_cached {
                self.z1 = 0.0;
                self.z2 = 0.0;
            }
            return;
        }

        // Convex stability triangle in (a1, a2) guarantees every linear interpolation step
        // between two Jury-stable biquads remains strictly stable.
        let inv_n = 1.0 / f64::from(ramp_samples);
        self.target = safe_target;
        self.step = BiquadCoeffs {
            b0: (safe_target.b0 - self.current.b0) * inv_n,
            b1: (safe_target.b1 - self.current.b1) * inv_n,
            b2: (safe_target.b2 - self.current.b2) * inv_n,
            a1: (safe_target.a1 - self.current.a1) * inv_n,
            a2: (safe_target.a2 - self.current.a2) * inv_n,
        };
        self.remaining_steps = ramp_samples;
        self.is_identity_cached = false;
    }

    /// Immediately resets filter delay memory to zero (used on sample-rate transitions).
    #[inline]
    pub fn reset_state(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// Returns true if this filter is currently steady-state identity (can skip math).
    #[inline]
    pub fn is_transparent(&self) -> bool {
        self.is_identity_cached
    }

    #[inline]
    pub fn process_sample(&mut self, x: f64) -> f64 {
        if self.is_identity_cached {
            return x;
        }
        if self.remaining_steps > 0 {
            self.remaining_steps -= 1;
            if self.remaining_steps == 0 {
                self.current = self.target;
                self.is_identity_cached = self.current.is_identity();
                if self.is_identity_cached {
                    self.z1 = 0.0;
                    self.z2 = 0.0;
                    return x;
                }
            } else {
                self.current.b0 += self.step.b0;
                self.current.b1 += self.step.b1;
                self.current.b2 += self.step.b2;
                self.current.a1 += self.step.a1;
                self.current.a2 += self.step.a2;
            }
        }

        let y = self.current.b0 * x + self.z1;
        let next_z1 = self.current.b1 * x - self.current.a1 * y + self.z2;
        let next_z2 = self.current.b2 * x - self.current.a2 * y;

        self.z1 = flush_denormal_f64(next_z1);
        self.z2 = flush_denormal_f64(next_z2);
        y
    }
}

/// Evaluates the combined EQ magnitude response in dB at `freq_hz` for a slice of biquads + preamp.
pub fn combined_response_db(
    coeffs: &[BiquadCoeffs],
    preamp_db: f64,
    freq_hz: f64,
    sample_rate_hz: u32,
) -> f64 {
    let mut mag_sq = db_to_linear(preamp_db).powi(2);
    for c in coeffs {
        mag_sq *= c.magnitude_squared(freq_hz, sample_rate_hz);
    }
    if mag_sq <= 1.0e-15 {
        -150.0
    } else {
        10.0 * mag_sq.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaking_filter_matches_expected_center_gain() {
        let c = BiquadCoeffs::design(FilterType::Peaking, true, 1_000.0, 6.0, 1.414, 48_000);
        assert!(c.is_stable());
        let mag_db = 10.0 * c.magnitude_squared(1_000.0, 48_000).log10();
        assert!((mag_db - 6.0).abs() < 1e-6, "got {mag_db} dB");
    }

    #[test]
    fn notch_filter_deeply_attenuates_center_frequency() {
        let c = BiquadCoeffs::design(FilterType::Notch, true, 1_000.0, 0.0, 4.0, 48_000);
        assert!(c.is_stable());
        let mag_sq = c.magnitude_squared(1_000.0, 48_000);
        assert!(mag_sq < 1e-12, "notch attenuation too shallow: {mag_sq}");
    }

    #[test]
    fn all_filter_types_are_stable_across_all_supported_sample_rates() {
        let types = [
            FilterType::Peaking,
            FilterType::LowShelf,
            FilterType::HighShelf,
            FilterType::LowPass,
            FilterType::HighPass,
            FilterType::BandPass,
            FilterType::Notch,
        ];
        for rate in tunes_common::constants::SUPPORTED_SAMPLE_RATES {
            for &ft in &types {
                for &freq in &[31.0, 250.0, 1_000.0, 8_000.0, 16_000.0] {
                    for &gain in &[-12.0, 0.0, 12.0] {
                        let c = BiquadCoeffs::design(ft, true, freq, gain, 1.414, rate);
                        assert!(c.is_stable(), "unstable {ft:?} at {freq} Hz / {rate} Hz");
                    }
                }
            }
        }
    }
}
