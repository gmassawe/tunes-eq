#![forbid(unsafe_code)]

pub mod biquad;
pub mod headroom;
pub mod limiter;
pub mod meters;
pub mod processor;
pub mod sanitize;
pub mod spectrum;

pub use biquad::{combined_response_db, BiquadCoeffs, SmoothedBiquad};
pub use headroom::{evaluate_curve, max_channel_boost_db, recommended_headroom_db};
pub use limiter::StereoPeakLimiter;
pub use meters::{BlockMetrics, RtTelemetry};
pub use processor::{BandParams, DspEngine, DspParams};
pub use spectrum::{
    SpectrumAnalyzer, SpectrumTap, SPECTRUM_DEFAULT_FFT_SIZE, SPECTRUM_MAX_FFT_SIZE,
};
