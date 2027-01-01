"""Isolated service/FRP recovery chain. No system startup or scheduler changes.
Only terminates the disposable processes created here. Old and new packages
can be compared by seeding a verified bundled core into a fresh test root.
"""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import select
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot_daemon_e2e import action, descriptor, request
from loopback_e2e import eventually, get_fixture, terminate, unused_port
from reliability_e2e import isolated


class Echo(socketserver.StreamRequestHandler):
    """One fixed-size request per connection. Finish before the next injected outage."""
    def handle(self):
        self.request.settimeout(5)
        try:
            data = self.rfile.read(65536)
            if len(data) == 65536:
                self.wfile.write(data)
        except (ConnectionError, TimeoutError):
            # The client checks the complete payload. A half-open request from
            # a previous network probe can be reset during simulated loss.
            return


@contextmanager
def temporary_link(server_port):
    """Only drop traffic in this fixture. No host routes, NICs or firewall edits."""
    dropping, observed = threading.Event(), threading.Event()

    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            try:
                with socket.create_connection(("127.0.0.1", server_port), timeout=3) as upstream:
                    self.request.settimeout(3)
                    pair = {self.request: upstream, upstream: self.request}
                    while True:
                        for src in select.select(list(pair), [], [], 1)[0]:
                            data = src.recv(65536)
                            if not data:
                                return
                            if dropping.is_set():
                                observed.set()
                            else:
                                pair[src].sendall(data)
            except OSError:
                pass

    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Relay) as link:
        link.daemon_threads = True
        threading.Thread(target=link.serve_forever, daemon=True).start()
        try:
            yield link.server_address[1], dropping, observed
        finally:
            link.shutdown()


def crash_fixture_client(pid, root):
    """Only the frpc image exclusively installed inside this new temp root.
    Verify and terminate through the same live handle to preclude PID reuse.
    """
    import ctypes as c
    from ctypes import wintypes as w
    expected = (root / "versions" / "0.72.1" / "frpc.exe").resolve(strict=True)
    if not expected.is_relative_to(root.resolve(strict=True)) or expected.stat().st_nlink != 1:
        raise RuntimeError("Unexpected fixture path")
    win = c.WinDLL("kernel32", use_last_error=True)
    win.OpenProcess.restype = w.HANDLE
    win.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
    win.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD)]
    win.TerminateProcess.argtypes = [w.HANDLE, w.UINT]
    win.CloseHandle.argtypes = [w.HANDLE]
    handle = win.OpenProcess(0x1000 | 1, False, pid)
    if not handle:
        raise c.WinError(c.get_last_error())
    try:
        size = w.DWORD(32768)
        path = c.create_unicode_buffer(size.value)
        if not win.QueryFullProcessImageNameW(handle, 0, path, c.byref(size)):
            raise c.WinError(c.get_last_error())
        if Path(path.value).resolve(strict=True) != expected:
            raise RuntimeError("Refused non-fixture process")
        if not win.TerminateProcess(handle, 83):
            raise c.WinError(c.get_last_error())
    finally:
        win.CloseHandle(handle)


