//! Reproducible release-mode DSP and spectrum analyzer microbenchmark suite.
//!
//! Run with: `cargo bench -p tunes-dsp --offline`

use std::hint::black_box;
use std::time::Instant;

use tunes_common::constants::STANDARD_12_BAND_FREQS_HZ;
use tunes_common::eq::{EqBand, EqConfig, FilterType, DEFAULT_GRAPHIC_Q};
use tunes_common::ipc::SpectrumSource;
use tunes_dsp::{DspEngine, DspParams, RtTelemetry, SpectrumAnalyzer, SpectrumTap};

fn make_audio_buffers(frames: usize, sample_rate: u32) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
    let mut in_l = vec![0.0_f32; frames];
    let mut in_r = vec![0.0_f32; frames];
    for i in 0..frames {
        let t = (i as f32) / (sample_rate as f32);
        in_l[i] = 0.25 * (2.0 * std::f32::consts::PI * 120.0 * t).sin()
            + 0.20 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin()
            + 0.15 * (2.0 * std::f32::consts::PI * 8_000.0 * t).sin();
        in_r[i] = 0.25 * (2.0 * std::f32::consts::PI * 80.0 * t).sin()
            + 0.20 * (2.0 * std::f32::consts::PI * 2_500.0 * t).sin()
            + 0.15 * (2.0 * std::f32::consts::PI * 12_000.0 * t).sin();
    }
    (in_l, in_r, vec![0.0_f32; frames], vec![0.0_f32; frames])
}

fn make_12_band_active_eq() -> EqConfig {
    let gains = [
        1.0, 2.5, 1.5, -1.5, -2.0, -0.5, 0.5, 1.0, 1.5, 1.5, 1.5, 1.0,
    ];
    let bands: Vec<EqBand> = STANDARD_12_BAND_FREQS_HZ
        .iter()
        .zip(gains.iter())
        .map(|(&f, &g)| EqBand::peaking(f, g, DEFAULT_GRAPHIC_Q))
        .collect();
    EqConfig {
        bypass: false,
        preamp_db: -2.6,
        auto_headroom: false,
        limiter_enabled: false,
        limiter_ceiling_db: -0.3,
        extended_gain_range: false,
        channel_linked: true,
        bands_left: bands.clone(),
        bands_right: bands,
    }
}

fn make_32_band_split_eq() -> EqConfig {
    let mut left = Vec::with_capacity(32);
    let mut right = Vec::with_capacity(32);
    for i in 0..32 {
        let freq = 25.0 * (18_000.0_f64 / 25.0).powf((i as f64) / 31.0);
        let gain_l = if i % 2 == 0 { 2.5 } else { -1.8 };
        let gain_r = if i % 2 == 0 { -1.5 } else { 2.2 };
        let ft = match i {
            0 => FilterType::LowShelf,
            31 => FilterType::HighShelf,
            _ => FilterType::Peaking,
        };
        left.push(EqBand {
            enabled: true,
            filter_type: ft,
            frequency_hz: freq,
            gain_db: gain_l,
            q: 1.8,
        });
        right.push(EqBand {
            enabled: true,
            filter_type: ft,
            frequency_hz: freq,
            gain_db: gain_r,
            q: 2.1,
        });
    }
    EqConfig {
        bypass: false,
        preamp_db: -4.0,
        auto_headroom: false,
        limiter_enabled: true,
        limiter_ceiling_db: -0.3,
        extended_gain_range: false,
        channel_linked: false,
        bands_left: left,
        bands_right: right,
    }
}

