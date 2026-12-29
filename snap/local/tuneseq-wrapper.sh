#!/bin/sh
set -eu

# Preserve Snap's private XDG_RUNTIME_DIR for tuneseq <-> tuneseqd IPC
# (engine.sock / engine.lock) and desktop portals, while pointing libpipewire
# to the host user's PipeWire socket (/run/user/$UID/pipewire-0) and staged
# PipeWire/SPA modules inside $SNAP.
case "$(uname -m)" in
    x86_64)  ARCH_TRIPLET="x86_64-linux-gnu" ;;
    aarch64) ARCH_TRIPLET="aarch64-linux-gnu" ;;
    *)       ARCH_TRIPLET="$(uname -m)-linux-gnu" ;;
esac

if [ -z "${PIPEWIRE_RUNTIME_DIR:-}" ]; then
    export PIPEWIRE_RUNTIME_DIR="/run/user/$(id -u)"
fi
export PIPEWIRE_MODULE_DIR="$SNAP/usr/lib/$ARCH_TRIPLET/pipewire-0.3"
export SPA_PLUGIN_DIR="$SNAP/usr/lib/$ARCH_TRIPLET/spa-0.2"
export PIPEWIRE_CONFIG_DIR="$SNAP/usr/share/pipewire"

exec "$SNAP/bin/tuneseq" "$@"
