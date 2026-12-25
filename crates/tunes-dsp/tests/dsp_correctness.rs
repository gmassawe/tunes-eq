//! Deterministic DSP correctness, numerical reference, and rapid-automation stress tests.

use std::f64::consts::PI;

use tunes_common::constants::{STANDARD_12_BAND_FREQS_HZ, SUPPORTED_SAMPLE_RATES};
use tunes_common::eq::{EqBand, EqConfig, FilterType};
use tunes_dsp::{
    combined_response_db, recommended_headroom_db, BiquadCoeffs, DspEngine, DspParams, RtTelemetry,
};

/// Measures steady-state RMS gain (in dB) of `engine` for a sine wave at `freq_hz`.
fn measure_sine_gain_db(engine: &mut DspEngine, freq_hz: f64, sample_rate: u32) -> (f64, f64) {
    let settle_samples = (sample_rate as usize / 2).max(24_000);
    let measure_samples = (sample_rate as usize / 4).max(12_000);
    let total = settle_samples + measure_samples;

    let mut in_l = Vec::with_capacity(total);
    let mut in_r = Vec::with_capacity(total);
    let amp = 0.25_f64;
    for i in 0..total {
        let s = (2.0 * PI * freq_hz * (i as f64) / f64::from(sample_rate)).sin() * amp;
        in_l.push(s as f32);
        in_r.push(s as f32);
    }

    let mut out_l = vec![0.0_f32; total];
    let mut out_r = vec![0.0_f32; total];
    engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, None);

    let in_rms = rms(&in_l[settle_samples..]);
    let out_l_rms = rms(&out_l[settle_samples..]);
    let out_r_rms = rms(&out_r[settle_samples..]);

    let gain_l_db = 20.0 * (out_l_rms / in_rms).log10();
    let gain_r_db = 20.0 * (out_r_rms / in_rms).log10();
    (gain_l_db, gain_r_db)
}

fn rms(samples: &[f32]) -> f64 {
    let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / (samples.len() as f64)).sqrt()
}

#[test]
fn silence_produces_strictly_zero_output_with_no_dc_offset() {
    let mut cfg = EqConfig::flat_12_band();
    cfg.bands_left[0].gain_db = 12.0;
    cfg.bands_left[5].gain_db = -9.0;
    cfg.preamp_db = 3.0;

    let mut engine = DspEngine::new(48_000);
    engine.apply_params(DspParams::from_eq_config(&cfg, 48_000));
    engine.snap_smoothing();

    let silence = vec![0.0_f32; 4096];
    let mut out_l = vec![1.0_f32; 4096];
    let mut out_r = vec![1.0_f32; 4096];
    engine.process_stereo(&silence, &silence, &mut out_l, &mut out_r, None);

    assert!(out_l.iter().all(|&s| s == 0.0));
    assert!(out_r.iter().all(|&s| s == 0.0));
}

#[test]
fn all_12_standard_bands_match_target_gain_within_0_05_db() {
    let sample_rate = 48_000;
    for (idx, &freq) in STANDARD_12_BAND_FREQS_HZ.iter().enumerate() {
        for &target_gain_db in &[-12.0, -6.0, 6.0, 12.0] {
            let mut cfg = EqConfig::flat_12_band();
            cfg.bands_left[idx].gain_db = target_gain_db;

            let mut engine = DspEngine::new(sample_rate);
            engine.apply_params(DspParams::from_eq_config(&cfg, sample_rate));
            engine.snap_smoothing();

            let (measured_l, measured_r) = measure_sine_gain_db(&mut engine, freq, sample_rate);
            assert!(
                (measured_l - target_gain_db).abs() <= 0.05,
                "band {idx} ({freq} Hz) left gain mismatch: measured {measured_l:.4} dB vs {target_gain_db:.2} dB"
            );
            assert!(
                (measured_r - target_gain_db).abs() <= 0.05,
                "band {idx} ({freq} Hz) right gain mismatch: measured {measured_r:.4} dB vs {target_gain_db:.2} dB"
            );
        }
    }
}

