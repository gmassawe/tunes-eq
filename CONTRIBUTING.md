# Contributing to tunesEQ

Thank you for your interest in contributing to `tunesEQ`.

## Development Environment (Ubuntu 24.04 LTS+)

Install the required system libraries and Rust toolchain (`1.82+`):

```bash
sudo apt update
sudo apt install -y build-essential pkg-config clang \
    libpipewire-0.3-dev pipewire wireplumber \
    libgtk-4-dev libadwaita-1-dev \
    desktop-file-utils appstream
```

## Engineering Standards

- **Real-time audio safety**: Never allocate or deallocate heap memory, acquire blocking locks, perform filesystem/network I/O, log, sleep, spawn threads, or panic inside PipeWire real-time audio callbacks (`crates/tunes-pipewire/src/filter.rs`, `crates/tunes-dsp/`).
- **Safe Rust first**: Keep `#![forbid(unsafe_code)]` on `tunes-common`, `tunes-dsp`, and `tunes-config`. Isolate any unavoidable FFI `unsafe` code inside `tunes-pipewire` or minimal POSIX syscall wrappers with explicit `// SAFETY:` comments.
- **Reversible audio routing**: Never modify global `/etc/pipewire` or `/etc/wireplumber` configs. Integration tests must always spawn a private isolated PipeWire instance inside a temporary directory.
- **Minimal dependencies**: Justify every external crate dependency and prefer standard library solutions when clean and maintainable.
- **Native GTK4 + Libadwaita UI**: Use Libadwaita semantic colors and design tokens (`resources/styles/tuneseq.css`), maintain WCAG 2.2 AA contrast, support keyboard navigation and screen readers, and visually inspect UI changes.
- **Documentation hygiene**: Use ASCII hyphen-minus (`-`), no emojis, no marketing fluff, and keep documentation synchronized with the implementation.

## Verification Checklist Before Submitting a PR

Run all mandatory quality gates:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

If packaging or desktop metadata files were modified, also verify:

```bash
desktop-file-validate packaging/debian/io.github.tuneseq.desktop
appstreamcli validate --no-net packaging/debian/io.github.tuneseq.metainfo.xml
./scripts/build-deb.sh --skip-build
```

## Commit Messages

Follow [Conventional Commits](https://www.conventionalcommits.org/):
`feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`, `ci`, `chore`, `sec`.
