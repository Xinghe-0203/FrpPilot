#!/bin/sh
set -eu
umask 077
[ "$(id -u)" -ne 0 ] || { echo 'Run as the installing user.' >&2; exit 1; }
bin_dir="$HOME/.local/bin"
dest_bin="$bin_dir/frp-pilot"
dest_unit="$HOME/.config/systemd/user/frp-pilot.service"
if [ ! -e "$dest_bin" ] && [ ! -L "$dest_bin" ] && [ ! -e "$dest_unit" ] && [ ! -L "$dest_unit" ]; then
  echo 'No installed FRP Pilot Web files found.'
  exit 0
fi
systemctl --user show-environment >/dev/null || { echo 'No active systemd user manager; uninstall unchanged.' >&2; exit 1; }
mkdir -p "$bin_dir"
lock="$bin_dir/.frp-pilot-package.lock"
[ ! -L "$lock" ] && { [ ! -e "$lock" ] || [ -f "$lock" ]; } || exit 1
exec 9>"$lock"
flock -w 10 9 || exit 1
[ ! -L "$dest_bin" ] && { [ ! -e "$dest_bin" ] || [ -f "$dest_bin" ]; } &&
  [ -f "$dest_unit" ] && [ ! -L "$dest_unit" ] &&
  grep -Fxq 'Description=FRP Pilot Web Management (per-user)' "$dest_unit" &&
  grep -Fxq 'ExecStart=%h/.local/bin/frp-pilot --bind 127.0.0.1:8765 --data-dir %S/frp-pilot' "$dest_unit" || {
  echo 'Installation files not recognized; refusing removal.' >&2; exit 1;
}
# Keep rollback copies before removing the registration/files. Do not
# silently restart a previously running service when uninstall fails.
enabled=$(systemctl --user is-enabled frp-pilot.service 2>/dev/null || true)
case "$enabled" in enabled|disabled) ;; *) echo 'Service registration state is not recognized; refusing removal.' >&2; exit 1;; esac
bin_stage=$(mktemp -d "$bin_dir/.frp-pilot-remove.XXXXXX")
unit_stage=''
changed=0
success=0
cleanup() {
  rc=$?
  trap - EXIT HUP INT TERM
  rollback_ok=1
  if [ "$success" -eq 0 ] && [ "$changed" -eq 1 ]; then
    if [ -f "$bin_stage/previous" ]; then
      { cp -p "$bin_stage/previous" "$bin_stage/restore" && mv -fT "$bin_stage/restore" "$dest_bin"; } || rollback_ok=0
    fi
    { cp -p "$unit_stage/previous" "$unit_stage/restore" && mv -fT "$unit_stage/restore" "$dest_unit"; } || rollback_ok=0
    systemctl --user daemon-reload || rollback_ok=0
    if [ "$enabled" = enabled ]; then
      systemctl --user enable frp-pilot.service || rollback_ok=0
    fi
    echo 'Uninstall failed; previous files/registration restoration attempted. Service may be stopped.' >&2
  fi
  if [ "$rollback_ok" -eq 1 ]; then
    rm -rf "$bin_stage"
    [ -z "$unit_stage" ] || rm -rf "$unit_stage"
  else
    echo "Rollback not fully confirmed; inspect private stage directories: $bin_stage $unit_stage" >&2
    rc=1
  fi
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
unit_stage=$(mktemp -d "$(dirname "$dest_unit")/.frp-pilot-remove.XXXXXX")
[ ! -f "$dest_bin" ] || cp -p "$dest_bin" "$bin_stage/previous"
cp -p "$dest_unit" "$unit_stage/previous"
# Service must finish graceful shutdown before any binaries are removed.
changed=1
systemctl --user disable --now frp-pilot.service
state=$(systemctl --user is-active frp-pilot.service 2>/dev/null || true)
case "$state" in inactive|failed|unknown) ;; *) echo 'Service shutdown not confirmed; refusing removal.' >&2; exit 1;; esac
rm -f "$dest_unit" "$dest_bin"
systemctl --user daemon-reload
success=1
echo 'Data remains in XDG_STATE_HOME/frp-pilot (normally ~/.local/state/frp-pilot).'
