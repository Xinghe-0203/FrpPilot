#!/usr/bin/env python3
"""Real protocol integration: official frps/frpc, UDP echo, HTTP vhost, private STCP visitor."""
import argparse
import http.client
import http.cookiejar
import http.server
import json
import os
import pathlib
import secrets
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import urllib.error
import urllib.request

from loopback_e2e import VERSION, Echo, eventually, get_fixture, terminate, unused_port, daemon_env, redact_metadata_token


class UdpEcho(socketserver.BaseRequestHandler):
    def handle(self):
        data, sock = self.request
        sock.sendto(data, self.client_address)


class HttpEcho(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = (self.headers.get("Host", "") + "\n" + self.path).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


def udp_port():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pilot", type=pathlib.Path,
                        default=pathlib.Path("target/release/frp-pilot" + (".exe" if os.name == "nt" else "")))
    parser.add_argument("--archive", type=pathlib.Path)
    args = parser.parse_args()
    pilot = args.pilot.resolve(strict=True)
    token = secrets.token_urlsafe(24)
    password = secrets.token_urlsafe(24)
    stcp_key = secrets.token_urlsafe(24)
    host = "loopback-protocol.example.invalid"
    path = "/http-health?example=real-loopback"
    http_payload = (host + "\n" + path).encode("utf-8")
    stcp_payload = b"FRP Pilot STCP actual binary payload\x00" + secrets.token_bytes(32768)
    udp_payload = b"FRP Pilot UDP test\x00" + secrets.token_bytes(512)
    with tempfile.TemporaryDirectory(prefix="frp-pilot-protocol-") as temp:
        base = pathlib.Path(temp)
        frps = get_fixture(base, args.archive)
        # These services bind only to IPv4 loopback; no public listeners or routing changes.
        tcp_echo = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Echo)
        udp_echo = socketserver.ThreadingUDPServer(("127.0.0.1", 0), UdpEcho)
        http_echo = http.server.ThreadingHTTPServer(("127.0.0.1", 0), HttpEcho)
        services = (tcp_echo, udp_echo, http_echo)
        for service in services:
            service.daemon_threads = True
            threading.Thread(target=service.serve_forever, daemon=True).start()
        api_port, bind_port, http_port, visitor_port = [unused_port() for _ in range(4)]
        remote_udp = udp_port()
        assert len({api_port, bind_port, http_port, visitor_port,
                    tcp_echo.server_address[1], http_echo.server_address[1]}) == 6
        assert remote_udp != udp_echo.server_address[1]
        config_path = base / "frps.toml"
        config_path.write_text(
            f'bindAddr = "127.0.0.1"\nproxyBindAddr = "127.0.0.1"\nbindPort = {bind_port}\n'
            f'vhostHTTPPort = {http_port}\nauth.token = "{token}"\ntransport.tls.force = true\n',
            encoding="utf-8")
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                             urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        api_url = f"http://127.0.0.1:{api_port}/api/v1"
        csrf = None
        managed_ids = []
        manager = upstream = None

        def api(method, endpoint, payload=None):
            headers = {"Origin": f"http://127.0.0.1:{api_port}", "Content-Type": "application/json"}
            if csrf:
                headers["X-CSRF-Token"] = csrf
            if method=="DELETE" and endpoint.startswith("/profiles/") and endpoint.count("/")==2:
                current=api("GET",endpoint)["revision"]
                headers["If-Match"]=f'"{current}"'
            req = urllib.request.Request(api_url + endpoint,
                 data=json.dumps(payload).encode("utf-8") if payload is not None else None,
                 method=method, headers=headers)
            try:
                with opener.open(req, timeout=180) as resp:
                    raw = resp.read()
                    return json.loads(raw) if raw else None
            except urllib.error.HTTPError as exc:
                # Avoid printing server response bodies that could contain private config.
                detail = ""
                if endpoint == "/versions/install":
                    try:
                        message = json.loads(exc.read(4096)).get("error", "")
                        if isinstance(message, str):
                            for secret in (password, token, stcp_key, csrf):
                                if secret:
                                    message = message.replace(secret, "[REDACTED]")
                            detail = ": " + "".join(c for c in redact_metadata_token(message) if c.isprintable())[:800]
                    except (ValueError, AttributeError):
                        pass
                raise RuntimeError(f"{method} {endpoint} failed with HTTP {exc.code}{detail}") from exc

        def reachable(port):
            with socket.create_connection(("127.0.0.1", port), 2):
                return True

        header = f'''serverAddr = "127.0.0.1"
serverPort = {bind_port}
auth.token = "{token}"
transport.tls.enable = true
'''
        publisher = header + f'''
[[proxies]]
name = "udp-echo"
type = "udp"
localIP = "127.0.0.1"
localPort = {udp_echo.server_address[1]}
remotePort = {remote_udp}
transport.useCompression = true
transport.useEncryption = true

[[proxies]]
name = "http-vhost"
type = "http"
localIP = "127.0.0.1"
localPort = {http_echo.server_address[1]}
customDomains = ["{host}"]
transport.useCompression = true
transport.useEncryption = true

[[proxies]]
name = "private-stcp"
type = "stcp"
localIP = "127.0.0.1"
localPort = {tcp_echo.server_address[1]}
secretKey = "{stcp_key}"
transport.useCompression = true
transport.useEncryption = true
'''
        visitor = header + f'''
[[visitors]]
name = "local-visitor"
type = "stcp"
serverName = "private-stcp"
secretKey = "{stcp_key}"
bindAddr = "127.0.0.1"
bindPort = {visitor_port}
transport.useCompression = true
transport.useEncryption = true
'''

        def create(name, config):
            profile = api("POST", "/profiles", {"name": name, "enabled": True, "auto_start": False,
                          "version": VERSION, "config_toml": config})
            profile_id = profile["id"]
            managed_ids.append(profile_id)
            assert api("GET", f"/profiles/{profile_id}")["config_toml"] == config
            return profile_id

        def registered(profile_id, expected):
            snapshot = api("GET", f"/profiles/{profile_id}/client-status")
            rows = {(row["name"], row["proxy_type"], row["status"].lower())
                    for row in snapshot.get("proxies", [])}
            return snapshot.get("source") == "frpc_admin_status" and expected <= rows

        def udp_forward():
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
                sock.settimeout(2)
                sock.sendto(udp_payload, ("127.0.0.1", remote_udp))
                response, addr = sock.recvfrom(4096)
                assert addr == ("127.0.0.1", remote_udp)
                return response == udp_payload

        def http_response(request_host=host):
            conn = http.client.HTTPConnection("127.0.0.1", http_port, timeout=3)
            try:
                conn.request("GET", path, headers={"Host": request_host})
                result = conn.getresponse()
                return result.status, result.read()
            finally:
                conn.close()

        def http_forward():
            return http_response() == (200, http_payload)

        def stcp_forward():
            with socket.create_connection(("127.0.0.1", visitor_port), timeout=2) as sock:
                sock.settimeout(5)
                sock.sendall(stcp_payload)
                received = bytearray()
                while len(received) < len(stcp_payload):
                    part = sock.recv(65536)
                    if not part:
                        break
                    received.extend(part)
                return bytes(received) == stcp_payload

        def port_closed(port):
            try:
                reachable(port)
            except OSError:
                return True
            return False

        def udp_closed():
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
                sock.settimeout(2)
                try:
                    sock.sendto(udp_payload, ("127.0.0.1", remote_udp))
                    sock.recvfrom(4096)
                    return False  # Any reply means the previous UDP listener may remain reachable.
                except OSError:
                    return True

        def http_closed():
            try:
                status, _ = http_response()
                return status != 200
            except (OSError, http.client.HTTPException):
                return True

        with (base/"frps.log").open("wb") as log1, (base/"pilot.log").open("wb") as log2:
            try:
                upstream = subprocess.Popen([str(frps), "-c", str(config_path)], cwd=base,
                                             stdout=log1, stderr=subprocess.STDOUT)
                eventually(lambda: reachable(bind_port))
                manager = subprocess.Popen([str(pilot), "--bind", f"127.0.0.1:{api_port}",
                                            "--data-dir", str(base/"pilot-data"), "--no-auto-download"],
                                           env=daemon_env(FRP_PILOT_PASSWORD=password),
                                           stdout=log2, stderr=subprocess.STDOUT)
                eventually(lambda: api("GET", "/health"))
                api("POST", "/login", {"password": password})
                csrf = api("GET", "/session")["csrf_token"]
                assert csrf
                api("POST", "/versions/install", {"version": VERSION})
                # Check the exported file, not just our TOML parser: FRP rejects a
                # TCPMUX template without its public protocol selector. Never start
                # this profile or contact its example domain during this offline check.
                mux = create("Backup mux fixture", header + f'''
[[proxies]]
name = "private-mux"
type = "tcpmux"
localPort = {tcp_echo.server_address[1]}
multiplexer = "httpconnect"
customDomains = ["mux.example.invalid"]
httpUser = "private-user"
httpPassword = "{stcp_key}"
''')
                templates = api("GET", "/backup?redacted=true")["profiles"]
                assert len(templates) == 1
                template = templates[0]["config_toml"]
                assert all(value not in template for value in (token, stcp_key, "private-user", "private-mux"))
                file = base / "redacted-mux.toml"
                file.write_text(template, encoding="utf-8")
                frpc = base / "pilot-data" / "versions" / VERSION / ("frpc.exe" if os.name == "nt" else "frpc")
                subprocess.run([str(frpc), "verify", "-c", str(file)], check=True, timeout=15)
                api("DELETE", f"/profiles/{mux}")
                managed_ids.remove(mux)
                print("PASS: official frpc verifies exported redacted TCPMUX template", flush=True)
                first = create("Loopback publisher", publisher)
                second = create("Private STCP visitor", visitor)
                api("POST", f"/profiles/{first}/start")
                eventually(lambda: registered(first, {("udp-echo", "udp", "running"),
                            ("http-vhost", "http", "running"), ("private-stcp", "stcp", "running")}), timeout=45)
                eventually(udp_forward, timeout=30)
                print("PASS: UDP actual echo through official FRP", flush=True)
                eventually(http_forward, timeout=30)
                assert http_response("wrong.example.invalid")[0] != 200, "Wrong HTTP host unexpectedly routed"
                print("PASS: HTTP vhost routes exact Host and path with real response", flush=True)
                api("POST", f"/profiles/{second}/start")
                eventually(stcp_forward, timeout=35)
                print("PASS: STCP private visitor actual bidirectional TCP", flush=True)
                for p in managed_ids:
                    logs = json.dumps(api("GET", f"/profiles/{p}/logs"))
                    assert token not in logs and stcp_key not in logs, "Secret present in captured logs"
                api("POST", f"/profiles/{second}/stop")
                eventually(lambda: port_closed(visitor_port), timeout=15)
                api("POST", f"/profiles/{first}/stop")
                eventually(udp_closed, timeout=20)
                eventually(http_closed, timeout=20)
                runtime = api("GET", "/runtime")
                assert {s["profile_id"] for s in runtime if s["state"] == "stopped" and s.get("pid") is None} >= set(managed_ids)
                for p in managed_ids:
                    api("DELETE", f"/profiles/{p}")
                managed_ids.clear()
                assert not api("GET", "/profiles")
                print("PASS: all protocol profiles stopped/deleted; UDP/HTTP/STCP forwarding unavailable after stop")
            except BaseException:
                for name in ("frps.log", "pilot.log"):
                    out = (base/name).read_bytes()[-20000:].decode("utf-8", "replace")
                    for credential in (password, token, stcp_key):
                        out = out.replace(credential, "[REDACTED]")
                    print(f"--- {name} (tail) ---\n{redact_metadata_token(out)}", file=sys.stderr)
                raise
            finally:
                if manager and manager.poll() is None and csrf:
                    for profile_id in managed_ids:
                        try:
                            api("POST", f"/profiles/{profile_id}/stop")
                        except Exception:
                            pass
                terminate(manager)
                terminate(upstream)
                for service in services:
                    service.shutdown()
                    service.server_close()


if __name__ == "__main__":
    main()
