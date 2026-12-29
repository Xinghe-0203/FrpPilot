#!/usr/bin/env python3
"""Build the standalone repair tool after the Windows x64 Tauri installer."""
import argparse
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import tomllib


def find_makensis() -> Path:
    # The pinned Tauri CLI installs NSIS here when building its machine installer.
    if local := os.environ.get("LOCALAPPDATA"):
        cached = Path(local) / "tauri/NSIS-3.13/Bin/makensis.exe"
        if cached.is_file():
            return cached
    if installed := shutil.which("makensis.exe"):
        return Path(installed)
    raise RuntimeError("Build the Tauri NSIS installer first or add makensis.exe to PATH")


def build(destination: Path) -> Path:
    if platform.system() != "Windows" or platform.machine().lower() not in ("amd64", "x86_64"):
        raise RuntimeError("Build the repair tool on the Windows x64 qualification host")
    compiler = find_makensis()
    source = Path(__file__).resolve().with_name("repair.nsi")
    manifest = source.parents[2] / "Cargo.toml"
    version = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["version"]
    destination = destination.resolve()
    destination.mkdir(parents=True, exist_ok=True)
    output = destination / "FRP-Pilot-Repair.exe"
    with tempfile.TemporaryDirectory(dir=destination) as temporary:
        staged = Path(temporary) / output.name
        subprocess.run(
            [str(compiler), "/V2", f"/DOUTPUTFILE={staged}", f"/DAPPVERSION={version}", str(source)],
            check=True,
        )
        with staged.open("rb") as stream:
            if stream.read(2) != b"MZ":
                raise RuntimeError("NSIS did not produce the expected Windows executable")
        staged.replace(output)
    return output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    print(build(parser.parse_args().destination))
