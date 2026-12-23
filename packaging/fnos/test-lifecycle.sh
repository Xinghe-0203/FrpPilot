#!/bin/sh
# Local Linux wrapper smoke, not a simulated fnOS gateway or signature acceptance.
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
binary=$(readlink -f "${1:?daemon binary required}")
main="$base/fpk/cmd/main"
t=$(mktemp -d)
cleanup() {
  if "$main" stop; then rm -rf "$t"; else echo "Lifecycle cleanup failed; state retained at $t" >&2; fi
}
trap cleanup EXIT
mkdir "$t/target" "$t/var"
install -m755 "$binary" "$t/target/frp-pilot"
export TRIM_APPDEST="$t/target" TRIM_PKGVAR="$t/var"
sock="$TRIM_APPDEST/app.sock"
"$main" start
"$main" status
test "$(stat -c %a "$sock")" = 600
curl --fail --silent --unix-socket "$sock" http://localhost/api/v1/health >/dev/null
# Idempotent start should retain the same process.
first=$(cat "$TRIM_PKGVAR/pilot/service.pid")
"$main" start
test "$first" = "$(cat "$TRIM_PKGVAR/pilot/service.pid")"
"$main" stop
if "$main" status; then exit 1; fi
test ! -e "$sock"
test -f "$TRIM_PKGVAR/pilot/admin-password.hash"
"$main" start
"$main" status
"$main" stop
# A corrupt ownership marker is not silently discarded or used to kill a process.
printf 'invalid\n' > "$TRIM_PKGVAR/pilot/service.pid"
if "$main" start; then exit 1; fi
if "$main" stop; then exit 1; fi
test "$(cat "$TRIM_PKGVAR/pilot/service.pid")" = invalid
rm "$TRIM_PKGVAR/pilot/service.pid"
echo 'Linux package lifecycle wrapper passed; fnOS gateway still requires real NAS acceptance.'
