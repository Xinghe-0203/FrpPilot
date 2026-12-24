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


def expected_names():
    return ({f"FRP-Pilot-windows-{a}.exe" for a in ("x64", "arm64")}
            | {f"FRP-Pilot-linux-{a}.deb" for a in ("x64", "arm64")}
            | {f"FRP-Pilot-web-linux-{a}.tar.gz" for a in ("x64", "arm64")})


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
            if not os.path.samestat(st, os.fstat(stream.fileno())):
                raise ValueError("asset replaced before hashing")
            hashes[name] = hashlib.file_digest(stream, "sha256").hexdigest()
            after = os.fstat(stream.fileno())
            if (after.st_size, after.st_mtime_ns, after.st_ctime_ns) != (st.st_size, st.st_mtime_ns, st.st_ctime_ns):
                raise ValueError("asset changed during hashing")
    return dict(schema=1, commit=commit, run_id=run_id, run_attempt=run_attempt,
                event=event, ref=ref, generated_ns=generated_ns, assets=hashes)


def collect_inputs(source, dest):
    expected = {}
    for arch in ("x64", "arm64"):
        expected[f"windows-{arch}"] = {f"FRP-Pilot-windows-{arch}.exe"}
        expected[f"linux-{arch}"] = {f"FRP-Pilot-linux-{arch}.deb", f"FRP-Pilot-web-linux-{arch}.tar.gz"}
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
    with (a.assets / "SHA256SUMS").open("x", encoding="utf-8") as stream:
        for name, digest in sorted(m["assets"].items()):
            stream.write(f"{digest}  {name}\n")


if __name__ == "__main__":
    main()
