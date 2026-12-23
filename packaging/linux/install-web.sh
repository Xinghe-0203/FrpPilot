#!/bin/sh
set -eu
umask 077
[ "$(id -u)" -ne 0 ] || { echo 'Run as the intended unprivileged user.' >&2; exit 1; }
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
binary="$root/frp-pilot"
[ -f "$binary" ] && [ ! -L "$binary" ] || { echo 'Missing regular frp-pilot binary.' >&2; exit 1; }
mkdir -p "$HOME/.local/bin" "$HOME/.config/systemd/user"
if systemctl --user is-active --quiet frp-pilot.service; then
  echo 'Stop existing service before replacing executable.' >&2; exit 1
fi
tmp=$(mktemp "$HOME/.local/bin/.frp-pilot-install.XXXXXX")
trap 'rm -f "$tmp"' EXIT HUP INT TERM
install -m 0755 "$binary" "$tmp"
mv -fT "$tmp" "$HOME/.local/bin/frp-pilot"
install -m 0644 "$root/frp-pilot.service" "$HOME/.config/systemd/user/frp-pilot.service"
systemctl --user daemon-reload
echo 'Installed. Start: systemctl --user enable --now frp-pilot.service'
