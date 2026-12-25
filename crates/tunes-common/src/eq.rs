use serde::{Deserialize, Serialize};

use crate::constants::{MAX_EQ_BANDS, STANDARD_12_BAND_FREQS_HZ};
use crate::error::{TunesError, TunesResult};

pub const MIN_FREQ_HZ: f64 = 10.0;
pub const MAX_NYQUIST_RATIO: f64 = 0.49;
pub const MIN_Q: f64 = 0.1;
pub const MAX_Q: f64 = 30.0;
pub const STANDARD_GAIN_LIMIT_DB: f64 = 12.0;
pub const EXTENDED_GAIN_LIMIT_DB: f64 = 24.0;
pub const MIN_PREAMP_DB: f64 = -24.0;
pub const MAX_PREAMP_DB: f64 = 24.0;
pub const DEFAULT_GRAPHIC_Q: f64 = 1.6; // Clean ~0.85 octave spacing for 12-band EQ

/// Converts quality factor `Q` to bandwidth in octaves (`BW = 2 * asinh(1 / (2*Q)) / ln(2)`).
pub fn q_to_bandwidth_octaves(q: f64) -> f64 {
    let q_safe = q.clamp(MIN_Q, MAX_Q);
    2.0 * (1.0 / (2.0 * q_safe)).asinh() / std::f64::consts::LN_2
}

