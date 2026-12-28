#!/usr/bin/env python3
"""Real official FRP relay in independently owned background mode.
Linux exercises the private boot-daemon protocol. Windows CI additionally
registers a disposable, least-privilege same-user dedicated-standard-account PASSWORD BootTrigger task and
starts it on demand in Session 0. This is NOT a cold-boot/reboot test.
"""
import argparse
import base64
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
import sys
import tomllib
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


def request(opener, origin, method, route, payload=None, csrf=None, expected=None, if_match=None):
    req = urllib.request.Request(origin+route, method=method,
        data=json.dumps(payload).encode() if payload is not None else None)
    req.add_header("Content-Type", "application/json")
    req.add_header("Origin", origin)
    if csrf:
        req.add_header("X-CSRF-Token", csrf)
    if if_match:
        req.add_header("If-Match", chr(34)+if_match+chr(34))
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


def powershell(script, env=None, phase="command"):
    # Fixed phase, exception type and inner HRESULT only; never raw paths,
    # credentials, script bodies or arbitrary error text.
    wrapped = ("$ErrorActionPreference='Stop'; try { & {"+script+
        "} } catch { $e=$_.Exception; while($null -ne $e.InnerException){$e=$e.InnerException}; "
        "Write-Output ('FRP_FIXTURE_ERROR "+phase+" '+$e.GetType().Name+' '+[string]$e.HResult); exit 1 }")
    result=subprocess.run(["powershell.exe","-NoProfile","-NonInteractive","-Command",wrapped],env=env,
                          capture_output=True,text=True,timeout=120)
    if result.returncode:
        for line in result.stdout.splitlines():
            if re.fullmatch(r"FRP_FIXTURE_ERROR [a-z-]{1,40} [A-Za-z0-9_.]{1,80} -?[0-9]+",line):
                print(line,flush=True)
        raise RuntimeError(f"PowerShell fixture {phase} failed (exit={result.returncode})")
    return result.stdout.strip()

def ps_quote(value):
    return "'" + str(value).replace("'","''") + "'"

def print_task_snapshot(phase, snapshot):
    assert phase in ("register", "start", "waiting", "failed")
    state=snapshot["state"]
    assert state in ("missing","disabled","ready","queued","running")
    enabled=snapshot["enabled"]
    instances=snapshot["instances"]
    result=snapshot["result"]
    assert type(enabled) is bool and type(instances) is int and type(result) is int
    assert 0<=instances<=100
    print(f"BOOT_TASK_STATUS phase={phase} state={state} enabled={str(enabled).lower()} instances={instances} result=0x{result & 0xffffffff:08X}",flush=True)

def startup_status(service,started_ms=None):
    path=service/"desktop-startup-status.json"
    try:
        if path.is_symlink() or not path.is_file():return
        with path.open("rb") as f: data=f.read(4097)
        if len(data)>4096:return
        value=json.loads(data)
        if value.get("schema")!=1:return
        updated=value.get("updated_at")
        if type(updated) is not int or (started_ms is not None and updated < started_ms-2000):
            print("BOOT_STARTUP_STATUS stale",flush=True)
            return
        phase=value.get("phase")
        state=value.get("state")
        reason=value.get("reason","none")
        code=value.get("os_code",0)
        if phase not in ("token","auth","authentication","metrics","listener","profile-store","telemetry","version-store","update-store","publish","ready","shutdown","root","lock"):return
        if state not in ("starting","ready","failed","stopped"):return
        if not isinstance(reason,str) or not re.fullmatch(r"[a-z][a-z0-9-]{0,47}",reason):return
        if type(code) is not int or not -(2**31)<=code<2**32:return
        print(f"BOOT_STARTUP_STATUS phase={phase} state={state} reason={reason} os_code={code}",flush=True)
    except (OSError,ValueError,TypeError,AttributeError):
        print("BOOT_STARTUP_STATUS unavailable",flush=True)

