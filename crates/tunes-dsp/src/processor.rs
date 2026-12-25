//! Real-time stereo audio DSP processor.
//!
//! Processing order per stereo sample:
//! 1. Input finite-sample sanitization & denormal flush
//! 2. Input peak / clipping metering
//! 3. Smoothed preamp gain (with optional combined-response headroom compensation)
//! 4. Up to 32 cascaded `f64` TDF-II smoothed biquads per channel (linked or independent L/R)
//! 5. Click-free 10 ms dry/wet bypass crossfade
//! 6. Optional stereo-linked output peak limiter (transparent when disabled)
//! 7. Output finite-sample safety guard & peak / clipping metering

use tunes_common::constants::{DEFAULT_SAMPLE_RATE, MAX_EQ_BANDS};
use tunes_common::eq::{EqBand, EqConfig, FilterType, MAX_PREAMP_DB, MIN_PREAMP_DB};

use crate::biquad::{BiquadCoeffs, SmoothedBiquad};
use crate::headroom::recommended_headroom_db;
use crate::limiter::StereoPeakLimiter;
use crate::meters::{BlockMetrics, RtTelemetry, CLIP_THRESHOLD};
use crate::sanitize::{db_to_linear, sanitize_f32};
use crate::spectrum::{SpectrumTap, SPECTRUM_MAX_FFT_SIZE};

/// Bypass crossfade time in seconds (10 ms prevents audible clicks on toggle).
const BYPASS_XFADE_SECONDS: f64 = 0.010;
/// Preamp and biquad coefficient smoothing ramp time in seconds (15 ms prevents zipper noise).
const PARAM_SMOOTH_SECONDS: f64 = 0.015;

/// Fixed-size, Copy-safe band descriptor for wait-free RT transfer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandParams {
    pub enabled: bool,
    pub filter_type: FilterType,
    pub frequency_hz: f64,
    pub gain_db: f64,
    pub q: f64,
}

impl Default for BandParams {
    fn default() -> Self {
        Self {
            enabled: false,
            filter_type: FilterType::Peaking,
            frequency_hz: 1_000.0,
            gain_db: 0.0,
            q: std::f64::consts::SQRT_2,
        }
    }
}

impl From<&EqBand> for BandParams {
    fn from(band: &EqBand) -> Self {
        Self {
            enabled: band.enabled,
            filter_type: band.filter_type,
            frequency_hz: band.frequency_hz,
            gain_db: band.gain_db,
            q: band.q,
        }
    }
}

/// Fixed-size, Copy-safe DSP parameter snapshot passed lock-free into the RT thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspParams {
    pub bypass: bool,
    pub preamp_linear: f64,
    pub limiter_enabled: bool,
    pub limiter_ceiling_linear: f64,
    pub band_count_left: usize,
    pub band_count_right: usize,
    pub bands_left: [BandParams; MAX_EQ_BANDS],
    pub bands_right: [BandParams; MAX_EQ_BANDS],
}

impl Default for DspParams {
    fn default() -> Self {
        Self {
            bypass: false,
            preamp_linear: 1.0,
            limiter_enabled: false,
            limiter_ceiling_linear: db_to_linear(-0.3),
            band_count_left: 0,
            band_count_right: 0,
            bands_left: [BandParams::default(); MAX_EQ_BANDS],
            bands_right: [BandParams::default(); MAX_EQ_BANDS],
        }
    }
}

impl DspParams {
    /// Converts a validated `EqConfig` into an RT-ready fixed-size parameter snapshot.
    /// Must be called on the control thread (outside the RT callback).
    pub fn from_eq_config(config: &EqConfig, sample_rate_hz: u32) -> Self {
        let headroom_db = if config.auto_headroom {
            recommended_headroom_db(config, sample_rate_hz)
        } else {
            0.0
        };
        let effective_preamp_db =
            (config.preamp_db + headroom_db).clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);

        let left_len = config.bands_left.len().min(MAX_EQ_BANDS);
        let right_slice = if config.channel_linked {
            &config.bands_left
        } else {
            &config.bands_right
        };
        let right_len = right_slice.len().min(MAX_EQ_BANDS);