#[test]
fn impulse_response_dft_matches_analytical_transfer_function() {
    let sample_rate = 48_000;
    let mut cfg = EqConfig::flat_12_band();
    cfg.preamp_db = -2.5;
    cfg.bands_left[1] = EqBand {
        enabled: true,
        filter_type: FilterType::LowShelf,
        frequency_hz: 120.0,
        gain_db: 5.0,
        q: 0.707,
    };
    cfg.bands_left[5] = EqBand::peaking(1_000.0, -4.0, 2.0);
    cfg.bands_left[8] = EqBand {
        enabled: true,
        filter_type: FilterType::HighShelf,
        frequency_hz: 6_000.0,
        gain_db: 3.5,
        q: 0.707,
    };

    let mut engine = DspEngine::new(sample_rate);
    engine.apply_params(DspParams::from_eq_config(&cfg, sample_rate));
    engine.snap_smoothing();

    let n = 8192;
    let mut impulse = vec![0.0_f32; n];
    impulse[0] = 1.0;
    let mut out_l = vec![0.0_f32; n];
    let mut out_r = vec![0.0_f32; n];
    engine.process_stereo(&impulse, &impulse, &mut out_l, &mut out_r, None);

    let coeffs: Vec<BiquadCoeffs> = cfg
        .bands_left
        .iter()
        .map(|b| {
            BiquadCoeffs::design(
                b.filter_type,
                b.enabled,
                b.frequency_hz,
                b.gain_db,
                b.q,
                sample_rate,
            )
        })
        .collect();

    // Direct DFT evaluation at probe frequencies compared against independent analytical H(e^{jw}).
    for &probe_hz in &[80.0, 250.0, 1_000.0, 3_000.0, 8_000.0, 14_000.0] {
        let omega = 2.0 * PI * probe_hz / f64::from(sample_rate);
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for (k, &h_k) in out_l.iter().enumerate() {
            let angle = omega * (k as f64);
            re += f64::from(h_k) * angle.cos();
            im -= f64::from(h_k) * angle.sin();
        }
        let dft_db = 10.0 * (re * re + im * im).log10();
        let ref_db = combined_response_db(&coeffs, cfg.preamp_db, probe_hz, sample_rate);
        assert!(
            (dft_db - ref_db).abs() <= 0.05,
            "DFT vs analytical mismatch at {probe_hz} Hz: dft={dft_db:.4} dB vs ref={ref_db:.4} dB"
        );
    }
}

#[test]
fn stereo_channels_remain_isolated_with_independent_lr_eq() {
    let sample_rate = 48_000;
    let mut cfg = EqConfig::flat_12_band();
    cfg.channel_linked = false;
    cfg.bands_left[6].gain_db = 10.0; // +10 dB at 1 kHz on Left only
    cfg.bands_right[6].gain_db = -10.0; // -10 dB at 1 kHz on Right only

    let mut engine = DspEngine::new(sample_rate);
    engine.apply_params(DspParams::from_eq_config(&cfg, sample_rate));
    engine.snap_smoothing();

    // Drive left with 1 kHz sine, right with silence -> right must stay strictly zero (< -140 dB crosstalk).
    let n = 4096;
    let in_l: Vec<f32> = (0..n)
        .map(|i| (2.0 * PI * 1_000.0 * (i as f64) / f64::from(sample_rate)).sin() as f32 * 0.25)
        .collect();
    let in_r = vec![0.0_f32; n];
    let mut out_l = vec![0.0_f32; n];
    let mut out_r = vec![0.0_f32; n];

    engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, None);
    let max_crosstalk = out_r.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert_eq!(
        max_crosstalk, 0.0,
        "stereo crosstalk detected: {max_crosstalk}"
    );

    // Now drive both channels equally and confirm +10 dB left vs -10 dB right.
    let (gain_l, gain_r) = measure_sine_gain_db(&mut engine, 1_000.0, sample_rate);
    assert!((gain_l - 10.0).abs() <= 0.05, "left gain {gain_l:.3}");
    assert!((gain_r + 10.0).abs() <= 0.05, "right gain {gain_r:.3}");
}

#[test]
fn all_filter_types_and_supported_sample_rates_match_reference() {
    let cases = [
        (FilterType::LowPass, 2_000.0, 0.0, 0.707, 200.0),
        (FilterType::HighPass, 2_000.0, 0.0, 0.707, 8_000.0),
        (FilterType::BandPass, 1_000.0, 0.0, 2.0, 1_000.0),
        (FilterType::Notch, 1_000.0, 0.0, 4.0, 250.0),
        (FilterType::LowShelf, 200.0, 6.0, 0.707, 50.0),
        (FilterType::HighShelf, 4_000.0, -6.0, 0.707, 12_000.0),
    ];

    for &rate in &SUPPORTED_SAMPLE_RATES {
        for &(ft, fc, gain, q, probe) in &cases {
            let mut cfg = EqConfig::flat_12_band();
            cfg.bands_left = vec![EqBand {
                enabled: true,
                filter_type: ft,
                frequency_hz: fc,
                gain_db: gain,
                q,
            }];
            let coeffs = BiquadCoeffs::design(ft, true, fc, gain, q, rate);
            let expected_db = combined_response_db(&[coeffs], 0.0, probe, rate);

            let mut engine = DspEngine::new(rate);
            engine.apply_params(DspParams::from_eq_config(&cfg, rate));
            engine.snap_smoothing();

            let (measured_l, _) = measure_sine_gain_db(&mut engine, probe, rate);
            assert!(
                (measured_l - expected_db).abs() <= 0.08,
                "{ft:?} @ {rate} Hz probe {probe} Hz: measured {measured_l:.3} dB vs {expected_db:.3} dB"
            );
        }
    }
}

