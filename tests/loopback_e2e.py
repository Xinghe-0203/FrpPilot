#!/usr/bin/env python3
"""Real official frps/frpc integration, TCP local echo, authenticated Pilot API, isolated tempdir."""
import argparse
import hashlib
import http.cookiejar
import json
import os
import pathlib
import platform
import secrets
import socket
import socketserver
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.request
import urllib.error
import zipfile

# The CI token belongs only to the manager's metadata client. Remove this
# wrapper secret (and any explicit developer metadata token) from our parent
# process environment before fixture fetches, frps/frpc subprocesses, or browser
# launches. Never print the token or pass it as command-line arguments.
_CI_METADATA_TOKEN = os.environ.pop("FRP_PILOT_CI_METADATA_TOKEN", "")
_EXPLICIT_METADATA_TOKEN = os.environ.pop("FRP_PILOT_GITHUB_METADATA_TOKEN", "")
_MANAGER_METADATA_TOKEN = _CI_METADATA_TOKEN or _EXPLICIT_METADATA_TOKEN
del _CI_METADATA_TOKEN, _EXPLICIT_METADATA_TOKEN


def redact_metadata_token(text):
    return text.replace(_MANAGER_METADATA_TOKEN, "[REDACTED]") if _MANAGER_METADATA_TOKEN else text


def daemon_env(**overrides):
    env = dict(os.environ, **overrides)
    if _MANAGER_METADATA_TOKEN:
        env["FRP_PILOT_GITHUB_METADATA_TOKEN"] = _MANAGER_METADATA_TOKEN
    return env


VERSION = "0.72.1"
DIGESTS = {
    ("Linux", "amd64"): "2cd1ea94ad059d457d52a74a5346fa7807ed196187405e834f5547df20ee4394",
    ("Linux", "arm64"): "3e871c34999cc25a20078fe3ccd3e58c6bdd339abe7a07320c5431cb08f0ce2d",
    ("Windows", "amd64"): "a84999c49c57a6a984b294b569b4432529a526d3772e213da21eb8a2802f4e25",
    ("Windows", "arm64"): "3f32faa3c893a044372fd028f4fd52458d5b048337692d92bad812525e41a758",
}


def get_fixture(dst, archive=None):
    system = platform.system()
    arch = {"x86_64": "amd64", "AMD64": "amd64", "aarch64": "arm64", "ARM64": "arm64"}.get(platform.machine())
    digest = DIGESTS[(system, arch)]
    stem = f"frp_{VERSION}_{system.lower()}_{arch}"
    suffix = ".zip" if system == "Windows" else ".tar.gz"
    filename = stem + suffix
    if archive is None:
        archive = pathlib.Path(dst, filename)
        url = f"https://github.com/fatedier/frp/releases/download/v{VERSION}/{filename}"
        with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "frp-pilot-e2e"}), timeout=120) as res:
            body = res.read(100 * 1024 * 1024 + 1)
        if len(body) > 100 * 1024 * 1024:
            raise RuntimeError("Oversized upstream fixture")
        archive.write_bytes(body)
    with archive.open("rb") as stream:
        actual_digest = hashlib.file_digest(stream, "sha256").hexdigest()
    if actual_digest != digest:
        raise RuntimeError("Official pinned archive SHA-256 mismatch")
    binary = "frps.exe" if system == "Windows" else "frps"
    target = pathlib.Path(dst, binary)
    if suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            target.write_bytes(z.read(f"{stem}/{binary}"))
    else:
        with tarfile.open(archive) as t:
            member = t.getmember(f"{stem}/{binary}")
            assert member.isfile(), "Expected regular binary"
            with t.extractfile(member) as f:
                target.write_bytes(f.read())
    target.chmod(0o700)
    assert VERSION in subprocess.check_output([str(target), "--version"], text=True)
    return target


def unused_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        while data := self.request.recv(65536):
            self.request.sendall(data)


def eventually(check, timeout=45):
    end = time.monotonic() + timeout
    last = None
    while time.monotonic() < end:
        try:
            if val := check():
                return val
        except (OSError, urllib.error.URLError, RuntimeError) as exc:
            last = exc
        time.sleep(0.25)
    raise AssertionError(f"Condition not satisfied after {timeout}s: {last}")


