#!/bin/sh
set -eu
[ "$(id -u)" -ne 0 ] || { echo 'Run as the installing user.' >&2; exit 1; }
systemctl --user disable --now frp-pilot.service
rm -f "$HOME/.config/systemd/user/frp-pilot.service" "$HOME/.local/bin/frp-pilot"
systemctl --user daemon-reload
echo 'Data remains in XDG_STATE_HOME/frp-pilot (normally ~/.local/state/frp-pilot).'
