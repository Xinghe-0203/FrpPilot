#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
[ "$#" -eq 4 ] || { echo 'Usage: build.sh <native daemon> <x86|arm> <version> <output directory>' >&2; exit 1; }
case "$2" in x86|arm) ;; *) exit 1;; esac
printf '%s\n' "$3" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || exit 1
[ -x "$1" ] && [ ! -L "$1" ] || exit 1
binary=$(readlink -f "$1")
# Refuse wrong architecture/PE files before asking fnpack to bundle them.
python3 -I - "$binary" "$2" <<'PY'
import sys
with open(sys.argv[1], "rb") as f:
    data = f.read(64)
assert data[:6] == b"\x7fELF\x02\x01", "expected little-endian ELF64"
machine = int.from_bytes(data[18:20], "little")
assert machine == {"x86":62, "arm":183}[sys.argv[2]], "ELF architecture mismatch"
PY
command -v fnpack >/dev/null || { echo 'Install verified official fnpack first.' >&2; exit 1; }
mkdir -p "$4"
out=$(readlink -f "$4")
name="FRP-Pilot-fnos-$2-$3-unsigned.fpk"
[ ! -e "$out/$name" ] && [ ! -L "$out/$name" ] || { echo 'Output already exists.' >&2; exit 1; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/stage" "$tmp/out"
cp -a "$root/fpk/." "$tmp/stage/"
mkdir -p "$tmp/stage/wizard"
install -m755 "$binary" "$tmp/stage/app/frp-pilot"
install -m644 "$root/../../licenses/FRP-LICENSE.txt" "$tmp/stage/app/FRP-LICENSE.txt"
sed -i "s/^platform=.*/platform=$2/;s/^version=.*/version=$3/" "$tmp/stage/manifest"
# Local development package only. Official signing/real gateway acceptance required.
(cd "$tmp/out"; fnpack build --directory "$tmp/stage" --nosign)
find "$tmp" -type f -name '*.fpk' > "$tmp/packages"
[ "$(wc -l < "$tmp/packages")" -eq 1 ] || { echo 'Expected exactly one FPK.' >&2; exit 1; }
fpk=$(cat "$tmp/packages")
[ -s "$fpk" ]
python3 -I "$root/verify-fpk.py" "$fpk" "$tmp/stage" "$binary" "$2" "$3"
install -m644 "$fpk" "$out/$name"
(cd "$out"; sha256sum "$name" > "$name.sha256")
