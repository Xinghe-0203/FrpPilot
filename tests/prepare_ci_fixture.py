#!/usr/bin/env python3
"""Download one official pinned native FRP fixture per runner and reuse it.

The manager's product download path remains independently exercised; this
only avoids re-downloading the external test frps/frpc fixture archive.
"""
import os
from pathlib import Path
import platform
import subprocess
import sys
import tarfile
import zipfile

from loopback_e2e import VERSION, get_fixture

root = Path(sys.argv[1]).resolve()
root.mkdir(mode=0o700, parents=True, exist_ok=False)
supplied = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
server = get_fixture(root, supplied)  # verifies complete archive SHA256 and native frps
system = platform.system()
arch = {"x86_64": "amd64", "AMD64": "amd64", "aarch64": "arm64", "ARM64": "arm64"}[platform.machine()]
stem = f"frp_{VERSION}_{system.lower()}_{arch}"
suffix = ".zip" if system == "Windows" else ".tar.gz"
archive = supplied or root / (stem + suffix)
name = "frpc.exe" if system == "Windows" else "frpc"
client = root / name
member = f"{stem}/{name}"
# Archive integrity has already been verified by the shared fixture helper;
# extract a single known member, never arbitrary paths or archive permissions.
if suffix == ".zip":
    with zipfile.ZipFile(archive) as z:
        info = z.getinfo(member)
        assert not info.is_dir() and info.file_size <= 64 * 1024 * 1024
        client.write_bytes(z.read(info))
else:
    with tarfile.open(archive, "r:gz") as t:
        info = t.getmember(member)
        assert info.isfile() and info.size <= 64 * 1024 * 1024
        with t.extractfile(info) as f:
            client.write_bytes(f.read(info.size + 1))
client.chmod(0o700)
assert VERSION in subprocess.check_output([str(client), "--version"], text=True)
print(f"Verified official FRP {VERSION} fixture for {system} {arch}")
if env_path := os.getenv("GITHUB_ENV"):
    with open(env_path, "a", encoding="utf-8") as env:
        print(f"FRP_ARCHIVE={archive}\nFRPC_VERIFY={client}", file=env)