        let mut out = Self {
            bypass: config.bypass,
            preamp_linear: db_to_linear(effective_preamp_db),
            limiter_enabled: config.limiter_enabled,
            limiter_ceiling_linear: db_to_linear(config.limiter_ceiling_db.clamp(-12.0, 0.0)),
            band_count_left: left_len,
            band_count_right: right_len,
            ..Self::default()
        };

        for (dst, src) in out
            .bands_left
            .iter_mut()
            .zip(config.bands_left.iter().take(left_len))
        {
            *dst = BandParams::from(src);
        }
        for (dst, src) in out
            .bands_right
            .iter_mut()
            .zip(right_slice.iter().take(right_len))
        {
            *dst = BandParams::from(src);
        }

        out
    }
}

/// Real-time stereo DSP engine. Strictly zero heap allocations after construction.
#[derive(Debug)]
pub struct DspEngine {
    sample_rate_hz: u32,
    params: DspParams,
    /// Smooth wet mix factor: 1.0 = active EQ, 0.0 = bypassed (dry passthrough).
    wet_mix: f64,
    wet_target: f64,
    wet_step: f64,
    /// Smooth linear preamp gain.
    preamp_current: f64,
    preamp_target: f64,
    preamp_step: f64,
    preamp_remaining_steps: u32,
    /// Fixed-size biquad arrays (preallocated inline, zero heap allocations).
    filters_left: [SmoothedBiquad; MAX_EQ_BANDS],
    filters_right: [SmoothedBiquad; MAX_EQ_BANDS],
    active_bands_left: usize,
    active_bands_right: usize,
    limiter: StereoPeakLimiter,
    /// Preallocated mono rings for lock-free spectrum tapping (zero RT allocations).
    tap_in_ring: Box<[f32; SPECTRUM_MAX_FFT_SIZE]>,
    tap_out_ring: Box<[f32; SPECTRUM_MAX_FFT_SIZE]>,
    tap_write_pos: usize,
}

