#!/usr/bin/env python3
"""Export one real v0.1.0 synthetic profile from a separate disposable account."""
import argparse
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
from boot_daemon_e2e import connection, request
from loopback_e2e import VERSION, daemon_env, eventually, terminate, unused_port

def main():
    assert os.name == "nt" and os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
    p=argparse.ArgumentParser()
    p.add_argument("--pilot",type=Path,required=True)
    p.add_argument("--out",type=Path,required=True)
    args=p.parse_args()
    assert not args.out.exists()
    with tempfile.TemporaryDirectory(prefix="frp-v010-cross-account-") as tmp:
        root=Path(tmp)
        port=unused_port()
        origin=f"http://127.0.0.1:{port}"
        password=secrets.token_urlsafe(32)
        token=secrets.token_urlsafe(32)
        opener=connection()
        env=daemon_env(FRP_PILOT_PASSWORD=password)
        env.pop("FRP_PILOT_DESKTOP_TOKEN",None)
        config=(
            'serverAddr="127.0.0.1"\nserverPort=7000\nclientID="migration-fixture"\nloginFailExit=false\n'
            f'auth.token="{token}"\ntransport.tls.enable=true\n[[proxies]]\nname="boot-echo"\ntype="tcp"\n'
            'localIP="127.0.0.1"\nlocalPort=9000\nremotePort=9100\ntransport.useEncryption=true\ntransport.useCompression=true\n'
        )
        # Start the real released binary with isolated synthetic profile data.
        with (root/"source.log").open("wb") as logs:
            manager=subprocess.Popen([str(args.pilot.resolve(strict=True)),"--bind",f"127.0.0.1:{port}","--data-dir",str(root/"service"),"--no-auto-download"],env=env,stdin=subprocess.DEVNULL,stdout=logs,stderr=subprocess.STDOUT)
            try:
                eventually(lambda:request(opener,origin,"GET","/api/v1/health"))
                request(opener,origin,"POST","/api/v1/login",{"password":password})
                csrf=request(opener,origin,"GET","/api/v1/session")["csrf_token"]
                old=request(opener,origin,"POST","/api/v1/profiles",{"name":"Synthetic migration profile","enabled":True,"auto_start":True,"version":VERSION,"config_toml":config},csrf)
                backup=request(opener,origin,"GET","/api/v1/backup?redacted=false")
                assert backup["schema_version"]==1 and not backup["redacted"] and len(backup["profiles"])==1
                assert backup["profiles"][0]["config_toml"]==config and backup["profiles"][0]["auto_start"]
                assert "id" not in backup["profiles"][0]
                args.out.write_text(json.dumps({"source_id":old["id"],"backup":backup}),encoding="utf-8")
            finally:
                terminate(manager)
            assert manager.poll() is not None,"Old account fixture manager remains active"
        print("PASS released v0.1.0 synthetic profile actually exported and source manager stopped",flush=True)
if __name__ == "__main__":
    main()
