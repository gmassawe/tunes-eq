# Installation Guide - tunesEQ

## 1. Supported System Requirements

- **Operating System**: Ubuntu 24.04 LTS (`noble`). Currently targets Ubuntu only and has only been tested on Ubuntu 24.04 LTS; other Linux distributions are currently untested and unsupported.
- **Audio Stack**: PipeWire `>= 1.0.5` and WirePlumber `>= 0.4.17` (default on Ubuntu 24.04 Desktop).
- **Desktop Libraries**: `libgtk-4-1` (`>= 4.14`), `libadwaita-1-0` (`>= 1.5`), `libpipewire-0.3-0t64` (`>= 1.0.5`).
- **Optional (for sleep/resume recovery)**: `libglib2.0-bin` (`gdbus`, installed by default on Ubuntu Desktop).

`tunesEQ` does **not** modify `/etc/pipewire`, `/etc/wireplumber`, or any global system audio configuration files during installation.

---

## 2. Installing from the Snap Store (`amd64` and `arm64`)

`tunesEQ` is published on the Snap Store (`https://snapcraft.io/tuneseq`) as a `core24` strictly confined snap for Ubuntu 24.04 LTS (`amd64` and `arm64`).

### Step 1: Install the Snap

```bash
# currently published on the edge channel
sudo snap install tuneseq --edge
```

### Step 2: Connect Audio and PipeWire Interfaces (if needed)

```bash
sudo snap connect tuneseq:audio-record
sudo snap connect tuneseq:pipewire
```

### Step 3: Verify and Launch

```bash
tuneseq --version
```

Launch **tunesEQ** from the GNOME application launcher or run `tuneseq` from a terminal.

---

## 3. Installing the Native Ubuntu `.deb` Package (`amd64` and `arm64`)

### Step 1: Verify Checksum (when using release artifacts)

```bash
# x86_64
sha256sum -c tunes-eq_0.1.0_amd64.deb.sha256

# or ARM64
sha256sum -c tunes-eq_0.1.0_arm64.deb.sha256
```

### Step 2: Install via `apt`

```bash
# x86_64
sudo apt install ./tunes-eq_0.1.0_amd64.deb

# or ARM64
sudo apt install ./tunes-eq_0.1.0_arm64.deb
```

Using `sudo apt install ./<file>.deb` resolves all required Ubuntu runtime dependencies automatically.

### Step 3: Verify Installation

```bash
tuneseq --version
tuneseqd --version
```

Launch **tunesEQ** from the GNOME application launcher or run `tuneseq` from a terminal. Launching `tuneseq` automatically starts the background `tuneseqd` audio engine if it is not already running.

### Optional: Enable Background Engine at Login via systemd User Service

The `.deb` package installs `/usr/lib/systemd/user/tuneseqd.service` without enabling it automatically. To start the background audio engine automatically on login via systemd:

```bash
systemctl --user daemon-reload
systemctl --user enable --now tuneseqd.service
systemctl --user status tuneseqd.service
```

Alternatively, enable **"Start Audio Engine on Login"** inside `tunesEQ` **Settings** (`Ctrl+,`) to manage an XDG autostart entry (`~/.config/autostart/io.github.tuneseq.desktop`). Use one autostart method (either systemd user unit or XDG autostart), though `tuneseqd`'s single-instance `flock` safely prevents duplicate processes if both are enabled.

---

## 4. Upgrading or Reinstalling

For Snap Store installations:

```bash
sudo snap refresh tuneseq
```

To upgrade a `.deb` package while preserving all user settings and custom presets:

```bash
sudo apt install ./tunes-eq_<new-version>_amd64.deb
```

To reinstall the same `.deb` version:

```bash
sudo apt install --reinstall ./tunes-eq_0.1.0_amd64.deb
```

---

## 5. Building from Source (Ubuntu 24.04 LTS)

Install the Rust toolchain and Ubuntu build dependencies:

```bash
sudo apt update
sudo apt install -y build-essential pkg-config clang \
    libpipewire-0.3-dev libgtk-4-dev libadwaita-1-dev
```

Build and package:

```bash
cargo build --workspace --release
./scripts/build-deb.sh --skip-build
```

The built package and SHA-256 checksum are written to `dist/tunes-eq_0.1.0_amd64.deb` and `dist/tunes-eq_0.1.0_amd64.deb.sha256`.

---

## 6. Flatpak Feasibility Evaluation (Unverified)

A draft Flatpak manifest is provided at `packaging/flatpak/io.github.tuneseq.yml`, but **Flatpak support is currently unverified** and not yet recommended for production use.

Key sandbox considerations requiring live `flatpak-builder` verification before claiming support:
- **PipeWire graph & WirePlumber metadata routing**: Creating a virtual sink (`tunes_eq_sink`), linking `pw_filter` (`tunes_eq_dsp`), and reading/writing `default.audio.sink` and `target.object` metadata across sandboxed PipeWire permissions (`--filesystem=xdg-run/pipewire-0`) must be verified on Ubuntu 24.04's PipeWire `1.0.5` + WirePlumber `0.4.17`.
- **Background operation**: Native systemd user service units are not installed by Flatpak; background operation in Flatpak requires integrating the Freedesktop Background Portal (`org.freedesktop.portal.Background`).
- **Sleep/resume monitoring**: Subscribing to `org.freedesktop.login1.Manager.PrepareForSleep` requires explicit `--talk-name=org.freedesktop.login1` permission.

Until these interactions are built and verified end-to-end inside a Flatpak sandbox, use the native Ubuntu `.deb` package.

---

## 7. Verification Scope Note

In this headless sandbox environment, `.deb` package construction (`dpkg-deb`), dependency metadata inspection (`dpkg-deb -I`), file tree and permissions inspection (`dpkg-deb -c`), `desktop-file-validate`, `appstreamcli validate --no-net`, SHA-256 verification, and isolated extraction execution were all verified directly. Full host `sudo apt install` / `apt upgrade` / `apt remove` / `apt purge` execution on a live Ubuntu 24.04 desktop should be verified on a target machine or clean Ubuntu 24.04 VM/container before public release.
