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
check_private_endpoint() {
  test "$(stat -c %a "$sock")" = 600
  test "$(stat -c %u "$sock")" = "$(id -u)"
  status=$(curl --noproxy '*' --max-time 5 --silent --show-error -o /dev/null -w '%{http_code}' \
    --unix-socket "$sock" http://localhost/api/v1/profiles)
  test "$status" = 401
  # Match only sockets owned by this fixture's daemon. Other services in
  # the runner share its network namespace and may have unrelated listeners.
  python3 -I - "$TRIM_PKGVAR/pilot/service.pid" "$sock" <<'PY'
import os
from pathlib import Path
import sys

pid, stamp = Path(sys.argv[1]).read_text().split()
proc = Path("/proc") / str(int(pid))
assert (proc / "stat").read_text().rsplit(") ", 1)[1].split()[19] == stamp
sockets = set()
for fd in (proc / "fd").iterdir():
    try:
        sockets.add(os.readlink(fd))
    except FileNotFoundError:
        pass  # completed HTTP request
rows = (proc / "net/unix").read_text().splitlines()[1:]
assert any(len(row) == 8 and row[7] == sys.argv[2] and f"socket:[{row[6]}]" in sockets
           for row in (line.split(maxsplit=7) for line in rows)), "missing owned management socket"
for family in ("tcp", "tcp6"):
    table = proc / "net" / family
    if table.exists():
        for line in table.read_text().splitlines()[1:]:
            fields = line.split()
            assert fields[3] != "0A" or f"socket:[{fields[9]}]" not in sockets, "unexpected TCP listener"
print("PASS private owner-only socket, anonymous request rejected, no daemon TCP listener")
PY
}
marker_fault
"$main" start
"$main" status
curl --noproxy '*' --max-time 5 --fail --silent --unix-socket "$sock" http://localhost/api/v1/health >/dev/null
check_private_endpoint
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
check_private_endpoint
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
