//! Lock-free atomic telemetry published from the RT audio callback and read by control/UI threads.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use tunes_common::ipc::AudioMetersSnapshot;

/// Clipping threshold in linear full-scale amplitude (0.0 dBFS).
pub const CLIP_THRESHOLD: f32 = 1.0;

#[derive(Debug, Default)]
pub struct RtTelemetry {
    in_peak_left_bits: AtomicU32,
    in_peak_right_bits: AtomicU32,
    out_peak_left_bits: AtomicU32,
    out_peak_right_bits: AtomicU32,
    in_clipping: AtomicBool,
    out_clipping: AtomicBool,
    clipped_samples: AtomicU64,
    non_finite_samples: AtomicU64,
    null_buffer_events: AtomicU64,
    xrun_count: AtomicU64,
    sample_rate_hz: AtomicU32,
    quantum_frames: AtomicU32,
    processed_blocks: AtomicU64,
}

/// Metrics captured for one processed audio quantum.
#[derive(Debug, Clone, Copy, Default)]
pub struct BlockMetrics {
    pub in_peak_l: f32,
    pub in_peak_r: f32,
    pub out_peak_l: f32,
    pub out_peak_r: f32,
    pub clipped_in_block: u64,
    pub non_finite_in_block: u64,
    pub sample_rate_hz: u32,
    pub quantum_frames: u32,
}

impl RtTelemetry {
    pub fn new(initial_sample_rate: u32) -> Self {
        let s = Self::default();
        s.sample_rate_hz
            .store(initial_sample_rate, Ordering::Relaxed);
        s
    }

    /// Updates peak/clip telemetry from the real-time thread. Strictly lock-free and wait-free.
    #[inline]
    pub fn record_block_metrics(&self, m: BlockMetrics) {
        atomic_max_f32(&self.in_peak_left_bits, m.in_peak_l);
        atomic_max_f32(&self.in_peak_right_bits, m.in_peak_r);
        atomic_max_f32(&self.out_peak_left_bits, m.out_peak_l);
        atomic_max_f32(&self.out_peak_right_bits, m.out_peak_r);

        if m.in_peak_l >= CLIP_THRESHOLD || m.in_peak_r >= CLIP_THRESHOLD {
            self.in_clipping.store(true, Ordering::Relaxed);
        }
        if m.out_peak_l >= CLIP_THRESHOLD || m.out_peak_r >= CLIP_THRESHOLD {
            self.out_clipping.store(true, Ordering::Relaxed);
        }
        if m.clipped_in_block > 0 {
            self.clipped_samples
                .fetch_add(m.clipped_in_block, Ordering::Relaxed);
        }
        if m.non_finite_in_block > 0 {
            self.non_finite_samples
                .fetch_add(m.non_finite_in_block, Ordering::Relaxed);
        }

        self.sample_rate_hz
            .store(m.sample_rate_hz, Ordering::Relaxed);
        self.quantum_frames
            .store(m.quantum_frames, Ordering::Relaxed);
        self.processed_blocks.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_null_buffer(&self) {
        self.null_buffer_events.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_xrun(&self) {
        self.xrun_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz.load(Ordering::Relaxed)
    }

    pub fn quantum_frames(&self) -> u32 {
        self.quantum_frames.load(Ordering::Relaxed)
    }

    pub fn processed_blocks(&self) -> u64 {
        self.processed_blocks.load(Ordering::Relaxed)
    }

    pub fn null_buffer_events(&self) -> u64 {
        self.null_buffer_events.load(Ordering::Relaxed)
    }

    pub fn non_finite_samples(&self) -> u64 {
        self.non_finite_samples.load(Ordering::Relaxed)
    }

    /// Reads and resets peak-hold accumulators for the next UI/status polling interval.
    pub fn take_meters_snapshot(&self) -> AudioMetersSnapshot {
        AudioMetersSnapshot {
            input_peak_left: f32::from_bits(self.in_peak_left_bits.swap(0, Ordering::Relaxed)),
            input_peak_right: f32::from_bits(self.in_peak_right_bits.swap(0, Ordering::Relaxed)),
            output_peak_left: f32::from_bits(self.out_peak_left_bits.swap(0, Ordering::Relaxed)),
            output_peak_right: f32::from_bits(self.out_peak_right_bits.swap(0, Ordering::Relaxed)),
            input_clipping: self.in_clipping.swap(false, Ordering::Relaxed),
            output_clipping: self.out_clipping.swap(false, Ordering::Relaxed),
            clipped_samples: self.clipped_samples.load(Ordering::Relaxed),
            xrun_count: self.xrun_count.load(Ordering::Relaxed),
        }
    }

    /// Peeks current telemetry without resetting peak accumulators.
    pub fn peek_meters_snapshot(&self) -> AudioMetersSnapshot {
        AudioMetersSnapshot {
            input_peak_left: f32::from_bits(self.in_peak_left_bits.load(Ordering::Relaxed)),
            input_peak_right: f32::from_bits(self.in_peak_right_bits.load(Ordering::Relaxed)),
            output_peak_left: f32::from_bits(self.out_peak_left_bits.load(Ordering::Relaxed)),
            output_peak_right: f32::from_bits(self.out_peak_right_bits.load(Ordering::Relaxed)),
            input_clipping: self.in_clipping.load(Ordering::Relaxed),
            output_clipping: self.out_clipping.load(Ordering::Relaxed),
            clipped_samples: self.clipped_samples.load(Ordering::Relaxed),
            xrun_count: self.xrun_count.load(Ordering::Relaxed),
        }
    }
}

#[inline]
fn atomic_max_f32(slot: &AtomicU32, value: f32) {
    let clamped = if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    };
    let mut current = slot.load(Ordering::Relaxed);
    loop {
        let current_f = f32::from_bits(current);
        if clamped <= current_f {
            return;
        }
        match slot.compare_exchange_weak(
            current,
            clamped.to_bits(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}
