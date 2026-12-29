#!/usr/bin/env python3
"""Native owned desktop pipe reconnect regression (no GUI assumptions)."""
import argparse
import hashlib
import http.cookiejar
import json
import os
from pathlib import Path
import queue
import re
import secrets
import subprocess
import tempfile
import threading
import urllib.error
import urllib.request


def check_public_update(opener, origin, csrf, package):
    """Opt in with a trusted newer package. Compare streamed bytes, never install."""
    package = package.resolve(strict=True)
    assert re.fullmatch(r"FRP-Pilot-(windows-(x64|arm64)\.exe|linux-(x64|arm64)\.deb)", package.name)
    with package.open("rb") as file:
        expected = hashlib.file_digest(file, "sha256").hexdigest()

    def fetch(suffix="", payload=None):
        req = urllib.request.Request(origin + "/api/v1/app-update" + suffix,
            headers={"Origin": origin, "X-CSRF-Token": csrf, "Content-Type": "application/json"},
            data=json.dumps(payload).encode() if payload is not None else None)
        return opener.open(req, timeout=360)

    with fetch() as response:
        update = json.load(response)
    assert update["update_available"] and update["compatible_version"], update["status"]
    version = update["compatible_version"]
    assert update["asset"]["name"] == package.name and update["asset"]["sha256"] == expected
    with fetch("/prepare", {"version": version}) as response:
        prepared = json.load(response)
    assert prepared["name"] == package.name and prepared["sha256"] == expected
    assert re.fullmatch(r"[A-Za-z0-9_-]{43}", prepared["ticket"])
    digest, size = hashlib.sha256(), 0
    with fetch("/download/" + prepared["ticket"]) as response:
        while chunk := response.read(65536):
            size += len(chunk)
            assert size <= prepared["size"]
            digest.update(chunk)
    assert digest.hexdigest() == expected and size == package.stat().st_size == prepared["size"]
    print(f"PASS desktop {update['current_version']} -> {version}, {package.name}, {size} verified bytes, no install")


def check_boot_identity(binary, directory, env):
    """Ordinary Windows account only. Never registers or runs a system task."""
    assert os.name == "nt"
    args = [str(binary), "--desktop-background", "--bind", "127.0.0.1:0",
            "--data-dir", str(directory)]
    clean = dict(env)
    clean.pop("FRP_PILOT_DESKTOP_TOKEN", None)

    def run(expected):
        result = subprocess.run(args, env=clean, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=15)
        assert result.returncode == expected, (result.returncode, expected)

    run(47)
    with_boot_challenge(directory, lambda: run(0))
    run(47)
    assert not (directory / "desktop-boot-reply").exists()
    assert not (directory / "desktop-endpoint.json").exists()
    print("PASS: private one-shot task identity check preserves interactive lock and rejects replay")


