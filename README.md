<div align="center">

<img src="resources/icons/hicolor/scalable/apps/io.github.tuneseq.svg" width="110" alt="tunesEQ logo">

<h1>tunesEQ</h1>

<p>
  <b>Native Linux desktop music equalizer.</b>
</p>

<p>
  <a href="https://snapcraft.io/tuneseq">
    <img src="https://snapcraft.io/tuneseq/badge.svg" alt="tuneseq on Snap Store">
  </a>
  <a href=".github/workflows/ci.yml">
    <img src="https://img.shields.io/badge/tested%20on-Ubuntu%2024.04%20LTS-blue" alt="Tested on Ubuntu 24.04 LTS">
  </a>
  <a href="Cargo.toml">
    <img src="https://img.shields.io/badge/version-0.1.0-informational" alt="Version 0.1.0">
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License GPL-3.0-or-later">
  </a>
</p>

<p>
  <a href="https://tuneseq.app">Website</a>
  &middot;
  <a href="https://snapcraft.io/tuneseq">Snap Store</a>
  &middot;
  <a href="docs/installation.md">Installation</a>
  &middot;
  <a href="docs/configuration.md">Configuration</a>
  &middot;
  <a href="docs/preset-format.md">Presets</a>
  &middot;
  <a href="docs/troubleshooting.md">Troubleshooting</a>
  &middot;
  <a href="CHANGELOG.md">Changelog</a>
</p>

<br>

<img src="resources/screenshots/tuneseq-console.png" width="880" alt="tunesEQ 12-band equalizer on Ubuntu 24.04 LTS">

</div>

---

## Features

* **Real-time PipeWire DSP engine** - Split background daemon (`tuneseqd`) and native GTK4 + Libadwaita Studio Console GUI (`tuneseq`) using a single in-process `pw_filter` node and `f64` Transposed Direct Form II biquads with zero heap allocations or locks in audio callbacks.
* **12-band graphic EQ + 32 built-in presets** - Standard 12-band graphic EQ (`31 Hz-16 kHz`) with combined-response headroom estimation, optional peak limiter, extended `-24 to +24 dB` gain range, and 32 validated factory presets including measurement-grounded speaker profiles for KRK Rokit, Yamaha HS, Mackie Monitors, and Bose Speakers.
* **Opt-in 32-band parametric mode** - Accessible directly from the Multi-Band EQ header or `--advanced`, supporting all 7 filter types (peaking, low/high shelf, low/high pass, band pass, notch), live-synced Q/octave bandwidth, and independent Left/Right channel EQ.
* **EQ-matched LED spectrum analyzer and Cairo PPM meters** - Non-real-time `rustfft` analyzer matched 1-to-1 to active EQ bands (12 columns in Graphic mode, dynamically adapting in Parametric mode, with peak hold, input/output toggle, and 30/60 FPS) paired with 60 FPS Cairo stereo PPM meters and a zero-reflow clip indicator; automatically pauses when the window is hidden or closed.
* **Native Linux desktop ergonomics** - Light Studio Silver and Dark Studio Midnight themes (System/Light/Dark in `Settings`, `Ctrl+,`), proportional green/red music-icon EQ On/Off toggle (`Ctrl+B`), reversible client-owned virtual sink (`tunes_eq_sink`), exponential-backoff PipeWire auto-reconnect, `login1` suspend/resume recovery, device-specific preset autoloading, A/B comparison, and Equalizer APO / AutoEQ / JSON preset import.
* **Measured low resource footprint** - Release measurements on Ubuntu 24.04 (`PipeWire 1.0.5`): `8.78 MB` daemon RSS, `0.0%` idle daemon CPU, `0.56%` RT budget for 12-band EQ (`48 kHz`, 256 frames), and single-packet live telemetry IPC with adaptive idle backoff.

---

## Installation

> **Supported platform:** `tunesEQ` currently targets **Ubuntu** only and has only been tested on **Ubuntu 24.04 LTS** (PipeWire `1.0.5`, WirePlumber `0.4.17`, GTK4 `4.14`, Libadwaita `1.5`). Other Linux distributions are currently untested and unsupported.

