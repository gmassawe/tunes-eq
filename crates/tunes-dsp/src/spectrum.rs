//! Lock-free RT audio tap and non-RT RustFFT logarithmic spectrum analyzer.
//!
//! Safety guarantees:
//! - `#![forbid(unsafe_code)]` throughout
//! - Inside RT audio callbacks, `SpectrumTap::publish` performs zero allocations,
//!   zero mutexes, zero syscalls, and zero loops waiting on consumer threads.
//! - FFT calculation (`SpectrumAnalyzer`) runs exclusively outside the RT thread
//!   and only when visualization is enabled and visible.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use tunes_common::ipc::{SpectrumFrame, SpectrumSource};

pub const SPECTRUM_MAX_FFT_SIZE: usize = 4096;
pub const SPECTRUM_DEFAULT_FFT_SIZE: usize = 2048;
pub const SPECTRUM_NUM_BINS: usize = 64;
const SPECTRUM_FLOOR_DB: f32 = -90.0;

const BIT_IDX: u8 = 0b001;
const BIT_BUSY: u8 = 0b010;
const BIT_NEW: u8 = 0b100;

struct DoubleAtomicBuffer {
    control: AtomicU8,
    slots: [Box<[AtomicU32; SPECTRUM_MAX_FFT_SIZE]>; 2],
}

impl DoubleAtomicBuffer {
    fn new() -> Self {
        let mk_slot = || {
            let v: Vec<AtomicU32> = (0..SPECTRUM_MAX_FFT_SIZE)
                .map(|_| AtomicU32::new(0))
                .collect();
            let boxed: Box<[AtomicU32]> = v.into_boxed_slice();
            boxed
                .try_into()
                .unwrap_or_else(|_| unreachable!("exact length SPECTRUM_MAX_FFT_SIZE"))
        };
        Self {
            control: AtomicU8::new(0),
            slots: [mk_slot(), mk_slot()],
        }
    }

    /// Wait-free publish from RT thread copying chronological ring samples into active slot.
    #[inline]
    fn publish_ring(&self, ring: &[f32; SPECTRUM_MAX_FFT_SIZE], write_pos: usize) {
        let prev = self.control.fetch_or(BIT_BUSY, Ordering::AcqRel);
        let idx = usize::from(prev & BIT_IDX);
        let slot = &self.slots[idx];

        let tail = SPECTRUM_MAX_FFT_SIZE - write_pos;
        for (dst, &sample) in slot[..tail].iter().zip(ring[write_pos..].iter()) {
            dst.store(sample.to_bits(), Ordering::Relaxed);
        }
        for (dst, &sample) in slot[tail..].iter().zip(ring[..write_pos].iter()) {
            dst.store(sample.to_bits(), Ordering::Relaxed);
        }

        self.control.store((idx as u8) | BIT_NEW, Ordering::Release);
    }

    /// Non-blocking consumer swap. Returns `true` if fresh samples were copied into `dst`.
    /// Drops the frame cleanly if RT is mid-write (never blocks audio).
    fn read_latest(&self, dst: &mut [f32; SPECTRUM_MAX_FFT_SIZE]) -> bool {
        let mut cur = self.control.load(Ordering::Acquire);
        if (cur & BIT_NEW) == 0 {
            return false;
        }

        // Bounded CAS attempts to swap active write slot when RT is not busy (non-RT thread only).
        let mut swapped_old_idx: Option<usize> = None;
        for attempt in 0..256 {
            if (cur & BIT_BUSY) != 0 {
                if attempt % 64 == 63 {
                    std::thread::yield_now();
                } else {
                    std::hint::spin_loop();
                }
                cur = self.control.load(Ordering::Acquire);
                continue;
            }
            let old_idx = cur & BIT_IDX;
            let next_idx = old_idx ^ BIT_IDX;
            match self.control.compare_exchange_weak(
                cur,
                next_idx,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    swapped_old_idx = Some(usize::from(old_idx));
                    break;
                }
                Err(observed) => cur = observed,
            }
        }

        let Some(read_idx) = swapped_old_idx else {
            return false;
        };

        let slot = &self.slots[read_idx];
        for (out, atom) in dst.iter_mut().zip(slot.iter()) {
            *out = f32::from_bits(atom.load(Ordering::Relaxed));
        }
        true
    }
}