fn bench_dsp_case(
    name: &str,
    sample_rate: u32,
    frames: usize,
    cfg: &EqConfig,
    tap_enabled: bool,
    iterations: usize,
) {
    let mut engine = DspEngine::new(sample_rate);
    engine.apply_params(DspParams::from_eq_config(cfg, sample_rate));
    engine.snap_smoothing();

    let telemetry = RtTelemetry::new(sample_rate);
    let tap = SpectrumTap::new();
    tap.set_enabled(tap_enabled);
    let (in_l, in_r, mut out_l, mut out_r) = make_audio_buffers(frames, sample_rate);

    // Warmup
    for _ in 0..500 {
        engine.process_stereo_with_tap(
            &in_l,
            &in_r,
            &mut out_l,
            &mut out_r,
            Some(&telemetry),
            Some(&tap),
        );
    }

    let start = Instant::now();
    for _ in 0..iterations {
        engine.process_stereo_with_tap(
            black_box(&in_l),
            black_box(&in_r),
            black_box(&mut out_l),
            black_box(&mut out_r),
            Some(&telemetry),
            Some(&tap),
        );
    }
    let elapsed = start.elapsed();
    let us_per_block = (elapsed.as_secs_f64() * 1_000_000.0) / (iterations as f64);
    let budget_us = (frames as f64 / f64::from(sample_rate)) * 1_000_000.0;
    let rt_cpu_pct = (us_per_block / budget_us) * 100.0;
    let ns_per_frame = (us_per_block * 1_000.0) / (frames as f64);

    println!(
        "{name:<48} | {us_per_block:7.2} us/blk | {ns_per_frame:6.1} ns/frame | {rt_cpu_pct:5.2}% RT budget ({budget_us:.0} us)"
    );
}

fn bench_spectrum_fft(fft_size: usize, iterations: usize) {
    let tap = SpectrumTap::new();
    tap.set_enabled(true);
    let mut ring = [0.0_f32; 4096];
    for (i, sample) in ring.iter_mut().enumerate() {
        *sample = 0.4 * (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48_000.0).sin();
    }

    let mut analyzer = SpectrumAnalyzer::new(fft_size);
    for i in 0..50 {
        tap.publish_output_ring(&ring, (i * 256) % 4096);
        let _ =
            black_box(analyzer.analyze_from_tap(&tap, SpectrumSource::Output, 48_000, fft_size));
    }

    let start = Instant::now();
    for i in 0..iterations {
        tap.publish_output_ring(&ring, (i * 256) % 4096);
        let _ =
            black_box(analyzer.analyze_from_tap(&tap, SpectrumSource::Output, 48_000, fft_size));
    }
    let elapsed = start.elapsed();
    let us_per_fft = (elapsed.as_secs_f64() * 1_000_000.0) / (iterations as f64);
    let cpu_30fps_pct = (us_per_fft * 30.0) / 10_000.0;
    println!(
        "Spectrum FFT ({fft_size:4}-pt, fresh tap+FFT)          | {us_per_fft:7.2} us/fft | ~{cpu_30fps_pct:4.2}% CPU @ 30 FPS"
    );
}

fn main() {
    println!("=== tunesEQ DSP Microbenchmarks (release) ===");
    let flat = EqConfig::flat_12_band();
    let mut bypassed = make_12_band_active_eq();
    bypassed.bypass = true;
    let eq12 = make_12_band_active_eq();
    let mut eq12_lim = eq12.clone();
    eq12_lim.limiter_enabled = true;
    let eq32 = make_32_band_split_eq();

    bench_dsp_case(
        "Bypassed (steady-state, 48kHz, 256f)",
        48_000,
        256,
        &bypassed,
        false,
        20_000,
    );
    bench_dsp_case(
        "Flat 12-band (48kHz, 256f, tap off)",
        48_000,
        256,
        &flat,
        false,
        20_000,
    );
    bench_dsp_case(
        "Active 12-band (48kHz, 128f, tap off)",
        48_000,
        128,
        &eq12,
        false,
        20_000,
    );
    bench_dsp_case(
        "Active 12-band (48kHz, 256f, tap off)",
        48_000,
        256,
        &eq12,
        false,
        20_000,
    );
    bench_dsp_case(
        "Active 12-band (48kHz, 256f, tap ON)",
        48_000,
        256,
        &eq12,
        true,
        20_000,
    );
    bench_dsp_case(
        "Active 12-band + Limiter (48kHz, 256f)",
        48_000,
        256,
        &eq12_lim,
        false,
        20_000,
    );
    bench_dsp_case(
        "Active 32-band Split L/R + Lim (48kHz, 256f)",
        48_000,
        256,
        &eq32,
        false,
        10_000,
    );
    bench_dsp_case(
        "Active 12-band (192kHz, 256f, tap off)",
        192_000,
        256,
        &eq12,
        false,
        20_000,
    );
    bench_dsp_case(
        "Active 32-band Split L/R + Lim (192kHz, 256f)",
        192_000,
        256,
        &eq32,
        false,
        10_000,
    );

    println!();
    bench_spectrum_fft(1024, 2_000);
    bench_spectrum_fft(2048, 2_000);
    bench_spectrum_fft(4096, 2_000);
}
