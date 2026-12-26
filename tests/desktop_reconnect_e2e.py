#!/usr/bin/env python3
"""Native owned desktop pipe reconnect regression (no GUI assumptions)."""
import argparse
import http.cookiejar
import json
import os
from pathlib import Path
import queue
import secrets
import subprocess
import tempfile
import threading
import urllib.error
import urllib.request


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--pilot", required=True, type=Path)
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
            csrf = session["csrf_token"]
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
