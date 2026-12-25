# Troubleshooting Guide - tunesEQ

## 1. Quick Recovery Commands

If audio routing behaves unexpectedly or settings are misconfigured:

```bash
# Bypass EQ immediately without restarting playback
tuneseq --disable

# Trigger a clean PipeWire reconnect
tuneseq --recover

# Restore safe default configuration and Flat EQ
tuneseq --restore-defaults

# Start engine in safe mode (flat EQ, default routing, ignores persisted config)
tuneseq --quit
tuneseqd --safe-mode
```

To collect a sanitized diagnostic report (contains zero audio samples, zero telemetry, and redacts home paths/usernames/IPv4 literals):

```bash
tuneseq --diagnostics
tuneseq --diagnostics-output tuneseq-diagnostics.json
```

---

## 2. No Sound or Equalizer Has No Effect

1. Verify PipeWire and WirePlumber are running in your user session:
   ```bash
   systemctl --user status pipewire wireplumber
   ```
2. Check `tunesEQ` status:
   ```bash
   tuneseq --status
   ```
   - Confirm `State` is `Processing` and `Bypass` is `off`.
   - Confirm `Output` lists your active speakers/headphones (not `none`).
3. If your music player explicitly pinned an output sink in GNOME Sound Settings or `pavucontrol`, switch its output back to the system default or `tunesEQ Virtual Sink`.
4. Confirm `tunesEQ` did not run out of headroom or mute output: check `Preamp` and click **Reset Flat** to confirm transparent audio passes through cleanly.

---

## 3. Clipping Indicator (`CLIP`) Lights Up

- Enable **Auto Headroom** in the Preamp column to automatically lower preamp gain based on the combined filter frequency response.
- Optionally enable **Limiter** (`-0.3 dBFS` ceiling) for transient peak protection on heavily boosted presets.
- Avoid boosting multiple adjacent low-frequency bands without lowering Preamp.

---

## 4. Audio Crackles, Stutters, or XRUNs

1. Inspect `XRUN Count` in **Diagnostics & Recovery** (or `tuneseq --diagnostics`).
2. Temporarily disable **Live Spectrum Analyzer** or keep it at `30 FPS` (default) instead of `60 FPS` on constrained hardware.
3. Check system PipeWire quantum/buffer size with `pw-top`. Very small quantums (e.g., `32` or `64` frames) on busy systems can cause PipeWire XRUNs unrelated to EQ math (`tunes-dsp` uses `< 0.6%` of a 256-frame `48 kHz` budget).

---

## 5. Audio Does Not Recover After System Suspend or Bluetooth Reconnect

- `tuneseqd` monitors `org.freedesktop.login1.Manager.PrepareForSleep` via `gdbus` (`libglib2.0-bin`). Confirm `which gdbus` succeeds.
- If a Bluetooth headset or USB DAC took extra seconds to re-enumerate after wake, run `tuneseq --recover` or click **Reconnect Audio** in the **Diagnostics & Recovery** dialog.
- Check recent logs at `~/.local/state/tunes-eq/logs/tuneseqd.log`.

---

## 6. Corrupted Configuration File

`tunesEQ` automatically backs up malformed `config.json` files to `config.json.corrupt.*` and restores from `config.lkg.json` (last-known-good) or safe defaults without crashing. You can inspect any warnings via `tuneseq --diagnostics`.

---

## 7. Restoring Completely Clean Audio State

Stopping `tuneseqd` restores all temporary playback stream target overrides and removes `tunes_eq_sink` and `tunes_eq_dsp` automatically:

```bash
tuneseq --quit
```

Verify no `tunes_eq` nodes remain in PipeWire:

```bash
pw-cli ls Node | grep -i tunes_eq || echo "Clean"
```
