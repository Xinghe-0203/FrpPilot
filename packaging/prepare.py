"""Build scripts share one canonical version and architecture identity."""
import json, re, shutil, subprocess, sys, tomllib
from pathlib import Path
root = Path(__file__).resolve().parent.parent
def package_version(path):
    return re.search(r'^version\s*=\s*"([^"]+)"', path.read_text(), re.M).group(1)
version = package_version(root / "Cargo.toml")
assert package_version(root / "desktop/Cargo.toml") == version
config = json.loads((root/"desktop/tauri.conf.json").read_text())
assert config["version"] == version
for name in ("desktop", "web"):
    assert json.loads((root/name/"package.json").read_text())["version"] == version
    lock=json.loads((root/name/"package-lock.json").read_text())
    assert lock["version"] == lock["packages"][""]["version"] == version
for lock, package in (("Cargo.lock","frp-pilot"),("desktop/Cargo.lock","frp-pilot-desktop")):
    assert next(x["version"] for x in tomllib.loads((root/lock).read_text())["package"] if x["name"]==package) == version
assert re.search(r"^version=(.+)$", (root/"packaging/fnos/fpk/manifest").read_text(), re.M).group(1) == version
if len(sys.argv) > 1 and sys.argv[1] != "-":
    assert sys.argv[1] == "v"+version, "tag does not identify this source's version"
target = subprocess.check_output(["rustc","--print","host-tuple"], text=True).strip()
ext = ".exe" if sys.platform == "win32" else ""
src = root/"target"/"release"/("frp-pilot"+ext)
dest = root/"desktop"/"binaries"/("frp-pilot-"+target+ext)
dest.parent.mkdir(exist_ok=True)
shutil.copy2(src,dest)
print(target)
