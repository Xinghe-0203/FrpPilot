"""Build scripts share one canonical version and architecture identity."""
import json, re, shutil, subprocess, sys
from pathlib import Path
root = Path(__file__).resolve().parent.parent
def package_version(path):
    return re.search(r'^version\s*=\s*"([^"]+)"', path.read_text(), re.M).group(1)
version = package_version(root / "Cargo.toml")
assert package_version(root / "desktop/Cargo.toml") == version
config = json.loads((root/"desktop/tauri.conf.json").read_text())
assert config["version"] == version
assert json.loads((root/"desktop/package.json").read_text())["version"] == version
if len(sys.argv) > 1 and sys.argv[1] != "-":
    assert sys.argv[1] == "v"+version, "tag does not identify this source's version"
target = subprocess.check_output(["rustc","--print","host-tuple"], text=True).strip()
ext = ".exe" if sys.platform == "win32" else ""
src = root/"target"/"release"/("frp-pilot"+ext)
dest = root/"desktop"/"binaries"/("frp-pilot-"+target+ext)
dest.parent.mkdir(exist_ok=True)
shutil.copy2(src,dest)
print(target)
