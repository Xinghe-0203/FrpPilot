#!/usr/bin/env python3
"""External verifier for disposable Windows pre-login qualification.

Run outside the Windows guest. JSON output is evidence input, not proof of VM
power state or absence of interactive logons. See docs/windows-cold-boot.md.
"""
import argparse
import hashlib
import json
import pathlib
import re
import secrets
import socket
import time

SHA = re.compile(r"[0-9a-f]{64}")
COMMIT = re.compile(r"[0-9a-f]{40}")
ARCHES = {"x64", "arm64"}


def assert_offline(host, port, seconds):
    end = time.monotonic() + seconds
    attempts = 0
    while time.monotonic() < end:
        attempts += 1
        try:
            remaining = end - time.monotonic()
            if remaining <= 0:
                break
            with socket.create_connection((host, port), timeout=min(1, remaining)):
                raise ValueError("remote port accepted connection while guest was off")
        except OSError:
            pass
        time.sleep(max(0, min(.2, end - time.monotonic())))
    if not attempts:
        raise ValueError("no offline samples")
    return attempts


def probe(host, port, seconds, nonce, count=3):
    end = time.monotonic() + seconds
    completed = 0
    payload_size = 65536
    while time.monotonic() < end and completed < count:
        # Fresh unpredictable data on every attempt, no payload or secrets saved.
        payload = bytes.fromhex(nonce) + secrets.token_bytes(payload_size - 32)
        try:
            remaining = end - time.monotonic()
            if remaining <= 0:
                break
            with socket.create_connection((host, port), timeout=min(2, remaining)) as conn:
                conn.settimeout(min(2, max(.01, end - time.monotonic())))
                conn.sendall(payload)
                reply = bytearray()
                while len(reply) < payload_size:
                    remaining = end - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError("probe deadline")
                    conn.settimeout(min(2, remaining))
                    piece = conn.recv(min(8192, payload_size - len(reply)))
                    if not piece:
                        raise EOFError("short relay")
                    reply.extend(piece)
                if not secrets.compare_digest(payload, reply):
                    raise ValueError("nonmatching relay data")
                completed += 1
        except (OSError, EOFError):
            time.sleep(max(0, min(.2, end - time.monotonic())))
    if completed != count:
        raise TimeoutError(f"only {completed}/{count} verified relay payloads")
    return completed * payload_size


def file_digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def check_report(report, commit, asset, arch, *, run_id, run_attempt, manifest_sha, qualified_ns, now_ns):
    """Strict schema/consistency check; trust still requires reviewed signed evidence."""
    def require(condition, label):
        if not condition:
            raise ValueError(label)
    require(isinstance(report, dict) and type(report.get("schema")) is int and report["schema"] == 2, "report schema")
    require(type(run_id) is int and run_id > 0 and type(run_attempt) is int and run_attempt > 0, "invalid run identity")
    require(type(report.get("qualification_run_id")) is int and report["qualification_run_id"] == run_id, "run identity mismatch")
    require(type(report.get("qualification_run_attempt")) is int and report["qualification_run_attempt"] == run_attempt, "run attempt mismatch")
    require(isinstance(manifest_sha, str) and SHA.fullmatch(manifest_sha) and report.get("candidate_manifest_sha256") == manifest_sha, "manifest digest mismatch")
    require(type(qualified_ns) is int and 0 < qualified_ns <= now_ns, "qualification timestamp")
    require(arch in ARCHES and report.get("arch") == arch, "arch")
    require(bool(COMMIT.fullmatch(commit)) and report.get("commit") == commit, "commit")
    require(asset.is_file() and report.get("installer_sha256") == file_digest(asset), "installer digest")
    phases = report.get("phases")
    require(isinstance(phases, list) and len(phases) == 3, "phase count")
    nonce = report.get("nonce", "")
    require(isinstance(nonce, str) and bool(SHA.fullmatch(nonce)), "nonce")
    expected = ("offline", "online", "online")
    times = []
    for record, phase in zip(phases, expected):
        require(isinstance(record, dict), "phase schema")
        require(record.get("phase") == phase and record.get("nonce") == nonce, "phase/nonce")
        for field in ("started_ns", "finished_ns"):
            require(type(record.get(field)) is int and record[field] > 0, field)
        require(record["finished_ns"] > record["started_ns"], "invalid interval")
        require(record["finished_ns"] - record["started_ns"] <= 900_000_000_000, "probe too long")
        require(isinstance(record.get("host"), str) and bool(record["host"])
                and type(record.get("port")) is int and 1 <= record["port"] <= 65535, "invalid endpoint")
        require(record.get("host") == phases[0].get("host") and record.get("port") == phases[0].get("port"), "endpoint mismatch")
        if phase == "offline":
            require(type(record.get("attempts")) is int and record["attempts"] >= 3, "offline samples")
        else:
            require(record.get("verified_bytes") == 3 * 65536, "incomplete data probe")
        times.extend((record["started_ns"], record["finished_ns"]))
    require(times == sorted(set(times)), "external probes overlap")
    require(qualified_ns <= times[0], "prequalification/stale evidence")
    require(now_ns - 30*24*60*60*1_000_000_000 <= times[0] and times[-1] <= now_ns + 300_000_000_000, "evidence outside freshness window")
    boot = report.get("guest")
    require(isinstance(boot, dict), "guest evidence")
    required = ("cold_power_cycle_observed", "audit_success_enabled", "audit_log_complete",
                "standard_sid_verified", "medium_integrity_verified", "session_zero_verified",
                "boot_trigger_verified", "no_interactive_before_probe", "same_daemon_after_login",
                "other_user_denied", "stop_recovery_uninstall_verified")
    require(all(boot.get(k) is True for k in required), "incomplete guest checks")
    for field in ("power_on_ns", "first_interactive_ns"):
        require(type(boot.get(field)) is int and boot[field] > 0, field)
    require(times[1] <= boot["power_on_ns"] <= times[2], "power-on ordering")
    require(times[3] < boot["first_interactive_ns"] <= times[4], "interactive login ordering")
    # Raw audit export / hypervisor records are retained privately, redacted report is signed.
    require(isinstance(report.get("raw_evidence_sha256"), str)
            and bool(SHA.fullmatch(report["raw_evidence_sha256"])), "raw evidence digest")
    return True


