//! Optional stereo-linked output peak limiter for overload protection.
//!
//! Strictly transparent when disabled (zero hidden compression or normalization).

use crate::sanitize::flush_denormal_f64;

const ATTACK_SECONDS: f64 = 0.0005; // 0.5 ms fast peak catch
const RELEASE_SECONDS: f64 = 0.050; // 50 ms smooth release

#[derive(Debug, Clone, Copy)]
pub struct StereoPeakLimiter {
    sample_rate_hz: u32,
    attack_coeff: f64,
    release_coeff: f64,
    envelope: f64,
    gain: f64,
}

impl StereoPeakLimiter {
    pub fn new(sample_rate_hz: u32) -> Self {
        let mut s = Self {
            sample_rate_hz: sample_rate_hz.max(1),
            attack_coeff: 0.0,
            release_coeff: 0.0,
            envelope: 0.0,
            gain: 1.0,
        };
        s.recompute_time_constants();
        s
    }

    #[inline]
    pub fn set_sample_rate(&mut self, sample_rate_hz: u32) {
        if sample_rate_hz == 0 || sample_rate_hz == self.sample_rate_hz {
            return;
        }
        self.sample_rate_hz = sample_rate_hz;
        self.recompute_time_constants();
    }

    #[inline]
    pub fn reset(&mut self) {
        self.envelope = 0.0;
        self.gain = 1.0;
    }

    #[inline]
    fn recompute_time_constants(&mut self) {
        let fs = f64::from(self.sample_rate_hz);
        self.attack_coeff = (-1.0 / (fs * ATTACK_SECONDS)).exp();
        self.release_coeff = (-1.0 / (fs * RELEASE_SECONDS)).exp();
    }

    /// Applies stereo-linked peak limiting targeting `ceiling_linear` (typically `<= 1.0`).
    /// Includes an instantaneous safety clamp at `ceiling_linear` for first-sample peaks.
    #[inline]
    pub fn process_stereo_sample(
        &mut self,
        left: f64,
        right: f64,
        ceiling_linear: f64,
    ) -> (f64, f64) {
        let ceiling = ceiling_linear.clamp(0.1, 1.0);
        let peak = left.abs().max(right.abs());

        if peak > self.envelope {
            self.envelope = self.attack_coeff * self.envelope + (1.0 - self.attack_coeff) * peak;
        } else {
            self.envelope = self.release_coeff * self.envelope + (1.0 - self.release_coeff) * peak;
        }
        self.envelope = flush_denormal_f64(self.envelope);

        let instant_gain = if peak > ceiling { ceiling / peak } else { 1.0 };
        let env_gain = if self.envelope > ceiling {
            ceiling / self.envelope
        } else {
            1.0
        };
        let target_gain = instant_gain.min(env_gain);

        if target_gain < self.gain {
            // Instantaneous downward reduction prevents sample overshoot past ceiling.
            self.gain = target_gain;
        } else {
            self.gain = self.release_coeff * self.gain + (1.0 - self.release_coeff) * target_gain;
        }

        (left * self.gain, right * self.gain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_constrains_overloaded_signal_to_ceiling() {
        let mut limiter = StereoPeakLimiter::new(48_000);
        let ceiling = 0.95;
        for i in 0..2000 {
            let s = (2.0 * std::f64::consts::PI * 1000.0 * (i as f64) / 48_000.0).sin() * 2.0;
            let (l, r) = limiter.process_stereo_sample(s, -s * 0.5, ceiling);
            assert!(l.abs() <= ceiling + 1e-6, "left exceeded ceiling: {l}");
            assert!(r.abs() <= ceiling + 1e-6, "right exceeded ceiling: {r}");
        }
    }

    #[test]
    fn limiter_is_transparent_below_ceiling() {
        let mut limiter = StereoPeakLimiter::new(48_000);
        let (l, r) = limiter.process_stereo_sample(0.4, -0.3, 0.95);
        assert!((l - 0.4).abs() < 1e-12);
        assert!((r + 0.3).abs() < 1e-12);
    }
}
