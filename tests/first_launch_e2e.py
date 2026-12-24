#!/usr/bin/env python3
"""Fresh-data automatic bundled frpc install without release API + real auto-start."""
import argparse
import hashlib
import http.cookiejar
import json
import os
import platform
from pathlib import Path
import secrets
import signal
import socket
import socketserver
import subprocess
import tarfile
import zipfile
import tempfile
import threading
import time
import urllib.request
import urllib.error
import uuid

from loopback_e2e import Echo, eventually, get_fixture, terminate, unused_port, daemon_env, VERSION, DIGESTS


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
        env = daemon_env(FRP_PILOT_PASSWORD=password)
        # MetadataClient validates its bearer token before making a network
        # request. This deliberately impossible token makes every metadata
        # query fail closed. Fresh startup must use the bundled bytes instead.
        env["FRP_PILOT_GITHUB_METADATA_TOKEN"] = "invalid offline fixture token"
        # A loopback proxy returning an immediate refusal provides a separate
        # no-egress guard and records any unexpected download attempt.
        proxy_connections = []
        class NoEgress(socketserver.BaseRequestHandler):
            def handle(self):
                proxy_connections.append(True)
                self.request.settimeout(1)
                try:
                    self.request.recv(4096)
                    self.request.sendall(b"HTTP/1.1 503 Offline fixture\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                except OSError:
                    pass
        proxy = socketserver.ThreadingTCPServer(("127.0.0.1", 0), NoEgress)
        proxy.daemon_threads = True
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
        unavailable = f"http://127.0.0.1:{proxy.server_address[1]}"
        env.update(HTTPS_PROXY=unavailable, https_proxy=unavailable, HTTP_PROXY=unavailable, http_proxy=unavailable, ALL_PROXY=unavailable, all_proxy=unavailable, NO_PROXY="127.0.0.1,localhost", no_proxy="127.0.0.1,localhost")
        # No inherited desktop bootstrap credential; authenticate using fixture password.
        env.pop("FRP_PILOT_DESKTOP_TOKEN", None)
        origin = f"http://127.0.0.1:{api_port}"
        opener = None
        csrf = None
        manager = None
        frps_proc = None

        def api(method, path, payload=None, revision=None):
            req = urllib.request.Request(origin + "/api/v1" + path,
                data=json.dumps(payload).encode() if payload is not None else None, method=method)
            req.add_header("Content-Type", "application/json")
            req.add_header("Origin", origin)
            if csrf:
                req.add_header("X-CSRF-Token", csrf)
            parts=path.strip("/").split("/")
            requires_revision=parts[0]=="profiles" and (
                (len(parts)==2 and method in ("PATCH","DELETE")) or
                (len(parts)==3 and parts[2]=="config-apply") or
                (len(parts)==4 and parts[2:]==["proxies","batch"]))
            # Test fixture convenience only: real editors retain the revision from
            # their original snapshot. False explicitly exercises missing header.
            if requires_revision and revision is None:
                revision=api("GET","/profiles/"+parts[1])["revision"]
            if revision:
                req.add_header("If-Match",f'"{revision}"')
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

        def forward(port=remote_port):
            payload = b"Auto-start real forwarding\x00" + secrets.token_bytes(65536)
            with socket.create_connection(("127.0.0.1", port), timeout=2) as stream:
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
                installed = api("GET", "/versions/installed")
                assert len(installed) == 1
                version = installed[0]["version"]
                arch = {"x86_64":"amd64","AMD64":"amd64","aarch64":"arm64","ARM64":"arm64"}[platform.machine()]
                expected_digest = DIGESTS[(platform.system(), arch)]
                assert version == VERSION and installed[0]["sha256"] == expected_digest
                assert not proxy_connections, "First launch unexpectedly attempted network download"
                version_dir = data / "versions" / version
                binary = version_dir / ("frpc.exe" if os.name == "nt" else "frpc")
                receipt = json.loads((version_dir / "receipt.json").read_text(encoding="utf-8"))
                assert receipt["sha256"] == expected_digest
                with binary.open("rb") as stream:
                    assert hashlib.file_digest(stream, "sha256").hexdigest() == receipt["binary_sha256"]
                stem = f"frp_{VERSION}_{platform.system().lower()}_{arch}"
                member_name = stem + ("/frpc.exe" if os.name=="nt" else "/frpc")
                fixture_archive = args.archive or (base / (stem + (".zip" if os.name=="nt" else ".tar.gz")))
                if os.name=="nt":
                    with zipfile.ZipFile(fixture_archive) as archive:
                        expected_binary_sha = hashlib.sha256(archive.read(member_name)).hexdigest()
                        expected_license_sha = hashlib.sha256(archive.read(stem+"/LICENSE")).hexdigest()
                else:
                    with tarfile.open(fixture_archive) as archive:
                        member=archive.getmember(member_name)
                        assert member.isfile()
                        with archive.extractfile(member) as stream:
                            expected_binary_sha=hashlib.file_digest(stream,"sha256").hexdigest()
                        notice=archive.getmember(stem+"/LICENSE")
                        assert notice.isfile()
                        with archive.extractfile(notice) as stream:
                            expected_license_sha=hashlib.file_digest(stream,"sha256").hexdigest()
                assert receipt["binary_sha256"] == expected_binary_sha, "Installed core differs from the pinned official binary"
                with (version_dir/"LICENSE").open("rb") as stream:
                    assert hashlib.file_digest(stream,"sha256").hexdigest() == expected_license_sha
                assert subprocess.check_output([str(binary), "--version"], text=True, timeout=10).strip() == version
                print(f"First launch automatically installed verified bundled official frpc (metadata blocked) {version}", flush=True)
                # Local metadata is exposed without contacting GitHub.
                health_bundle=api("GET","/health")["bundled_core"]
                assert health_bundle["version"] == VERSION and health_bundle["sha256"] == expected_digest
                assert health_bundle["is_latest"] is False
                # Deliberately attempt an explicit online check only AFTER
                # demonstrating automatic bootstrap was entirely offline.
                releases=api("GET","/versions/releases")
                assert len(releases)==1 and releases[0]["version"]==VERSION
                assert not releases[0]["is_latest"] and releases[0]["catalog_warning"]
                try:
                    api("POST","/versions/install",{"version":"latest"})
                    raise AssertionError("Explicit latest falsely succeeded despite blocked official metadata")
                except urllib.error.HTTPError as err:
                    assert err.code==400
                assert api("GET","/versions/installed")[0]["sha256"]==expected_digest
                assert not proxy_connections
                print("Offline catalog clearly distinguished bundled core from live latest; online latest failed closed",flush=True)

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
                assert not proxy_connections, "Normal startup unexpectedly attempted upstream access"
                print("Clean restart auto-started saved profile; real encrypted/compressed TCP echo passed", flush=True)
                # Reuse the already verified official frpc cache and server for
                # independent batch lifecycle acceptance, without more downloads.
                second_port=unused_port()
                assert second_port not in {server_port,remote_port,api_port,echo.server_address[1]}
                visitor_port=unused_port()
                assert visitor_port not in {second_port,server_port,remote_port,api_port,echo.server_address[1]}
                second_raw=raw.replace('name="first-launch-echo"','name="second-batch-echo"').replace(f"remotePort={remote_port}",f"remotePort={second_port}")
                second_raw+=f'\n[[visitors]]\nname="kept-visitor"\ntype="stcp"\nserverName="not-registered-fixture"\nsecretKey="fixture"\nbindAddr="127.0.0.1"\nbindPort={visitor_port}\n'
                second=api("POST","/profiles",{"name":"Second concurrent fixture","enabled":True,"auto_start":False,"version":version,"config_toml":second_raw})["id"]
                disabled=api("POST","/profiles",{"name":"Disabled batch fixture","enabled":False,"auto_start":False,"version":version,"config_toml":second_raw})["id"]
                missing=str(uuid.uuid4())
                listed=api("GET","/profiles")
                assert all(x["server_addr"]=="127.0.0.1" and x["server_port"]==server_port and x["proxy_count"]==1 and x["proxy_types"]==["tcp"] and x["protocol"]=="tcp" and x["auth_method"]=="token" for x in listed)
                assert token not in json.dumps(listed) and "config_toml" not in json.dumps(listed)
                try:
                    api("POST","/profiles/batch",{"action":"start","ids":[second,second]})
                    raise AssertionError("Duplicate batch IDs accepted")
                except urllib.error.HTTPError as err:
                    assert err.code==400
                assert not port_open(second_port)
                response=api("POST","/profiles/batch",{"action":"start","ids":[second,disabled,missing,pid]})
                assert response["action"]=="start"
                assert [r["id"] for r in response["results"]]==[second,disabled,missing,pid]
                assert [r["ok"] for r in response["results"]]==[True,False,False,False]
                eventually(lambda:forward(second_port),timeout=30)
                assert forward(remote_port)
                def both_connected():
                    active={r["profile_id"]:r for r in api("GET","/runtime")}
                    a,b=active[pid],active[second]
                    return (a,b) if a["process_ready"] and b["process_ready"] and a["pid"]!=b["pid"] else None
                first,other=eventually(both_connected,timeout=30)
                restarted=api("POST","/profiles/batch",{"action":"restart","ids":[pid,second]})
                assert all(r["ok"] for r in restarted["results"])
                new_first,new_other=eventually(both_connected,timeout=30)
                # PID reuse is theoretically possible, but start timestamps
                # must advance for newly spawned children.
                assert new_first["started_at"]>first["started_at"] and new_other["started_at"]>other["started_at"]
                eventually(lambda:forward(remote_port) and forward(second_port),timeout=30)
                stopped=api("POST","/profiles/batch",{"action":"stop","ids":[pid]})
                assert stopped["results"][0]["ok"] and stopped["results"][0]["status"]["pid"] is None
                eventually(lambda:not port_open(remote_port),timeout=20)
                assert forward(second_port),"Stopping one profile interrupted another"
                stopped=api("POST","/profiles/batch",{"action":"stop","ids":[second,disabled]})
                assert all(r["ok"] for r in stopped["results"])
                eventually(lambda:not port_open(second_port),timeout=20)
                started=api("POST","/profiles/batch",{"action":"start","ids":[pid,second]})
                assert all(r["ok"] for r in started["results"])
                eventually(both_connected,timeout=30)
                eventually(lambda:forward(remote_port) and forward(second_port),timeout=30)
                stopped=api("POST","/profiles/batch",{"action":"stop","ids":[pid,second]})
                assert all(r["ok"] and r["status"]["pid"] is None for r in stopped["results"])
                eventually(lambda:not port_open(remote_port) and not port_open(second_port),timeout=20)
                assert api("GET","/profiles/"+pid)["auto_start"] and not api("GET","/profiles/"+second)["auto_start"]
                # Start again before exit to ensure simultaneous child cleanup.
                assert all(r["ok"] for r in api("POST","/profiles/batch",{"action":"start","ids":[pid,second]})["results"])
                eventually(both_connected,timeout=30)
                print("Batch concurrent start/restart/stop, mixed failures, duplicate rejection, independent forwarding and summary privacy passed",flush=True)
                assert api("POST",f"/profiles/{pid}/probe",{})["ok"]
                assert api("POST",f"/profiles/{pid}/probe",{"proxy_name":"first-launch-echo"})["ok"]
                try:
                    api("POST",f"/profiles/{pid}/proxies/batch",{"names":["first-launch-echo"],"enabled":False,"restart":False})
                    raise AssertionError("Active proxy change must require explicit restart")
                except urllib.error.HTTPError as err:
                    assert err.code==409
                disabled_proxy=api("POST",f"/profiles/{pid}/proxies/batch",{"names":["first-launch-echo"],"enabled":False,"restart":True})
                assert disabled_proxy["ok"] and disabled_proxy["saved"] and disabled_proxy["restarted"]
                assert not disabled_proxy["proxies"][0]["enabled"]
                eventually(lambda:not port_open(remote_port),timeout=20)
                eventually(both_connected,timeout=30) # logged in while no proxy selected
                assert not port_open(remote_port),"Empty FRP start selection accidentally enabled all proxies"
                assert forward(second_port)
                assert not api("POST",f"/profiles/{pid}/probe",{"proxy_name":"first-launch-echo"})["ok"]
                assert api("POST",f"/profiles/{pid}/proxies/batch",{"names":["first-launch-echo"],"enabled":True,"restart":True})["ok"]
                eventually(lambda:forward(remote_port),timeout=30)
                assert api("POST",f"/profiles/{second}/proxies/batch",{"names":["second-batch-echo"],"enabled":False,"restart":True})["ok"]
                eventually(lambda:not port_open(second_port),timeout=20)
                eventually(lambda:port_open(visitor_port),timeout=20)
                # The visitor must remain selected even with all normal proxies off.
                assert forward(remote_port)
                assert 'kept-visitor' in api("GET","/profiles/"+second)["config_toml"]
                assert api("POST",f"/profiles/{second}/proxies/batch",{"names":["second-batch-echo"],"enabled":True,"restart":True})["ok"]
                eventually(lambda:forward(second_port),timeout=30)
                print("Saved-endpoint TCP diagnostics, all-proxy disable sentinel, visitor preservation and explicit restart passed",flush=True)

                # Dedicated safe readonly preview and per-profile log clear.
                preview=api("GET",f"/profiles/{pid}/config-preview")
                assert preview["redacted"] and token not in preview["config_toml"] and "***" in preview["config_toml"]
                assert token in api("GET",f"/profiles/{pid}")["config_toml"]
                old_other_logs=api("GET",f"/profiles/{second}/logs")
                assert old_other_logs
                csrf_before=csrf
                csrf=None
                try:
                    api("POST",f"/profiles/{pid}/logs/clear",{})
                    raise AssertionError("Log clear without CSRF was permitted")
                except urllib.error.HTTPError as err:
                    assert err.code==403
                finally:
                    csrf=csrf_before
                assert api("POST",f"/profiles/{pid}/logs/clear",{})["cleared"]>0
                assert api("GET",f"/profiles/{second}/logs")
                assert forward(remote_port) and forward(second_port)

                # Atomic full config apply: invalid official schema never stops
                # current connection; explicit restart handles add/edit/delete.
                add_port=unused_port();edited_port=unused_port()
                assert len({server_port,remote_port,second_port,visitor_port,api_port,echo.server_address[1],add_port,edited_port})==8
                extra=(f'\n[[proxies]]\nname="applied-extra"\ntype="tcp"\nlocalIP="127.0.0.1"\n'
                       f'localPort={echo.server_address[1]}\nremotePort={add_port}\n')
                def edited_input(text):
                    return {"name":"Auto-start fixture","enabled":True,"auto_start":True,"version":version,"config_toml":text}
                def apply_config(text,restart=True,revision=None):
                    return api("POST",f"/profiles/{pid}/config-apply",{"profile":edited_input(text),"restart":restart},revision=revision)
                current=eventually(both_connected,timeout=30)[0]
                try:
                    apply_config(raw+extra,False)
                    raise AssertionError("Active config apply without explicit restart accepted")
                except urllib.error.HTTPError as err:
                    assert err.code==409
                try:
                    apply_config("definitelyInvalidOfficialField=true\n"+raw+extra)
                    raise AssertionError("Invalid official schema accepted before active stop")
                except urllib.error.HTTPError as err:
                    assert err.code==400
                assert eventually(both_connected,timeout=10)[0]["pid"]==current["pid"]
                assert forward(remote_port) and forward(second_port)
                # Simulate two authenticated editor tabs starting from one
                # snapshot. Missing revision must not silently overwrite.
                original_revision=api("GET",f"/profiles/{pid}")["revision"]
                try:
                    apply_config(raw+extra,revision=False)
                    raise AssertionError("Missing config revision accepted")
                except urllib.error.HTTPError as err:
                    assert err.code==428
                added=apply_config(raw+extra,revision=original_revision)
                assert added["ok"] and added["saved"] and added["restarted"]
                eventually(lambda:forward(remote_port) and forward(add_port) and forward(second_port),timeout=30)
                saved=api("GET",f"/profiles/{pid}")
                changed_revision=saved["revision"]
                assert changed_revision!=original_revision
                assert next(x for x in api("GET","/profiles") if x["id"]==pid)["revision"]==changed_revision
                assert api("GET",f"/profiles/{pid}/config-preview")["revision"]==changed_revision
                assert api("GET",f"/profiles/{pid}/proxies")["revision"]==changed_revision
                active_pid=eventually(both_connected,timeout=30)[0]["pid"]
                for method,path,body in [
                    ("POST",f"/profiles/{pid}/config-apply",{"profile":edited_input(raw),"restart":True}),
                    ("PATCH",f"/profiles/{pid}",edited_input(raw)),
                    ("DELETE",f"/profiles/{pid}",None),
                    ("POST",f"/profiles/{pid}/proxies/batch",{"names":["applied-extra"],"enabled":False,"restart":True})
                ]:
                    try:
                        api(method,path,body,revision=original_revision)
                        raise AssertionError(f"Stale revision accepted for {method} {path.split('/')[-1]}")
                    except urllib.error.HTTPError as err:
                        assert err.code==409
                assert api("GET",f"/profiles/{pid}")["revision"]==changed_revision
                assert eventually(both_connected,timeout=10)[0]["pid"]==active_pid
                assert forward(add_port)
                unchanged=apply_config(saved["config_toml"],revision=changed_revision)
                assert unchanged["ok"] and unchanged["saved"] and not unchanged["restarted"]
                assert api("GET",f"/profiles/{pid}")["revision"]==changed_revision
                assert eventually(both_connected,timeout=10)[0]["pid"]==active_pid
                print("Missing/stale revision rejected before mutation, no-op revision/PID stable",flush=True)
                edited=apply_config(raw+extra.replace(f"remotePort={add_port}",f"remotePort={edited_port}"))
                assert edited["ok"] and edited["restarted"]
                eventually(lambda:not port_open(add_port) and forward(edited_port),timeout=30)
                removed=apply_config(raw)
                assert removed["ok"] and removed["restarted"]
                eventually(lambda:not port_open(edited_port) and forward(remote_port) and forward(second_port),timeout=30)
                assert len(api("GET",f"/profiles/{pid}/proxies")["proxies"])==1
                # New logs after clearing remain available.
                assert api("GET",f"/profiles/{pid}/logs")
                print("Masked config preview, CSRF-guarded per-profile log clear and verified active apply/add/edit/delete passed",flush=True)

                if os.name!="nt":
                    first,other=eventually(both_connected,timeout=30)
                    # Test fault injection only on the identified owned fixture PID.
                    os.kill(first["pid"],signal.SIGKILL)
                    def recovered():
                        row=next(x for x in api("GET","/runtime") if x["profile_id"]==pid)
                        return row if row["process_ready"] and row["pid"]!=first["pid"] and row["crash_restarts"]>=1 else None
                    recovered_runtime=eventually(recovered,timeout=20)
                    assert forward(second_port)
                    eventually(lambda:forward(remote_port),timeout=20)
                    os.kill(recovered_runtime["pid"],signal.SIGKILL)
                    def backoff():
                        row=next(x for x in api("GET","/runtime") if x["profile_id"]==pid)
                        return row if row["state"]=="restarting" and row["pid"] is None and row["next_retry_at"] else None
                    eventually(backoff,timeout=5)
                    assert api("POST",f"/profiles/{pid}/stop")["state"]=="stopped"
                    time.sleep(3)
                    assert not port_open(remote_port) and forward(second_port)
                    assert next(x for x in api("GET","/runtime") if x["profile_id"]==pid)["pid"] is None
                    api("POST",f"/profiles/{pid}/start")
                    eventually(lambda:forward(remote_port),timeout=20)
                    print("Actual abrupt frpc exit recovered; manual stop during bounded backoff prevented relaunch",flush=True)
                stop_clean()
                eventually(lambda:not port_open(second_port),timeout=20)
                eventually(lambda: not port_open(remote_port), timeout=20)
                print("Graceful exit stopped owned frpc and released forwarded port", flush=True)
            finally:
                if manager is not None:
                    try:
                        stop_clean()
                    except Exception:
                        terminate(manager)
                terminate(frps_proc)
                proxy.shutdown()
                proxy.server_close()
                echo.shutdown()
                echo.server_close()


if __name__ == "__main__":
    main()