def with_boot_challenge(directory, invoke):
    request = directory / "desktop-boot-check"
    reply = directory / "desktop-boot-reply"
    assert not reply.exists()
    # The desktop uses FILE_FLAG_DELETE_ON_CLOSE and keeps its handle open.
    fd = os.open(request, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_TEMPORARY | os.O_BINARY)
    with os.fdopen(fd, "wb") as f:
        nonce = secrets.token_hex(16).encode("ascii")
        f.write(nonce)
        f.flush()
        os.fsync(f.fileno())
        invoke()
        assert reply.read_bytes() == nonce
    reply.unlink()
    assert not request.exists()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--pilot", required=True, type=Path)
    parser.add_argument("--check-update-against", type=Path,
                        help="online opt-in: check an older desktop service against a verified current release package")
    parser.add_argument("--check-boot-identity", action="store_true",
                        help="also exercise boot checks as an unelevated Windows user")
    args = parser.parse_args()
    binary = args.pilot.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pilot-reconnect-") as root:
        initial = secrets.token_hex(24)
        env = dict(os.environ, FRP_PILOT_DESKTOP_TOKEN=initial)
        for name in ("FRP_PILOT_PASSWORD", "FRP_PILOT_UNIX_SOCKET", "FRP_PILOT_SECURE_COOKIE", "FRP_PILOT_COOKIE_PATH"):
            env.pop(name, None)
        p = subprocess.Popen([str(binary), "--desktop", "--bind", "127.0.0.1:0", "--data-dir", str(Path(root)/"state"), "--no-auto-download"],
                             env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, text=False)
        replies = queue.Queue()

        def reader():
            for line in iter(p.stdout.readline, b""):
                if line.startswith(b"FRP_PILOT_"):
                    replies.put(line.decode("ascii").strip())
        t = threading.Thread(target=reader, daemon=True)
        t.start()
        try:
            ready = replies.get(timeout=30)
            assert ready.startswith("FRP_PILOT_READY http://127.0.0.1:")
            origin = ready.split()[1].rstrip("/")
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

            def request(path, method="GET", csrf=None, expect=200):
                headers = {"Origin": origin}
                if csrf: headers["X-CSRF-Token"] = csrf
                req = urllib.request.Request(origin + path, headers=headers, method=method, data=b"" if method=="POST" else None)
                try:
                    with opener.open(req, timeout=10) as res:
                        assert res.status == expect
                        return res.read()
                except urllib.error.HTTPError as e:
                    assert e.code == expect, (path.split("?")[0], e.code, expect)
                    return e.read()

            request("/bootstrap?token="+initial)
            session = json.loads(request("/api/v1/session"))
            assert session["authenticated"] and session["desktop_session"]
            if args.check_boot_identity:
                check_boot_identity(binary, Path(root)/"state", env)
                assert p.poll() is None
                assert json.loads(request("/api/v1/session"))["csrf_token"] == session["csrf_token"]
            csrf = session["csrf_token"]
            if args.check_update_against:
                check_public_update(opener, origin, csrf, args.check_update_against)
            request("/api/v1/logout", "POST", expect=403)
            request("/api/v1/logout", "POST", csrf=csrf)
            logged_out = json.loads(request("/api/v1/session"))
            assert not logged_out["authenticated"] and not logged_out["desktop_session"]
            # Browser navigation alone has no auth effect; private inherited
            # pipe remains the only way to mint an additional token.
            request("/__native/reconnect", expect=404)
            assert not json.loads(request("/api/v1/session"))["authenticated"]
            request("/bootstrap?token="+initial, expect=403)
            p.stdin.write(b"!" * 32); p.stdin.flush()
            nonce = secrets.token_hex(16)
            p.stdin.write(nonce.encode("ascii")); p.stdin.flush()
            reply = replies.get(timeout=10)
            prefix, received, token = reply.split()
            assert prefix=="FRP_PILOT_RECONNECT" and received==nonce and len(token)==64
            request("/bootstrap?token="+token)
            fresh = json.loads(request("/api/v1/session"))
            assert fresh["authenticated"] and fresh["desktop_session"] and fresh["csrf_token"] != csrf
            request("/bootstrap?token="+token, expect=403)
            assert p.poll() is None
            request("/api/v1/profiles")
            # Deliberate failed stdout delivery must not terminate the manager.
            # Shut down the read side from the test parent while a valid second
            # request is outstanding, then independently check same PID/origin.
            # Python's reader owns stdout, so use a separate fixture run to
            # simulate broken pipe below rather than closing under its lock.
            print("PASS: explicit private-pipe reconnect, replay rejected, manager preserved")
            # Capacity refusal must ACK the matching nonce without a token.
            for index in range(9):
                nonce = secrets.token_hex(16)
                p.stdin.write(nonce.encode("ascii")); p.stdin.flush()
                prefix, received, issued = replies.get(timeout=10).split()
                assert prefix=="FRP_PILOT_RECONNECT" and received==nonce
                assert (len(issued)==64) if index<8 else (issued=="ERROR")
            assert p.poll() is None
            request("/api/v1/profiles")
        finally:
            p.stdin.close()
            assert p.wait(timeout=95)==0
            t.join(timeout=2)
            p.stdout.close()

        # New isolated process with stdout captured just long enough for ready,
        # then closed. A reconnect write attempts a reply to the broken pipe.
        env["FRP_PILOT_DESKTOP_TOKEN"]=secrets.token_hex(24)
        q = subprocess.Popen([str(binary), "--desktop", "--bind", "127.0.0.1:0", "--data-dir", str(Path(root)/"state2"), "--no-auto-download"],
                             env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            got = queue.Queue()
            rt=threading.Thread(target=lambda:got.put(q.stdout.readline()),daemon=True)
            rt.start()
            origin2=got.get(timeout=30).decode("ascii").strip().split()[1].rstrip("/")
            rt.join(timeout=2)
            q.stdout.close()
            q.stdin.write(secrets.token_hex(16).encode("ascii")); q.stdin.flush()
            # Wait for private request processing; check process and endpoint.
            import time
            time.sleep(.5)
            assert q.poll() is None
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(origin2+"/api/v1/health", timeout=10) as res:
                assert res.status==200
            print("PASS: dropped private reply does not trigger shutdown")
        finally:
            q.stdin.close()
            assert q.wait(timeout=95)==0


if __name__ == "__main__":
    main()