/// Converts bandwidth in octaves to quality factor `Q` (`Q = 1 / (2 * sinh(ln(2) * BW / 2))`).
pub fn bandwidth_octaves_to_q(bw_octaves: f64) -> f64 {
    let bw_safe = bw_octaves.clamp(0.05, 6.0);
    let q = 1.0 / (2.0 * (std::f64::consts::LN_2 * bw_safe * 0.5).sinh());
    q.clamp(MIN_Q, MAX_Q)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterType {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
}

impl FilterType {
    pub const ALL: [FilterType; 7] = [
        FilterType::Peaking,
        FilterType::LowShelf,
        FilterType::HighShelf,
        FilterType::LowPass,
        FilterType::HighPass,
        FilterType::BandPass,
        FilterType::Notch,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            FilterType::Peaking => "Peaking",
            FilterType::LowShelf => "Low Shelf",
            FilterType::HighShelf => "High Shelf",
            FilterType::LowPass => "Low Pass",
            FilterType::HighPass => "High Pass",
            FilterType::BandPass => "Band Pass",
            FilterType::Notch => "Notch",
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(FilterType::Peaking)
    }

    pub fn to_index(self) -> usize {
        Self::ALL.iter().position(|&f| f == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub enabled: bool,
    pub filter_type: FilterType,
    pub frequency_hz: f64,
    pub gain_db: f64,
    pub q: f64,
}

impl EqBand {
    pub fn peaking(frequency_hz: f64, gain_db: f64, q: f64) -> Self {
        Self {
            enabled: true,
            filter_type: FilterType::Peaking,
            frequency_hz,
            gain_db,
            q,
        }
    }

    pub fn validate(&self, sample_rate_hz: u32, max_gain_db: f64) -> TunesResult<()> {
        if sample_rate_hz == 0 {
            return Err(TunesError::InvalidParameter(
                "sample rate must be greater than zero".to_string(),
            ));
        }

        if !self.frequency_hz.is_finite() || !self.gain_db.is_finite() || !self.q.is_finite() {
            return Err(TunesError::InvalidParameter(
                "band parameters must be finite numbers".to_string(),
            ));
        }

        let max_freq = f64::from(sample_rate_hz) * MAX_NYQUIST_RATIO;
        if self.frequency_hz < MIN_FREQ_HZ || self.frequency_hz > max_freq {
            return Err(TunesError::InvalidParameter(format!(
                "frequency {:.2} Hz is outside [{MIN_FREQ_HZ:.1}, {max_freq:.1}] Hz for sample rate {sample_rate_hz} Hz",
                self.frequency_hz
            )));
        }

        if self.gain_db.abs() > max_gain_db {
            return Err(TunesError::InvalidParameter(format!(
                "gain {:.2} dB exceeds limit +/-{max_gain_db:.1} dB",
                self.gain_db
            )));
        }

        if self.q < MIN_Q || self.q > MAX_Q {
            return Err(TunesError::InvalidParameter(format!(
                "Q factor {:.3} is outside [{MIN_Q:.2}, {MAX_Q:.1}]",
                self.q
            )));
        }

        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqConfig {
    pub bypass: bool,
    pub preamp_db: f64,
    pub auto_headroom: bool,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
    pub extended_gain_range: bool,
    pub channel_linked: bool,
    pub bands_left: Vec<EqBand>,
    pub bands_right: Vec<EqBand>,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self::flat_12_band()
    }
}

impl EqConfig {
    pub fn flat_12_band() -> Self {
        let bands: Vec<EqBand> = STANDARD_12_BAND_FREQS_HZ
            .iter()
            .map(|&freq| EqBand::peaking(freq, 0.0, DEFAULT_GRAPHIC_Q))
            .collect();

        Self {
            bypass: false,
            preamp_db: 0.0,
            auto_headroom: false,
            limiter_enabled: false,
            limiter_ceiling_db: -0.3,
            extended_gain_range: false,
            channel_linked: true,
            bands_left: bands.clone(),
            bands_right: bands,
        }
    }

    pub fn max_gain_limit_db(&self) -> f64 {
        if self.extended_gain_range {
            EXTENDED_GAIN_LIMIT_DB
        } else {
            STANDARD_GAIN_LIMIT_DB
        }
    }

    pub fn validate(&self, sample_rate_hz: u32) -> TunesResult<()> {
        if !self.preamp_db.is_finite()
            || self.preamp_db < MIN_PREAMP_DB
            || self.preamp_db > MAX_PREAMP_DB
        {
            return Err(TunesError::InvalidParameter(format!(
                "preamp {:.2} dB is outside [{MIN_PREAMP_DB:.1}, {MAX_PREAMP_DB:.1}] dB",
                self.preamp_db
            )));
        }

        if !self.limiter_ceiling_db.is_finite()
            || self.limiter_ceiling_db < -12.0
            || self.limiter_ceiling_db > 0.0
        {
            return Err(TunesError::InvalidParameter(format!(
                "limiter ceiling {:.2} dB is outside [-12.0, 0.0] dB",
                self.limiter_ceiling_db
            )));
        }

        if self.bands_left.len() > MAX_EQ_BANDS || self.bands_right.len() > MAX_EQ_BANDS {
            return Err(TunesError::InvalidParameter(format!(
                "band count exceeds maximum of {MAX_EQ_BANDS}"
            )));
        }

        let max_gain = self.max_gain_limit_db();
        for band in &self.bands_left {
            band.validate(sample_rate_hz, max_gain)?;
        }
        if !self.channel_linked {
            for band in &self.bands_right {
                band.validate(sample_rate_hz, max_gain)?;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_12_band_validates_across_supported_rates() {
        let cfg = EqConfig::flat_12_band();
        assert_eq!(cfg.bands_left.len(), 12);
        for rate in crate::constants::SUPPORTED_SAMPLE_RATES {
            assert!(cfg.validate(rate).is_ok(), "failed at {rate} Hz");
        }
    }

    #[test]
    fn q_and_bandwidth_octaves_roundtrip_accurately() {
        for q in [0.5, 0.707, 1.414, 2.0, 4.0, 10.0] {
            let bw = q_to_bandwidth_octaves(q);
            let back = bandwidth_octaves_to_q(bw);
            assert!((back - q).abs() < 1e-6, "q={q} -> bw={bw} -> {back}");
        }
    }

    #[test]
    fn rejects_above_nyquist_or_non_finite() {
        let mut cfg = EqConfig::flat_12_band();
        cfg.bands_left[11].frequency_hz = 23_000.0;
        assert!(cfg.validate(44_100).is_err());

        cfg.bands_left[11].frequency_hz = 16_000.0;
        cfg.bands_left[0].gain_db = f64::NAN;
        assert!(cfg.validate(48_000).is_err());
    }

    #[test]
    fn rejects_excessive_gain_unless_extended() {
        let mut cfg = EqConfig::flat_12_band();
        cfg.bands_left[0].gain_db = 15.0;
        assert!(cfg.validate(48_000).is_err());

        cfg.extended_gain_range = true;
        assert!(cfg.validate(48_000).is_ok());
    }
}
