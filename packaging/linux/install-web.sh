#!/bin/sh
set -eu
umask 077
[ "$(id -u)" -ne 0 ] || { echo 'Run as the intended unprivileged user.' >&2; exit 1; }
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
binary="$root/frp-pilot"
unit="$root/frp-pilot.service"
[ -f "$binary" ] && [ ! -L "$binary" ] && [ -f "$unit" ] && [ ! -L "$unit" ] || {
  echo 'Missing regular frp-pilot binary or service unit.' >&2; exit 1;
}
# A failed systemd connection is not evidence that a service is stopped.
systemctl --user show-environment >/dev/null || { echo 'No active systemd user manager; installation unchanged.' >&2; exit 1; }
bin_dir="$HOME/.local/bin"
unit_dir="$HOME/.config/systemd/user"
dest_bin="$bin_dir/frp-pilot"
dest_unit="$unit_dir/frp-pilot.service"
mkdir -p "$bin_dir" "$unit_dir"
lock="$bin_dir/.frp-pilot-package.lock"
[ ! -L "$lock" ] && { [ ! -e "$lock" ] || [ -f "$lock" ]; } || exit 1
exec 9>"$lock"
flock -w 10 9 || { echo 'Another FRP Pilot packaging operation is running.' >&2; exit 1; }
state=$(systemctl --user is-active frp-pilot.service 2>/dev/null || true)
case "$state" in inactive|failed|unknown) ;; *) echo 'Stop existing service before replacing executable.' >&2; exit 1;; esac
# A prior official unit identifies an existing managed installation. Refuse
# unknown collisions and indirect final paths instead of replacing arbitrary files.
for path in "$dest_bin" "$dest_unit"; do
  [ ! -L "$path" ] && { [ ! -e "$path" ] || [ -f "$path" ]; } || {
    echo 'Existing installation path is not a regular file; refusing replacement.' >&2; exit 1;
  }
done
if [ -e "$dest_bin" ] || [ -e "$dest_unit" ]; then
  [ -f "$dest_unit" ] && grep -Fxq 'Description=FRP Pilot Web Management (per-user)' "$dest_unit" &&
    grep -Fxq 'ExecStart=%h/.local/bin/frp-pilot --bind 127.0.0.1:8765 --data-dir %S/frp-pilot' "$dest_unit" || {
      echo 'Existing installation path is not a recognized FRP Pilot service; refusing replacement.' >&2; exit 1;
    }
fi
bin_stage=$(mktemp -d "$bin_dir/.frp-pilot-stage.XXXXXX")
unit_stage=''
changed_bin=0
changed_unit=0
success=0
cleanup() {
  rc=$?
  trap - EXIT HUP INT TERM
  rollback_ok=1
  if [ "$success" -eq 0 ]; then
    # Restore only files replaced by this invocation. Keep rollback copies if
    # any restoration/reload fails so a local administrator can recover.
    if [ "$changed_unit" -eq 1 ]; then
      if [ -f "$unit_stage/previous" ]; then
        { cp -p "$unit_stage/previous" "$unit_stage/restore" && mv -fT "$unit_stage/restore" "$dest_unit"; } || rollback_ok=0
      else rm -f "$dest_unit" || rollback_ok=0
      fi
    fi
    if [ "$changed_bin" -eq 1 ]; then
      if [ -f "$bin_stage/previous" ]; then
        { cp -p "$bin_stage/previous" "$bin_stage/restore" && mv -fT "$bin_stage/restore" "$dest_bin"; } || rollback_ok=0
      else rm -f "$dest_bin" || rollback_ok=0
      fi
    fi
    if [ "$changed_unit" -eq 1 ] || [ "$changed_bin" -eq 1 ]; then
      systemctl --user daemon-reload || rollback_ok=0
    fi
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
unit_stage=$(mktemp -d "$unit_dir/.frp-pilot-stage.XXXXXX")
[ ! -f "$dest_bin" ] || cp -p "$dest_bin" "$bin_stage/previous"
[ ! -f "$dest_unit" ] || cp -p "$dest_unit" "$unit_stage/previous"
install -m 0755 "$binary" "$bin_stage/new"
install -m 0644 "$unit" "$unit_stage/new"
# Set rollback flags before rename so interruption between rename and next
# shell instruction cannot strand a partial upgrade.
changed_bin=1
mv -fT "$bin_stage/new" "$dest_bin"
changed_unit=1
mv -fT "$unit_stage/new" "$dest_unit"
systemctl --user daemon-reload
success=1
echo 'Installed. Start: systemctl --user enable --now frp-pilot.service'
