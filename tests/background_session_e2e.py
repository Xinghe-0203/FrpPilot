#!/usr/bin/env python3
"""Exercise the actual current-user background daemon without scheduler changes.

Uses only disposable state, no FRP profiles and no privileged operations. This
checks runtime identity/ownership and native auth, not Windows boot triggering.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot_daemon_e2e import action, connection, descriptor, request


def check_boot_imports(binary):
    """Check the actual MSVC service PE, including ARM64. Skip delay imports.

    A service that imports USER32 directly (or SHELL32 on Windows 10) can
    fail DLL initialization before it can report its own startup result.
    """
    import struct

    image = binary.read_bytes()
    def unpack(fmt, offset):
        return struct.unpack_from("<" + fmt, image, offset)

    pe, = unpack("I", 0x3C)
    assert image[pe:pe+4] == b"PE\0\0"
    count, = unpack("H", pe + 6)
    header_length, = unpack("H", pe + 20)
    header = pe + 24
    assert unpack("H", header) == (0x20B,), "Expected a PE32+ service"
    sections = [unpack("III", header + header_length + 40*i + 12) for i in range(count)]

    def offset(rva):
        for address, size, raw in sections:
            if address <= rva < address + size:
                return raw + rva - address
        raise AssertionError("Missing PE import section")

    imports, length = unpack("II", header + 112 + 8)
    names = set()
    for index in range(length // 20):
        name, = unpack("I", offset(imports) + index * 20 + 12)
        if not name:
            break
        start = offset(name)
        names.add(image[start:image.index(b"\0", start)].lower())
    assert b"kernel32.dll" in names
    forbidden = names & {b"user32.dll", b"shell32.dll"}
    assert not forbidden, f"Interactive DLLs in early boot imports: {sorted(forbidden)}"
    print("PASS Windows service has no eager USER32 or SHELL32 imports")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pilot", required=True, type=Path)
    args = parser.parse_args()
    binary = args.pilot.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pilot-background-session-") as temporary:
        root = Path(temporary) / "state"
        env = dict(os.environ)
        for key in ("FRP_PILOT_DESKTOP_TOKEN", "FRP_PILOT_PASSWORD", "FRP_PILOT_UNIX_SOCKET", "FRP_PILOT_BIND",
                    "FRP_PILOT_SECURE_COOKIE", "FRP_PILOT_COOKIE_PATH", "FRP_PILOT_GITHUB_METADATA_TOKEN"):
            env.pop(key, None)
        command = [str(binary), "--desktop-background", "--bind", "127.0.0.1:0", "--data-dir", str(root), "--no-auto-download"]
        if os.name == "nt":
            import ctypes
            check_boot_imports(binary)
            if ctypes.windll.shell32.IsUserAnAdmin():
                denied = subprocess.run(command, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL, timeout=20)
                assert denied.returncode in (41, 42), "An elevated/built-in Windows identity was not rejected"
                assert not root.exists(), "Rejected identity wrote background state"
                print("PASS actual elevated/built-in Windows background identity rejected before storage access")
                return
        process = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        endpoint = None
        try:
            until = time.monotonic() + 30
            while time.monotonic() < until:
                if process.poll() is not None:
                    raise RuntimeError(f"Background identity/ownership preflight failed: exit {process.returncode}")
                endpoint = descriptor(root / "desktop-endpoint.json")
                if endpoint:
                    break
                time.sleep(.1)
            assert endpoint, "Background endpoint did not become ready"
            origin = endpoint["origin"]
            request(connection(), origin, "GET", "/api/v1/profiles", expected=401)
            opener, _ = action(endpoint, "attach")
            session = request(opener, origin, "GET", "/api/v1/session")
            assert session["authenticated"] and session["desktop_session"]
            assert request(opener, origin, "GET", "/api/v1/profiles") == []
            status = json.loads((root / "desktop-startup-status.json").read_text())
            assert status["state"] == "ready", status["state"]
            duplicate = subprocess.run(command, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, timeout=20)
            assert duplicate.returncode != 0, "A second manager acquired the same data directory"
            assert process.poll() is None
            action(endpoint, "stop")
            assert process.wait(timeout=95) == 0
            assert not (root / "desktop-endpoint.json").exists()
            final = json.loads((root / "desktop-startup-status.json").read_text())
            assert final["state"] == "stopped"
            print("PASS actual current-user background identity, private native session, singleton and authenticated shutdown")
        finally:
            if process.poll() is None and endpoint:
                try:
                    action(endpoint, "stop")
                    process.wait(timeout=95)
                except Exception:
                    pass
            if process.poll() is None:
                # Only this isolated, profile-free child is ever terminated.
                process.kill()
                process.wait(timeout=10)


if __name__ == "__main__":
    main()
