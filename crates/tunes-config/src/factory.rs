//! Professionally tuned 12-band starting presets (28 music/playback profiles plus
//! 4 speaker and studio monitor calibration profiles grounded in Klippel NFS / ASR /
//! Spinorama acoustic measurements and studio/DJ engineering practice for KRK Rokit,
//! Yamaha HS, Mackie Monitors, and Bose Speakers).
//!
//! All presets use moderate gain values and compute exact combined-response headroom
//! compensation via `tunes_dsp::recommended_headroom_db`. Presets are starting points
//! designed for customization per room, listener, and output transducer.

use tunes_common::constants::{DEFAULT_SAMPLE_RATE, STANDARD_12_BAND_FREQS_HZ};
use tunes_common::eq::{EqBand, EqConfig, DEFAULT_GRAPHIC_Q};
use tunes_dsp::recommended_headroom_db;

use crate::preset::{Preset, PRESET_SCHEMA_VERSION};

struct FactorySpec {
    name: &'static str,
    category: &'static str,
    description: &'static str,
    gains_db: [f64; 12],
}

// 12-band order: 31, 50, 80, 125, 250, 500, 1k, 2k, 4k, 8k, 12k, 16k Hz
const SPECS: &[FactorySpec] = &[
    FactorySpec {
        name: "Flat",
        category: "Reference",
        description: "Neutral transparent response with zero gain adjustment.",
        gains_db: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    },
    // --- Speaker & Studio Monitor Calibration Presets (KRK Rokit, Yamaha HS, Mackie, Bose) ---
    // Grounded in Klippel NFS / Audio Science Review / Spinorama measurements and DJ/studio engineering.
    FactorySpec {
        name: "KRK Rokit",
        category: "Speakers & Monitors",
        description: "ASR/Spinorama Rokit G4 + DJ tuning: tames 80 Hz bloat and 680 Hz port bump, protects 31 Hz excursion, lifts 4-12 kHz clarity.",
        gains_db: [-2.0, 1.5, -2.5, -1.0, 0.0, -2.0, -1.5, 0.5, 1.5, 1.0, 1.5, 1.0],
    },
    FactorySpec {
        name: "Yamaha HS",
        category: "Speakers & Monitors",
        description: "ASR/Spinorama HS5/HS7 correction: restores 50-125 Hz low-end weight, cuts signature 1 kHz nasal hump and 4k/12k Hz tweeter glare.",
        gains_db: [0.0, 2.5, 3.0, 2.0, 1.0, -2.0, -4.5, 1.5, -3.0, 0.5, -3.5, -1.5],
    },
    FactorySpec {
        name: "Mackie Monitors",
        category: "Speakers & Monitors",
        description: "Spinorama CR/MR correction: extends 50 Hz lows, cuts 125 Hz mud and 2-4 kHz upper-mid honk, restores 500 Hz body and 12 kHz air.",
        gains_db: [-1.5, 3.0, -2.0, -3.5, -0.5, 2.8, 0.0, -2.8, -3.0, -1.0, 3.0, 2.0],
    },
    FactorySpec {
        name: "Bose Speakers",
        category: "Speakers & Monitors",
        description: "Compact Bose desktop calibration: protects sub-50 Hz amp limiter, punches 80-125 Hz port tuning, clears 250 Hz boxiness, opens 8-16 kHz air.",
        gains_db: [-4.5, -1.5, 4.0, 3.0, -3.0, -2.0, -1.0, 0.0, 1.5, 2.8, 3.5, 4.0],
    },
    // --- 27 Genre, Listening, and General Playback Presets ---
    FactorySpec {
        name: "Acoustic",
        category: "Genre",
        description: "Natural warmth in low mids with crisp string and acoustic detail.",
        gains_db: [1.0, 1.8, 1.8, 1.2, 0.5, 0.5, 1.0, 2.0, 2.5, 2.0, 1.5, 1.0],
    },
    FactorySpec {
        name: "Audiophile",
        category: "Reference",
        description: "Subtle low-end extension and gentle air without coloring the midrange.",
        gains_db: [1.2, 1.0, 0.6, 0.2, 0.0, 0.0, 0.0, 0.3, 0.6, 1.0, 1.2, 1.2],
    },
    FactorySpec {
        name: "Bass Boost",
        category: "Bass",
        description: "Elevated low frequencies with balanced midrange clarity.",
        gains_db: [4.0, 5.0, 4.5, 2.5, 0.5, 0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.5],
    },
    FactorySpec {
        name: "Deep Bass",
        category: "Bass",
        description: "Focused sub-bass emphasis at 31-80 Hz without muddy upper bass.",
        gains_db: [5.5, 6.0, 4.0, 1.0, -0.5, -0.5, 0.0, 0.0, 0.5, 0.5, 0.5, 0.0],
    },
    FactorySpec {
        name: "Balanced",
        category: "Reference",
        description: "Gentle U-shaped musical contour suitable for varied listening.",
        gains_db: [1.5, 1.8, 1.2, 0.5, 0.0, -0.5, 0.0, 0.5, 1.0, 1.5, 1.5, 1.2],
    },
    FactorySpec {
        name: "Classical",
        category: "Genre",
        description: "Open dynamic presence with delicate upper harmonics and tight bass.",
        gains_db: [1.5, 1.2, 0.8, 0.5, 0.0, -0.5, -0.5, 0.0, 1.5, 2.0, 2.2, 2.5],
    },
    FactorySpec {
        name: "Dance",
        category: "Genre",
        description: "Punchy rhythmic kick and energetic upper-mid sparkle.",
        gains_db: [3.0, 4.5, 4.0, 1.5, -0.5, -1.0, 0.5, 2.0, 2.5, 2.5, 2.0, 1.5],
    },
    FactorySpec {
        name: "Electronic",
        category: "Genre",
        description: "Tight sub-bass and crisp synthetic transients.",
        gains_db: [4.0, 4.0, 2.8, 0.5, -1.0, -0.5, 1.0, 1.5, 2.5, 3.0, 2.8, 2.2],
    },
    FactorySpec {
        name: "EDM",
        category: "Genre",
        description: "Strong sub-bass weight paired with bright festival highs.",
        gains_db: [5.0, 5.0, 3.8, 1.0, -1.0, -1.5, 0.5, 1.5, 2.5, 3.5, 3.2, 2.8],
    },
    FactorySpec {
        name: "Hip-Hop",
        category: "Genre",
        description: "Deep 808 foundation with clear vocal intelligibility.",
        gains_db: [5.0, 5.0, 3.5, 1.5, 0.0, -1.0, 0.5, 1.5, 1.5, 2.0, 1.8, 1.5],
    },
    FactorySpec {
        name: "R&B",
        category: "Genre",
        description: "Smooth sub-bass warmth, silky vocals, and gentle top-end sheen.",
        gains_db: [3.5, 4.2, 3.5, 1.8, 0.2, -0.5, 1.0, 1.5, 1.5, 2.0, 1.8, 1.5],
    },
    FactorySpec {
        name: "Reggae",
        category: "Genre",
        description: "Rich low-end groove with relaxed midrange and crisp hi-hat offbeats.",
        gains_db: [4.0, 4.5, 4.0, 2.0, -1.0, -1.5, 0.0, 1.5, 2.0, 1.5, 1.0, 0.5],
    },
    FactorySpec {
        name: "Dancehall",
        category: "Genre",
        description: "Weighty bassline punch and forward vocal rhythmic snap.",
        gains_db: [4.5, 5.0, 4.5, 2.2, -0.5, -1.0, 1.0, 2.0, 2.0, 1.5, 1.2, 1.0],
    },
    FactorySpec {
        name: "Jazz",
        category: "Genre",
        description: "Natural upright bass body, expressive brass mids, and airy cymbals.",
        gains_db: [1.5, 2.0, 1.8, 1.0, 0.5, -0.5, -0.5, 1.0, 2.0, 2.0, 1.8, 1.5],
    },
    FactorySpec {
        name: "Lo-Fi",
        category: "Genre",
        description: "Warm mid-bass body with softly rolled-off high frequencies.",
        gains_db: [1.5, 2.8, 3.0, 2.5, 1.5, 0.5, -0.5, -1.5, -2.5, -3.5, -4.0, -4.5],
    },
    FactorySpec {
        name: "Pop",
        category: "Genre",
        description: "Present lead vocals with lively low end and bright shimmer.",
        gains_db: [1.5, 2.5, 2.2, 0.8, -0.5, 0.5, 1.5, 2.0, 2.0, 1.5, 1.2, 1.0],
    },
    FactorySpec {
        name: "Rock",
        category: "Genre",
        description: "Driving bass and kick with crunchy upper-mid guitar presence.",
        gains_db: [2.5, 3.0, 2.5, 1.2, -0.5, -1.0, 0.5, 2.0, 3.0, 2.5, 2.2, 1.8],
    },
    FactorySpec {
        name: "Metal",
        category: "Genre",
        description: "Tight low-end punch, scooped lower mids, and aggressive attack.",
        gains_db: [3.0, 3.5, 2.5, 0.5, -2.0, -2.5, -0.5, 2.0, 3.5, 3.0, 2.5, 2.0],
    },
    FactorySpec {
        name: "Soul",
        category: "Genre",
        description: "Warm analog low end with lush midrange vocal richness.",
        gains_db: [2.5, 3.0, 2.8, 1.8, 1.0, 0.5, 1.5, 1.5, 1.0, 1.5, 1.2, 1.0],
    },
    FactorySpec {
        name: "Vocal Boost",
        category: "Speech",
        description: "Enhances vocal presence and articulation across 1-4 kHz.",
        gains_db: [-2.0, -1.8, -1.2, -0.5, 0.5, 1.5, 3.0, 3.5, 2.5, 1.0, 0.5, 0.0],
    },
    FactorySpec {
        name: "Treble Boost",
        category: "Tone",
        description: "Adds crispness, air, and upper harmonic sparkle.",
        gains_db: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.5, 3.0, 4.0, 4.5, 4.5],
    },
    FactorySpec {
        name: "Podcast",
        category: "Speech",
        description: "Reduces low-frequency rumble and clarifies spoken dialogue.",
        gains_db: [-4.0, -3.5, -2.5, -1.0, 0.5, 1.5, 2.5, 3.0, 2.0, 0.0, -0.5, -1.0],
    },
    FactorySpec {
        name: "Cinema",
        category: "Media",
        description: "Deep rumble extension with clear center-channel dialogue and effects.",
        gains_db: [4.0, 4.0, 3.0, 1.2, 0.0, -0.5, 1.5, 2.5, 2.0, 1.5, 1.2, 1.0],
    },
    FactorySpec {
        name: "Late Night",
        category: "Listening",
        description: "Gentle low-volume loudness contour with softened sub-bass thump.",
        gains_db: [-2.5, 0.5, 1.5, 1.2, 0.5, 0.0, 1.0, 1.5, 1.0, 0.5, 0.0, -0.5],
    },
    FactorySpec {
        name: "Headphones",
        category: "Device",
        description: "Balanced bass shelf and relaxed 4-8 kHz presence for long sessions.",
        gains_db: [2.0, 2.5, 2.0, 0.8, 0.0, 0.0, 0.5, 1.0, -0.5, 0.5, 1.2, 1.5],
    },
    FactorySpec {
        name: "Small Speakers",
        category: "Device",
        description: "Compensates for limited low-end extension on compact desktop speakers.",
        gains_db: [-1.5, 1.5, 3.0, 2.5, 1.0, 0.0, 0.5, 1.0, 1.5, 1.5, 1.2, 1.0],
    },
    FactorySpec {
        name: "Laptop Speakers",
        category: "Device",
        description: "Tames harsh upper-mid resonance and adds perceived low-mid fullness.",
        gains_db: [-3.0, -1.0, 1.5, 3.0, 2.0, 1.0, 0.5, -1.0, -1.0, 1.0, 1.5, 1.5],
    },
];