See [docs/installation.md](docs/installation.md) for checksum verification and systemd user service setup, and [docs/uninstallation.md](docs/uninstallation.md) for complete removal details.

### Snap Store (Ubuntu 24.04 LTS - `amd64` and `arm64`)

<p>
  <a href="https://snapcraft.io/tuneseq">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://snapcraft.io/en/dark/install.svg">
      <source media="(prefers-color-scheme: light)" srcset="https://snapcraft.io/en/light/install.svg">
      <img alt="Get it from the Snap Store" src="https://snapcraft.io/en/dark/install.svg">
    </picture>
  </a>
</p>

```bash
# install from the Snap Store
sudo snap install tuneseq

# connect PipeWire and audio interfaces if not auto-connected
sudo snap connect tuneseq:audio-record
sudo snap connect tuneseq:pipewire

# uninstall
sudo snap remove tuneseq
```

### Ubuntu 24.04 LTS (`.deb` - `amd64` and `arm64`)

```bash
# install on x86_64 (preserves global PipeWire settings)
sudo apt install ./tunes-eq_0.1.0_amd64.deb

# or on ARM64 (Ubuntu 24.04 arm64)
sudo apt install ./tunes-eq_0.1.0_arm64.deb

# optional: start background engine on login via systemd user unit
systemctl --user daemon-reload
systemctl --user enable --now tuneseqd.service

# uninstall (preserves user settings and presets by default)
sudo apt remove tunes-eq
```

---

## Building from Source

Requires Rust `1.82+` and Ubuntu 24.04 development packages (`build-essential pkg-config clang libpipewire-0.3-dev libgtk-4-dev libadwaita-1-dev`).

```bash
# build optimized release binaries
cargo build --workspace --release

# build Ubuntu .deb package + SHA-256 checksum into dist/
./scripts/build-deb.sh --skip-build

# run formatting, clippy, unit/DSP/stress/PipeWire tests, and benchmarks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench -p tunes-dsp
```

---

## CLI Options

```bash
tuneseq                                     # launch or raise the desktop GUI
tuneseq --advanced                          # open with Advanced Parametric Mode active
tuneseq --status                            # print current audio engine status
tuneseq --status --json                     # print engine status as JSON
tuneseq --enable                            # enable equalizer processing
tuneseq --disable                           # bypass equalizer processing (10 ms crossfade)
tuneseq --toggle                            # toggle bypass state
tuneseq --list-devices                      # list eligible PipeWire output devices
tuneseq --list-presets                      # list all factory and custom presets
tuneseq --preset "KRK Rokit"                # load a preset by name
tuneseq --preset "Yamaha HS"
tuneseq --preset "Mackie Monitors"
tuneseq --preset "Bose Speakers"
tuneseq --reset                             # reset equalizer to Flat
tuneseq --recover                           # trigger clean PipeWire session reconnect
tuneseq --restore-defaults                  # restore safe default config and Flat EQ
tuneseq --diagnostics                       # print sanitized diagnostic report
tuneseq --diagnostics-output report.json    # export sanitized diagnostic JSON
tuneseq --safe-mode                         # launch engine in safe mode (flat EQ, default routing)
tuneseq --quit                              # cleanly stop the background tuneseqd engine
```

---

## Documentation

- [Installation Guide](docs/installation.md)
- [Uninstallation Guide](docs/uninstallation.md)
- [Configuration and Recovery](docs/configuration.md)
- [Preset Format and Importers](docs/preset-format.md)
- [Troubleshooting](docs/troubleshooting.md)
- [Known Issues](docs/known-issues.md)
- [Changelog](CHANGELOG.md)

---

## Contributing & License

See [CONTRIBUTING.md](CONTRIBUTING.md) for development guidelines and [LICENSE](LICENSE) for GPL-3.0-or-later license terms.

Created by George Massawe ([tuneseq.app](https://tuneseq.app) | [github.com/gmassawe/tunes-eq](https://github.com/gmassawe/tunes-eq)) and released under the [GNU General Public License v3.0 or later](LICENSE).

Third-party brand and product names belong to their respective owners and are used solely for identification; `tunesEQ` is independent and not affiliated with or endorsed by them.
