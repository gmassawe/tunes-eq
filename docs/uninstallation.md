# Uninstallation Guide - tunesEQ

Uninstalling `tunesEQ` cleanly stops the background engine, restores normal desktop PipeWire playback routing, and preserves user settings and custom presets by default.

---

## 1. Stop Background Engine and Disable Optional Autostart

If you enabled the optional systemd user service:

```bash
systemctl --user disable --now tuneseqd.service
```

If you enabled XDG login autostart in **Settings** (`Ctrl+,`), remove the autostart entry (or toggle it off inside `tunesEQ` before removing the package):

```bash
rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/io.github.tuneseq.desktop"
```

If `tuneseqd` is currently running, stop it cleanly (the Debian `prerm` script also sends `SIGTERM` automatically on `apt remove`):

```bash
tuneseq --quit
```

When `tuneseqd` exits, it clears any temporary playback stream routing overrides (`target.node` / `target.object`), removes its client-owned `tunes_eq_sink` and `tunes_eq_dsp` PipeWire nodes, and restores default system playback routing.

---

## 2. Remove the Snap Package (if installed via Snap Store)

```bash
sudo snap remove tuneseq
```

To remove the snap without keeping an automatic Snap snapshot of its per-snap data:

```bash
sudo snap remove --purge tuneseq
```

---

## 3. Remove the `.deb` Package (Preserves User Settings and Presets)

```bash
sudo apt remove tunes-eq
```

To also remove any package-level metadata tracked by `dpkg` (still does **not** touch files in your home directory):

```bash
sudo apt purge tunes-eq
```

`apt remove` and `apt purge` never modify `/etc/pipewire`, `/etc/wireplumber`, or unrelated desktop settings.

---

## 4. Optional: Explicitly Delete User Configuration, Presets, and Logs

User settings, custom presets, logs, and cache files are preserved by default so reinstalling or upgrading never loses your custom EQ profiles.

Only if you want to permanently remove all personal `tunesEQ` user data from a `.deb` installation, run:

```bash
rm -rf \
    "${XDG_CONFIG_HOME:-$HOME/.config}/tunes-eq" \
    "${XDG_DATA_HOME:-$HOME/.local/share}/tunes-eq" \
    "${XDG_STATE_HOME:-$HOME/.local/state}/tunes-eq" \
    "${XDG_CACHE_HOME:-$HOME/.cache}/tunes-eq" \
    "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/io.github.tuneseq.desktop"
```

---

## 5. Verify Clean System State

Confirm no orphaned processes or virtual devices remain:

```bash
pgrep -a tuneseq || echo "No tunesEQ processes running"
pw-cli ls Node | grep -i tunes_eq || echo "No tunesEQ PipeWire nodes present"
```
