#!/usr/bin/env python3
"""Bounded, opt-in Linux loopback workload: real official FRP, multiple managed clients.
Reports measured values for this environment only; no timing threshold or throughput claim.
The manager downloads/verifies its own official client; --archive pins the server fixture.
"""
import argparse
import concurrent.futures
import http.cookiejar
import json
import os
from pathlib import Path
import platform
import random
import secrets
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import urllib.request

from loopback_e2e import VERSION, Echo, daemon_env, eventually, get_fixture, terminate


def process_stats(pid):
    try:
        status = Path(f"/proc/{pid}/status").read_text()
        rss = int(next(line.split()[1] for line in status.splitlines() if line.startswith("VmRSS:")))
        # The comm field can contain spaces; discard up to the final closing parenthesis.
        stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return rss, int(stat[11]) + int(stat[12])
    except (FileNotFoundError, ProcessLookupError, StopIteration):
        return 0, 0


def percentile(values, fraction):
    if not values:
        return None
    ordered = sorted(values)
    return round(ordered[min(len(ordered)-1, int((len(ordered)-1)*fraction))], 3)


def reserve_listener_ports(count):
    """Reserve non-ephemeral listener ports for the entire loopback fixture.

    bind(0) returns ephemeral ports. Once released, outgoing TCP connections
    can consume those same ports before frps binds its 32 proxy listeners.
    Pick outside the kernel's automatic source-port range instead; never
    mutate sysctls or reuse another fixture's live listener.
    """
    low, high = map(int, Path("/proc/sys/net/ipv4/ip_local_port_range").read_text().split())
    candidates = [p for p in range(10000, 65536) if not low <= p <= high]
    random.SystemRandom().shuffle(candidates)
    reserved = []
    try:
        for port in candidates:
            sock = socket.socket()
            try:
                sock.bind(("127.0.0.1", port))
            except OSError:
                sock.close()
                continue
            reserved.append(sock)
            if len(reserved) == count:
                return reserved
        raise RuntimeError("Insufficient non-ephemeral loopback fixture ports")
    except BaseException:
        for sock in reserved:
            sock.close()
        raise


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--pilot", type=Path, required=True)
    p.add_argument("--archive", type=Path)
    p.add_argument("--count", type=int, default=32)
    p.add_argument("--seconds", type=int, default=30)
    args = p.parse_args()
    if platform.system() != "Linux" or not 1 <= args.count <= 32 or not 5 <= args.seconds <= 300:
        p.error("Linux only; count 1–32; duration 5–300 seconds")
    pilot = args.pilot.resolve(strict=True)
    password, token = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    with tempfile.TemporaryDirectory(prefix="frp-pilot-load-") as tmp:
        root = Path(tmp)
        frps = get_fixture(root, args.archive)
        class WorkloadEcho(socketserver.ThreadingTCPServer):
            request_queue_size = 128
            daemon_threads = True
        echo = WorkloadEcho(("127.0.0.1", 0), Echo)
        threading.Thread(target=echo.serve_forever, daemon=True).start()
        reserved = reserve_listener_ports(args.count+2)
        server_port, api_port, *remote_ports = [sock.getsockname()[1] for sock in reserved]
        conf = root / "frps.toml"
        conf.write_text(f'bindAddr="127.0.0.1"\nproxyBindAddr="127.0.0.1"\nbindPort={server_port}\nauth.token="{token}"\ntransport.tls.force=true\n')
        origin = f"http://127.0.0.1:{api_port}"
        jar = http.cookiejar.CookieJar()
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(jar))
        csrf = None
        manager = server = None
        ids = []
        def api(method, path, payload=None):
            request = urllib.request.Request(origin+"/api/v1"+path, method=method,
                data=json.dumps(payload).encode() if payload is not None else None)
            request.add_header("Content-Type", "application/json")
            request.add_header("Origin", origin)
            if csrf:
                request.add_header("X-CSRF-Token", csrf)
            with opener.open(request, timeout=180) as response:
                return json.loads(response.read())
        def listening():
            with socket.create_connection(("127.0.0.1", server_port), timeout=1):
                return True
        def transfer(port):
            data = secrets.token_bytes(65536)
            start = time.monotonic()
            with socket.create_connection(("127.0.0.1", port), timeout=5) as conn:
                conn.settimeout(10)
                conn.sendall(data)
                got = bytearray()
                while len(got) < len(data):
                    chunk = conn.recv(65536)
                    if not chunk:
                        break
                    got.extend(chunk)
            assert got == data, "Loopback payload failed"
            return (time.monotonic()-start)*1000
        def state():
            return [r for r in api("GET", "/runtime") if r["profile_id"] in ids]
        def batch(action):
            start = time.monotonic()
            result = api("POST", "/profiles/batch", {"ids":ids, "action":action})
            assert len(result["results"]) == len(ids) and all(r["ok"] for r in result["results"]), f"Batch {action} incomplete"
            return round(time.monotonic()-start, 3)
        with (root/"server.log").open("wb") as server_log, (root/"manager.log").open("wb") as manager_log:
            try:
                reserved[0].close()
                server = subprocess.Popen([str(frps),"-c",str(conf)], cwd=root, stdout=server_log, stderr=subprocess.STDOUT)
                eventually(listening)
                env = daemon_env(FRP_PILOT_PASSWORD=password)
                env.pop("FRP_PILOT_DESKTOP_TOKEN", None)
                reserved[1].close()
                manager = subprocess.Popen([str(pilot),"--bind",f"127.0.0.1:{api_port}","--data-dir",str(root/"data"),"--no-auto-download"],env=env,stdout=manager_log,stderr=subprocess.STDOUT)
                eventually(lambda: api("GET","/health"))
                api("POST","/login",{"password":password})
                csrf = api("GET","/session")["csrf_token"]
                api("POST","/versions/install",{"version":VERSION})
                eventually(lambda: any(v["version"] == VERSION for v in api("GET","/versions/installed")),timeout=180)
                for i, port in enumerate(remote_ports):
                    toml = f'''serverAddr="127.0.0.1"\nserverPort={server_port}\nclientID="perf-{i}"\nauth.token="{token}"\ntransport.tls.enable=true\n[[proxies]]\nname="perf-{i}"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort={echo.server_address[1]}\nremotePort={port}\ntransport.useCompression=true\ntransport.useEncryption=true\n'''
                    profile = api("POST","/profiles",{"name":f"Perf {i}","enabled":True,"auto_start":False,"version":VERSION,"config_toml":toml})
                    ids.append(profile["id"])
                rss_idle, _ = process_stats(manager.pid)
                # Keep proxy reservations until all the real clients are configured.
                for sock in reserved[2:]:
                    sock.close()
                start_s = batch("start")
                def ready_state():
                    current = state()
                    return current if len(current) == len(ids) and all(x["process_ready"] and x["pid"] for x in current) else None
                ready = eventually(ready_state,timeout=60)
                pids = [x["pid"] for x in ready]
                assert len(set(pids)) == len(ids)
                def probe(port):
                    try:
                        transfer(port)
                        return True
                    except (OSError, AssertionError):
                        return False
                for i, port in enumerate(remote_ports):
                    try:
                        eventually(lambda port=port: probe(port),timeout=20)
                    except AssertionError:
                        entry = next((r for r in state() if r["profile_id"] == ids[i]), {})
                        # Fixed booleans only; never print fixture config, logs or tokens.
                        print(json.dumps({"failed_proxy_index":i,"port":port,
                            "process_ready":entry.get("process_ready") is True,
                            "owned_pid_present":bool(entry.get("pid")),
                            "manager_alive":manager.poll() is None,
                            "frps_alive":server.poll() is None}),flush=True)
                        raise
                durations=[]; polls=[]; rss_peak=0; child_rss_peak=0
                start = time.monotonic(); _, ticks_start = process_stats(manager.pid)
                # Concurrent independent TLS/compressed/encrypted traffic to each actual client.
                with concurrent.futures.ThreadPoolExecutor(max_workers=args.count) as pool:
                    while time.monotonic()-start < args.seconds:
                        tasks=[pool.submit(transfer,port) for port in remote_ports]
                        began=time.monotonic(); status=state(); polls.append((time.monotonic()-began)*1000)
                        assert len(status)==len(ids) and all(r["process_ready"] for r in status), "Client disconnected during workload"
                        durations.extend(task.result() for task in tasks)
                        rss_peak=max(rss_peak,process_stats(manager.pid)[0]); child_rss_peak=max(child_rss_peak,sum(process_stats(pid)[0] for pid in pids))
                        time.sleep(0.3)
                elapsed=time.monotonic()-start; _, ticks_end=process_stats(manager.pid)
                stop_s=batch("stop")
                eventually(lambda: all(r["pid"] is None and r["state"]=="stopped" for r in state()),timeout=40)
                assert all(not Path(f"/proc/{pid}").exists() for pid in pids), "Owned client process remains after stop"
                rss_after,_=process_stats(manager.pid)
                print(json.dumps({"platform":platform.machine(),"available_logical_cpus":len(os.sched_getaffinity(0)),"profiles":len(ids),"duration_s":round(elapsed,2),"exact_payloads":len(durations),"payload_bytes":65536,"start_batch_s":start_s,"stop_batch_s":stop_s,"status_p50_ms":percentile(polls,.5),"status_p95_ms":percentile(polls,.95),"loopback_p95_ms":percentile(durations,.95),"manager_idle_rss_kib":rss_idle,"manager_max_sampled_rss_kib":rss_peak,"manager_after_stop_rss_kib":rss_after,"frpc_sum_max_sampled_rss_kib":child_rss_peak,"manager_avg_single_core_cpu_percent":round((ticks_end-ticks_start)/os.sysconf("SC_CLK_TCK")/elapsed*100,2),"leaked_owned_children":0},indent=2))
            finally:
                for sock in reserved:
                    sock.close()
                if manager and manager.poll() is None and ids:
                    try: batch("stop")
                    except Exception: pass
                terminate(manager); terminate(server); echo.shutdown(); echo.server_close()


if __name__=="__main__":
    main()
