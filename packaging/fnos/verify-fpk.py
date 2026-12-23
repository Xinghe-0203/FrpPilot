"""Verify the unsigned fnpack output structure and the exact packaged daemon.

No archive extraction or signature/authenticity claims. For fnpack 1.3.4's
observed archive layout. Fail closed on unexpected files, links or modes.
"""
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import sys
import tarfile

package, stage, binary = map(Path, sys.argv[1:4])
arch, version = sys.argv[4:6]
LIMIT = 128 * 1024 * 1024
assert package.stat().st_size <= LIMIT, "FPK too large"


def entries(archive):
    out = {}
    total = 0
    for member in archive:
        name = member.name
        assert name == str(PurePosixPath(name)), f"noncanonical member {name!r}"
        assert not name.startswith("/") and ".." not in PurePosixPath(name).parts
        assert name not in out and len(out) < 128, "duplicate/excessive member"
        assert member.isfile() or member.isdir(), f"unsupported archive member {name}"
        assert not member.mode & 0o7000, f"special permission bits on {name}"
        total += member.size
        assert total <= LIMIT, "oversized uncompressed archive"
        out[name] = member
    return out


def payload(archive, info, path):
    assert path in info and info[path].isfile(), f"missing regular file {path}"
    member = info[path]
    with archive.extractfile(member) as f:
        data = f.read(member.size + 1)
    assert len(data) == member.size
    return data


def expected_files(directory):
    return {
        str(p.relative_to(directory)): p for p in directory.rglob("*") if p.is_file()
    }


with tarfile.open(package, "r:gz") as outer:
    members = entries(outer)
    static = {k: p for k, p in expected_files(stage).items() if not k.startswith("app/") and k != "manifest"}
    regular = {k for k, m in members.items() if m.isfile()}
    assert regular == set(static) | {"manifest", "app.tgz"}, (regular, set(static))
    for name, path in static.items():
        assert payload(outer, members, name) == path.read_bytes(), f"changed {name}"
        if name.startswith("cmd/"):
            assert members[name].mode & 0o111, f"nonexecutable hook {name}"
    manifest = {}
    for line in payload(outer, members, "manifest").decode("utf-8").splitlines():
        key, value = (s.strip() for s in line.split("=", 1))
        assert key not in manifest, f"duplicate {key}"
        manifest[key] = value
    for key, value in {
        "appname": "frppilot", "version": version, "platform": arch,
        "source": "thirdparty", "checkport": "false", "micro_app": "true",
        "desktop_applaunchname": "frppilot.main",
    }.items():
        assert manifest[key] == value, f"unexpected manifest field {key}"
    app = payload(outer, members, "app.tgz")
    # The fnpack protocol includes this legacy MD5 for archive consistency only.
    assert hashlib.md5(app, usedforsecurity=False).hexdigest() == manifest["checksum"]
    assert json.loads(payload(outer, members, "config/privilege"))["defaults"]["run-as"] == "package"

with tarfile.open(fileobj=io.BytesIO(app), mode="r:gz") as inner:
    content = entries(inner)
    expected = expected_files(stage / "app")
    # Official fnpack duplicates package config into app.tgz.
    expected.update({f"config/{k}": p for k, p in expected_files(stage / "config").items()})
    regular = {k for k, m in content.items() if m.isfile()}
    assert regular == set(expected), (regular, set(expected))
    for name, path in expected.items():
        data = payload(inner, content, name)
        assert hashlib.sha256(data).digest() == hashlib.sha256(path.read_bytes()).digest(), f"changed {name}"
    daemon = payload(inner, content, "frp-pilot")
    assert content["frp-pilot"].mode & 0o111, "embedded daemon not executable"
    assert daemon[:6] == b"\x7fELF\x02\x01" and int.from_bytes(daemon[18:20], "little") == {"x86": 62, "arm": 183}[arch]
    assert hashlib.sha256(daemon).digest() == hashlib.sha256(binary.read_bytes()).digest(), "wrong embedded daemon"
    gateway = json.loads(payload(inner, content, "ui/config"))[".url"]["frppilot.main"]
    assert gateway["gatewayPrefix"] == "/app/frppilot"
    assert gateway["url"] == "/app/frppilot/"
    assert gateway["gatewaySocket"] == "app.sock"

print(f"Verified unsigned FPK archive structure, package identity, gateway config and exact {arch} daemon")