/// Shared lock-free tap bridging pre-EQ and post-EQ audio from the RT thread to the non-RT analyzer.
pub struct SpectrumTap {
    enabled: AtomicBool,
    input_buf: DoubleAtomicBuffer,
    output_buf: DoubleAtomicBuffer,
}

impl Default for SpectrumTap {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumTap {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            input_buf: DoubleAtomicBuffer::new(),
            output_buf: DoubleAtomicBuffer::new(),
        }
    }

    #[inline]
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn publish_input_ring(&self, ring: &[f32; SPECTRUM_MAX_FFT_SIZE], write_pos: usize) {
        self.input_buf.publish_ring(ring, write_pos);
    }

    #[inline]
    pub fn publish_output_ring(&self, ring: &[f32; SPECTRUM_MAX_FFT_SIZE], write_pos: usize) {
        self.output_buf.publish_ring(ring, write_pos);
    }

    pub fn read_latest(
        &self,
        source: SpectrumSource,
        dst: &mut [f32; SPECTRUM_MAX_FFT_SIZE],
    ) -> bool {
        match source {
            SpectrumSource::Input => self.input_buf.read_latest(dst),
            SpectrumSource::Output => self.output_buf.read_latest(dst),
        }
    }
}

/// Non-RT spectrum analyzer computing Hann-windowed RustFFT logarithmic bins with peak hold.
pub struct SpectrumAnalyzer {
    fft_size: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    buffer: Vec<Complex<f32>>,
    raw_samples: Box<[f32; SPECTRUM_MAX_FFT_SIZE]>,
    smoothed_db: Vec<f32>,
    peak_hold_db: Vec<f32>,
    peak_hold_ticks: Vec<u8>,
    last_freqs_hz: Vec<f32>,
    last_sample_rate_hz: u32,
    missed_frames: u32,
    at_floor: bool,
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new(SPECTRUM_DEFAULT_FFT_SIZE)
    }
}

impl SpectrumAnalyzer {
    pub fn new(fft_size: usize) -> Self {
        let size = sanitize_fft_size(fft_size);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(size);
        let scratch_len = fft.get_inplace_scratch_len();
        let window = build_hann_window(size);

        Self {
            fft_size: size,
            fft,
            window,
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            buffer: vec![Complex::new(0.0, 0.0); size],
            raw_samples: Box::new([0.0_f32; SPECTRUM_MAX_FFT_SIZE]),
            smoothed_db: vec![SPECTRUM_FLOOR_DB; SPECTRUM_NUM_BINS],
            peak_hold_db: vec![SPECTRUM_FLOOR_DB; SPECTRUM_NUM_BINS],
            peak_hold_ticks: vec![0; SPECTRUM_NUM_BINS],
            last_freqs_hz: build_log_freqs(48_000),
            last_sample_rate_hz: 48_000,
            missed_frames: 0,
            at_floor: true,
        }
    }

    pub fn set_fft_size(&mut self, fft_size: usize) {
        let size = sanitize_fft_size(fft_size);
        if size == self.fft_size {
            return;
        }
        let mut planner = FftPlanner::<f32>::new();
        self.fft = planner.plan_fft_forward(size);
        self.fft_size = size;
        self.window = build_hann_window(size);
        self.scratch
            .resize(self.fft.get_inplace_scratch_len(), Complex::new(0.0, 0.0));
        self.buffer.resize(size, Complex::new(0.0, 0.0));
    }

    /// Reads the latest samples from `tap` and computes a smoothed + peak-hold `SpectrumFrame`.
    /// Zero per-frame sample-buffer heap allocations.
    pub fn analyze_from_tap(
        &mut self,
        tap: &SpectrumTap,
        source: SpectrumSource,
        sample_rate_hz: u32,
        fft_size: usize,
    ) -> SpectrumFrame {
        self.set_fft_size(fft_size);
        let got_new = tap.read_latest(source, &mut self.raw_samples);
        if got_new {
            self.missed_frames = 0;
            let start = SPECTRUM_MAX_FFT_SIZE - self.fft_size;
            return self.analyze_windowed_internal(start, source, sample_rate_hz);
        }

        // Wait 3 consecutive missed polls (~100 ms) before decaying toward silence so a brief
        // RT-write overlap or inter-quantum poll never causes bars to flicker downward.
        self.missed_frames = self.missed_frames.saturating_add(1);
        if self.missed_frames >= 3 && !self.at_floor {
            let mut all_at_floor = true;
            for i in 0..SPECTRUM_NUM_BINS {
                self.smoothed_db[i] = (self.smoothed_db[i] - 2.2).max(SPECTRUM_FLOOR_DB);
                if self.peak_hold_ticks[i] > 0 {
                    self.peak_hold_ticks[i] -= 1;
                } else {
                    self.peak_hold_db[i] = (self.peak_hold_db[i] - 0.7).max(self.smoothed_db[i]);
                }
                if self.smoothed_db[i] > SPECTRUM_FLOOR_DB + 0.01
                    || self.peak_hold_db[i] > SPECTRUM_FLOOR_DB + 0.01
                {
                    all_at_floor = false;
                }
            }
            self.at_floor = all_at_floor;
        }

        SpectrumFrame {
            sample_rate_hz,
            source,
            freqs_hz: self.last_freqs_hz.clone(),
            magnitudes_db: self.smoothed_db.clone(),
            peaks_db: self.peak_hold_db.clone(),
        }
    }

