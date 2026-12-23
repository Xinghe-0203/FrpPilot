#!/bin/sh
# Disposable filesystem/command failure injection. Actual systemd user-manager
# installation/start/stop/uninstall is separately qualified by native CI.
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
export HOME="$t/home" MOCK_STATE="$t/state" MOCK_FAIL="$t/fail"
mkdir "$HOME" "$t/bin" "$t/package"
cp "$base/install-web.sh" "$base/uninstall-web.sh" "$base/frp-pilot.service" "$t/package/"
export PATH="$t/bin:$PATH"
cat > "$t/bin/systemctl" <<'MOCK'
#!/bin/sh
set -eu
[ "$1" = --user ]; shift
case "$1" in
show-environment) [ ! -f "$MOCK_FAIL.bus" ];;
is-active) cat "$MOCK_STATE"; [ "$(cat "$MOCK_STATE")" = active ];;
is-enabled) printf 'enabled\n';;
enable) :;;
daemon-reload)
  if [ -f "$MOCK_FAIL.reload" ]; then rm "$MOCK_FAIL.reload"; exit 1; fi;;
disable) printf 'inactive\n' > "$MOCK_STATE";;
*) exit 1;;
esac
MOCK
chmod +x "$t/bin/systemctl"
printf 'inactive\n' > "$MOCK_STATE"
printf 'fixture version 1\n' > "$t/package/frp-pilot"
install="$t/package/install-web.sh"
uninstall="$t/package/uninstall-web.sh"
dest="$HOME/.local/bin/frp-pilot"
unit="$HOME/.config/systemd/user/frp-pilot.service"
"$install"
test "$(cat "$dest")" = 'fixture version 1'
cmp "$unit" "$base/frp-pilot.service"
# Roll back prior executable and unit after daemon reload fails.
printf 'fixture version 2\n' > "$t/package/frp-pilot"
printf '\n# changed test unit\n' >> "$t/package/frp-pilot.service"
touch "$MOCK_FAIL.reload"
if "$install"; then exit 1; fi
test "$(cat "$dest")" = 'fixture version 1'
cmp "$unit" "$base/frp-pilot.service"
# Do not mutate files if user manager is absent or service active.
touch "$MOCK_FAIL.bus"
if "$install"; then exit 1; fi
if "$uninstall"; then exit 1; fi
rm "$MOCK_FAIL.bus"
printf 'active\n' > "$MOCK_STATE"
if "$install"; then exit 1; fi
test "$(cat "$dest")" = 'fixture version 1'
printf 'inactive\n' > "$MOCK_STATE"
"$install"
test "$(cat "$dest")" = 'fixture version 2'
cmp "$unit" "$t/package/frp-pilot.service"
# Fresh unrecognized collisions never get replaced or removed.
cp "$unit" "$t/safe-unit"
printf 'unrelated service\n' > "$unit"
if "$install"; then exit 1; fi
if "$uninstall"; then exit 1; fi
test "$(cat "$unit")" = 'unrelated service'
cp "$t/safe-unit" "$unit"
touch "$MOCK_FAIL.reload"
if "$uninstall"; then exit 1; fi
test "$(cat "$dest")" = 'fixture version 2'
cmp "$unit" "$t/safe-unit"
"$uninstall"
test ! -e "$dest"; test ! -e "$unit"
"$uninstall"
# Failed first installation rolls back both newly created files.
touch "$MOCK_FAIL.reload"
if "$install"; then exit 1; fi
test ! -e "$dest"; test ! -e "$unit"
echo 'Linux Web installation transaction and failure recovery tests passed.'
