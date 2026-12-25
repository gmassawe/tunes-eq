//! Combined-response headroom estimation accounting for overlapping EQ bands.

use tunes_common::eq::{EqBand, EqConfig};

use crate::biquad::BiquadCoeffs;

const EVALUATION_POINTS: usize = 512;
const MIN_EVAL_FREQ_HZ: f64 = 20.0;
const MAX_EVAL_FREQ_HZ: f64 = 20_000.0;

/// Evaluates the maximum positive frequency-response boost (in dB) of a single channel's
/// cascaded bands across a dense logarithmic grid, accounting for overlapping filters.
pub fn max_channel_boost_db(bands: &[EqBand], sample_rate_hz: u32) -> f64 {
    if bands.is_empty() || sample_rate_hz == 0 {
        return 0.0;
    }

    let coeffs: Vec<BiquadCoeffs> = bands
        .iter()
        .filter(|b| b.enabled)
        .map(|b| {
            BiquadCoeffs::design(
                b.filter_type,
                b.enabled,
                b.frequency_hz,
                b.gain_db,
                b.q,
                sample_rate_hz,
            )
        })
        .filter(|c| !c.is_identity())
        .collect();

    if coeffs.is_empty() {
        return 0.0;
    }

    let max_freq = (f64::from(sample_rate_hz) * 0.48).min(MAX_EVAL_FREQ_HZ);
    if max_freq <= MIN_EVAL_FREQ_HZ {
        return 0.0;
    }

    let log_min = MIN_EVAL_FREQ_HZ.ln();
    let log_max = max_freq.ln();
    let mut max_mag_sq = 1.0_f64;

    for i in 0..EVALUATION_POINTS {
        let t = (i as f64) / ((EVALUATION_POINTS - 1) as f64);
        let freq = (log_min + t * (log_max - log_min)).exp();

        let mut total_sq = 1.0_f64;
        for c in &coeffs {
            total_sq *= c.magnitude_squared(freq, sample_rate_hz);
        }
        if total_sq > max_mag_sq {
            max_mag_sq = total_sq;
        }
    }

    // Also evaluate exact center frequencies of every enabled band so narrow high-Q peaks
    // cannot slip between logarithmic grid points.
    for band in bands.iter().filter(|b| b.enabled) {
        let freq = band.frequency_hz.clamp(MIN_EVAL_FREQ_HZ, max_freq);
        let mut total_sq = 1.0_f64;
        for c in &coeffs {
            total_sq *= c.magnitude_squared(freq, sample_rate_hz);
        }
        if total_sq > max_mag_sq {
            max_mag_sq = total_sq;
        }
    }

    if max_mag_sq <= 1.0 {
        0.0
    } else {
        10.0 * max_mag_sq.log10()
    }
}

/// Computes recommended negative preamp compensation (in dB, `<= 0.0`) based on the
/// combined frequency response of both left and right channels.
///
/// Note: Frequency-domain headroom compensation reduces clipping risk across broadband
/// signals, but phase-aligned transients can still exceed 0 dBFS; users requiring strict
/// peak protection should also enable the optional output limiter.
pub fn recommended_headroom_db(config: &EqConfig, sample_rate_hz: u32) -> f64 {
    let left_boost = max_channel_boost_db(&config.bands_left, sample_rate_hz);
    let right_boost = if config.channel_linked {
        left_boost
    } else {
        max_channel_boost_db(&config.bands_right, sample_rate_hz)
    };
    let worst_boost = left_boost.max(right_boost);
    if worst_boost <= 1.0e-4 {
        0.0
    } else {
        -worst_boost
    }
}

/// Evaluates the full logarithmic EQ frequency response curve `(freq_hz, gain_db)` for UI plotting.
pub fn evaluate_curve(
    bands: &[EqBand],
    preamp_db: f64,
    sample_rate_hz: u32,
    num_points: usize,
) -> Vec<(f64, f64)> {
    let n = num_points.max(2);
    let coeffs: Vec<BiquadCoeffs> = bands
        .iter()
        .map(|b| {
            BiquadCoeffs::design(
                b.filter_type,
                b.enabled,
                b.frequency_hz,
                b.gain_db,
                b.q,
                sample_rate_hz,
            )
        })
        .collect();

    let max_freq = (f64::from(sample_rate_hz) * 0.48).min(MAX_EVAL_FREQ_HZ);
    let log_min = MIN_EVAL_FREQ_HZ.ln();
    let log_max = max_freq.max(MIN_EVAL_FREQ_HZ + 1.0).ln();

    (0..n)
        .map(|i| {
            let t = (i as f64) / ((n - 1) as f64);
            let freq = (log_min + t * (log_max - log_min)).exp();
            let db = crate::biquad::combined_response_db(&coeffs, preamp_db, freq, sample_rate_hz);
            (freq, db)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_eq_recommends_zero_headroom() {
        let cfg = EqConfig::flat_12_band();
        assert_eq!(recommended_headroom_db(&cfg, 48_000), 0.0);
    }

    #[test]
    fn overlapping_boosted_bands_require_more_headroom_than_single_band_max() {
        let mut cfg = EqConfig::flat_12_band();
        // Boost three adjacent bass bands by +6.0 dB each; their overlapping skirts sum > +6 dB.
        cfg.bands_left[0].gain_db = 6.0;
        cfg.bands_left[1].gain_db = 6.0;
        cfg.bands_left[2].gain_db = 6.0;

        let headroom = recommended_headroom_db(&cfg, 48_000);
        assert!(
            headroom < -6.5,
            "expected overlapping bands headroom < -6.5 dB, got {headroom:.2} dB"
        );
    }
}
