#!/usr/bin/env python3
"""Real official FRP relay in independently owned background mode.
Linux exercises the private boot-daemon protocol. Windows CI additionally
registers a disposable, least-privilege same-user S4U BootTrigger task and
starts it on demand in Session 0. This is NOT a cold-boot/reboot test.
"""
import argparse
import hashlib
import hmac
import http.cookiejar
import json
import os
from pathlib import Path
import platform
import re
import secrets
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request

from loopback_e2e import VERSION, Echo, daemon_env, eventually, get_fixture, terminate, unused_port


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def connection():
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect(), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))


def request(opener, origin, method, route, payload=None, csrf=None, expected=None):
    req = urllib.request.Request(origin+route, method=method,
        data=json.dumps(payload).encode() if payload is not None else None)
    req.add_header("Content-Type", "application/json")
    req.add_header("Origin", origin)
    if csrf:
        req.add_header("X-CSRF-Token", csrf)
    try:
        response=opener.open(req, timeout=180)
    except urllib.error.HTTPError as error:
        if expected != error.code:
            raise RuntimeError(f"{method} {route.split('?')[0]} returned HTTP {error.code}") from None
        response=error
    with response:
        if expected is not None:
            assert response.status==expected, f"Unexpected status {response.status}"
        raw=response.read(2*1024*1024+1)
        assert len(raw)<=2*1024*1024
        if expected==303:
            assert response.headers.get("Location") in ("/", "./"), "Unexpected bootstrap destination"
            assert "frppilot_session=" in (response.headers.get("Set-Cookie") or ""), "Bootstrap session missing"
            return None
        if expected is not None and expected>=400:
            return None
        return json.loads(raw) if raw else None


def descriptor(path):
    # This is a disposable private fixture; production validates DACL/owner too.
    if path.is_symlink() or not path.is_file():
        return None
    d=json.loads(path.read_text())
    assert d["schema"]==1 and re.fullmatch(r"http://127\.0\.0\.1:[1-9][0-9]{0,4}", d["origin"])
    assert re.fullmatch(r"[0-9a-f]{64}",d["key"])
    return d


def sign(d,text):
    prefix="frp-pilot-desktop-v1\n"+d["origin"]+"\n"
    return hmac.new(bytes.fromhex(d["key"]),(prefix+text).encode(),hashlib.sha256).hexdigest()


def action(d,what,opener=None):
    opener=opener or connection()
    origin=d["origin"]; client_nonce=secrets.token_hex(32)
    challenge_payload={"nonce":client_nonce,"mac":sign(d,"request\nchallenge\n"+client_nonce)}
    challenge=request(opener,origin,"POST","/api/v1/desktop/challenge",challenge_payload)
    nonce=challenge["nonce"]
    if what=="attach":
        repeated=request(opener,origin,"POST","/api/v1/desktop/challenge",challenge_payload)
        assert repeated==challenge,"Authenticated challenge retry allocated a new nonce"
    assert re.fullmatch(r"[0-9a-f]{64}",nonce)
    assert hmac.compare_digest(challenge["proof"],sign(d,"response\nchallenge\n"+client_nonce+"\n"+nonce)),"Daemon identity proof mismatch"
    control_payload={"action":what,"nonce":nonce,"mac":sign(d,"request\n"+what+"\n"+nonce)}
    result=request(opener,origin,"POST","/api/v1/desktop/control",control_payload)
    token=result.get("token") or ""
    assert hmac.compare_digest(result["proof"],sign(d,"response\n"+what+"\n"+nonce+"\n"+token)),"Control response proof mismatch"
    if what=="attach":
        assert re.fullmatch(r"[0-9a-f]{64}",token)
        request(opener,origin,"POST","/api/v1/desktop/control",control_payload,expected=403)
        request(opener,origin,"POST","/api/v1/desktop/challenge",challenge_payload,expected=403)
        request(opener,origin,"GET","/bootstrap?token="+token,expected=303)
        session=request(opener,origin,"GET","/api/v1/session")
        assert session["authenticated"] and session["csrf_token"]
        return opener,session["csrf_token"]
    assert not token
    return None


