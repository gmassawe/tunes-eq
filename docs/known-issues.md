# Known Issues and Untested Environments - tunesEQ

This document tracks known limitations and environments that have not yet been verified on physical hardware. No compatibility claims are made for untested environments.

## 1. Environments Pending Live Hardware Verification

The current release (`0.1.0`) was built, unit-tested, DSP-verified, benchmarked, visually inspected (via headless `gtk4-broadwayd`), and integration-tested against real isolated PipeWire `1.0.5` daemons on Ubuntu 24.04.5 LTS (`x86_64`). The following live desktop and hardware scenarios remain to be tested outside the headless sandbox:

- **Live GNOME Wayland and X11 desktop sessions**:
  - GPU-accelerated GUI CPU usage while spectrum visualization is active (`30 FPS` / `60 FPS`).
  - Live window resizing and DPI scaling verification across `1366x768`, `1920x1080`, `2560x1440`, `3840x2160` and `100%`, `125%`, `150%`, `200%` fractional scaling.
  - Live GNOME High Contrast accessibility toggle and Orca screen reader walkthrough.
- **Physical audio hardware**:
  - Real ALSA onboard/USB DACs, HDMI/DisplayPort audio, and Bluetooth A2DP/HFP headsets (including profile switching and hot-plug).
  - Real laptop/desktop suspend and resume cycles with active playback streams.
  - Loopback hardware latency measurement via `pw-top` / `pw-profiler`.
- **Long-running stability soak tests**:
  - Continuous `1h`, `8h`, `24h`, and `72h` playback soak runs verifying zero RSS drift and zero XRUNs over extended periods.
- **Host package lifecycle**:
  - Full `sudo apt install ./tunes-eq_0.1.0_amd64.deb`, upgrade, reinstall, `apt remove`, and `apt purge` on a live Ubuntu 24.04 desktop or VM (GitHub Actions CI workflow `.github/workflows/ci.yml` automates this on `ubuntu-24.04`).

## 2. Packaging and Platform Limitations

- **Flatpak**: Unverified draft manifest only (`packaging/flatpak/io.github.tuneseq.yml`). PipeWire virtual sink/metadata routing and XDG Background Portal integration have not been built or tested inside `flatpak-builder`. Use the native `.deb` package on Ubuntu 24.04 LTS+.
- **Supply-chain audit tools (`cargo-audit` / `cargo-deny`)**: Not pre-installed in the offline build environment; must be run online before publishing a public release tag.
- **Multi-channel surround (> 2 channels)**: The initial `0.1.0` release focuses on stereo (`FL`/`FR`) desktop music playback. Multichannel 5.1/7.1 surround processing is out of scope for `0.1.0`.
- **Per-application EQ**: All active desktop playback streams routed to `tunes_eq_sink` share the active equalizer profile in `0.1.0`. Per-application EQ/bypass is planned for a future release.
