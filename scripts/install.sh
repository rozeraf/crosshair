#!/usr/bin/env bash
# Build and install crosshair for the current user.
set -euo pipefail

usage() {
    cat <<EOF
Usage: scripts/install.sh [--udev]

Builds a release binary and installs it with its launcher entry and icon:
  \$BIN_DIR   (default ~/.local/bin)            crosshair
  \$DATA_DIR  (default ~/.local/share)          applications/crosshair.desktop, icons
Restarts the overlay if it is running.

  --udev   also install the mouse udev rule (hold Mouse5 to zoom), uses sudo
EOF
}

udev=false
for arg in "$@"; do
    case $arg in
        -h | --help) usage; exit 0 ;;
        --udev) udev=true ;;
        *) usage >&2; exit 1 ;;
    esac
done

cd "$(dirname "$0")/.."
BIN_DIR=${BIN_DIR:-$HOME/.local/bin}
DATA_DIR=${DATA_DIR:-$HOME/.local/share}
bin=$BIN_DIR/crosshair

cargo build --release
install -Dm755 target/release/crosshair "$bin"
install -Dm644 assets/crosshair.svg "$DATA_DIR/icons/hicolor/scalable/apps/crosshair.svg"
mkdir -p "$DATA_DIR/applications"
# Absolute path: ~/.local/bin is often not in the launcher's PATH.
sed "s|^Exec=crosshair$|Exec=$bin|" assets/crosshair.desktop >"$DATA_DIR/applications/crosshair.desktop"

if $udev; then
    sudo install -Dm644 assets/70-crosshair-mouse.rules /etc/udev/rules.d/70-crosshair-mouse.rules
    sudo udevadm control --reload
    sudo udevadm trigger --subsystem-match=input --action=change
fi

pidfile=${XDG_RUNTIME_DIR:-/tmp}/crosshair.pid
if pid=$(cat "$pidfile" 2>/dev/null) && grep -q -- --overlay "/proc/$pid/cmdline" 2>/dev/null; then
    kill "$pid"
    for _ in {1..50}; do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    setsid "$bin" --overlay >/dev/null 2>&1 &
    echo "overlay restarted"
fi

echo "installed $bin"
grep -qs crosshair "${XDG_CONFIG_HOME:-$HOME/.config}/niri/config.kdl" ||
    echo "autostart in niri: spawn-at-startup \"$bin\" \"--overlay\""
