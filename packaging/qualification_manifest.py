#!/usr/bin/env python3
"""Create a release candidate manifest, never publish or sign evidence."""
import argparse
import hashlib
import json
import os
import pathlib
import re
import stat
import time


def platform_assets():
    """One exact allowlist for both qualification and prerelease verification."""
    return {
        "windows-x64": {"FRP-Pilot-windows-x64.exe", "FRP-Pilot-Repair.exe"},
        "windows-arm64": {"FRP-Pilot-windows-arm64.exe"},
        "linux-x64": {"FRP-Pilot-linux-x64.deb", "FRP-Pilot-web-linux-x64.tar.gz"},
        "linux-arm64": {"FRP-Pilot-linux-arm64.deb", "FRP-Pilot-web-linux-arm64.tar.gz"},
    }


def expected_names():
    return set().union(*platform_assets().values())


def unchanged(before, after):
    # On Windows lstat and fstat may report creation time and change time
    # respectively for st_ctime_ns. Compare each source to its own snapshot.
    return (os.path.samestat(before, after) and before.st_nlink == after.st_nlink
            and before.st_size == after.st_size and before.st_mtime_ns == after.st_mtime_ns
            and before.st_ctime_ns == after.st_ctime_ns)


def build_manifest(directory, *, commit, run_id, run_attempt, event, ref, generated_ns):
    if not re.fullmatch("[0-9a-f]{40}", commit):
        raise ValueError("wrong commit")
    if type(run_id) is not int or run_id <= 0 or type(run_attempt) is not int or run_attempt <= 0:
        raise ValueError("wrong GitHub run ID")
    if event not in ("push", "workflow_dispatch") or ref != "refs/heads/main":
        raise ValueError("only main qualification runs may generate candidates")
    if type(generated_ns) is not int or generated_ns <= 0:
        raise ValueError("wrong generation timestamp")
    actual = {p.name: p for p in directory.iterdir()}
    if actual.keys() != expected_names():
        raise ValueError("unexpected or missing candidate asset")
    hashes = {}
    for name, path in actual.items():
        st = path.lstat()
        if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size <= 0:
            raise ValueError(f"nonregular, linked or empty asset: {name}")
        with path.open("rb") as stream:
            opened = os.fstat(stream.fileno())
            if not os.path.samestat(st, opened):
                raise ValueError("asset replaced before hashing")
            hashes[name] = hashlib.file_digest(stream, "sha256").hexdigest()
            if not unchanged(opened, os.fstat(stream.fileno())) or not unchanged(st, path.lstat()):
                raise ValueError("asset changed during hashing")
    return dict(schema=1, commit=commit, run_id=run_id, run_attempt=run_attempt,
                event=event, ref=ref, generated_ns=generated_ns, assets=hashes)


def collect_inputs(source, dest):
    expected = platform_assets()
    if {p.name for p in source.iterdir()} != expected.keys():
        raise ValueError("missing/unexpected candidate platform input")
    for folder, filenames in expected.items():
        location = source / folder
        if location.is_symlink() or not location.is_dir() or {p.name for p in location.iterdir()} != filenames:
            raise ValueError("wrong platform artifact contents")
        for name in filenames:
            st = (location / name).lstat()
            if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size <= 0:
                raise ValueError("nonregular platform asset")
    dest.mkdir(exist_ok=False)
    for folder, filenames in expected.items():
        for name in filenames:
            # Unique expected names, validated source. Preserve bytes, not permissions.
            os.rename(source / folder / name, dest / name)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("inputs", type=pathlib.Path)
    p.add_argument("assets", type=pathlib.Path)
    a = p.parse_args()
    collect_inputs(a.inputs, a.assets)
    m = build_manifest(a.assets, commit=os.environ["GITHUB_SHA"], run_id=int(os.environ["GITHUB_RUN_ID"]),
                       run_attempt=int(os.environ["GITHUB_RUN_ATTEMPT"]), event=os.environ["GITHUB_EVENT_NAME"],
                       ref=os.environ["GITHUB_REF"], generated_ns=time.time_ns())
    with (a.assets / "candidate-manifest.json").open("x", encoding="utf-8") as stream:
        json.dump(m, stream, sort_keys=True, indent=2)
        stream.write("\n")
    with (a.assets / "SHA256SUMS").open("x", encoding="utf-8", newline="\n") as stream:
        for name, digest in sorted(m["assets"].items()):
            stream.write(f"{digest}  {name}\n")


if __name__ == "__main__":
    main()
