#!/usr/bin/env bash
# Build and install pv360 for the current user.
#
#   ./install.sh            build, install to ~/.local, set up udev + service
#   ./install.sh --no-udev  skip the (sudo) udev rules
#   PORTABLE=1 ./install.sh build for any x86-64 CPU instead of this one
set -euo pipefail
cd "$(dirname "$0")"

PREFIX="${PREFIX:-$HOME/.local}"
UDEV=1
for a in "$@"; do
    case "$a" in
        --no-udev) UDEV=0 ;;
        -h|--help) sed -n '2,7p' "$0"; exit 0 ;;
        *) echo "unknown option $a" >&2; exit 1 ;;
    esac
done

step() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }

if ! command -v cargo >/dev/null; then
    echo "Rust is needed to build pv360. Install it with:" >&2
    echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
fi

step "Building (release)…"
if [ -z "${PORTABLE:-}" ] && [ -z "${RUSTFLAGS:-}" ]; then
    # Tuned for this CPU: ~15% faster JPEG encoding. Set PORTABLE=1 to skip.
    export RUSTFLAGS="-C target-cpu=native"
fi
cargo build --release --locked

step "Installing to $PREFIX"
install -Dm755 target/release/pv360d "$PREFIX/bin/pv360d"
install -Dm755 target/release/pv360 "$PREFIX/bin/pv360"
mkdir -p "$PREFIX/share/applications"
sed "s|^Exec=pv360|Exec=$PREFIX/bin/pv360|" packaging/pv360.desktop > "$PREFIX/share/applications/pv360.desktop"
install -Dm644 packaging/pv360.svg "$PREFIX/share/icons/hicolor/scalable/apps/pv360.svg"
install -Dm644 README.md "$PREFIX/share/doc/pv360/README.md"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
mkdir -p "$UNIT_DIR"
sed "s|%h/.local/bin|$PREFIX/bin|" packaging/pv360d.service > "$UNIT_DIR/pv360d.service"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$PREFIX/share/applications" || true

if [ "$UDEV" = 1 ]; then
    RULES="$(mktemp)"
    trap 'rm -f "$RULES"' EXIT
    sed "s|/bin/chown root |/bin/chown $(id -u) |" packaging/70-pv360.rules > "$RULES"
    if [ -f /etc/udev/rules.d/70-pv360.rules ] && cmp -s "$RULES" /etc/udev/rules.d/70-pv360.rules; then
        step "udev rules already installed"
    else
        step "Installing the udev rules (needs sudo) so you can use the displays without root"
        sudo install -Dm644 "$RULES" /etc/udev/rules.d/70-pv360.rules
        sudo udevadm control --reload
        sudo udevadm trigger --settle --subsystem-match=usb --attr-match=idVendor=87ad || true
        sudo udevadm trigger --subsystem-match=hidraw || true
    fi
fi

step "Enabling the background service"
systemctl --user daemon-reload
systemctl --user enable pv360d.service >/dev/null
systemctl --user restart pv360d.service

case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) echo; echo "Note: $PREFIX/bin is not on your PATH; add it to use the pv360 command." ;;
esac

echo
step "Done. Open “PV360” from your app menu, or run: pv360"
sleep 1
"$PREFIX/bin/pv360" status || true
