#!/usr/bin/env bash
# Remove pv360. Your themes, settings and imported media are kept unless you
# pass --purge.
set -euo pipefail
PREFIX="${PREFIX:-$HOME/.local}"
PURGE=0
[ "${1:-}" = "--purge" ] && PURGE=1

systemctl --user disable --now pv360d.service 2>/dev/null || true
# If the cooler's screen was off, its USB port still is. Ours is the one we own.
for f in /sys/bus/usb/devices/usb*/*-0:1.0/usb*-port*/disable; do
    if [ -O "$f" ] && [ "$(id -u)" != 0 ] && [ "$(cat "$f")" = 1 ]; then echo 0 > "$f" || true; fi
done
rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/pv360d.service"
systemctl --user daemon-reload || true
rm -f "$PREFIX/bin/pv360d" "$PREFIX/bin/pv360" \
      "$PREFIX/share/applications/pv360.desktop" \
      "$PREFIX/share/icons/hicolor/scalable/apps/pv360.svg"
rm -rf "$PREFIX/share/doc/pv360"

# The second one only exists if “pv360 screen use” suggested it.
RULES=(/etc/udev/rules.d/70-pv360.rules /etc/udev/rules.d/70-pv360-screen.rules)
if [ -f "${RULES[0]}" ] || [ -f "${RULES[1]}" ]; then
    echo "Removing the udev rules (needs sudo)…"
    sudo rm -f "${RULES[@]}"
    sudo udevadm control --reload
fi

if [ "$PURGE" = 1 ]; then
    rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/pv360" "${XDG_DATA_HOME:-$HOME/.local/share}/pv360"
    echo "Removed settings, themes and media."
else
    echo "Kept ~/.config/pv360 and ~/.local/share/pv360 (use --purge to delete them)."
fi