#[test]
fn auto_headroom_and_optional_limiter_prevent_near_full_scale_clipping() {
    let sample_rate = 48_000;
    let mut cfg = EqConfig::flat_12_band();
    cfg.bands_left[0].gain_db = 9.0;
    cfg.bands_left[1].gain_db = 9.0;
    cfg.bands_left[2].gain_db = 9.0;
    cfg.auto_headroom = true;
    cfg.limiter_enabled = true;
    cfg.limiter_ceiling_db = -0.3;

    let rec = recommended_headroom_db(&cfg, sample_rate);
    assert!(
        rec < -9.5,
        "expected combined headroom < -9.5 dB, got {rec}"
    );

    let mut engine = DspEngine::new(sample_rate);
    engine.apply_params(DspParams::from_eq_config(&cfg, sample_rate));
    engine.snap_smoothing();
    let telemetry = RtTelemetry::new(sample_rate);

    // Near-full-scale (-0.1 dBFS) multitone + deterministic pseudo-white noise.
    let n = 8192;
    let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
    let mut in_l = Vec::with_capacity(n);
    let mut in_r = Vec::with_capacity(n);
    for i in 0..n {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let noise = ((seed >> 33) as f64 / (u32::MAX as f64) * 2.0 - 1.0) * 0.25;
        let tone = (2.0 * PI * 62.0 * (i as f64) / f64::from(sample_rate)).sin() * 0.72;
        let sample = (tone + noise).clamp(-0.988, 0.988) as f32;
        in_l.push(sample);
        in_r.push(-sample);
    }

    let mut out_l = vec![0.0_f32; n];
    let mut out_r = vec![0.0_f32; n];
    engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, Some(&telemetry));

    let ceiling = 10.0_f32.powf(-0.3 / 20.0);
    for i in 0..n {
        assert!(out_l[i].is_finite() && out_r[i].is_finite());
        assert!(
            out_l[i].abs() <= ceiling + 1e-4 && out_r[i].abs() <= ceiling + 1e-4,
            "sample {i} exceeded limiter ceiling {ceiling}: L={}, R={}",
            out_l[i],
            out_r[i]
        );
    }
    let meters = telemetry.take_meters_snapshot();
    assert!(!meters.output_clipping);
}

#[test]
fn stress_10000_rapid_parameter_changes_stay_finite_and_stable() {
    let sample_rate = 48_000;
    let mut engine = DspEngine::new(sample_rate);
    let mut cfg = EqConfig::flat_12_band();
    let block_size = 64;
    let mut out_l = vec![0.0_f32; block_size];
    let mut out_r = vec![0.0_f32; block_size];

    let mut phase = 0.0_f64;
    let mut max_abs = 0.0_f32;

    for step in 0..10_000_usize {
        let band_idx = step % 12;
        let gain = (((step * 17) % 241) as f64 - 120.0) * 0.1; // -12.0 .. +12.0 dB
        cfg.bands_left[band_idx].gain_db = gain;
        cfg.bands_left[band_idx].enabled = step % 13 != 0;
        cfg.preamp_db = if step % 3 == 0 { -3.0 } else { 0.0 };
        cfg.bypass = step % 97 == 0;

        engine.apply_params(DspParams::from_eq_config(&cfg, sample_rate));

        let mut in_l = [0.0_f32; 64];
        let mut in_r = [0.0_f32; 64];
        for i in 0..block_size {
            let s = (phase.sin() * 0.2) as f32;
            in_l[i] = s;
            in_r[i] = s * 0.8;
            phase += 2.0 * PI * 440.0 / f64::from(sample_rate);
        }

        engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, None);
        for i in 0..block_size {
            assert!(
                out_l[i].is_finite() && out_r[i].is_finite(),
                "non-finite at step {step}"
            );
            max_abs = max_abs.max(out_l[i].abs()).max(out_r[i].abs());
        }
    }

    assert!(
        max_abs > 0.01 && max_abs < 8.0,
        "unexpected peak amplitude across 10,000 rapid updates: {max_abs}"
    );
}