def task_failure_diagnostics(scheduler, task, pilot, service,started_ms=None):
    # Print only fixed state, numerical result, and exact fixture process/event
    # facts. Never print command lines, Event XML, SID, pathname or descriptor.
    try:print_task_snapshot("failed",scheduler("Status"))
    except (RuntimeError,ValueError,KeyError,AssertionError):
        print("BOOT_TASK_STATUS unavailable",flush=True)
    startup_status(service,started_ms)
    env=dict(os.environ,BOOT_DIAG_TASK="\\"+task,BOOT_DIAG_EXE=str(pilot),BOOT_DIAG_SERVICE=str(service))
    try:
        output=powershell(r"""
try{
 $expectedSid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
 $all=@(Get-CimInstance Win32_Process -Filter "Name='frp-pilot.exe'" -ErrorAction Stop)
 $owned=@($all|Where-Object {$_.ExecutablePath -ieq $env:BOOT_DIAG_EXE -and $_.CommandLine -and $_.CommandLine.Contains('--desktop-background') -and $_.CommandLine.Contains($env:BOOT_DIAG_SERVICE)})
 $sidMatches=0;$sidUnknown=0;$sessionZero=0
 foreach($p in $owned){
   if($p.SessionId -eq 0){$sessionZero++}
   try{$owner=Invoke-CimMethod -InputObject $p -MethodName GetOwnerSid -ErrorAction Stop;if($owner.ReturnValue -eq 0){if($owner.Sid -ceq $expectedSid){$sidMatches++}}else{$sidUnknown++}}catch{$sidUnknown++}
 }
 Write-Output ("BOOT_DAEMON_PROCESS matches={0} session0={1} sid_match={2} sid_unknown={3}" -f $owned.Count,$sessionZero,$sidMatches,$sidUnknown)
}catch{Write-Output 'BOOT_DAEMON_PROCESS unavailable'}
try{
 $channel=Get-WinEvent -ListLog 'Microsoft-Windows-TaskScheduler/Operational' -ErrorAction Stop
 if(-not $channel.IsEnabled){Write-Output 'BOOT_TASK_EVENTS disabled';return}
 $events=@(Get-WinEvent -FilterHashtable @{LogName='Microsoft-Windows-TaskScheduler/Operational';StartTime=(Get-Date).AddMinutes(-5);Id=@(100,101,102,103,107,110,111,129,140,141,200,201,202,203,204,205,311,322)} -MaxEvents 256 -ErrorAction Stop)
 $count=0
 foreach($event in $events){
   $xml=[xml]$event.ToXml()
   $name=$xml.SelectSingleNode("//*[local-name()='Data' and @Name='TaskName']")
   if($null -eq $name -or $name.InnerText -ine $env:BOOT_DIAG_TASK){continue}
   $count++
   if($count -gt 16){break}
   $code='none'
   foreach($field in @('ResultCode','ErrorValue','ErrorCode','ExitCode','Result')){
      $node=$xml.SelectSingleNode("//*[local-name()='Data' and @Name='$field']")
      if($null -ne $node -and $node.InnerText -match '^(0x[0-9a-fA-F]{1,8}|-?[0-9]{1,10})$'){$code=$node.InnerText;break}
   }
   Write-Output ("BOOT_TASK_EVENT id={0} result={1}" -f $event.Id,$code)
 }
 if($count -eq 0){Write-Output 'BOOT_TASK_EVENTS none'}
}catch{Write-Output 'BOOT_TASK_EVENTS unavailable'}
""",env,phase="task-diagnostics")
        for line in output.splitlines()[:20]:
            if re.fullmatch(r"BOOT_DAEMON_PROCESS (unavailable|matches=[0-9]+ session0=[0-9]+ sid_match=[0-9]+ sid_unknown=[0-9]+)",line) or re.fullmatch(r"BOOT_TASK_EVENT id=[0-9]+ result=(none|0x[0-9a-fA-F]{1,8}|-?[0-9]{1,10})",line) or line in ("BOOT_TASK_EVENTS unavailable","BOOT_TASK_EVENTS none","BOOT_TASK_EVENTS disabled"):
                print(line,flush=True)
    except RuntimeError:
        print("BOOT_TASK_EVENTS unavailable",flush=True)

