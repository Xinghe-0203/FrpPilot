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
# Inject actual marker publication failure only after the new daemon has
# bound its filesystem socket. The wrapper immediately sends TERM: this
# reproduces the publication/readiness race rather than a pre-bind failure.
mkdir "$t/mock"
real_mv=$(command -v mv)
export PILOT_TEST_MARKER_OBSERVED="$t/mock/saw-socket"
cat > "$t/mock/mv" <<MOCK
#!/bin/sh
case "\${2:-}" in
  */service.pid.new)
    for _ in \$(seq 1 1500); do
      if [ -S "\$TRIM_APPDEST/app.sock" ]; then
        : > "\$PILOT_TEST_MARKER_OBSERVED"
        exit 1
      fi
      sleep .02
    done
    echo "Publication fault fixture did not observe socket bind" >&2
    exit 1
    ;;
esac
exec "$real_mv" "\$@"
MOCK
chmod +x "$t/mock/mv"
marker_fault() {
  rm -f "$PILOT_TEST_MARKER_OBSERVED"
  if PATH="$t/mock:$PATH" "$main" start; then exit 1; fi
  test -f "$PILOT_TEST_MARKER_OBSERVED"
  test ! -e "$sock"
  test ! -L "$sock"
  test ! -e "$TRIM_PKGVAR/pilot/service.pid"
  test ! -L "$TRIM_PKGVAR/pilot/service.pid"
  test ! -e "$TRIM_PKGVAR/pilot/service.pid.new"
  test ! -L "$TRIM_PKGVAR/pilot/service.pid.new"
  echo 'Injected post-bind marker failure recovered the owned service/socket'
}
marker_fault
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
# Previous launch diagnostics are bounded before starting another process.
dd if=/dev/zero of="$TRIM_PKGVAR/pilot/service.log" bs=1024 count=400 2>/dev/null
"$main" start
test "$(stat -c %s "$TRIM_PKGVAR/pilot/service.log")" -lt 307200
"$main" stop
# Repeat marker-publication fault recovery after normal lifecycle use.
marker_fault
marker_fault
"$main" start
"$main" stop
# A corrupt ownership marker is not silently discarded or used to kill a process.
printf 'invalid\n' > "$TRIM_PKGVAR/pilot/service.pid"
if "$main" start; then exit 1; fi
if "$main" stop; then exit 1; fi
test "$(cat "$TRIM_PKGVAR/pilot/service.pid")" = invalid
rm "$TRIM_PKGVAR/pilot/service.pid"
echo 'Linux package lifecycle wrapper passed; fnOS gateway still requires real NAS acceptance.'