    fn analyze_windowed_internal(
        &mut self,
        start: usize,
        source: SpectrumSource,
        sample_rate_hz: u32,
    ) -> SpectrumFrame {
        let n = self.fft_size;
        for i in 0..n {
            let s = self.raw_samples[start + i];
            let finite = if s.is_finite() { s } else { 0.0 };
            self.buffer[i] = Complex::new(finite * self.window[i], 0.0);
        }
        self.run_fft_and_smooth(source, sample_rate_hz)
    }

    /// Computes a logarithmic 20 Hz - 20 kHz spectrum frame from `samples` (length >= `fft_size`).
    pub fn analyze_samples(
        &mut self,
        samples: &[f32],
        source: SpectrumSource,
        sample_rate_hz: u32,
    ) -> SpectrumFrame {
        let n = self.fft_size;

        // Fill windowed complex input (zero-pad if fewer samples supplied).
        let copy_len = samples.len().min(n);
        let offset = samples.len().saturating_sub(n);
        for i in 0..n {
            let s = if i < copy_len {
                samples[offset + i]
            } else {
                0.0
            };
            let finite = if s.is_finite() { s } else { 0.0 };
            self.buffer[i] = Complex::new(finite * self.window[i], 0.0);
        }

        self.run_fft_and_smooth(source, sample_rate_hz)
    }

    fn run_fft_and_smooth(&mut self, source: SpectrumSource, sample_rate_hz: u32) -> SpectrumFrame {
        let sr = sample_rate_hz.max(8_000);
        let n = self.fft_size;

        self.fft
            .process_with_scratch(&mut self.buffer, &mut self.scratch);

        // Coherent gain of Hann window is 0.5; single-sided amplitude scale is 2 / (0.5 * N) = 4 / N.
        let scale = 4.0 / (n as f32);
        let nyquist_bins = n / 2;
        let bin_hz = (sr as f32) / (n as f32);

        let min_f = 20.0_f32;
        let max_f = ((sr as f32) * 0.48).min(20_000.0);
        let log_min = min_f.ln();
        let log_max = max_f.max(min_f + 1.0).ln();

        if sr != self.last_sample_rate_hz || self.last_freqs_hz.len() != SPECTRUM_NUM_BINS {
            self.last_freqs_hz = build_log_freqs(sr);
            self.last_sample_rate_hz = sr;
        }

        let mut all_at_floor = true;
        for b in 0..SPECTRUM_NUM_BINS {
            let t0 = (b as f32) / (SPECTRUM_NUM_BINS as f32);
            let t1 = ((b + 1) as f32) / (SPECTRUM_NUM_BINS as f32);
            let f_lo = (log_min + t0 * (log_max - log_min)).exp();
            let f_hi = (log_min + t1 * (log_max - log_min)).exp();

            let idx_lo =
                ((f_lo / bin_hz).floor() as usize).clamp(1, nyquist_bins.saturating_sub(1));
            let idx_hi =
                ((f_hi / bin_hz).ceil() as usize).clamp(idx_lo, nyquist_bins.saturating_sub(1));

            let mut max_mag = 0.0_f32;
            for c in &self.buffer[idx_lo..=idx_hi] {
                let mag = (c.re * c.re + c.im * c.im).sqrt() * scale;
                if mag > max_mag {
                    max_mag = mag;
                }
            }

            let db = if max_mag <= 1.0e-5 {
                SPECTRUM_FLOOR_DB
            } else {
                (20.0 * max_mag.log10()).clamp(SPECTRUM_FLOOR_DB, 6.0)
            };

            // Smooth studio analyzer ballistics: responsive attack, fluid fall (zero flicker).
            if db >= self.smoothed_db[b] {
                self.smoothed_db[b] = 0.58 * db + 0.42 * self.smoothed_db[b];
            } else {
                self.smoothed_db[b] = 0.22 * db + 0.78 * self.smoothed_db[b];
            }

            // Peak hold with ~350 ms hang time before gentle falloff.
            if db >= self.peak_hold_db[b] {
                self.peak_hold_db[b] = db;
                self.peak_hold_ticks[b] = 10;
            } else if self.peak_hold_ticks[b] > 0 {
                self.peak_hold_ticks[b] -= 1;
            } else {
                self.peak_hold_db[b] = (self.peak_hold_db[b] - 0.45).max(self.smoothed_db[b]);
            }

            if self.smoothed_db[b] > SPECTRUM_FLOOR_DB + 0.01
                || self.peak_hold_db[b] > SPECTRUM_FLOOR_DB + 0.01
            {
                all_at_floor = false;
            }
        }

        self.at_floor = all_at_floor;
        SpectrumFrame {
            sample_rate_hz: sr,
            source,
            freqs_hz: self.last_freqs_hz.clone(),
            magnitudes_db: self.smoothed_db.clone(),
            peaks_db: self.peak_hold_db.clone(),
        }
    }
}

