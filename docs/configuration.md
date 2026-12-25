# Configuration and Persistence - tunesEQ

## 1. XDG Base Directories

`tunesEQ` follows the XDG Base Directory Specification (`crates/tunes-common/src/paths.rs`) and respects `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME`, and `XDG_RUNTIME_DIR`:

| Purpose | Default Path | Contents |
| --- | --- | --- |
| Configuration | `~/.config/tunes-eq/config.json` | Versioned settings, active EQ state, favorites, device-to-preset bindings |
| Last-known-good backup | `~/.config/tunes-eq/config.lkg.json` | Automatically updated after every validated config save |
| Custom presets | `~/.local/share/tunes-eq/presets/` | Versioned user preset JSON files |
| Logs and state | `~/.local/state/tunes-eq/logs/` | Application diagnostic logs (no audio content) |
| Cache | `~/.cache/tunes-eq/` | Ephemeral cache files |
| Runtime IPC & lock | `$XDG_RUNTIME_DIR/tunes-eq/` | `engine.sock` (`0600`) and `engine.lock` (`flock`) |

---

## 2. Persistence Safety Controls

- **Atomic writes**: Every config and preset save writes to a sibling temporary file, calls `fsync`, and atomically renames into place (`crates/tunes-config/src/atomic.rs`).
- **Debounced writes**: `tuneseqd` debounces configuration writes by `500 ms` (`CONFIG_SAVE_DEBOUNCE`) so rapid slider drags never hammer disk I/O and never run inside the real-time audio thread.
- **Schema migrations and backups**: Unversioned configs are copied to `config.json.pre-migration.<timestamp>` before upgrading to `schema_version = 1`.
- **Malformed config recovery**: If `config.json` is corrupted, `tuneseqd` backs it up as `config.json.corrupt.<timestamp>`, attempts to recover from `config.lkg.json`, and falls back to safe defaults if neither is readable.
- **Safe mode (`--safe-mode`)**: Ignores persisted configuration on startup, starts with `Flat` EQ and default output routing, and avoids overwriting persisted user settings.
