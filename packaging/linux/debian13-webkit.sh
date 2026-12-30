#!/bin/bash
# Fresh container only. No host desktop, credentials or systemd service.
set -euo pipefail
. /etc/os-release
[[ "$ID" = debian && "$VERSION_ID" = 13 && -f /.dockerenv ]]
export DEBIAN_FRONTEND=noninteractive
deb="/packages/FRP-Pilot-linux-$ARCH.deb"
[[ "$(dpkg-deb -f "$deb" Architecture)" = "$(dpkg --print-architecture)" ]]
apt-get update -qq
apt-get install -y --no-install-recommends "$deb" xvfb xauth dbus-x11 python3 fonts-dejavu-core >/dev/null
dpkg-query -W libwebkit2gtk-4.1-0
useradd --create-home pilotcheck
cd /home/pilotcheck
for mode in smoke autostart recovery smoke recovery; do
  runuser -u pilotcheck -- timeout 180s xvfb-run -a dbus-run-session -- \
    env FRP_PILOT_DISPOSABLE_TEST=1 LIBGL_ALWAYS_SOFTWARE=1 \
    python3 /checks/linux_webkit_exit.py "$mode"
done
