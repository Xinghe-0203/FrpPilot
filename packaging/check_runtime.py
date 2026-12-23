"""Native service smoke test; deliberately uses a disposable private directory."""
import collections
import json
import os
import queue
import re
import secrets
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

binary = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix="frp-pilot-smoke-") as data:
    token = secrets.token_hex(24)
    env = os.environ.copy()
    for name in ("FRP_PILOT_UNIX_SOCKET", "FRP_PILOT_PASSWORD",
                 "FRP_PILOT_COOKIE_PATH", "FRP_PILOT_SECURE_COOKIE"):
        env.pop(name, None)
    env["FRP_PILOT_DESKTOP_TOKEN"] = token
    # Do not pass the pre-created Python temp directory as the private root.
    # On Windows it may inherit a broad ACL; the daemon creates its own child
    # directory with the exact restrictive ACL instead of weakening validation.
    data_dir = str(Path(data) / "app-data")
    proc = subprocess.Popen(
        [str(binary), "--desktop", "--no-auto-download", "--bind", "127.0.0.1:0",
         "--data-dir", data_dir],
        env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, encoding="utf-8", errors="replace",
    )
    lines = queue.Queue()
    diagnostics = collections.deque(maxlen=24)
    diag_lock = threading.Lock()

    def safe_line(source, line):
        # Bounded diagnostics only, with bootstrap secret redacted.
        sanitized = line.strip().replace(token, "<redacted>")[:800]
        with diag_lock:
            diagnostics.append(f"{source}: {sanitized}")

    def drain_stdout():
        for line in proc.stdout:
            if line.startswith("FRP_PILOT_READY "):
                lines.put(line.strip().split(" ", 1)[1])
            else:
                safe_line("stdout", line)

    def drain_stderr():
        for line in proc.stderr:
            safe_line("stderr", line)

    readers = [
        threading.Thread(target=drain_stdout, daemon=True),
        threading.Thread(target=drain_stderr, daemon=True),
    ]
    for reader in readers:
        reader.start()

    def report():
        for reader in readers:
            reader.join(timeout=1)
        with diag_lock:
            recent = "\n".join(diagnostics)
        if recent:
            print(f"Native service diagnostics (bounded; secret redacted):\n{recent}",
                  file=sys.stderr)

    def await_ready():
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            try:
                return lines.get(timeout=0.2)
            except queue.Empty:
                if proc.poll() is not None:
                    raise RuntimeError(f"service exited before readiness (exit code {proc.returncode})")
        raise TimeoutError("service did not announce readiness within 40 s")

    failed = False
    try:
        url = await_ready()
        assert re.fullmatch(r"http://127\.0\.0\.1:[1-9]\d{0,4}/", url)
        # The page is served by the real embedded frontend, not the startup stub.
        body = urllib.request.urlopen(url, timeout=10).read()
        assert b"<html" in body.lower() and b"<script" in body.lower()
        # One-time secret exchange must establish an authenticated session.
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args, **kwargs):
                return None

        opener = urllib.request.build_opener(NoRedirect)
        request = urllib.request.Request(url + "bootstrap?token=" + token)
        try:
            response = opener.open(request, timeout=10)
        except urllib.error.HTTPError as e:
            response = e
        assert response.status in (302, 303, 307, 308), response.status
        cookie = response.headers.get("Set-Cookie", "")
        assert "httponly" in cookie.lower() and "samesite=strict" in cookie.lower()
        try:
            response2 = opener.open(request, timeout=10)
        except urllib.error.HTTPError as e:
            response2 = e
        assert not response2.headers.get("Set-Cookie"), "bootstrap secret reused"
        # Exercise the same actual HTTP attachment that native WebViews save.
        # The GUI qualification separately verifies bytes written by the native
        # download handler into its own private reservation.
        auth = {"Cookie": cookie.split(";", 1)[0]}
        fixture = b"FRP Pilot native save fixture"
        def call(path, method="GET", headers=None, data=None):
            req = urllib.request.Request(url + path, data=data, method=method,
                                         headers=headers or {})
            try:
                return opener.open(req, timeout=10)
            except urllib.error.HTTPError as error:
                return error
            except OSError:
                raise RuntimeError("Native export HTTP request failed") from None

        with call("api/v1/session", headers=auth) as session:
            assert session.status == 200
            csrf = json.load(session)["csrf_token"]
        with call("api/v1/exports/prepare", "POST",
                  dict(auth, **{"X-CSRF-Token": csrf, "Content-Type": "application/json"}),
                  json.dumps({"name": "frp-pilot-diagnostics.txt",
                              "text": fixture.decode()}).encode()) as prepared:
            assert prepared.status == 200, f"native export prepare HTTP {prepared.status}"
            export = json.load(prepared)
        assert export["name"] == "frp-pilot-diagnostics.txt"
        assert re.fullmatch(r"[a-zA-Z0-9_-]{43}", export["ticket"])
        path = "api/v1/exports/download/" + export["ticket"]
        with call(path) as denied:
            assert denied.status == 401
        with call(path, method="HEAD", headers=auth) as head:
            assert head.status == 405
        with call(path, headers=auth) as attachment:
            assert attachment.status == 200
            assert attachment.headers["Content-Disposition"] == 'attachment; filename="frp-pilot-diagnostics.txt"'
            assert attachment.headers["Content-Type"] == "application/octet-stream"
            assert attachment.headers["Cache-Control"] == "no-store"
            assert attachment.read() == fixture
        with call(path, headers=auth) as reused:
            assert reused.status == 400
        print("native daemon bootstrap and one-time exact-byte HTTP attachment smoke passed")
    except BaseException:
        failed = True
        raise
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=100)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=10)
            report()
            if not failed:
                raise AssertionError("service did not shut down on launcher EOF")
        if failed or proc.returncode != 0:
            report()
        if not failed:
            assert proc.returncode == 0, proc.returncode
