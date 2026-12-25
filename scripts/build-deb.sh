#!/usr/bin/env bash
set -euo pipefail

# Reproducible native Ubuntu 24.04+ .deb package builder for tunesEQ.
# Builds release binaries (unless --skip-build is passed), stages the Debian
# filesystem layout with standard permissions, and outputs dist/tunes-eq_<ver>_<arch>.deb
# alongside its SHA-256 checksum.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SKIP_BUILD=0
OFFLINE_FLAG=""

for arg in "$@"; do
    case "$arg" in
        --skip-build) SKIP_BUILD=1 ;;
        --offline) OFFLINE_FLAG="--offline" ;;
        *)
            echo "Unknown option: $arg" >&2
            echo "Usage: $0 [--skip-build] [--offline]" >&2
            exit 2
            ;;
    esac
done

VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT_DIR/Cargo.toml")"
ARCH="$(dpkg --print-architecture)"
PKG_NAME="tunes-eq"
OUT_DIR="$ROOT_DIR/dist"
DEB_FILE="$OUT_DIR/${PKG_NAME}_${VERSION}_${ARCH}.deb"

if [ "$SKIP_BUILD" -eq 0 ]; then
    echo "Building release binaries (version $VERSION)..."
    cargo build --workspace --release $OFFLINE_FLAG --manifest-path "$ROOT_DIR/Cargo.toml"
fi

for bin in tuneseq tuneseqd; do
    if [ ! -x "$ROOT_DIR/target/release/$bin" ]; then
        echo "Missing release binary: $ROOT_DIR/target/release/$bin" >&2
        exit 1
    fi
done

STAGE="$(mktemp -d)"
chmod 0755 "$STAGE"
trap 'rm -rf "$STAGE"' EXIT

install -d -m 0755 \
    "$STAGE/DEBIAN" \
    "$STAGE/usr/bin" \
    "$STAGE/usr/lib/systemd/user" \
    "$STAGE/usr/share/applications" \
    "$STAGE/usr/share/metainfo" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps" \
    "$STAGE/usr/share/icons/hicolor/symbolic/apps" \
    "$STAGE/usr/share/doc/${PKG_NAME}"

install -m 0755 "$ROOT_DIR/target/release/tuneseq" "$STAGE/usr/bin/tuneseq"
install -m 0755 "$ROOT_DIR/target/release/tuneseqd" "$STAGE/usr/bin/tuneseqd"
install -m 0644 "$ROOT_DIR/packaging/systemd/tuneseqd.service" \
    "$STAGE/usr/lib/systemd/user/tuneseqd.service"
install -m 0644 "$ROOT_DIR/packaging/debian/io.github.tuneseq.desktop" \
    "$STAGE/usr/share/applications/io.github.tuneseq.desktop"
install -m 0644 "$ROOT_DIR/packaging/debian/io.github.tuneseq.metainfo.xml" \
    "$STAGE/usr/share/metainfo/io.github.tuneseq.metainfo.xml"
install -m 0644 "$ROOT_DIR/resources/icons/hicolor/scalable/apps/io.github.tuneseq.svg" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/io.github.tuneseq.svg"
install -m 0644 "$ROOT_DIR/resources/icons/hicolor/symbolic/apps/io.github.tuneseq-symbolic.svg" \
    "$STAGE/usr/share/icons/hicolor/symbolic/apps/io.github.tuneseq-symbolic.svg"
install -m 0644 "$ROOT_DIR/packaging/debian/copyright" \
    "$STAGE/usr/share/doc/${PKG_NAME}/copyright"

install -m 0755 "$ROOT_DIR/packaging/debian/postinst" "$STAGE/DEBIAN/postinst"
install -m 0755 "$ROOT_DIR/packaging/debian/prerm" "$STAGE/DEBIAN/prerm"
install -m 0755 "$ROOT_DIR/packaging/debian/postrm" "$STAGE/DEBIAN/postrm"

INSTALLED_SIZE_KB="$(du -sk "$STAGE/usr" | awk '{print $1}')"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: sound
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE_KB}
Depends: libc6 (>= 2.38), libgcc-s1, libpipewire-0.3-0t64 (>= 1.0.5) | libpipewire-0.3-0 (>= 1.0.5), libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5), pipewire (>= 1.0.5), wireplumber (>= 0.4.17)
Recommends: libglib2.0-bin
Maintainer: George Massawe <gmassawe@users.noreply.github.com>
Homepage: https://github.com/gmassawe/tunes-eq
Description: Native Linux desktop music equalizer for PipeWire
 tunesEQ is a lightweight, native Linux music equalizer built in Rust with
 GTK4, Libadwaita, and a dedicated real-time PipeWire audio engine.
 .
 Includes a 12-band graphic equalizer, 32 built-in presets (including
 measurement-grounded speaker profiles for KRK Rokit, Yamaha HS, Mackie
 Monitors, and Bose Speakers), an opt-in 32-band parametric equalizer, combined-response headroom
 estimation, an optional peak limiter, live spectrum analyzer, A/B comparison,
 device-specific preset autoloading, and reversible background audio routing.
EOF

mkdir -p "$OUT_DIR"
dpkg-deb --root-owner-group --build "$STAGE" "$DEB_FILE"

(
    cd "$OUT_DIR"
    sha256sum "$(basename "$DEB_FILE")" > "$(basename "$DEB_FILE").sha256"
)

echo "Built package: $DEB_FILE"
cat "${DEB_FILE}.sha256"