pub fn sanitize_fft_size(requested: usize) -> usize {
    match requested {
        0..=1024 => 1024,
        1025..=2048 => 2048,
        _ => 4096,
    }
}

fn build_hann_window(n: usize) -> Vec<f32> {
    let denom = (n.saturating_sub(1)).max(1) as f32;
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * (i as f32) / denom).cos()))
        .collect()
}

fn build_log_freqs(sample_rate_hz: u32) -> Vec<f32> {
    let min_f = 20.0_f32;
    let max_f = ((sample_rate_hz as f32) * 0.48).min(20_000.0);
    let log_min = min_f.ln();
    let log_max = max_f.max(min_f + 1.0).ln();
    (0..SPECTRUM_NUM_BINS)
        .map(|b| {
            let t = ((b as f32) + 0.5) / (SPECTRUM_NUM_BINS as f32);
            (log_min + t * (log_max - log_min)).exp()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_analyzer_detects_1khz_tone_accurately() {
        let sr = 48_000_u32;
        let amp = 0.5_f32; // -6.02 dBFS
        let samples: Vec<f32> = (0..4096)
            .map(|i| (2.0 * PI * 1_000.0 * (i as f32) / (sr as f32)).sin() * amp)
            .collect();

        let mut analyzer = SpectrumAnalyzer::new(2048);
        // Run a few frames so temporal smoothing settles near steady state.
        let mut frame = SpectrumFrame::default();
        for _ in 0..8 {
            frame = analyzer.analyze_samples(&samples, SpectrumSource::Output, sr);
        }

        let (peak_idx, &peak_db) = frame
            .magnitudes_db
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        let peak_freq = frame.freqs_hz[peak_idx];
        assert!(
            (peak_freq - 1_000.0).abs() < 120.0,
            "expected peak near 1000 Hz, got {peak_freq:.1} Hz"
        );
        assert!(
            (peak_db - (-6.02)).abs() < 1.5,
            "expected peak near -6.0 dBFS, got {peak_db:.2} dBFS"
        );
    }

    #[test]
    fn spectrum_tap_publishes_and_reads_chronologically() {
        let tap = SpectrumTap::new();
        tap.set_enabled(true);
        let mut ring = [0.0_f32; SPECTRUM_MAX_FFT_SIZE];
        for (i, slot) in ring.iter_mut().enumerate() {
            *slot = i as f32;
        }
        tap.publish_output_ring(&ring, 100);

        let mut out = [0.0_f32; SPECTRUM_MAX_FFT_SIZE];
        assert!(tap.read_latest(SpectrumSource::Output, &mut out));
        assert_eq!(out[0], 100.0);
        assert_eq!(out[SPECTRUM_MAX_FFT_SIZE - 1], 99.0);
        // Second read without new publish returns false.
        assert!(!tap.read_latest(SpectrumSource::Output, &mut out));
    }
}
