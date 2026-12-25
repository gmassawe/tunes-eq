# Changelog

All notable changes to `tunesEQ` are documented in this file. Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and Semantic Versioning.

## [0.1.0] - 2026-12-24

### Added
- **PipeWire real-time audio engine (`tuneseqd`, `tunes-pipewire`)**:
  - Client-owned virtual sink (`tunes_eq_sink`) and single real-time `pw_filter` node (`tunes_eq_dsp`) verified against PipeWire `1.0.5` on Ubuntu 24.04 LTS.
  - Reversible WirePlumber/PipeWire playback stream routing with strict self-node loop exclusion and clean shutdown restoration.
  - Bounded exponential-backoff auto-reconnection supervisor (`250 ms` to `5 s`) preserving active EQ and routing state across PipeWire restarts.
  - `org.freedesktop.login1.Manager.PrepareForSleep` suspend/resume monitor (`gdbus`) for wake recovery.
  - Event-driven `poll(2)` Unix domain socket IPC (`$XDG_RUNTIME_DIR/tunes-eq/engine.sock`, `0600`), single-packet `GetLiveTelemetry` polling, cached headroom evaluation, and single-instance `flock`.
  - Bounded rotating log files (`2 MiB` max, 3 backups, `0600`) and sanitized `--diagnostics` report export.
- **Real-time DSP (`tunes-dsp`, `#![forbid(unsafe_code)]`)**:
  - `f64` Transposed Direct Form II RBJ biquad filters supporting peaking, low/high shelf, low/high pass, band pass, and notch across `44.1` to `192 kHz`.
  - 12-band standard graphic EQ (`31, 50, 80, 125, 250, 500, 1k, 2k, 4k, 8k, 12k, 16k Hz`), 15 ms coefficient smoothing, 10 ms dry/wet bypass crossfade, combined-response headroom estimation, optional stereo peak limiter, extended `-24 to +24 dB` gain range, and zero-allocation RT verification.
  - Wait-free SPSC overwrite-latest triple-buffer parameter mailbox (`tunes-pipewire::mailbox`).
  - Wait-free atomic double-buffered `SpectrumTap` and zero-per-frame-sample-alloc non-RT `rustfft` `SpectrumAnalyzer` (1024/2048/4096 FFT, Hann window, 64 log bins, peak hold).
- **Desktop GUI and CLI (`tuneseq`)**:
  - Native GTK4 `4.14` + Libadwaita `1.5` Studio Console interface with Light Studio Silver, Dark Studio Midnight, System, and High-Contrast styling, proportional top-left green/red music-icon EQ On/Off toggle (`Ctrl+B`), 3-zone Cairo frequency-response curve, interactive circular Preamp arc dial, 60 FPS Cairo stereo PPM meters, EQ-matched segmented LED spectrum analyzer, zero-reflow clip indicator, Undo/Redo, A/B comparison, Presets view, and Devices view.
  - Dedicated native `AdwPreferencesDialog` Settings window (`Ctrl+,`), Target Speaker & Engine modal, and polished `AdwAboutDialog`.
  - Lazy-allocated 32-band Parametric Mode with linked or independent Left/Right channel editing.
  - Single-instance window raising, close-to-background preference, XDG login autostart toggle, adaptive idle polling, styled blue/orange CLI help banner (`NO_COLOR` and TTY aware), and full CLI controller with live GUI sync.
- **Presets and Configuration (`tunes-config`, `#![forbid(unsafe_code)]`)**:
  - 32 validated 12-band factory presets including measurement-grounded speaker profiles for `KRK Rokit`, `Yamaha HS`, `Mackie Monitors`, and `Bose Speakers`.
  - Atomic `tmp -> fsync -> rename` config/preset persistence with `config.lkg.json` fallback recovery, device-specific preset autoloading, and Equalizer APO / AutoEQ / JSON preset importers.
- **Packaging and CI**:
  - Native Ubuntu 24.04 `.deb` packaging (`scripts/build-deb.sh`, systemd user unit, Freedesktop `.desktop`, AppStream XML, scalable + symbolic SVG icons, GPL-3.0 `LICENSE`), draft Flatpak manifest, and GitHub Actions CI/release workflows.
