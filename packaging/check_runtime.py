"""Native service smoke test; deliberately uses a disposable private directory."""
import os, re, secrets, subprocess, sys, tempfile, threading, queue, urllib.request, urllib.error
from pathlib import Path

binary = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix="frp-pilot-smoke-") as data:
    token = secrets.token_hex(24)
    env = os.environ.copy()
    env["FRP_PILOT_DESKTOP_TOKEN"] = token
    proc = subprocess.Popen([str(binary), "--desktop", "--no-auto-download", "--bind", "127.0.0.1:0", "--data-dir", data],
                            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            text=True, encoding="utf-8", errors="replace")
    lines = queue.Queue()
    def drain():
        for line in proc.stdout:
            if line.startswith("FRP_PILOT_READY "):
                lines.put(line.strip().split(" ", 1)[1])
    threading.Thread(target=drain, daemon=True).start()
    try:
        url = lines.get(timeout=40)
        assert re.fullmatch(r"http://127\.0\.0\.1:[1-9]\d{0,4}/", url)
        # The page is served by the real embedded frontend, not the startup stub.
        body = urllib.request.urlopen(url, timeout=10).read()
        assert b"<html" in body.lower() and b"<script" in body.lower()
        # One-time secret exchange must establish an authenticated session.
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args, **kwargs):
                return None
        opener = urllib.request.build_opener(NoRedirect)
        request = urllib.request.Request(url+"bootstrap?token="+token)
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
        print("native daemon and one-time bootstrap smoke passed")
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=100)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            raise AssertionError("service did not shut down on launcher EOF")
        assert proc.returncode == 0, proc.returncode