@contextmanager
def background(pilot, root):
    path = root / "desktop-endpoint.json"
    old = path.read_bytes() if path.exists() else None
    env = {k: v for k, v in os.environ.items() if not k.startswith("FRP_PILOT_")}
    process = subprocess.Popen([str(pilot), "--desktop-background", "--bind", "127.0.0.1:0",
                                "--data-dir", str(root), "--no-auto-download"], env=env,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    endpoint = None
    try:
        def ready():
            assert process.poll() is None, ("isolated manager exited", process.returncode)
            if not path.exists() or path.read_bytes() == old:
                return None
            return descriptor(path)
        endpoint = eventually(ready)
        def attach():
            opener, csrf = action(endpoint, "attach")
            def api(route, method="GET"):
                return request(opener, endpoint["origin"], method, "/api/v1"+route, csrf=csrf)
            def conditional_runtime(tag=None):
                req = urllib.request.Request(endpoint["origin"] + "/api/v1/runtime")
                if tag:
                    req.add_header("If-None-Match", tag)
                try:
                    response = opener.open(req, timeout=10)
                except urllib.error.HTTPError as error:
                    if error.code != 304:
                        raise
                    with error:
                        assert tag and error.headers["ETag"] == tag and not error.read()
                    return tag, None
                with response:
                    current = response.headers["ETag"]
                    assert response.status == 200 and current and current != tag
                    return current, json.load(response)
            api.conditional_runtime = conditional_runtime
            return api
        yield process, attach
    finally:
        if process.poll() is None:
            try:
                if endpoint:
                    action(endpoint, "stop")
                    assert process.wait(timeout=45) == 0
                    assert not path.exists()
            finally:
                terminate(process)


def run(args, base):
    root = base / "state"
    token = secrets.token_hex(32)
    port = unused_port()
    ports = []
    while len(ports) < args.peers:
        candidate = unused_port()
        if candidate != port and candidate not in ports:
            ports.append(candidate)
    remote = ports[0]
    config = base / "frps.toml"
    config.write_text(f"""bindAddr='127.0.0.1'
proxyBindAddr='127.0.0.1'
bindPort={port}
auth.token='{token}'
transport.tls.force=true
""", encoding="utf8")
    server = None
    def server_up():
        return subprocess.Popen([str(args.frps), "-c", str(config)], cwd=base,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    def forward(remote=remote):
        body = secrets.token_bytes(65536)
        with socket.create_connection(("127.0.0.1", remote), timeout=1) as sock:
            sock.settimeout(4)
            sock.sendall(body)
            received = bytearray()
            while len(received) < len(body):
                part = sock.recv(65536)
                if not part:
                    return False
                received.extend(part)
            return body == received
    def down(remote=remote):
        try:
            with socket.create_connection(("127.0.0.1", remote), timeout=.5):
                return False
        except OSError:
            return True

    echo = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Echo)
    echo.daemon_threads = True
    threading.Thread(target=echo.serve_forever, daemon=True).start()
    try:
        with isolated(args.seed or args.pilot, root) as m:
            core = m.read("/health")["bundled_core"]
            assert core and core["version"] == "0.72.1"
            assert core["verification_source"] == "bundled_official_archive"
            m.read("/versions/install", "POST", {"version": core["version"]})
            ids = []
            for i, target in enumerate(ports):
                p = m.read("/profiles", "POST", {
                    "name": f"isolated-recovery-{i}", "enabled": True, "auto_start": True, "version": core["version"],
                    "config_toml": f"""serverAddr='127.0.0.1'
serverPort={port}
auth.token='{token}'
transport.tls.enable=true
[[proxies]]
name='echo-{i}'
type='tcp'
localIP='127.0.0.1'
localPort={echo.server_address[1]}
remotePort={target}
transport.useEncryption=true
transport.useCompression=true
"""})
                ids.append(p["id"])
        db = root / "profiles" / "profiles.json"
        previous = db.read_bytes()
        profile = "/profiles/" + ids[0]
        def status_for(api, uid):
            return next(r for r in api("/runtime") if r["profile_id"] == uid)
        def all_ready(api):
            rows = api("/runtime")
            assert {r["profile_id"] for r in rows} == set(ids)
            if not all(r["process_ready"] and r["pid"] for r in rows):
                return None
            assert len({r["pid"] for r in rows}) == len(ids)
            return {r["profile_id"]: r["pid"] for r in rows}
        # Start with FRPS offline, then exercise repeated control-channel loss.
        with background(args.pilot, root) as (manager, attach):
            api = attach()
            def status():
                return status_for(api, ids[0])
            eventually(lambda: len(rows := api("/runtime")) == len(ids)
                       and all(r["network_retries"] >= 1 for r in rows), timeout=90)
            assert status()["network_retries"] >= 1
            start = time.monotonic()
            server = server_up()
            initial_pids = eventually(lambda: all_ready(api), timeout=90)
            for target in ports:
                eventually(lambda: forward(target))
            first = status()
            assert first["process_ready"] and first["crash_restarts"] == 0
            print(f"PASS delayed server boot, {len(ids)} relays in {time.monotonic()-start:.2f}s", flush=True)
            tag, rows = api.conditional_runtime()
            assert len(rows) == len(ids) and all(r["process_ready"] for r in rows)
            hits = 0
            for _ in range(100):
                tag, rows = api.conditional_runtime(tag)
                if rows is None:
                    hits += 1
                else:
                    assert {r["profile_id"]:r["pid"] for r in rows} == initial_pids
            assert hits > 0, "unchanged live state never reused"
            print(f"PASS live runtime conditional requests: {hits}/100 unchanged", flush=True)
            samples = []
            for cycle in range(args.cycles):
                terminate(server)
                eventually(down)
                eventually(lambda: all(not r["process_ready"] for r in api("/runtime")))
                tag, offline = api.conditional_runtime(tag)
                assert offline and all(not r["process_ready"] for r in offline)
                start = time.monotonic()
                server = server_up()
                assert eventually(lambda: all_ready(api)) == initial_pids
                tag, online = api.conditional_runtime(tag)
                assert online and all(r["process_ready"] for r in online)
                for target in ports:
                    eventually(lambda: forward(target))
                samples.append(round(time.monotonic() - start, 3))
                current = status()
                assert current["process_ready"] and current["pid"] == first["pid"]
                assert current["crash_restarts"] == 0
                assert all_ready(attach()) == initial_pids
                print(f"PASS network loss {cycle+1}, all relays restored in {samples[-1]}s, same PIDs", flush=True)
            for n in range(100):
                assert forward(ports[n % len(ports)])
            view = api("/diagnostics")
            codes = {row["code"] for row in view["events"]}
            assert view["healthy"] and {"network_retry", "reconnected", "boot_ready"} <= codes
            assert token not in str(view)
            print("PASS 100 exact 64 KiB round-trips, authenticated reattachment, diagnostic events", flush=True)
            if os.name == "nt":
                before_crash = status()
                started = time.monotonic()
                crash_fixture_client(first["pid"], root)
                eventually(lambda: status()["crash_restarts"] == 1)
                eventually(forward)
                remaining = eventually(lambda: all_ready(api))
                assert all(remaining[x] == initial_pids[x] for x in ids[1:])
                recovered = status()
                assert recovered["pid"] and recovered["pid"] != first["pid"]
                assert recovered["network_retries"] == before_crash["network_retries"]
                assert "crash_retry" in {event["code"] for event in api("/diagnostics")["events"]}
                print(f"PASS crashed fixture frpc recovered automatically in {time.monotonic()-started:.2f}s", flush=True)
            time.sleep(.4)
            # Deliberately crash the exact disposable manager we created, never a PID lookup.
            manager.kill()
            manager.wait(10)
            eventually(lambda: all(down(target) for target in ports))
        started = time.monotonic()
        with background(args.pilot, root) as (_, attach):
            api = attach()
            eventually(lambda: all_ready(api), timeout=90)
            for target in ports:
                eventually(lambda: forward(target))
            assert "unclean_exit" in {row["code"] for row in api("/diagnostics")["events"]}
            print(f"PASS new isolated manager after simulated crash, recovered relay in {time.monotonic()-started:.2f}s", flush=True)
            api(profile + "/stop", "POST")
            eventually(down)
        terminate(server)
        with background(args.pilot, root) as (_, attach):
            api = attach()
            eventually(lambda: status_for(api, ids[0]).get("retry_reason") == "network")
            api(profile+"/stop", "POST")
            server = server_up()
            time.sleep(4)
            stopped = status_for(api, ids[0])
            assert stopped["state"] == "stopped" and stopped["pid"] is None
            assert not stopped["next_retry_at"] and down()
            for target in ports[1:]:
                eventually(lambda: forward(target))
            assert status_for(api, ids[0])["state"] == "stopped"
        assert all(down(target) for target in ports)
        assert db.read_bytes() == previous
        assert not list((root/"runtime").rglob("frpc.toml"))
        print("PASS stop cancels retries, config bytes unchanged, no runtime TOML, authenticated shutdown", flush=True)
        if args.blackhole:
            # Use an independent profile and shorter heartbeat solely for this
            # test. Keep both the server and its control socket alive while
            # dropping data, so detection depends on heartbeat rather than FIN.
            state = base / "heartbeat"
            with temporary_link(port) as (link, dropping, observed):
                with isolated(args.seed or args.pilot, state) as m:
                    m.read("/versions/install", "POST", {"version": core["version"]})
                    m.read("/profiles", "POST", {
                        "name": "silent-link", "enabled": True, "auto_start": True,
                        "version": core["version"],
                        "config_toml": f"""serverAddr='127.0.0.1'
serverPort={link}
auth.token='{token}'
transport.tls.enable=true
transport.heartbeatInterval=1
transport.heartbeatTimeout=5
[[proxies]]
name='heartbeat'
type='tcp'
localIP='127.0.0.1'
localPort={echo.server_address[1]}
remotePort={remote}
"""})
                with background(args.pilot, state) as (_, attach):
                    api = attach()
                    eventually(forward)
                    first = api("/runtime")[0]
                    assert first["process_ready"] and first["pid"]
                    start = time.monotonic()
                    dropping.set()
                    assert observed.wait(10)
                    eventually(lambda: not api("/runtime")[0]["process_ready"], timeout=30)
                    outage = time.monotonic() - start
                    start = time.monotonic()
                    dropping.clear()
                    eventually(forward)
                    final = api("/runtime")[0]
                    assert server.poll() is None and final["process_ready"]
                    assert final["pid"] == first["pid"] and not final["crash_restarts"]
                    print(f"PASS silent packet loss, detected after {outage:.2f}s, "
                          f"exact relay restored in {time.monotonic()-start:.2f}s with same PID", flush=True)
            assert down()
    finally:
        terminate(server)
        echo.shutdown()
        echo.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pilot", type=Path, required=True)
    parser.add_argument("--seed", type=Path, help="optional trusted earlier release with the same bundled core")
    fixture = parser.add_mutually_exclusive_group(required=True)
    fixture.add_argument("--frps", type=Path)
    fixture.add_argument("--archive", type=Path, help="local pinned official archive")
    parser.add_argument("--peers", type=int, choices=range(1, 33), default=1)
    parser.add_argument("--blackhole", action="store_true", help="simulate silent packet loss on loopback")
    parser.add_argument("--cycles", type=int, choices=range(1, 21), default=3)
    args = parser.parse_args()
    args.pilot = args.pilot.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pilot-offline-chain-") as tmp:
        args.frps = get_fixture(Path(tmp), args.archive) if args.archive else args.frps.resolve(strict=True)
        run(args, Path(tmp))
