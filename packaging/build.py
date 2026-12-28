#!/usr/bin/env python3
"""Build one native distribution; desktop, server and NAS have separate lifecycles."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent
PROFILES = {
    "windows-desktop": {"system": "Windows", "tools": ("cargo", "rustc", "npm")},
    "linux-desktop": {"system": "Linux", "tools": ("cargo", "rustc", "npm", "pkg-config")},
    "linux-server": {"system": "Linux", "tools": ("cargo", "rustc", "npm")},
    "fnos": {"system": "Linux", "tools": ("cargo", "rustc", "npm", "bash", "fnpack", "python3")},
}


def native_arch(machine: str) -> str:
    aliases = {"amd64": "x64", "x86_64": "x64", "arm64": "arm64", "aarch64": "arm64"}
    try:
        return aliases[machine.lower()]
    except KeyError:
        raise ValueError(f"Unsupported native CPU architecture: {machine}") from None


def run(args: list[str], cwd: Path = ROOT, env: dict[str, str] | None = None) -> None:
    # On Windows npm is a .cmd launcher. Passing its resolved path keeps
    # subprocess independent of shell=True and shell command interpolation.
    resolved = shutil.which(args[0])
    if resolved:
        args = [resolved, *args[1:]]
    print("+ " + " ".join(args), flush=True)
    subprocess.run(args, cwd=cwd, env=env, check=True)


def server_archive(binary: Path, destination: Path) -> None:
    files = {
        "frp-pilot": binary,
        "install-web.sh": ROOT / "packaging/linux/install-web.sh",
        "uninstall-web.sh": ROOT / "packaging/linux/uninstall-web.sh",
        "frp-pilot.service": ROOT / "packaging/linux/frp-pilot.service",
        "README.md": ROOT / "packaging/linux/README.md",
        "FRP-LICENSE.txt": ROOT / "licenses/FRP-LICENSE.txt",
    }
    with tarfile.open(destination, "w:gz") as archive:
        for name, source in files.items():
            info = archive.gettarinfo(str(source), arcname=name)
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.mode = 0o755 if name == "frp-pilot" or name.endswith(".sh") else 0o644
            with source.open("rb") as stream:
                archive.addfile(info, stream)


def finalize_package(profile: str, arch: str, asset: Path, env: dict[str, str]) -> None:
    destination = asset.parent
    assets = [asset]
    if profile == "windows-desktop" and arch == "x64":
        run([sys.executable, "packaging/windows/build_repair.py", str(destination)], env=env)
        assets.append(destination / "FRP-Pilot-Repair.exe")
    lines = []
    for output in sorted(assets):
        with output.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        lines.append(f"{digest}  {output.name}\n")
        print(f"Built {output}\nSHA-256 {digest}")
    (destination / "SHA256SUMS").write_bytes("".join(lines).encode("utf-8"))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", choices=PROFILES)
    parser.add_argument("--frp-archive", type=Path, help="official pinned native FRP archive; verified by build.rs")
    parser.add_argument("--output", type=Path, default=ROOT / "artifacts/packages")
    parser.add_argument("--check", action="store_true", help="report native profile prerequisites without building")
    args = parser.parse_args()
    profile = PROFILES[args.profile]
    system = platform.system()
    if system != profile["system"]:
        parser.error(f"{args.profile} must be built on {profile['system']}; this host is {system}")
    try:
        arch = native_arch(platform.machine())
    except ValueError as error:
        parser.error(str(error))
    missing = [tool for tool in profile["tools"] if not shutil.which(tool)]
    if system == "Windows":
        vswhere = Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "Microsoft Visual Studio/Installer/vswhere.exe"
        vc_component = "Microsoft.VisualStudio.Component.VC.Tools.ARM64" if arch == "arm64" else "Microsoft.VisualStudio.Component.VC.Tools.x86.x64"
        cpp_ready = vswhere.is_file() and bool(subprocess.check_output(
            [str(vswhere), "-latest", "-products", "*", "-requires", vc_component, "-property", "installationPath"],
            text=True,
        ).strip())
        if not cpp_ready and not (shutil.which("cl") and shutil.which("link")):
            missing.append("Microsoft C++ Build Tools with Windows SDK")
    if args.profile == "linux-desktop" and not missing:
        for library in ("webkit2gtk-4.1", "gtk+-3.0"):
            if subprocess.run(["pkg-config", "--exists", library], check=False).returncode:
                missing.append(library + " development files")
    try:
        distribution = platform.freedesktop_os_release() if system == "Linux" else {"ID": "windows", "VERSION_ID": platform.version()}
    except OSError:
        distribution = {"ID": "linux", "VERSION_ID": "unknown"}
    print(json.dumps({"profile": args.profile, "arch": arch, "distribution": distribution.get("ID"),
                      "distribution_version": distribution.get("VERSION_ID"), "missing": missing}, ensure_ascii=False, indent=2))
    if missing:
        parser.error("Missing prerequisites: " + ", ".join(missing))
    if args.check:
        return 0
    if not args.frp_archive or not args.frp_archive.is_file():
        parser.error("--frp-archive must name the official pinned archive for this native host")
    # Refuse a cross target accidentally selected by a persistent Cargo config.
    expected_target = {("Windows", "x64"): "x86_64-pc-windows-msvc", ("Windows", "arm64"): "aarch64-pc-windows-msvc",
                       ("Linux", "x64"): "x86_64-unknown-linux-gnu", ("Linux", "arm64"): "aarch64-unknown-linux-gnu"}[(system, arch)]
    configured = os.environ.get("CARGO_BUILD_TARGET")
    if configured and configured != expected_target:
        parser.error(f"CARGO_BUILD_TARGET={configured} does not match native profile {expected_target}")
    if subprocess.check_output([shutil.which("rustc"), "--print", "host-tuple"], text=True).strip() != expected_target:
        parser.error(f"Use the native Rust toolchain: {expected_target}")
    env = dict(os.environ, FRP_PILOT_BUNDLED_ARCHIVE=str(args.frp_archive.resolve()))
    env.pop("CARGO_BUILD_TARGET", None)
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    destination = args.output.resolve() / f"{args.profile}-{arch}"
    destination.mkdir(parents=True, exist_ok=True)
    run(["npm", "ci"], ROOT / "web", env)
    run(["npm", "run", "build"], ROOT / "web", env)
    # Explicit --target prevents a per-user Cargo configuration from silently
    # producing a foreign ABI. prepare.py expects the canonical release path.
    run(["cargo", "build", "--locked", "--release", "--features", "bundled-frp", "--target", expected_target], env=env)
    filename = "frp-pilot.exe" if system == "Windows" else "frp-pilot"
    native_binary = ROOT / "target" / expected_target / "release" / filename
    binary = ROOT / "target/release" / filename
    binary.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(native_binary, binary)
    run([sys.executable, "packaging/check_runtime.py", str(binary)], env=env)
    if args.profile.endswith("desktop"):
        run([sys.executable, "packaging/prepare.py", "-"], env=env)
        run(["npm", "ci", "--ignore-scripts"], ROOT / "desktop", env)
        extension, folder = ("exe", "nsis") if system == "Windows" else ("deb", "deb")
        run(["npm", "exec", "--", "tauri", "build", "--bundles", folder, "--target", expected_target, "--", "--locked"], ROOT / "desktop", env)
        candidates = list((ROOT / "desktop/target" / expected_target / "release/bundle" / folder).glob("*." + extension))
        if len(candidates) != 1:
            raise RuntimeError("Expected exactly one installer; move old bundle outputs before building")
        asset = destination / f"FRP-Pilot-{'windows' if system == 'Windows' else 'linux'}-{arch}.{extension}"
        shutil.copy2(candidates[0], asset)
    elif args.profile == "linux-server":
        asset = destination / f"FRP-Pilot-web-linux-{arch}.tar.gz"
        server_archive(binary, asset)
    else:
        run(["bash", "packaging/fnos/build.sh", str(binary), "x86" if arch == "x64" else "arm", version, str(destination)], env=env)
        asset = destination / f"FRP-Pilot-fnos-{'x86' if arch == 'x64' else 'arm'}-{version}-unsigned.fpk"
    finalize_package(args.profile, arch, asset, env)
    print("Run native installation, restart and forwarding acceptance before publishing.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