def terminate(p):
    if p is None:
        return
    if p.poll() is None:
        p.terminate()
        try:
            p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pilot", type=pathlib.Path, default=pathlib.Path("target/release/frp-pilot") if os.name != "nt" else pathlib.Path("target/release/frp-pilot.exe"))
    parser.add_argument("--archive", type=pathlib.Path, help="Optional cached official pinned archive; hash still verified")
    args = parser.parse_args()
    pilot = args.pilot.resolve(strict=True)
    password = secrets.token_urlsafe(24)
    dashboard_password = secrets.token_urlsafe(24)
    token = secrets.token_urlsafe(24)
    with tempfile.TemporaryDirectory(prefix="frp-pilot-e2e-") as tmp:
        base = pathlib.Path(tmp)
        frps = get_fixture(base, args.archive)
        echo = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Echo)
        echo.daemon_threads = True
        thread = threading.Thread(target=echo.serve_forever, daemon=True)
        thread.start()
        server_port, remote_port, api_port, metrics_port = [unused_port() for _ in range(4)]
        assert len({server_port, remote_port, api_port, metrics_port, echo.server_address[1]}) == 5
        server_config = base / "frps.toml"
        server_config.write_text(f'bindAddr = "127.0.0.1"\nproxyBindAddr = "127.0.0.1"\nbindPort = {server_port}\nauth.token = "{token}"\ntransport.tls.force = true\nwebServer.addr = "127.0.0.1"\nwebServer.port = {metrics_port}\nwebServer.user = "monitor"\nwebServer.password = "{dashboard_password}"\nenablePrometheus = true\n', encoding="utf-8")
        env = daemon_env(FRP_PILOT_PASSWORD=password)
        manager, frps_proc = None, None
        profile_id = None
        url = f"http://127.0.0.1:{api_port}/api/v1"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        csrf = None

        def api(method, path, payload=None, expected=None, revision=None):
            data = json.dumps(payload).encode() if payload is not None else None
            req = urllib.request.Request(url+path, data=data, method=method)
            req.add_header("Content-Type", "application/json")
            req.add_header("Origin", f"http://127.0.0.1:{api_port}")
            if csrf:
                req.add_header("X-CSRF-Token", csrf)
            if revision:
                req.add_header("If-Match", f'"{revision}"')
            if method=="DELETE" and path.startswith("/profiles/") and path.count("/")==2:
                current=api("GET",path)["revision"]
                req.add_header("If-Match",f'"{current}"')
            try:
                with opener.open(req, timeout=180) as res:
                    if expected is not None:
                        assert res.status == expected
                    body = res.read()
                    return json.loads(body) if body else None
            except urllib.error.HTTPError as err:
                if expected is not None and err.code == expected:
                    return None
                detail = ""
                if path == "/versions/install":
                    # Only version-install diagnostics; other errors could echo a
                    # profile config. Limit the body and redact generated secrets.
                    try:
                        message = json.loads(err.read(4096)).get("error", "")
                        if isinstance(message, str):
                            for secret in (password, token, dashboard_password, csrf):
                                if secret:
                                    message = message.replace(secret, "[REDACTED]")
                            detail = ": " + "".join(c for c in redact_metadata_token(message) if c.isprintable())[:800]
                    except (ValueError, AttributeError):
                        pass
                raise RuntimeError(f"{method} {path} returned HTTP {err.code}{detail}") from err

        def connect(port):
            with socket.create_connection(("127.0.0.1", port), 2):
                return True

        def forward(payload=None):
            if payload is None:
                payload = b"FRP Pilot official loopback test\x00" + secrets.token_bytes(65536)
            with socket.create_connection(("127.0.0.1", remote_port), 2) as sock:
                sock.settimeout(5)
                sock.sendall(payload)
                received = bytearray()
                while len(received) < len(payload):
                    data = sock.recv(65536)
                    if not data:
                        break
                    received.extend(data)
                return bytes(received) == payload

        with (base/"frps.log").open("wb") as log1, (base/"pilot.log").open("wb") as log2:
            try:
                frps_proc = subprocess.Popen([str(frps), "-c", str(server_config)], stdout=log1, stderr=subprocess.STDOUT, cwd=base)
                eventually(lambda: connect(server_port))
                manager = subprocess.Popen([str(pilot), "--bind", f"127.0.0.1:{api_port}", "--data-dir", str(base/"pilot-data"), "--no-auto-download"], env=env, stdout=log2, stderr=subprocess.STDOUT)
                eventually(lambda: api("GET", "/health"))
                session = api("GET", "/session")
                assert not session["authenticated"]
                api("GET", "/profiles", expected=401)
                api("GET", "/backup?redacted=false", expected=401)
                api("GET", "/telemetry", expected=401)
                api("GET", "/telemetry/local", expected=401)
                api("GET", "/telemetry/settings", expected=401)
                api("POST", "/telemetry/sources", {"name":"Unauthorized", "server_url":"http://127.0.0.1:1"}, expected=401)
                api("POST", "/login", {"password": password})
                session = api("GET", "/session")
                assert session["authenticated"]
                csrf = session["csrf_token"]
                assert csrf
                assert api("GET", "/metrics")["source"] == "unconfigured"
                assert api("GET", "/telemetry/local")["profiles"] == []
                api("PUT", "/metrics/settings", {"server_url": f"http://127.0.0.1:{metrics_port}/metrics", "username": "monitor", "password": dashboard_password})
                assert dashboard_password not in json.dumps(api("GET", "/metrics/settings"))
                previous_csrf, csrf = csrf, None
                api("POST", "/profiles", {"name":"blocked","enabled":False,"auto_start":False,"version":VERSION,"config_toml":"serverAddr = \"127.0.0.1\""}, expected=403)
                csrf = previous_csrf
                if not any(x["version"] == VERSION for x in api("GET", "/versions/installed")):
                    api("POST", "/versions/install", {"version": VERSION})
                    eventually(lambda: any(x["version"] == VERSION for x in api("GET", "/versions/installed")), timeout=180)
                config = f'''serverAddr = "127.0.0.1"
serverPort = {server_port}
auth.token = "{token}"
transport.tls.enable = true
[[proxies]]
name = "echo"
type = "tcp"
localIP = "127.0.0.1"
localPort = {echo.server_address[1]}
remotePort = {remote_port}
transport.useCompression = true
transport.useEncryption = true
'''
                profile = api("POST", "/profiles", {"name":"Loopback echo","enabled":True,"auto_start":False,"version":VERSION,"config_toml":config})
                pid = profile_id = profile["id"]
                assert "config_toml" not in api("GET", "/profiles")[0], "List must not expose secrets"
                assert api("GET", "/profiles/"+pid)["config_toml"] == config
                cloned = api("POST", f"/profiles/{pid}/clone")
                assert cloned["id"] != pid and cloned["config_toml"] == config and not cloned["enabled"] and not cloned["auto_start"]
                api("DELETE", f"/profiles/{cloned['id']}")
                api("POST", f"/profiles/{pid}/start")
                eventually(forward, timeout=30)
                def registered_proxy():
                    snapshot = api("GET", f"/profiles/{pid}/client-status")
                    return snapshot["source"] == "frpc_admin_status" and any(
                        p["name"] == "echo" and p["proxy_type"] == "tcp" and p["status"].lower() == "running"
                        for p in snapshot["proxies"]
                    )
                eventually(registered_proxy, timeout=30)
                # Retrying an already applied edit must keep the live tunnel
                # and the user's original TOML, even when restart was allowed.
                def running_pid():
                    return next(item["pid"] for item in api("GET", "/runtime") if item["profile_id"] == pid)
                before_pid = running_pid()
                assert before_pid
                saved = api("GET", f"/profiles/{pid}")
                fields = {k: saved[k] for k in ("name","enabled","auto_start","version","config_toml")}
                for restart in (False, True):
                    for path, payload in (
                        ("proxies/batch", {"names":["echo"],"enabled":True}),
                        ("config-apply", {"profile":fields}),
                    ):
                        receipt = api("POST", f"/profiles/{pid}/{path}", dict(payload,restart=restart), revision=saved["revision"])
                        assert receipt["ok"] and not receipt["restarted"]
                        assert running_pid() == before_pid
                assert api("GET", f"/profiles/{pid}") == saved
                assert forward()
                print("PASS: identical proxy and profile edits preserve PID, configuration and live TCP forwarding")
                def local_counters():
                    snapshot = api("GET", "/telemetry/local")
                    assert token not in json.dumps(snapshot) and dashboard_password not in json.dumps(snapshot)
                    assert snapshot["sampled_at"] > 10**12
                    assert all(n["received_bytes"] >= 0 and n["sent_bytes"] >= 0 for n in snapshot["interfaces"])
                    rows = snapshot["profiles"]
                    return (len(rows) == 1 and rows[0]["profile_id"] == pid and rows[0]["pid"] > 0
                            and (rows[0]["memory_bytes"] or 0) > 0 and (rows[0]["tcp_connections"] or 0) > 0
                            and rows[0]["cpu_percent"] is not None)
                eventually(local_counters, timeout=15)
                # Policy-only edits must not stop or replace the running client.
                original_pid = api("GET", "/telemetry/local")["profiles"][0]["pid"]
                policy_url = f"/profiles/{pid}/auto-start"
                before = api("GET", "/profiles")[0]["revision"]
                api("PUT", policy_url, {"auto_start": True}, expected=428)
                previous_csrf, csrf = csrf, None
                api("PUT", policy_url, {"auto_start": True}, expected=403, revision=before)
                csrf = previous_csrf
                saved = api("PUT", policy_url, {"auto_start": True}, revision=before)
                assert saved["auto_start"] and set(saved) == {"auto_start", "revision"}
                api("PUT", policy_url, {"auto_start": False}, expected=409, revision=before)
                assert api("GET", "/profiles")[0]["auto_start"]
                api("PUT", policy_url, {"auto_start": False}, revision=saved["revision"])
                assert api("GET", "/profiles/"+pid)["config_toml"] == config
                assert api("GET", "/telemetry/local")["profiles"][0]["pid"] == original_pid
                assert forward()
                def has_metrics():
                    stats = api("GET", "/metrics")
                    for proxy in stats["proxies"]:
                        if proxy["name"] == "echo" and isinstance(proxy.get("traffic_in_bytes"), int) and proxy["traffic_in_bytes"] > 0 and isinstance(proxy.get("traffic_out_bytes"), int) and proxy["traffic_out_bytes"] > 0:
                            return True
                    return False
                eventually(has_metrics, timeout=30)
                # Multi-server telemetry API: verify explicit source registration,
                # real ownership, auth/privacy and exact observed traffic deltas.
                source_payload = {"name":"Loopback dashboard","server_url":f"http://127.0.0.1:{metrics_port}/metrics",
                                  "username":"monitor","password":dashboard_password}
                previous_csrf, csrf = csrf, None
                api("POST", "/telemetry/sources", source_payload, expected=403)
                csrf = previous_csrf
                source = api("POST", "/telemetry/sources", source_payload)
                source_id = source["id"]
                assert source["has_password"] and dashboard_password not in json.dumps(source)
                source_settings = api("GET", "/telemetry/settings")
                assert dashboard_password not in json.dumps(source_settings) and token not in json.dumps(source_settings)
                updated = api("PUT", f"/telemetry/sources/{source_id}",
                              {"name":"Renamed dashboard","server_url":source_payload["server_url"],"username":"monitor"})
                assert updated["has_password"] and dashboard_password not in json.dumps(updated)
                api("PUT", f"/telemetry/bindings/{pid}", {"source_id":source_id})
                api("DELETE", f"/telemetry/sources/{source_id}", expected=400)
                def telemetry_row():
                    snap = api("GET", "/telemetry")
                    assert dashboard_password not in json.dumps(snap) and token not in json.dumps(snap)
                    rows = [r for r in snap["proxies"] if r["profile_id"] == pid and r["name"] == "echo"]
                    return rows[0] if len(rows) == 1 else None
                def verified_baseline():
                    row = telemetry_row()
                    return row if row and row["attribution"] == "verified_current_owner" and isinstance(row["server_series_in_bytes"], int) and isinstance(row["server_series_out_bytes"], int) else False
                baseline = eventually(verified_baseline, timeout=30)
                assert baseline["observed_delta_in_bytes"] is None and baseline["observed_delta_out_bytes"] is None
                # Idempotent bind/unbind must not invalidate the established baseline.
                api("PUT", f"/telemetry/bindings/{pid}", {"source_id":source_id})
                api("PUT", f"/telemetry/bindings/{cloned['id']}", {"source_id":None})
                payload = b"FRP Pilot telemetry exact test\x00" + secrets.token_bytes(32768)
                assert forward(payload)
                def observed_transfer():
                    row = telemetry_row()
                    return row if row and row["observed_delta_in_bytes"] == len(payload) and row["observed_delta_out_bytes"] == len(payload) else False
                observed = eventually(observed_transfer, timeout=25)
                assert observed["server_series_in_bytes"] >= baseline["server_series_in_bytes"] + len(payload)
                api("PUT", f"/telemetry/bindings/{pid}", {"source_id":None})
                api("DELETE", f"/telemetry/sources/{source_id}")
                assert not api("GET", "/telemetry/settings")["sources"]
                assert telemetry_row()["attribution"] == "unconfigured"
                assert any(s["profile_id"] == pid and s["state"] == "running" for s in api("GET", "/runtime"))
                assert token not in json.dumps(api("GET", f"/profiles/{pid}/logs")), "Secret leaked in logs"
                api("POST", f"/profiles/{pid}/restart")
                eventually(forward, timeout=30)
                api("POST", f"/profiles/{pid}/stop")
                def stopped():
                    try:
                        connect(remote_port)
                    except OSError:
                        return True
                    return False
                eventually(stopped)
                assert api("GET", "/telemetry/local")["profiles"] == []
                # Official dashboard defaults: same HTTP credentials, no Prometheus.
                # Keep a real tunnel to verify that the totals are not synthetic zeroes.
                terminate(frps_proc)
                server_config.write_text(server_config.read_text(encoding="utf-8").replace("enablePrometheus = true", ""), encoding="utf-8")
                frps_proc = subprocess.Popen([str(frps), "-c", str(server_config)], stdout=log1, stderr=subprocess.STDOUT, cwd=base)
                eventually(lambda: connect(server_port))
                api("POST", f"/profiles/{pid}/start")
                eventually(forward, timeout=30)
                api("PUT", "/metrics/settings", {"server_url": f"http://127.0.0.1:{metrics_port}", "username":"monitor", "password":dashboard_password})
                def dashboard_totals():
                    stats = api("GET", "/metrics")
                    return (stats["source"] == "frps_dashboard"
                            and any(p["name"] == "echo" and p["status"] == "online"
                                    and (p["traffic_in_bytes"] or 0) > 0
                                    and (p["traffic_out_bytes"] or 0) > 0 for p in stats["proxies"])
                            and stats["totals"]["traffic_in_bytes"] > 0 and stats["totals"]["traffic_out_bytes"] > 0)
                eventually(dashboard_totals, timeout=20)
                # No explicit clientID or Prometheus. Verify ownership with the
                # live control session and never turn daily counters into deltas.
                source_id = api("POST", "/telemetry/sources", source_payload)["id"]
                api("PUT", f"/telemetry/bindings/{pid}", {"source_id":source_id})
                daily = eventually(verified_baseline, timeout=30)
                assert daily["server_series_in_bytes"] > 0 and daily["server_series_out_bytes"] > 0
                assert daily["observed_delta_in_bytes"] is None and daily["observed_delta_out_bytes"] is None
                assert api("GET", "/telemetry")["sources"][0]["counter_scope"] == "dashboard_daily"
                api("PUT", f"/telemetry/bindings/{pid}", {"source_id":None})
                api("DELETE", f"/telemetry/sources/{source_id}")
                api("POST", f"/profiles/{pid}/stop")
                eventually(stopped)
                print("PASS: authenticated local process/network samples, real HTTP Dashboard totals without Prometheus")
                # Restart only this isolated manager. No OS startup registration
                # or real desktop state is involved in this check.
                policy = api("GET", "/profiles")[0]
                api("PUT", policy_url, {"auto_start": True}, revision=policy["revision"])
                terminate(manager)
                csrf = None
                manager = subprocess.Popen(manager.args, env=env, stdout=log2, stderr=subprocess.STDOUT)
                eventually(lambda: api("GET", "/health"))
                api("POST", "/login", {"password": password})
                csrf = api("GET", "/session")["csrf_token"]
                eventually(forward, timeout=30)
                api("POST", f"/profiles/{pid}/stop")
                eventually(stopped)
                print("PASS: live auto-start policy saved without an frpc restart, then TCP forwarding restored on manager relaunch")
                # Portable backup uses only user-owned profile configuration.
                full = api("GET", "/backup?redacted=false")
                assert full["schema_version"] == 1 and not full["redacted"]
                assert token in json.dumps(full) and password not in json.dumps(full) and dashboard_password not in json.dumps(full)
                assert "id" not in full["profiles"][0]
                redacted = api("GET", "/backup?redacted=true")
                assert redacted["redacted"] and token not in json.dumps(redacted)
                assert "example.invalid" in redacted["profiles"][0]["config_toml"]
                request = {"backup":full,"dry_run":True,"duplicates":"rename"}
                preview = api("POST", "/backup/import", request)
                assert preview["dry_run"] and len(preview["imported"]) == 1
                assert "id" not in preview["imported"][0]
                assert len(api("GET", "/profiles")) == 1
                request["dry_run"] = False
                request["preview_revision"] = preview["preview_revision"]
                applied = api("POST", "/backup/import", request)
                api("POST", "/backup/import", request, expected=400)
                restored_id = applied["imported"][0]["id"]
                assert restored_id != pid
                restored = api("GET", f"/profiles/{restored_id}")
                assert not restored["enabled"] and not restored["auto_start"]
                assert restored["config_toml"] == config
                assert len(api("GET", "/profiles")) == 2
                api("DELETE", f"/profiles/{restored_id}")
                # Deleting a bound profile must also clear its source binding.
                cleanup_source = api("POST", "/telemetry/sources", source_payload)["id"]
                api("PUT", f"/telemetry/bindings/{pid}", {"source_id":cleanup_source})
                api("DELETE", f"/profiles/{pid}")
                profile_id = None
                assert pid not in api("GET", "/telemetry/settings")["bindings"]
                api("DELETE", f"/telemetry/sources/{cleanup_source}")
                assert not api("GET", "/profiles")
                api("POST", "/logout")
                assert not api("GET", "/session")["authenticated"]
                print("PASS: real frps/frpc TCP echo; TLS/compression/encryption; restart/stop; real frpc registration + frps Prometheus bytes; ownership-verified telemetry exact deltas, source lifecycle and privacy; auth/CSRF; profile list privacy; backup export/import dry-run and disabled restoration")
            except BaseException:
                # CI gets useful diagnostics without disclosing random credentials.
                for name in ("frps.log", "pilot.log"):
                    diagnostic = (base/name).read_bytes()[-16000:].decode("utf-8", "replace")
                    print(f"--- {name} (tail) ---", file=sys.stderr)
                    print(redact_metadata_token(diagnostic.replace(password, "[REDACTED]").replace(dashboard_password, "[REDACTED]").replace(token, "[REDACTED]")), file=sys.stderr)
                raise
            finally:
                # Stop through the control plane before terminating it, including
                # on Windows where forced process termination is not graceful.
                if profile_id is not None and csrf and manager and manager.poll() is None:
                    try:
                        api("POST", f"/profiles/{profile_id}/stop")
                    except Exception:
                        pass
                terminate(manager)
                terminate(frps_proc)
                echo.shutdown()
                echo.server_close()

if __name__ == "__main__":
    main()