def wait_scheduled_descriptor(service, scheduler, started_ms, seconds=60):
    start=time.monotonic()
    next_status=0
    last=None
    while time.monotonic()-start < seconds:
        if d:=descriptor(service/"desktop-endpoint.json"):
            return d
        elapsed=time.monotonic()-start
        if elapsed >= next_status:
            status=scheduler("Status")
            snapshot=(status["state"],status["enabled"],status["instances"],status["result"])
            if snapshot!=last or elapsed >= seconds-4:
                print_task_snapshot("waiting",status)
                startup_status(service,started_ms)
                last=snapshot
            next_status=elapsed+3
            active=status["instances"]>0 or status["state"] in ("queued","running")
            result=status["result"] & 0xffffffff
            # Run() merely queues work; a terminal error is NOT readiness.
            # 0x41303 means task has not yet run, allow bounded queueing.
            if not active and elapsed>=5 and result not in (0x41301,0x41303):
                raise RuntimeError(f"Scheduled boot task exited before readiness (result=0x{result:08X})")
        time.sleep(0.25)
    raise AssertionError("Scheduled boot task did not publish endpoint within 60s")


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--pilot",type=Path,required=True);p.add_argument("--archive",type=Path)
    p.add_argument("--scheduler-script",type=Path);p.add_argument("--desktop",type=Path)
    p.add_argument("--migration-backup",type=Path)
    args=p.parse_args();pilot=args.pilot.resolve(strict=True);windows=os.name=="nt"
    if windows:
        if os.environ.get("GITHUB_ACTIONS")!="true" or not args.scheduler_script or not args.desktop or not args.migration_backup:
            p.error("Windows task fixture is restricted to disposable GitHub Actions runners")
        script=args.scheduler_script.resolve(strict=True);desktop=args.desktop.resolve(strict=True)
        if os.environ.get("FRP_BOOT_FIXTURE_WORKER")!="1":
            p.error("Windows qualification requires the dedicated standard-user CI wrapper")
        test_id=os.environ.get("FRP_BOOT_TEST_ID","")
        assert re.fullmatch(r"[a-f0-9]{32}",test_id),"Invalid isolated task ID"
        identity=json.loads(powershell("""$id=[Security.Principal.WindowsIdentity]::GetCurrent(); $p=[Security.Principal.WindowsPrincipal]::new($id); @{sid=$id.User.Value;admin=$p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator);local=[Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)}|ConvertTo-Json -Compress""",phase="identity"))
        sid=identity["sid"]
        assert re.fullmatch(r"S-1-5-21-(?:[0-9]+-){3}[0-9]+",sid) and not sid.endswith("-500"),"Expected non-built-in local user"
        assert sid==os.environ.get("FRP_BOOT_EXPECTED_SID") and not identity["admin"],"Expected same-user medium worker"
        assert os.path.normcase(identity["local"])==os.path.normcase(os.environ["LOCALAPPDATA"]),"Worker known-folder mismatch"
        fixture=Path(identity["local"])/"io.frppilot.desktop"
        service=fixture/"service";assert not fixture.exists()
        # The ordinary medium account creates the private root via the actual
        # manager. Do not synthesize an elevated ACL or change system ACLs.
        task=f"FRP-Pilot-Boot-{sid}"
        migration_source=json.loads(args.migration_backup.resolve(strict=True).read_text(encoding="utf-8"))
        migration_original=migration_source["backup"]["profiles"][0]
        original_toml=tomllib.loads(migration_original["config_toml"])
        def scheduler(op):
            result=subprocess.run(["powershell.exe","-NoProfile","-NonInteractive","-ExecutionPolicy","Bypass","-File",str(script),"-Operation",op,"-ExecutablePath",str(pilot),"-DataDir",str(service),"-ExpectedSid",sid ],capture_output=True,text=True,timeout=90)
            if result.returncode:
                for line in result.stdout.splitlines():
                    if re.fullmatch(r"FRP_TASK_ERROR (preflight|identity|paths|scheduler|lookup|ownership|mutation|snapshot) -?[0-9]+",line) or re.fullmatch(r"FRP_TASK_IDENTITY match=(true|false) ordinary=(true|false) rid500=(true|false)",line):
                        print(line,flush=True)
                raise RuntimeError(f"Production scheduler {op} failed (exit={result.returncode})")
            return json.loads(result.stdout.strip().splitlines()[-1])
        def gui_pids():
            probe=dict(os.environ,BOOT_UI_EXE=str(desktop))
            out=powershell("""$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value; $ids=@(); foreach($p in @(Get-CimInstance Win32_Process -Filter "Name='frp-pilot-desktop.exe'")){ if($p.ExecutablePath -ine $env:BOOT_UI_EXE){continue}; try{if((Invoke-CimMethod -InputObject $p -MethodName GetOwnerSid).Sid -ceq $sid){$ids+=@([int]$p.ProcessId)}}catch{} }; ConvertTo-Json -InputObject @($ids) -Compress""",probe,phase="gui-identity")
            return json.loads(out)
        def current_gui():
            ids=gui_pids()
            return ids[0] if len(ids)==1 else 0
        def open_settings_native():
            subprocess.Popen([str(desktop),"--startup-settings"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            return eventually(current_gui,timeout=60)
        def quit_native():
            if gui_pids():
                result=subprocess.run([str(desktop),"--quit"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=40)
                if result.returncode!=0:raise RuntimeError("Actual GUI quit command failed")
                eventually(lambda:not gui_pids(),timeout=60)
        def click_native(pid,operation):
            script=Path(__file__).with_name("windows_gui_activation.ps1")
            result=subprocess.run(["powershell.exe","-NoProfile","-NonInteractive","-ExecutionPolicy","Bypass","-File",str(script),"-ProcessId",str(pid),"-Action",operation],capture_output=True,text=True,timeout=110)
            for line in result.stdout.splitlines():
                if re.fullmatch(r"PASS actual native (startup preferences accessible|accessible control invoked: (Enable|Remove) \(independent task/relay check follows\))",line) or re.fullmatch(r"HOSTED_UIA_UNAVAILABLE (window-not-accessible|no-accessibility-descendants)",line) or re.fullmatch(r"UIA_(PHASE action=(Inspect|Enable|Remove) phase=(window|panel|ready|invoke|post-state)|STATE action=(Inspect|Enable|Remove) found=(true|false|unknown) enabled=(true|false|unknown) offscreen=(true|false|unknown) invoke=(true|false|unknown)|FAILURE action=(Inspect|Enable|Remove) phase=(preflight|identity|window|panel|ready|scroll|invoke|post-state) hresult=-?[0-9]+)",line):
                    print(line,flush=True)
            if operation=="Inspect" and result.returncode==31:
                return False
            if result.returncode!=0:
                # Report only known bridge events and booleans, never raw files,
                # paths, account names, configuration, or arbitrary error text.
                diagnostics=fixture/"desktop-diagnostics.jsonl"
                try:
                    if diagnostics.is_file() and not diagnostics.is_symlink() and diagnostics.stat().st_size<=260*1024:
                        for entry in diagnostics.read_text(encoding="utf-8").splitlines()[-20:]:
                            try: record=json.loads(entry)
                            except (ValueError,TypeError):continue
                            if isinstance(record,dict) and record.get("event") in ("launch","get-startup","set-login-startup","set-boot-startup","remove-boot-startup","boot-registration-received","boot-registration-lookup","boot-registration-status","boot-registration-login-read","boot-registration-login-disabled","boot-registration-enable") and type(record.get("success")) is bool:
                                print(f"BOOT_GUI_BRIDGE event={record['event']} success={str(record['success']).lower()}",flush=True)
                except OSError:
                    print("BOOT_GUI_BRIDGE diagnostics-unavailable",flush=True)
                raise RuntimeError(f"Actual native GUI action failed: {operation} (exit={result.returncode})")
            return True
    else:
        if args.scheduler_script or args.desktop or args.migration_backup:p.error("Windows native flags not supported on Linux")
        scheduler=None
    with tempfile.TemporaryDirectory(prefix="frp-boot-service-e2e-") as tmp:
        root=Path(tmp);service=service if windows else root/"service"
        frps=get_fixture(root,args.archive);token=original_toml["auth"]["token"] if windows else secrets.token_urlsafe(32);password=secrets.token_urlsafe(32)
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
        server=seed=direct=None;created=False;d=None;task_pid=None;profile_id=None;attempt_started_ms=None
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
                if windows:
                    probe=dict(os.environ,BOOT_TEST_SERVICE=str(service))
                    owner_ok=powershell("""$acl=Get-Acl -LiteralPath $env:BOOT_TEST_SERVICE; $same=$acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ceq [Security.Principal.WindowsIdentity]::GetCurrent().User.Value; if($same){'owner-ok'}else{'owner-mismatch'}""",probe,phase="private-root-owner")
                    assert owner_ok=="owner-ok","Seed root owner differs from ordinary test account"
                    print("PASS actual medium-user seed private root owner",flush=True)
                seed_api("POST","/login",{"password":password});csrf=seed_api("GET","/session")["csrf_token"]
                seed_api("POST","/versions/install",{"version":VERSION},csrf)
                eventually(lambda:any(x["version"]==VERSION for x in seed_api("GET","/versions/installed")),timeout=180)
                toml=f'''serverAddr="127.0.0.1"\nserverPort={server_port}\nclientID="boot-fixture"\nloginFailExit=false\nauth.token="{token}"\ntransport.tls.enable=true\n[[proxies]]\nname="boot-echo"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort={echo.server_address[1]}\nremotePort={remote_port}\ntransport.useEncryption=true\ntransport.useCompression=true\n'''
                if windows:
                    source=migration_source
                    backup=source["backup"]
                    assert backup["schema_version"]==1 and not backup["redacted"] and len(backup["profiles"])==1
                    original=backup["profiles"][0]
                    assert original["enabled"] and original["auto_start"] and original["name"]=="Synthetic migration profile"
                    before=seed_api("GET","/profiles")
                    assert len(before)==0,"Dedicated profile must be clean before migration"
                    plan={"backup":backup,"dry_run":True,"duplicates":"reject"}
                    preview=seed_api("POST","/backup/import",plan,csrf)
                    assert preview["dry_run"] and len(preview["imported"])==1 and "id" not in preview["imported"][0]
                    plan["dry_run"]=False
                    applied=seed_api("POST","/backup/import",plan,csrf)
                    restored_id=applied["imported"][0]["id"]
                    assert restored_id!=source["source_id"]
                    restored=seed_api("GET",f"/profiles/{restored_id}")
                    assert restored["name"]==original["name"] and restored["version"]==original["version"]
                    assert restored["config_toml"]==original["config_toml"] and not restored["enabled"] and not restored["auto_start"]
                    # Replace only the disposable fixture ports; preserve the
                    # migrated authentication token, client ID and transport options.
                    toml=toml.replace('clientID="boot-fixture"', 'clientID="migration-fixture"')
                    profile=request(opener,origin,"PATCH",f"/api/v1/profiles/{restored_id}",{"name":restored["name"],"enabled":True,"auto_start":True,"version":restored["version"],"config_toml":toml},csrf,if_match=restored["revision"])
                    assert profile["id"]==restored_id and profile["enabled"] and profile["auto_start"]
                    # Review path is exercised on the real data plane before
                    # moving the same profile to the boot manager.
                    seed_api("POST",f"/profiles/{restored_id}/start",{},csrf)
                    eventually(forward,timeout=60)
                    seed_api("POST",f"/profiles/{restored_id}/stop",{},csrf)
                    eventually(lambda:not forward(),timeout=40)
                    print("PASS source account export imported disabled under dedicated account, reviewed and explicitly enabled",flush=True)
                else:
                    profile=seed_api("POST","/profiles",{"name":"Private boot fixture","enabled":True,"auto_start":True,"version":VERSION,"config_toml":toml},csrf)
                if windows:
                    from desktop_reconnect_e2e import with_boot_challenge
                    created=True
                    assert scheduler("Status")["state"] == "disabled"
                    scheduler("Enable")
                    def verify_identity():
                        checked = scheduler("Verify")
                        assert checked["state"] == "ready" and checked["enabled"]
                        assert checked["instances"] == 0 and checked["result"] == 0
                    with_boot_challenge(service, verify_identity)
                    assert seed.poll() is None and not (service/"desktop-endpoint.json").exists()
                    scheduler("Disable")
                    print("PASS: real scheduled identity check with an existing manager", flush=True)
                profile_id=profile["id"];terminate(seed);seed=None
                # Simulate a boot where the remote server/network is not ready yet.
                # This profile explicitly enables official frpc initial retry.
                terminate(server);server=None
                if windows:
                    created=True
                    enrolled=scheduler("Status")
                    assert not enrolled["enabled"] and enrolled["state"]=="disabled", "Expected protected disabled enrollment"
                    print_task_snapshot("register",enrolled)
                    scheduler("Enable")
                    attempt_started_ms=int(time.time()*1000)
                    print_task_snapshot("start",scheduler("Start"))
                else:
                    direct=subprocess.Popen([str(pilot),"--desktop-background","--bind","127.0.0.1:0","--data-dir",str(service)],env=env,stdin=subprocess.DEVNULL,stdout=dl,stderr=subprocess.STDOUT)
                d=wait_scheduled_descriptor(service,scheduler,attempt_started_ms) if windows else eventually(lambda:descriptor(service/"desktop-endpoint.json"),timeout=60)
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
                    attached=subprocess.run([str(desktop),"--boot-attach-test","normal"],timeout=180)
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
                    scheduler("Enable")
                    attempt_started_ms=int(time.time()*1000)
                    print_task_snapshot("start",scheduler("Start"))
                    next_d=wait_scheduled_descriptor(service,scheduler,attempt_started_ms)
                    assert next_d["key"]!=d["key"],"Stale descriptor key reused"
                    d=next_d;eventually(forward,timeout=60)
                    scheduler("Disable");action(d,"stop");eventually(task_stopped,timeout=40)
                    eventually(lambda:not (service/"desktop-endpoint.json").exists(),timeout=40)
                    eventually(lambda:not forward(),timeout=30)
                    # The direct scheduler/relay lifecycle is already verified.
                    # Attempt real native GUI activation through its ordinary
                    # user-facing settings route, never inject a WebView event.
                    gui_pid=open_settings_native()
                    eventually(forward,timeout=60)
                    assert scheduler("Status")["state"]=="disabled","Manual manager unexpectedly activated task"
                    access=click_native(gui_pid,"Inspect")
                    if access:
                        click_native(gui_pid,"Enable")
                        # The embedded toggle changes the next-boot registration
                        # without handing off or interrupting the current manager.
                        enabled=scheduler("Status")
                        assert enabled["enabled"] and enabled["instances"]==0
                        assert current_gui()==gui_pid,"Registration-only toggle restarted the current GUI"
                        eventually(forward,timeout=60)
                        quit_native()
                        eventually(lambda:not forward(),timeout=40)
                        eventually(lambda:not (service/"desktop-endpoint.json").exists(),timeout=40)
                        # Direct scheduler stop/start was independently verified
                        # above. Start the registered task, then use the real GUI
                        # to attach and explicitly confirm its removal.
                        before_gui_start=int(time.time()*1000)
                        scheduler("Start")
                        d=wait_scheduled_descriptor(service,scheduler,before_gui_start)
                        eventually(forward,timeout=60)
                        gui_pid=open_settings_native()
                        click_native(gui_pid,"Remove")
                        eventually(lambda:scheduler("Status")["state"]=="missing",timeout=60)
                        eventually(lambda:not (service/"desktop-endpoint.json").exists(),timeout=60)
                        created=False
                        prior_gui=gui_pid
                        eventually(lambda: (pid if (pid:=current_gui()) and pid!=prior_gui else 0),timeout=60)
                        quit_native()
                        eventually(lambda:not forward(),timeout=40)
                        print("PASS native embedded GUI registration-only enable without interruption, actual task attachment, confirmed removal and manual shutdown",flush=True)
                    else:
                        # Accessibility provider unavailable on this hosted
                        # desktop. No action was invoked; direct verified task
                        # lifecycle continues, GUI click-through remains manual.
                        quit_native()
                        eventually(lambda:not forward(),timeout=40)
                        assert not scheduler("Status")["enabled"]
                        scheduler("Remove");created=False
                        assert scheduler("Status")["state"]=="missing"
                        print("HOSTED_UIA_UNAVAILABLE isolated manual GUI activation remains required",flush=True)
                print("PASS authenticated desktop attach and independently owned graceful shutdown",flush=True)
                if windows:print("PASS registered PASSWORD BootTrigger on-demand in noninteractive Session 0, verified SID, actual native desktop attach, active-task overwrite/remove rejection, disable/stop/re-enable/start/remove (not cold reboot)",flush=True)
            except BaseException:
                if windows and created:
                    task_failure_diagnostics(scheduler,task,pilot,service,attempt_started_ms)
                raise
            finally:
                pending_error=sys.exc_info()[0] is not None
                gui_cleanup_failed=False
                if windows:
                    try:quit_native()
                    except (OSError,RuntimeError,AssertionError,subprocess.TimeoutExpired):
                        gui_cleanup_failed=True
                        print('WARNING disposable native GUI cleanup requires runner teardown',flush=True)
                    if (service/"desktop-endpoint.json").exists():
                        try:d=descriptor(service/"desktop-endpoint.json")
                        except (OSError,ValueError,AssertionError):pass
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
                    for _ in range(20):
                        try:
                            shutil.rmtree(fixture)
                            break
                        except PermissionError:
                            time.sleep(.25)
                    if fixture.exists():
                        print("WARNING disposable native GUI cleanup requires runner teardown",flush=True)
                if gui_cleanup_failed and not pending_error:raise RuntimeError('Native GUI cleanup not confirmed')


if __name__=="__main__":main()
