#!/bin/bash
# Runs only in the disposable official Debian bookworm / Node container.
set -euo pipefail
. /etc/os-release
[[ "$ID" = debian && "$VERSION_ID" = 12 ]]
[[ "$(uname -m)" = "$EXPECTED_MACHINE" ]]
[[ "$(getconf GNU_LIBC_VERSION)" = 'glibc 2.36' ]]
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends ca-certificates curl build-essential pkg-config libssl-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf xvfb xauth dbus-x11 python3 python3-venv binutils
useradd --create-home --shell /bin/bash pilotbuild
mkdir /build
# Copy immutable checkout, excluding mounts and git metadata.
tar -C /source --exclude='./.git' --exclude='./baseline-out' -cf - . | tar -C /build -xf -
chown -R pilotbuild:pilotbuild /build
cd /build
runuser -u pilotbuild -- bash -c '
  set -euo pipefail
  curl --proto "=https" --tlsv1.2 --fail --silent --show-error https://sh.rustup.rs -o /tmp/rustup-init.sh
  sh /tmp/rustup-init.sh -y --default-toolchain 1.100.1 --profile minimal
  export PATH="$HOME/.cargo/bin:$PATH"
  test "$(rustc --print host-tuple)" = "$EXPECTED_MACHINE-unknown-linux-gnu"
  (cd web && npm ci && npm run test && npm run build)
  python3 tests/prepare_ci_fixture.py "$HOME/frp-fixture"
  archive=$(find "$HOME/frp-fixture" -maxdepth 1 -name "*.tar.gz")
  [[ -f "$archive" ]]
  export FRP_PILOT_BUNDLED_ARCHIVE="$archive"
  cargo test --locked --all-targets --features bundled-frp
  cargo build --locked --release --features bundled-frp
  python3 packaging/check_runtime.py target/release/frp-pilot
  python3 tests/loopback_e2e.py --archive "$archive" --pilot target/release/frp-pilot
  python3 tests/protocol_e2e.py --archive "$archive" --pilot target/release/frp-pilot
  python3 packaging/prepare.py -
  (cd desktop && cargo test --locked && npm ci --ignore-scripts && npm run build:linux)
'
deb=$(find desktop/target/release/bundle/deb -type f -name '*.deb')
[[ -f "$deb" ]]
[[ "$(dpkg-deb -f "$deb" Architecture)" = "$(dpkg --print-architecture)" ]]
apt-get install -y "$PWD/$deb"
package=$(dpkg-deb -f "$deb" Package)
launcher=$(dpkg -L "$package" | grep -E '/applications/[^/]+\.desktop$')
# Verify package-manager and desktop-menu metadata in the installed artifact.
test -n "$launcher" && test -f "$launcher"
description=$(dpkg-deb -f "$deb" Description)
test -n "$description" && [[ "$description" != *'(none)'* ]]
grep -Eq '^Categories=([^;]+;)*Utility;' "$launcher"
grep -Fxq 'Exec=frp-pilot-desktop' "$launcher"
cmp target/release/frp-pilot /usr/bin/frp-pilot
license_path=$(dpkg -L "$(dpkg-deb -f "$deb" Package)" | grep '/FRP-LICENSE.txt$')
[[ -f "$license_path" ]]
cmp licenses/FRP-LICENSE.txt "$license_path"
# Reject new GLIBC ABI needs, including weak references, in all shipped ELF files.
for binary in /usr/bin/frp-pilot /usr/bin/frp-pilot-desktop; do
  readelf --version-info "$binary" > /tmp/elf-version.txt
  python3 - /tmp/elf-version.txt <<'PY'
import re, sys
text = open(sys.argv[1]).read()
versions = {tuple(map(int, v.split('.'))) for v in re.findall(r'Name: GLIBC_(\d+(?:\.\d+)+)', text)}
assert versions and all(v <= (2, 36) for v in versions), sorted(versions)
PY
  ldd "$binary" | tee /tmp/elf-deps.txt
  if grep -q 'not found' /tmp/elf-deps.txt; then exit 1; fi
done
runuser -u pilotbuild -- python3 packaging/check_runtime.py /usr/bin/frp-pilot
for flag in smoke autostart recovery; do
  runuser -u pilotbuild -- timeout 180s xvfb-run -a dbus-run-session -- env LIBGL_ALWAYS_SOFTWARE=1 "frp-pilot-desktop" "--$flag-test"
done
apt-get install -y --reinstall "$PWD/$deb"
runuser -u pilotbuild -- timeout 180s xvfb-run -a dbus-run-session -- env LIBGL_ALWAYS_SOFTWARE=1 frp-pilot-desktop --smoke-test
apt-get remove -y "$(dpkg-deb -f "$deb" Package)"
if command -v frp-pilot-desktop; then exit 1; fi
cp "$deb" "/out/FRP-Pilot-linux-$ARCH.deb"
mkdir /tmp/web-package
cp target/release/frp-pilot packaging/linux/{install-web.sh,uninstall-web.sh,frp-pilot.service,README.md} licenses/FRP-LICENSE.txt /tmp/web-package/
tar -C /tmp/web-package -czf "/out/FRP-Pilot-web-linux-$ARCH.tar.gz" .
(cd /out && sha256sum FRP-Pilot-* > SHA256SUMS)