impl DspEngine {
    pub fn new(sample_rate_hz: u32) -> Self {
        let rate = if sample_rate_hz == 0 {
            DEFAULT_SAMPLE_RATE
        } else {
            sample_rate_hz
        };
        let mut engine = Self {
            sample_rate_hz: rate,
            params: DspParams::default(),
            wet_mix: 1.0,
            wet_target: 1.0,
            wet_step: 1.0,
            preamp_current: 1.0,
            preamp_target: 1.0,
            preamp_step: 0.0,
            preamp_remaining_steps: 0,
            filters_left: [SmoothedBiquad::new(); MAX_EQ_BANDS],
            filters_right: [SmoothedBiquad::new(); MAX_EQ_BANDS],
            active_bands_left: 0,
            active_bands_right: 0,
            limiter: StereoPeakLimiter::new(rate),
            tap_in_ring: Box::new([0.0_f32; SPECTRUM_MAX_FFT_SIZE]),
            tap_out_ring: Box::new([0.0_f32; SPECTRUM_MAX_FFT_SIZE]),
            tap_write_pos: 0,
        };
        engine.recompute_smoothing_steps();
        engine
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Updates sample rate in-place without allocating and recalculates all filter coefficients.
    #[inline]
    pub fn set_sample_rate(&mut self, sample_rate_hz: u32) {
        if sample_rate_hz == 0 || sample_rate_hz == self.sample_rate_hz {
            return;
        }
        self.sample_rate_hz = sample_rate_hz;
        self.recompute_smoothing_steps();
        self.limiter.set_sample_rate(sample_rate_hz);
        for f in &mut self.filters_left {
            f.reset_state();
        }
        for f in &mut self.filters_right {
            f.reset_state();
        }
        self.update_filter_targets(1);
    }

    /// Applies a new parameter snapshot in-place with smooth coefficient and gain ramping.
    #[inline]
    pub fn apply_params(&mut self, params: DspParams) {
        self.params = params;
        self.wet_target = if params.bypass { 0.0 } else { 1.0 };

        let ramp = self.param_ramp_samples();
        self.preamp_target = params.preamp_linear;
        if ramp <= 1 || (self.preamp_target - self.preamp_current).abs() < 1.0e-12 {
            self.preamp_current = self.preamp_target;
            self.preamp_remaining_steps = 0;
        } else {
            self.preamp_step = (self.preamp_target - self.preamp_current) / f64::from(ramp);
            self.preamp_remaining_steps = ramp;
        }

        self.update_filter_targets(ramp);
    }

    /// Immediately snaps smoothing ramps to target values (useful for initial startup or deterministic tests).
    #[inline]
    pub fn snap_smoothing(&mut self) {
        self.wet_mix = self.wet_target;
        self.preamp_current = self.preamp_target;
        self.preamp_remaining_steps = 0;
        self.update_filter_targets(1);
    }

    pub fn is_bypassed(&self) -> bool {
        self.params.bypass
    }

    #[inline]
    fn param_ramp_samples(&self) -> u32 {
        ((f64::from(self.sample_rate_hz) * PARAM_SMOOTH_SECONDS).round() as u32).max(1)
    }

    #[inline]
    fn recompute_smoothing_steps(&mut self) {
        let ramp_samples = (f64::from(self.sample_rate_hz) * BYPASS_XFADE_SECONDS).max(1.0);
        self.wet_step = 1.0 / ramp_samples;
    }

    #[inline]
    fn update_filter_targets(&mut self, ramp_samples: u32) {
        let left_n = self.params.band_count_left.min(MAX_EQ_BANDS);
        let right_n = self.params.band_count_right.min(MAX_EQ_BANDS);
        let rate = self.sample_rate_hz;

        let max_left = self.active_bands_left.max(left_n);
        for i in 0..max_left {
            let target = if i < left_n {
                let b = self.params.bands_left[i];
                BiquadCoeffs::design(
                    b.filter_type,
                    b.enabled,
                    b.frequency_hz,
                    b.gain_db,
                    b.q,
                    rate,
                )
            } else {
                BiquadCoeffs::IDENTITY
            };
            self.filters_left[i].set_target(target, ramp_samples);
        }
        self.active_bands_left = max_left;

        let max_right = self.active_bands_right.max(right_n);
        for i in 0..max_right {
            let target = if i < right_n {
                let b = self.params.bands_right[i];
                BiquadCoeffs::design(
                    b.filter_type,
                    b.enabled,
                    b.frequency_hz,
                    b.gain_db,
                    b.q,
                    rate,
                )
            } else {
                BiquadCoeffs::IDENTITY
            };
            self.filters_right[i].set_target(target, ramp_samples);
        }
        self.active_bands_right = max_right;
    }

    /// Processes a stereo audio quantum in real time.
    ///
    /// Guarantees:
    /// - Zero heap allocations or deallocations
    /// - Zero blocking locks or I/O
    /// - Zero panics even if slice lengths differ
    #[inline]
    pub fn process_stereo(
        &mut self,
        in_left: &[f32],
        in_right: &[f32],
        out_left: &mut [f32],
        out_right: &mut [f32],
        telemetry: Option<&RtTelemetry>,
    ) {
        self.process_stereo_with_tap(in_left, in_right, out_left, out_right, telemetry, None);
    }

    #[inline]
    pub fn process_stereo_with_tap(
        &mut self,
        in_left: &[f32],
        in_right: &[f32],
        out_left: &mut [f32],
        out_right: &mut [f32],
        telemetry: Option<&RtTelemetry>,
        spectrum_tap: Option<&SpectrumTap>,
    ) {
        let n = in_left
            .len()
            .min(in_right.len())
            .min(out_left.len())
            .min(out_right.len());

        if n == 0 {
            return;
        }

        let mut in_peak_l = 0.0_f32;
        let mut in_peak_r = 0.0_f32;
        let mut out_peak_l = 0.0_f32;
        let mut out_peak_r = 0.0_f32;
        let mut clipped_in_block = 0_u64;
        let mut non_finite_in_block = 0_u64;

        let limiter_on = self.params.limiter_enabled;
        let limiter_ceiling = self.params.limiter_ceiling_linear;
        let active_l = self.active_bands_left;
        let active_r = self.active_bands_right;

        let tap_active = spectrum_tap.is_some_and(SpectrumTap::is_enabled);
        let any_left_active = self.filters_left[..active_l]
            .iter()
            .any(|b| !b.is_transparent());
        let any_right_active = self.filters_right[..active_r]
            .iter()
            .any(|b| !b.is_transparent());
        let any_filter_active = any_left_active || any_right_active;

        for i in 0..n {
            let (dry_l, nf_l) = sanitize_f32(in_left[i]);
            let (dry_r, nf_r) = sanitize_f32(in_right[i]);
            if nf_l {
                non_finite_in_block += 1;
            }
            if nf_r {
                non_finite_in_block += 1;
            }

            let abs_in_l = dry_l.abs();
            let abs_in_r = dry_r.abs();
            if abs_in_l > in_peak_l {
                in_peak_l = abs_in_l;
            }
            if abs_in_r > in_peak_r {
                in_peak_r = abs_in_r;
            }

            // Advance click-free bypass ramp.
            if (self.wet_mix - self.wet_target).abs() <= self.wet_step {
                self.wet_mix = self.wet_target;
            } else if self.wet_mix < self.wet_target {
                self.wet_mix += self.wet_step;
            } else {
                self.wet_mix -= self.wet_step;
            }

            // Advance smooth preamp gain ramp.
            if self.preamp_remaining_steps > 0 {
                self.preamp_remaining_steps -= 1;
                if self.preamp_remaining_steps == 0 {
                    self.preamp_current = self.preamp_target;
                } else {
                    self.preamp_current += self.preamp_step;
                }
            }

            let dry_l64 = f64::from(dry_l);
            let dry_r64 = f64::from(dry_r);

            // Process wet EQ path (skipped completely when steady-state bypassed).
            let (mut out_l64, mut out_r64) = if self.wet_mix <= 0.0 && self.wet_target <= 0.0 {
                (dry_l64, dry_r64)
            } else {
                let mut wet_l = dry_l64 * self.preamp_current;
                let mut wet_r = dry_r64 * self.preamp_current;

                if any_filter_active {
                    let shared_len = active_l.min(active_r);
                    for b in 0..shared_len {
                        wet_l = self.filters_left[b].process_sample(wet_l);
                        wet_r = self.filters_right[b].process_sample(wet_r);
                    }
                    for biquad in &mut self.filters_left[shared_len..active_l] {
                        wet_l = biquad.process_sample(wet_l);
                    }
                    for biquad in &mut self.filters_right[shared_len..active_r] {
                        wet_r = biquad.process_sample(wet_r);
                    }
                }

                if limiter_on {
                    let (lim_l, lim_r) =
                        self.limiter
                            .process_stereo_sample(wet_l, wet_r, limiter_ceiling);
                    wet_l = lim_l;
                    wet_r = lim_r;
                }

                if (self.wet_mix - 1.0).abs() < 1.0e-12 {
                    (wet_l, wet_r)
                } else {
                    let dry_mix = 1.0 - self.wet_mix;
                    (
                        dry_l64 * dry_mix + wet_l * self.wet_mix,
                        dry_r64 * dry_mix + wet_r * self.wet_mix,
                    )
                }
            };

            // Keep f64 values bounded before casting to f32.
            if !out_l64.is_finite() {
                out_l64 = 0.0;
                non_finite_in_block += 1;
            }
            if !out_r64.is_finite() {
                out_r64 = 0.0;
                non_finite_in_block += 1;
            }

            let (final_l, nf_out_l) = sanitize_f32(out_l64 as f32);
            let (final_r, nf_out_r) = sanitize_f32(out_r64 as f32);
            if nf_out_l {
                non_finite_in_block += 1;
            }
            if nf_out_r {
                non_finite_in_block += 1;
            }

            out_left[i] = final_l;
            out_right[i] = final_r;

            if tap_active {
                let pos = self.tap_write_pos;
                self.tap_in_ring[pos] = 0.5 * (dry_l + dry_r);
                self.tap_out_ring[pos] = 0.5 * (final_l + final_r);
                self.tap_write_pos = (pos + 1) % SPECTRUM_MAX_FFT_SIZE;
            }

            let abs_out_l = final_l.abs();
            let abs_out_r = final_r.abs();
            if abs_out_l > out_peak_l {
                out_peak_l = abs_out_l;
            }
            if abs_out_r > out_peak_r {
                out_peak_r = abs_out_r;
            }
            if abs_out_l >= CLIP_THRESHOLD {
                clipped_in_block += 1;
            }
            if abs_out_r >= CLIP_THRESHOLD {
                clipped_in_block += 1;
            }
        }

        // Trim trailing transparent bands once ramp completes.
        while self.active_bands_left > self.params.band_count_left
            && self.filters_left[self.active_bands_left - 1].is_transparent()
        {
            self.active_bands_left -= 1;
        }
        while self.active_bands_right > self.params.band_count_right
            && self.filters_right[self.active_bands_right - 1].is_transparent()
        {
            self.active_bands_right -= 1;
        }

        if tap_active {
            if let Some(tap) = spectrum_tap {
                tap.publish_input_ring(&self.tap_in_ring, self.tap_write_pos);
                tap.publish_output_ring(&self.tap_out_ring, self.tap_write_pos);
            }
        }

        if let Some(t) = telemetry {
            t.record_block_metrics(BlockMetrics {
                in_peak_l,
                in_peak_r,
                out_peak_l,
                out_peak_r,
                clipped_in_block,
                non_finite_in_block,
                sample_rate_hz: self.sample_rate_hz,
                quantum_frames: u32::try_from(n).unwrap_or(u32::MAX),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_flat_12_band_preserves_stereo_signal_within_tolerance() {
        let mut engine = DspEngine::new(48_000);
        let cfg = EqConfig::flat_12_band();
        engine.apply_params(DspParams::from_eq_config(&cfg, 48_000));
        engine.snap_smoothing();
        let telemetry = RtTelemetry::new(48_000);

        let n = 1024;
        let in_l: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * 0.5)
            .collect();
        let in_r: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48_000.0).sin() * 0.25)
            .collect();
        let mut out_l = vec![0.0_f32; n];
        let mut out_r = vec![0.0_f32; n];

        engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, Some(&telemetry));

        for i in 0..n {
            assert!((out_l[i] - in_l[i]).abs() <= 1e-6);
            assert!((out_r[i] - in_r[i]).abs() <= 1e-6);
        }

        let snap = telemetry.take_meters_snapshot();
        assert!((snap.input_peak_left - 0.5).abs() < 0.01);
        assert!((snap.input_peak_right - 0.25).abs() < 0.01);
        assert!(!snap.output_clipping);
    }

    #[test]
    fn bypass_crossfade_transitions_smoothly_and_detects_clipping() {
        let mut engine = DspEngine::new(48_000);
        let telemetry = RtTelemetry::new(48_000);

        let mut cfg = EqConfig::flat_12_band();
        cfg.bypass = true;
        engine.apply_params(DspParams::from_eq_config(&cfg, 48_000));
        let in_l = vec![1.2_f32; 512];
        let in_r = vec![f32::NAN; 512];
        let mut out_l = vec![0.0_f32; 512];
        let mut out_r = vec![0.0_f32; 512];

        engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, Some(&telemetry));
        assert!(out_r.iter().all(|&s| s == 0.0));

        let snap = telemetry.take_meters_snapshot();
        assert!(snap.output_clipping);
        assert_eq!(snap.clipped_samples, 512);
        assert_eq!(telemetry.non_finite_samples(), 512);
        assert_eq!(engine.wet_mix, 0.0);
    }
}
