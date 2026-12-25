# Preset Format and Import Compatibility - tunesEQ

## 1. Native Preset Format (Versioned JSON)

User presets are stored individually under `$XDG_DATA_HOME/tunes-eq/presets/<slug>.json` (default `~/.local/share/tunes-eq/presets/`). All writes are atomic (`temp file -> fsync -> rename`).

```json
{
  "schema_version": 1,
  "name": "Late Night Jazz",
  "category": "Custom",
  "description": "Warm bass and relaxed presence",
  "is_factory": false,
  "eq": {
    "bypass": false,
    "preamp_db": -2.4,
    "auto_headroom": false,
    "limiter_enabled": false,
    "limiter_ceiling_db": -0.3,
    "extended_gain_range": false,
    "channel_linked": true,
    "bands_left": [
      {
        "enabled": true,
        "filter_type": "peaking",
        "frequency_hz": 31.0,
        "gain_db": 1.5,
        "q": 1.4142135623730951
      }
    ],
    "bands_right": []
  }
}
```

### Supported `filter_type` Values
- `peaking`
- `low_shelf`
- `high_shelf`
- `low_pass`
- `high_pass`
- `band_pass`
- `notch`

### Validation Rules
- Preset names must be 1 to 80 characters and cannot contain `/`, `\`, or `..`.
- Maximum imported file size: `1 MiB`.
- Every band is validated against the active sample rate (`10.0 Hz <= frequency_hz <= 0.49 * fs`, `0.1 <= q <= 30.0`, finite gain within `+/- 12.0 dB` or `+/- 24.0 dB` when `extended_gain_range` is true, at most 32 bands).
- Invalid or corrupted presets are rejected without interrupting active playback.

---

## 2. Built-In Factory Presets (32)

`tunesEQ` ships with 32 read-only 12-band (`31, 50, 80, 125, 250, 500, 1k, 2k, 4k, 8k, 12k, 16k Hz`) starting presets (`crates/tunes-config/src/factory.rs`):

- **Speakers & Monitors (Measurement-Grounded)**: `KRK Rokit` (Rokit G4 + DJ tuning: tames 80 Hz bloat and 680 Hz port bump, protects 31 Hz excursion), `Yamaha HS` (HS5/HS7 correction: restores 50-125 Hz lows, cuts 1 kHz nasal hump and 4k/12k Hz tweeter peaks), `Mackie Monitors` (CR/MR correction: extends 50 Hz lows, cuts 125 Hz mud and 2-4 kHz honk, restores 500 Hz body and 12 kHz air), `Bose Speakers` (compact desktop calibration: protects sub-50 Hz limiter, lifts 80-125 Hz port tuning, cuts 250 Hz boxiness, opens 8-16 kHz treble).
- **Reference, Genre, and Playback (28)**: `Flat`, `Acoustic`, `Audiophile`, `Bass Boost`, `Deep Bass`, `Balanced`, `Classical`, `Dance`, `Electronic`, `EDM`, `Hip-Hop`, `R&B`, `Reggae`, `Dancehall`, `Jazz`, `Lo-Fi`, `Pop`, `Rock`, `Metal`, `Soul`, `Vocal Boost`, `Treble Boost`, `Podcast`, `Cinema`, `Late Night`, `Headphones`, `Small Speakers`, `Laptop Speakers`.

- `Flat` is strictly transparent (`0.0 dB` preamp, `0.0 dB` across all 12 bands).
- All boosted factory presets apply combined-response headroom compensation rounded to `0.1 dB`.
- Factory presets cannot be deleted or renamed; users can duplicate or customize them and restore factory defaults anytime.

---

## 3. External Importers

### Equalizer APO and AutoEQ (`.txt`)
- Imports `Preamp: <val> dB` and `Filter N: ON|OFF <type> Fc <Hz> [Gain <dB>] [Q <q> | BW Oct <oct>]`.
- Supported filter codes: `PK`, `PEQ`, `MODAL`, `LS`, `LSC`, `HS`, `HSC`, `LP`, `LPQ`, `HP`, `HPQ`, `BP`, `NO`.
- Unsupported directives (`GraphicEQ`, `Channel`, `Include`) or unsupported filter types (`AP`, etc.) are skipped with explicit warnings returned to the user.

### Third-Party PipeWire EQ Presets (`.json`)
- Imports the `output.equalizer#0` block (`input-gain`, `split-channels`, `left.band0..31`, `right.band0..31`) mapping `Bell`, `Lo-shelf`, `Hi-shelf`, `Lo-pass`, `Hi-pass`, `Bandpass`, and `Notch`.
- Non-equalizer effects present in a third-party preset file (such as `compressor#0` or `convolver#0`) are ignored with explicit warnings.
