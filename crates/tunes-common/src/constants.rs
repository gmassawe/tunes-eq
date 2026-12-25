//! Application-wide identifiers and PipeWire naming constants.

pub const APP_NAME: &str = "tunesEQ";
pub const APP_SLUG: &str = "tunes-eq";
pub const APP_ID: &str = "io.github.tuneseq";

pub const VIRTUAL_SINK_NAME: &str = "tunes_eq_sink";
pub const VIRTUAL_SINK_DESCRIPTION: &str = "tunesEQ Sink";
pub const FILTER_NODE_NAME: &str = "tunes_eq_dsp";
pub const FILTER_NODE_DESCRIPTION: &str = "tunesEQ Equalizer";
pub const NODE_GROUP_NAME: &str = "tunes_eq_sink_group";

pub const SUPPORTED_SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
pub const MAX_EQ_BANDS: usize = 32;
pub const STANDARD_BAND_COUNT: usize = 12;

/// 12-band graphic equalizer center frequencies tuned for sub-bass/kick separation
/// (31, 50, 80, 125 Hz) and crisp high-frequency articulation (8k, 12k, 16k Hz).
pub const STANDARD_12_BAND_FREQS_HZ: [f64; STANDARD_BAND_COUNT] = [
    31.0, 50.0, 80.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 12_000.0, 16_000.0,
];
