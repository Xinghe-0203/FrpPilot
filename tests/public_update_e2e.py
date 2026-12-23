#!/usr/bin/env python3
"""Opt-in post-release test: an older public Linux Web binary checks and saves
an actual newer immutable Release package. Never executes the new installer.
"""
import argparse
import hashlib
import http.cookiejar
import json
import platform
from pathlib import Path
import re
import secrets
import subprocess
import tarfile
import tempfile
import urllib.request
from loopback_e2e import daemon_env, eventually, terminate, unused_port

REPO = "Xinghe-0203/FrpPilot"
HEADERS = {"User-Agent": "FRP-Pilot-public-update-e2e", "Accept": "application/vnd.github+json"}


def read_public(url, limit):
    request = urllib.request.Request(url, headers=HEADERS)
    with urllib.request.urlopen(request, timeout=90) as response:
        result = response.read(limit+1)
    assert len(result) <= limit, "Public release payload exceeded expected limit"
    return result


def release(tag, name):
    assert re.fullmatch(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", tag)
    data = json.loads(read_public(f"https://api.github.com/repos/{REPO}/releases/tags/{tag}", 2*1024*1024))
    assert data["tag_name"] == tag and data["draft"] is False and data["prerelease"] is False and data.get("immutable") is True
    def one(filename):
        selected = [a for a in data["assets"] if a["name"] == filename]
        assert len(selected)==1
        item=selected[0]
        assert item["browser_download_url"] == f"https://github.com/{REPO}/releases/download/{tag}/{filename}"
        assert re.fullmatch(r"sha256:[0-9a-f]{64}", item["digest"])
        return item
    manifest_asset=one("SHA256SUMS")
    manifest=read_public(manifest_asset["browser_download_url"],65536)
    assert len(manifest)==manifest_asset["size"] and "sha256:"+hashlib.sha256(manifest).hexdigest()==manifest_asset["digest"]
    lines=[line.split() for line in manifest.decode().splitlines() if line.strip()]
    matches=[digest for digest,filename in lines if filename==name]
    assert len(matches)==1 and re.fullmatch(r"[0-9a-f]{64}", matches[0])
    item=one(name);assert item["digest"]=="sha256:"+matches[0]
    return item, matches[0]


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--from-tag",default="v0.1.0");p.add_argument("--to-tag",default="v1.0.0")
    args=p.parse_args()
    assert platform.system()=="Linux"
    arch={"x86_64":"x64","aarch64":"arm64"}[platform.machine()]
    name=f"FRP-Pilot-web-linux-{arch}.tar.gz"
    old, old_sha=release(args.from_tag,name);new,new_sha=release(args.to_tag,name)
    with tempfile.TemporaryDirectory(prefix="frp-pilot-public-upgrade-") as tmp:
        root=Path(tmp)
        body=read_public(old["browser_download_url"],100*1024*1024)
        assert len(body)==old["size"] and hashlib.sha256(body).hexdigest()==old_sha
        archive=root/"old.tar.gz";archive.write_bytes(body);del body
        binary=root/"old-frp-pilot"
        with tarfile.open(archive,"r:gz") as t:
            hits=[m for m in t.getmembers() if m.name in ("frp-pilot","./frp-pilot")]
            assert len(hits)==1 and hits[0].isfile() and hits[0].size<100*1024*1024
            with t.extractfile(hits[0]) as src: binary.write_bytes(src.read())
        binary.chmod(0o700)
        assert args.from_tag[1:] in subprocess.check_output([str(binary),"--version"],text=True).strip()
        origin=f"http://127.0.0.1:{unused_port()}"
        opener=urllib.request.build_opener(urllib.request.ProxyHandler({}),urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        password=secrets.token_urlsafe(32);csrf=None;manager=None
        def req(method,path,payload=None):
            request=urllib.request.Request(origin+"/api/v1"+path,method=method,data=json.dumps(payload).encode() if payload is not None else None)
            request.add_header("Origin",origin);request.add_header("Content-Type","application/json")
            if csrf:request.add_header("X-CSRF-Token",csrf)
            return opener.open(request,timeout=360)
        def api(method,path,payload=None):
            with req(method,path,payload) as response:return json.load(response)
        with (root/"manager.log").open("wb") as log:
            try:
                env=daemon_env(FRP_PILOT_PASSWORD=password);env.pop("FRP_PILOT_DESKTOP_TOKEN",None)
                manager=subprocess.Popen([str(binary),"--bind",origin.removeprefix("http://"),"--data-dir",str(root/"state"),"--no-auto-download"],env=env,stdout=log,stderr=subprocess.STDOUT)
                eventually(lambda:api("GET","/health"))
                api("POST","/login",{"password":password});csrf=api("GET","/session")["csrf_token"]
                found=api("GET","/app-update")
                assert found["current_version"]==args.from_tag[1:] and found["update_available"] and found["compatible_version"]==args.to_tag[1:]
                assert found["asset"]["name"]==name
                prepared=api("POST","/app-update/prepare",{"version":args.to_tag[1:]})
                assert prepared["name"]==name and prepared["sha256"]==new_sha
                assert re.fullmatch(r"[A-Za-z0-9_-]{43}",prepared["ticket"])
                saved=root/name
                with req("GET","/app-update/download/"+prepared["ticket"]) as response, saved.open("xb") as file:
                    size=0
                    while part:=response.read(65536):
                        size+=len(part);assert size<=new["size"];file.write(part)
                    assert size==new["size"]
                with saved.open("rb") as file:
                    assert hashlib.file_digest(file,"sha256").hexdigest()==new_sha and saved.stat().st_size==new["size"]
                print(f"PASS {args.from_tag} -> {args.to_tag}: public immutable release detected, architecture matched, {size} saved bytes verified against SHA-256; installer not executed")
            finally:terminate(manager)


if __name__=="__main__":main()
