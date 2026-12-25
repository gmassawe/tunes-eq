//! Phase 8 stress suite: 1,000 rapid factory preset switches, 1,000 rapid bypass toggles,
//! and 600 sample-rate transitions verifying numerical stability and bounded response.

use std::time::Instant;

use tunes_common::constants::SUPPORTED_SAMPLE_RATES;
use tunes_config::factory_presets;
use tunes_dsp::{DspEngine, DspParams, RtTelemetry};

#[test]
fn stress_1000_rapid_preset_switches_and_bypass_toggles_stay_stable() {
    let presets = factory_presets();
    assert_eq!(presets.len(), 32);

    let mut engine = DspEngine::new(48_000);
    let telemetry = RtTelemetry::new(48_000);
    let frames = 256;
    let in_l: Vec<f32> = (0..frames)
        .map(|i| 0.35 * (2.0 * std::f32::consts::PI * 220.0 * (i as f32) / 48_000.0).sin())
        .collect();
    let in_r: Vec<f32> = (0..frames)
        .map(|i| 0.35 * (2.0 * std::f32::consts::PI * 880.0 * (i as f32) / 48_000.0).sin())
        .collect();
    let mut out_l = vec![0.0_f32; frames];
    let mut out_r = vec![0.0_f32; frames];

    // 1. 1,000 rapid preset switches across all 32 factory presets (including KRK, Yamaha, Mackie, Bose).
    let start_presets = Instant::now();
    for i in 0..1_000 {
        let preset = &presets[i % presets.len()];
        let params = DspParams::from_eq_config(&preset.eq, 48_000);
        engine.apply_params(params);
        engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, Some(&telemetry));
        assert!(out_l.iter().all(|s| s.is_finite() && s.abs() <= 4.0));
        assert!(out_r.iter().all(|s| s.is_finite() && s.abs() <= 4.0));
    }
    let elapsed_presets = start_presets.elapsed();
    assert!(
        elapsed_presets.as_secs_f64() < 10.0,
        "1000 preset switches took unexpectedly long: {elapsed_presets:?}"
    );

    // 2. 1,000 rapid bypass toggles interleaved with audio blocks.
    let mut active_eq = presets[1].eq.clone();
    for i in 0..1_000 {
        active_eq.bypass = i % 2 == 0;
        let params = DspParams::from_eq_config(&active_eq, 48_000);
        engine.apply_params(params);
        engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, Some(&telemetry));
        assert!(out_l.iter().all(|s| s.is_finite() && s.abs() <= 4.0));
        assert!(out_r.iter().all(|s| s.is_finite() && s.abs() <= 4.0));
    }

    // 3. 600 rapid sample-rate transitions across all supported rates.
    for i in 0..600 {
        let rate = SUPPORTED_SAMPLE_RATES[i % SUPPORTED_SAMPLE_RATES.len()];
        engine.set_sample_rate(rate);
        engine.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r, Some(&telemetry));
        assert!(out_l.iter().all(|s| s.is_finite() && s.abs() <= 4.0));
        assert!(out_r.iter().all(|s| s.is_finite() && s.abs() <= 4.0));
    }

    assert_eq!(telemetry.non_finite_samples(), 0);
}