/// Returns all 32 built-in 12-band factory presets with combined-response headroom applied.
pub fn factory_presets() -> Vec<Preset> {
    SPECS
        .iter()
        .map(|spec| {
            let bands: Vec<EqBand> = STANDARD_12_BAND_FREQS_HZ
                .iter()
                .zip(spec.gains_db.iter())
                .map(|(&freq, &gain)| EqBand::peaking(freq, gain, DEFAULT_GRAPHIC_Q))
                .collect();

            let mut eq = EqConfig {
                bypass: false,
                preamp_db: 0.0,
                auto_headroom: false,
                limiter_enabled: false,
                limiter_ceiling_db: -0.3,
                extended_gain_range: false,
                channel_linked: true,
                bands_left: bands.clone(),
                bands_right: bands,
            };

            let headroom = recommended_headroom_db(&eq, DEFAULT_SAMPLE_RATE);
            eq.preamp_db = (headroom * 10.0).floor() / 10.0;

            Preset {
                schema_version: PRESET_SCHEMA_VERSION,
                name: spec.name.to_string(),
                category: spec.category.to_string(),
                description: spec.description.to_string(),
                is_factory: true,
                eq,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn contains_all_32_valid_unique_12_band_factory_presets_including_speakers() {
        let presets = factory_presets();
        assert_eq!(presets.len(), 32);

        let mut names = HashSet::new();
        for preset in &presets {
            assert_eq!(
                preset.eq.bands_left.len(),
                12,
                "not 12 bands: {}",
                preset.name
            );
            assert!(
                names.insert(preset.name.clone()),
                "duplicate {}",
                preset.name
            );
            assert!(
                preset.eq.validate(48_000).is_ok(),
                "invalid {}",
                preset.name
            );
            assert!(
                preset.eq.preamp_db <= 0.0,
                "positive preamp on {}",
                preset.name
            );
        }

        for expected in [
            "Flat",
            "KRK Rokit",
            "Yamaha HS",
            "Mackie Monitors",
            "Bose Speakers",
        ] {
            assert!(
                names.contains(expected),
                "missing factory preset {expected}"
            );
        }

        // Verify all 4 speaker calibration profiles are acoustically distinct (RMS diff >= 2.0 dB).
        let speakers: Vec<&Preset> = presets
            .iter()
            .filter(|p| p.category == "Speakers & Monitors")
            .collect();
        assert_eq!(speakers.len(), 4);
        for i in 0..speakers.len() {
            for j in (i + 1)..speakers.len() {
                let mse: f64 = speakers[i]
                    .eq
                    .bands_left
                    .iter()
                    .zip(speakers[j].eq.bands_left.iter())
                    .map(|(a, b)| (a.gain_db - b.gain_db).powi(2))
                    .sum::<f64>()
                    / 12.0;
                let rms = mse.sqrt();
                assert!(
                    rms >= 2.0,
                    "speaker presets '{}' and '{}' are too similar (RMS diff {:.2} dB < 2.0 dB)",
                    speakers[i].name,
                    speakers[j].name,
                    rms
                );
            }
        }

        let flat = presets.iter().find(|p| p.name == "Flat").unwrap();
        assert_eq!(flat.eq.preamp_db, 0.0);
        assert!(flat.eq.bands_left.iter().all(|b| b.gain_db == 0.0));
    }
}
