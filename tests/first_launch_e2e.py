#!/usr/bin/env python3
"""Fresh-data automatic latest frpc install + real auto-start across clean daemon restart."""
import argparse
import hashlib
import http.cookiejar
import json
import os
from pathlib import Path
import secrets
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import urllib.request

from loopback_e2e import Echo, eventually, get_fixture, terminate, unused_port


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--pilot", type=Path, required=True)
    p.add_argument("--archive", type=Path, help="Optional pinned official frps fixture (SHA-256 verified)")
    args = p.parse_args()
    pilot = args.pilot.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pilot-first-launch-") as tmp:
        base = Path(tmp)
        data = base / "manager"
        assert not data.exists(), "Test requires genuinely fresh data"
        frps = get_fixture(base, args.archive)
        echo = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Echo)
        echo.daemon_threads = True
        threading.Thread(target=echo.serve_forever, daemon=True).start()
        server_port, remote_port, api_port = (unused_port() for _ in range(3))
        assert len({server_port, remote_port, api_port, echo.server_address[1]}) == 4
        token = secrets.token_urlsafe(32)
        password = secrets.token_urlsafe(32)
        config = base / "frps.toml"
        config.write_text(
            f'bindAddr="127.0.0.1"\nproxyBindAddr="127.0.0.1"\nbindPort={server_port}\nauth.token="{token}"\ntransport.tls.force=true\n',
            encoding="utf-8",
        )
        env = dict(os.environ, FRP_PILOT_PASSWORD=password)
        # No inherited desktop bootstrap credential; authenticate using fixture password.
        env.pop("FRP_PILOT_DESKTOP_TOKEN", None)
        origin = f"http://127.0.0.1:{api_port}"
        opener = None
        csrf = None
        manager = None
        frps_proc = None

        def api(method, path, payload=None):
            req = urllib.request.Request(origin + "/api/v1" + path,
                data=json.dumps(payload).encode() if payload is not None else None, method=method)
            req.add_header("Content-Type", "application/json")
            req.add_header("Origin", origin)
            if csrf:
                req.add_header("X-CSRF-Token", csrf)
            with opener.open(req, timeout=15) as res:
                return json.loads(res.read())

        def launch(log):
            nonlocal manager, opener, csrf
            csrf = None
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
            # Default first-launch downloader deliberately enabled; no manual install endpoint.
            manager = subprocess.Popen(
                [str(pilot), "--desktop", "--bind", f"127.0.0.1:{api_port}", "--data-dir", str(data)],
                env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT,
            )
            eventually(lambda: api("GET", "/health"), timeout=30)
            api("POST", "/login", {"password":password})
            session = api("GET", "/session")
            assert session["authenticated"]
            csrf = session["csrf_token"]

        def stop_clean():
            nonlocal manager
            if manager is None:
                return
            manager.stdin.close()
            assert manager.wait(timeout=95) == 0, "Daemon failed graceful launcher EOF shutdown"
            manager = None

        def port_open(port):
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=1):
                    return True
            except OSError:
                return False

        def forward():
            payload = b"Auto-start real forwarding\x00" + secrets.token_bytes(65536)
            with socket.create_connection(("127.0.0.1", remote_port), timeout=2) as stream:
                stream.settimeout(5)
                stream.sendall(payload)
                received = bytearray()
                while len(received) < len(payload):
                    chunk = stream.recv(65536)
                    if not chunk:
                        return False
                    received.extend(chunk)
                return received == payload

        with (base/"manager.log").open("wb") as log, (base/"frps.log").open("wb") as server_log:
            try:
                launch(log)
                # Poll only; never trigger installation by API.
                deadline = time.monotonic() + 210
                while True:
                    status = api("GET", "/versions/status")
                    if status["state"] == "ready":
                        break
                    if status["state"] == "error":
                        raise AssertionError("Automatic initial download failed: " + str(status["message"]))
                    if time.monotonic() >= deadline:
                        raise AssertionError("Automatic initial download did not finish within 210 seconds")
                    time.sleep(0.5)
                releases = api("GET", "/versions/releases")
                official = next(x for x in releases if x["is_latest"])
                installed = api("GET", "/versions/installed")
                assert len(installed) == 1
                version = installed[0]["version"]
                assert version == official["version"] and installed[0]["sha256"] == official["sha256"]
                version_dir = data / "versions" / version
                binary = version_dir / ("frpc.exe" if os.name == "nt" else "frpc")
                receipt = json.loads((version_dir / "receipt.json").read_text(encoding="utf-8"))
                assert receipt["sha256"] == official["sha256"]
                with binary.open("rb") as stream:
                    assert hashlib.file_digest(stream, "sha256").hexdigest() == receipt["binary_sha256"]
                assert subprocess.check_output([str(binary), "--version"], text=True, timeout=10).strip() == version
                print(f"First launch automatically installed verified official latest frpc {version}", flush=True)

                frps_proc = subprocess.Popen([str(frps), "-c", str(config)], cwd=base,
                    stdout=server_log, stderr=subprocess.STDOUT)
                eventually(lambda: port_open(server_port))
                raw = (
                    f'serverAddr="127.0.0.1"\nserverPort={server_port}\nauth.token="{token}"\n'
                    'transport.tls.enable=true\n[[proxies]]\nname="first-launch-echo"\ntype="tcp"\n'
                    f'localIP="127.0.0.1"\nlocalPort={echo.server_address[1]}\nremotePort={remote_port}\n'
                    'transport.useCompression=true\ntransport.useEncryption=true\n'
                )
                profile = api("POST", "/profiles", {"name":"Auto-start fixture", "enabled":True,
                    "auto_start":True, "version":version, "config_toml":raw})
                pid = profile["id"]
                assert not port_open(remote_port), "Profile creation unexpectedly launched process"
                assert not any(x["profile_id"] == pid and x["pid"] for x in api("GET", "/runtime"))
                stop_clean()
                launch(log)
                def connected():
                    return next((x for x in api("GET", "/runtime")
                        if x["profile_id"] == pid and x["pid"] and x["connection_state"] == "connected"), None)
                runtime = eventually(connected, timeout=60)
                assert runtime["process_ready"] and runtime["state"] == "running"
                eventually(forward, timeout=30)
                assert api("GET", "/profiles/"+pid)["auto_start"]
                assert api("GET", "/versions/installed")[0]["version"] == version
                print("Clean restart auto-started saved profile; real encrypted/compressed TCP echo passed", flush=True)
                stop_clean()
                eventually(lambda: not port_open(remote_port), timeout=20)
                print("Graceful exit stopped owned frpc and released forwarded port", flush=True)
            finally:
                if manager is not None:
                    try:
                        stop_clean()
                    except Exception:
                        terminate(manager)
                terminate(frps_proc)
                echo.shutdown()
                echo.server_close()


if __name__ == "__main__":
    main()