def strict_json(path):
    def unique(pairs):
        d = {}
        for key, value in pairs:
            if key in d:
                raise ValueError(f"duplicate JSON key: {key}")
            d[key] = value
        return d
    def bad_constant(value):
        raise ValueError(f"non-JSON number: {value}")
    if path.stat().st_size > 256 * 1024:
        raise ValueError("report/manifest too large")
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique, parse_constant=bad_constant)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="command", required=True)
    q = sub.add_parser("probe")
    q.add_argument("phase", choices=("offline", "online"))
    q.add_argument("--host", required=True)
    q.add_argument("--port", type=int, required=True)
    q.add_argument("--nonce", required=True, help="64 hex digits, newly generated by verifier")
    q.add_argument("--seconds", type=int, default=60)
    q = sub.add_parser("validate")
    q.add_argument("--report", type=pathlib.Path, required=True)
    q.add_argument("--commit", required=True)
    q.add_argument("--arch", choices=sorted(ARCHES), required=True)
    q.add_argument("--installer", type=pathlib.Path, required=True)
    q.add_argument("--manifest", type=pathlib.Path, required=True,
                   help="Trusted exact qualification artifact manifest, from pinned successful run")
    q.add_argument("--run-id", type=int, required=True)
    q.add_argument("--run-attempt", type=int, required=True)
    a = p.parse_args()
    if a.command == "validate":
        manifest = strict_json(a.manifest)
        if (manifest.get("schema") != 1 or manifest.get("commit") != a.commit
                or manifest.get("run_id") != a.run_id or manifest.get("run_attempt") != a.run_attempt
                or manifest.get("event") not in ("push", "workflow_dispatch") or manifest.get("ref") != "refs/heads/main"):
            p.error("wrong manifest origin or run")
        name = f"FRP-Pilot-windows-{a.arch}.exe"
        entries = manifest.get("assets", {})
        if a.installer.name != name or entries.get(name) != file_digest(a.installer):
            p.error("installer differs from candidate artifact")
        check_report(strict_json(a.report), a.commit, a.installer, a.arch,
                     run_id=a.run_id, run_attempt=a.run_attempt, manifest_sha=file_digest(a.manifest),
                     qualified_ns=manifest["generated_ns"], now_ns=time.time_ns())
        print("Report structure and installer SHA match; NOT independent signature or cold-boot verification.")
        return
    if not (1 <= a.port <= 65535 and 5 <= a.seconds <= 900 and SHA.fullmatch(a.nonce)):
        p.error("invalid port, duration or nonce")
    record = {"phase": a.phase, "host": a.host, "port": a.port, "nonce": a.nonce,
              "started_ns": time.time_ns()}
    if a.phase == "offline":
        record["attempts"] = assert_offline(a.host, a.port, a.seconds)
    else:
        record["verified_bytes"] = probe(a.host, a.port, a.seconds, a.nonce)
    record["finished_ns"] = time.time_ns()
    print(json.dumps(record, sort_keys=True))


if __name__ == "__main__":
    main()
