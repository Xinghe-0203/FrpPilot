"""Check installed Linux desktop exit inside a disposable Xvfb/D-Bus session.

Keep the display and bus alive until the GUI's helper processes exit. Only run
in a fresh test account with no real profiles or desktop startup preferences.
"""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time


def live_session(sid):
    # The launched app gets its own POSIX session. This also tracks orphaned
    # WebKit children after the original GUI PID exits. No process is killed.
    members = set()
    for stat in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = stat.read_bytes().rsplit(b") ", 1)[1].split()
            if int(fields[3]) == sid and fields[0] not in (b"Z", b"X"):
                members.add(int(stat.parent.name))
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    return members


def listeners():
    return {
        row[1] for name in ("tcp", "tcp6")
        if (table := Path("/proc/net") / name).is_file()
        for line in table.read_text().splitlines()[1:]
        if (row := line.split())[3] == "0A"
    }


def check(mode):
    before = listeners()
    with tempfile.TemporaryFile() as log:
        app = subprocess.Popen(
            ["/usr/bin/frp-pilot-desktop", f"--{mode}-test"],
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        code = app.wait(timeout=165)
        exited = time.monotonic()
        while True:
            pending = live_session(app.pid)
            ports = listeners() - before
            if not (pending or ports) or time.monotonic() - exited >= 5:
                break
            time.sleep(0.05)
        log.seek(0)
        output = log.read().decode(errors="replace")
    issues = [line for line in output.splitlines()
              if re.search(r"WebKit|WebProcess|Web process|Gdk-ERROR|GTK-CRITICAL", line, re.I)
              and re.search(r"error|crash|critical|fatal|abnormal|unexpected|failed|terminated", line, re.I)]
    print(f"Linux exit {mode}: code={code} live={len(pending)} new_listeners={len(ports)} "
          f"drain_ms={round((time.monotonic()-exited)*1000)} webkit_diagnostics={len(issues)}",
          flush=True)
    for line in issues[:8]:
        print(line[:400], flush=True)
    if code or pending or ports or issues:
        raise RuntimeError(f"Linux {mode} shutdown did not pass")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["smoke", "recovery", "autostart"])
    args = parser.parse_args()
    if os.geteuid() == 0 or os.environ.get("FRP_PILOT_DISPOSABLE_TEST") != "1":
        parser.error("requires a disposable Linux test account")
    check(args.mode)