def powershell(script,env=None):
    result=subprocess.run(["powershell.exe","-NoProfile","-NonInteractive","-Command",script],env=env,
                          capture_output=True,text=True,timeout=60)
    if result.returncode:
        raise RuntimeError(f"PowerShell fixture command failed ({result.returncode})")
    return result.stdout.strip()


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--pilot",type=Path,required=True);p.add_argument("--archive",type=Path)
    p.add_argument("--scheduler-script",type=Path);p.add_argument("--desktop",type=Path)
    args=p.parse_args();pilot=args.pilot.resolve(strict=True);windows=os.name=="nt"
    if windows:
        if os.environ.get("GITHUB_ACTIONS")!="true" or not args.scheduler_script or not args.desktop:
            p.error("Windows task fixture is restricted to disposable GitHub Actions runners")
        script=args.scheduler_script.resolve(strict=True);desktop=args.desktop.resolve(strict=True)
        test_id=secrets.token_hex(16);sid=powershell('[System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value')
        assert re.fullmatch(r"S-1-5-21-(?:[0-9]+-){3}[0-9]+",sid),"Expected ordinary user SID"
        fixture=Path(os.environ["LOCALAPPDATA"])/"io.frppilot.desktop"/("boot-test-"+test_id)
        service=fixture/"service";assert not fixture.exists()
        # An elevated CI seed may default to Administrators owning its newly
        # created files. Explicitly set only this disposable test root to the
        # current user's SID before seeding; production never relaxes ownership.
        acl_env=dict(os.environ,BOOT_TEST_FIXTURE=str(fixture),BOOT_TEST_SID=sid)
        powershell(r"""$ErrorActionPreference='Stop'; $sid=[Security.Principal.SecurityIdentifier]::new($env:BOOT_TEST_SID); $paths=@($env:BOOT_TEST_FIXTURE,(Join-Path $env:BOOT_TEST_FIXTURE 'service')); foreach($path in $paths){$null=New-Item -ItemType Directory -Path $path -Force; $acl=[Security.AccessControl.DirectorySecurity]::new(); $acl.SetOwner($sid); $acl.SetAccessRuleProtection($true,$false); foreach($who in @($sid,[Security.Principal.SecurityIdentifier]::new('S-1-5-18'),[Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))){$rule=[Security.AccessControl.FileSystemAccessRule]::new($who,'FullControl','ContainerInherit,ObjectInherit','None','Allow');$acl.AddAccessRule($rule)};Set-Acl -LiteralPath $path -AclObject $acl; if ((Get-Acl -LiteralPath $path).GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $sid.Value){throw 'Fixture owner mismatch'}}""",acl_env)
        task=f"FRP-Pilot-Boot-{sid}-test-{test_id}"
        def scheduler(op):
            result=subprocess.run(["powershell.exe","-NoProfile","-NonInteractive","-ExecutionPolicy","Bypass","-File",str(script),"-Operation",op,"-ExecutablePath",str(pilot),"-DataDir",str(service),"-ExpectedSid",sid,"-TestId",test_id],capture_output=True,text=True,timeout=90)
            if result.returncode:
                raise RuntimeError(f"Production scheduler {op} failed: {result.stderr[:400]}")
            return json.loads(result.stdout.strip().splitlines()[-1])
    else:
        if args.scheduler_script or args.desktop:p.error("Windows native flags not supported on Linux")
        scheduler=None
    with tempfile.TemporaryDirectory(prefix="frp-boot-service-e2e-") as tmp:
        root=Path(tmp);service=service if windows else root/"service"
        frps=get_fixture(root,args.archive);token=secrets.token_urlsafe(32);password=secrets.token_urlsafe(32)
        class BootEcho(Echo):
            def handle(self):
                try: super().handle()
                except (ConnectionResetError,BrokenPipeError):pass
        echo=socketserver.ThreadingTCPServer(("127.0.0.1",0),BootEcho);echo.daemon_threads=True
        threading.Thread(target=echo.serve_forever,daemon=True).start()
        server_port,remote_port,api_port=[unused_port() for _ in range(3)]
        assert len({server_port,remote_port,api_port,echo.server_address[1]})==4
        config=root/"frps.toml"
        config.write_text(f'bindAddr="127.0.0.1"\nproxyBindAddr="127.0.0.1"\nbindPort={server_port}\nauth.token="{token}"\ntransport.tls.force=true\n',encoding="utf-8")
        server=seed=direct=None;created=False;d=None;task_pid=None;profile_id=None
        env=daemon_env(FRP_PILOT_PASSWORD=password);env.pop("FRP_PILOT_DESKTOP_TOKEN",None)
        origin=f"http://127.0.0.1:{api_port}";opener=connection()
        def seed_api(method,path,payload=None,csrf=None):
            return request(opener,origin,method,"/api/v1"+path,payload,csrf)
        def listening(port):
            with socket.create_connection(("127.0.0.1",port),timeout=1):return True
        def forward():
            data=secrets.token_bytes(65536)
            try:
                with socket.create_connection(("127.0.0.1",remote_port),timeout=2) as conn:
                    conn.settimeout(5);conn.sendall(data);got=bytearray()
                    while len(got)<len(data):
                        part=conn.recv(65536)
                        if not part:break
                        got.extend(part)
                return got==data
            except OSError:return False
        with (root/"frps.log").open("wb") as fl,(root/"seed.log").open("wb") as sl,(root/"daemon.log").open("wb") as dl:
            try:
                server=subprocess.Popen([str(frps),"-c",str(config)],cwd=root,stdout=fl,stderr=subprocess.STDOUT)
                eventually(lambda:listening(server_port))
                seed=subprocess.Popen([str(pilot),"--bind",f"127.0.0.1:{api_port}","--data-dir",str(service),"--no-auto-download"],env=env,stdin=subprocess.DEVNULL,stdout=sl,stderr=subprocess.STDOUT)
                eventually(lambda:seed_api("GET","/health"))
                seed_api("POST","/login",{"password":password});csrf=seed_api("GET","/session")["csrf_token"]
                seed_api("POST","/versions/install",{"version":VERSION},csrf)
                eventually(lambda:any(x["version"]==VERSION for x in seed_api("GET","/versions/installed")),timeout=180)
                toml=f'''serverAddr="127.0.0.1"\nserverPort={server_port}\nclientID="boot-fixture"\nloginFailExit=false\nauth.token="{token}"\ntransport.tls.enable=true\n[[proxies]]\nname="boot-echo"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort={echo.server_address[1]}\nremotePort={remote_port}\ntransport.useEncryption=true\ntransport.useCompression=true\n'''
                profile=seed_api("POST","/profiles",{"name":"Private boot fixture","enabled":True,"auto_start":True,"version":VERSION,"config_toml":toml},csrf)
                profile_id=profile["id"];terminate(seed);seed=None
                # Simulate a boot where the remote server/network is not ready yet.
                # This profile explicitly enables official frpc initial retry.
                terminate(server);server=None
                if windows:
                    created=True
                    scheduler("Register");scheduler("Start")
                else:
                    direct=subprocess.Popen([str(pilot),"--desktop-background","--bind","127.0.0.1:0","--data-dir",str(service)],env=env,stdin=subprocess.DEVNULL,stdout=dl,stderr=subprocess.STDOUT)
                d=eventually(lambda:descriptor(service/"desktop-endpoint.json"),timeout=60)
                time.sleep(2)
                server=subprocess.Popen([str(frps),"-c",str(config)],cwd=root,stdout=fl,stderr=subprocess.STDOUT)
                eventually(lambda:listening(server_port))
                # Relay succeeds BEFORE attaching a desktop session; stdin is absent.
                eventually(forward,timeout=90)
                print("PASS official FRP boot-owned TLS/encrypted/compressed TCP relay with no desktop attached",flush=True)
                unauth=connection();request(unauth,d["origin"],"GET","/api/v1/profiles",expected=401)
                request(unauth,d["origin"],"POST","/api/v1/desktop/challenge",{"nonce":secrets.token_hex(32),"mac":"0"*64},expected=403)
                # Read-only identity probes do not allocate action or bootstrap tokens.
                for _ in range(80):
                    nonce=secrets.token_hex(32)
                    probe=request(unauth,d["origin"],"POST","/api/v1/desktop/probe",{"nonce":nonce,"mac":sign(d,"request\nprobe\n"+nonce)})
                    assert hmac.compare_digest(probe["proof"],sign(d,"response\nprobe\n"+nonce))
                gui,csrf=action(d,"attach")
                runtime=request(gui,d["origin"],"GET","/api/v1/runtime")
                children=[r for r in runtime if r["profile_id"]==profile_id and r["process_ready"] and r["pid"]]
                assert len(children)==1
                if windows:
                    # Confirm actual FRPC child and its daemon are the intended SID,
                    # both in Session 0. This is independent of RunLevel XML.
                    probe=dict(os.environ,BOOT_CHILD_PID=str(children[0]["pid"]))
                    result=json.loads(powershell('''$ErrorActionPreference='Stop'; $c=Get-CimInstance Win32_Process -Filter ("ProcessId="+$env:BOOT_CHILD_PID); $p=Get-CimInstance Win32_Process -Filter ("ProcessId="+$c.ParentProcessId); $cOwner=(Invoke-CimMethod -InputObject $c -MethodName GetOwnerSid).Sid; $pOwner=(Invoke-CimMethod -InputObject $p -MethodName GetOwnerSid).Sid; @{childSession=$c.SessionId;daemonSession=$p.SessionId;childSid=$cOwner;daemonSid=$pOwner;daemonPid=$p.ProcessId;daemonExecutable=$p.ExecutablePath}|ConvertTo-Json -Compress''',probe))
                    assert result["childSession"]==result["daemonSession"]==0, "Boot task is not running in noninteractive Session 0"
                    assert result["childSid"]==result["daemonSid"]==sid, "Unexpected boot worker SID"
                    assert Path(result["daemonExecutable"]).resolve()==pilot
                    task_pid=result["daemonPid"]
                    status=scheduler("Status");assert status["state"]=="running" and status["instances"]==1,status["state"]
                    # Existing registration must never be overwritten or removed while active.
                    for invalid in ("Register","Remove"):
                        try:scheduler(invalid)
                        except RuntimeError:pass
                        else:raise AssertionError(f"Unexpected success for {invalid} on active owned task")
                        assert scheduler("Status")["state"]=="running"
                    # Actual native GUI attaches to this existing task-owned daemon.
                    attached=subprocess.run([str(desktop),"--boot-attach-test",test_id],timeout=180)
                    assert attached.returncode==0,"Native GUI boot attach qualification failed"
                    # Closing the desktop must not stop the independently scheduled service.
                    assert forward()
                    scheduler("Disable")
                else:
                    duplicate=subprocess.Popen([str(pilot),"--desktop-background","--bind","127.0.0.1:0","--data-dir",str(service)],env=env,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
                    try:assert duplicate.wait(timeout=15)!=0,"Duplicate daemon acquired singleton"
                    finally:terminate(duplicate)
                # Independently authenticated stop gracefully drains all owned clients.
                action(d,"stop");eventually(lambda:not forward(),timeout=40)
                eventually(lambda:not (service/"desktop-endpoint.json").exists(),timeout=40)
                if direct:assert direct.wait(timeout=20)==0
                if windows:
                    def task_stopped():
                        status=scheduler("Status")
                        return status["state"] in ("disabled","ready") and status["instances"]==0
                    eventually(task_stopped,timeout=40)
                    if task_pid:
                        probe=dict(os.environ,BOOT_DAEMON_PID=str(task_pid))
                        assert powershell('''if (Get-Process -Id ([int]$env:BOOT_DAEMON_PID) -ErrorAction SilentlyContinue) { 'alive' } else { 'gone' }''',probe)=="gone", "Original task daemon still running"
                    assert not scheduler("Status")["enabled"]
                    scheduler("Enable");scheduler("Start")
                    next_d=eventually(lambda:descriptor(service/"desktop-endpoint.json"),timeout=60)
                    assert next_d["key"]!=d["key"],"Stale descriptor key reused"
                    d=next_d;eventually(forward,timeout=60)
                    scheduler("Disable");action(d,"stop");eventually(task_stopped,timeout=40)
                    eventually(lambda:not (service/"desktop-endpoint.json").exists(),timeout=40)
                    eventually(lambda:not forward(),timeout=30)
                    scheduler("Remove");created=False
                    assert scheduler("Status")["state"]=="missing"
                print("PASS authenticated desktop attach and independently owned graceful shutdown",flush=True)
                if windows:print("PASS registered S4U BootTrigger on-demand in noninteractive Session 0, verified SID, actual native desktop attach, active-task overwrite/remove rejection, disable/stop/re-enable/start/remove (not cold reboot)",flush=True)
            finally:
                if d and (service/"desktop-endpoint.json").exists():
                    try:action(d,"stop")
                    except (OSError,ValueError,RuntimeError,AssertionError):pass
                if windows and created:
                    try:
                        if scheduler("Status")["state"]!="missing":
                            scheduler("Disable")
                            eventually(lambda:scheduler("Status")["state"] in ("disabled","ready","missing"),timeout=20)
                            if scheduler("Status")["state"]!="missing":scheduler("Remove")
                        created=scheduler("Status")["state"]!="missing"
                    except Exception:print("WARNING disposable task cleanup requires runner teardown",flush=True)
                terminate(seed);terminate(direct);terminate(server);echo.shutdown();echo.server_close()
                if windows and not created and fixture.exists():
                    # Test ID created by this invocation; remove only after task is gone.
                    import shutil
                    shutil.rmtree(fixture)


if __name__=="__main__":main()
