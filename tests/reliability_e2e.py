"""Opt-in diagnostics, authenticated conditional polling and restart regression.
Uses only manager processes spawned here, private temporary directories, an
uninstalled test core and loopback. No system startup or installed app changes.
"""
import argparse
from contextlib import contextmanager
import http.client
import json
import os
from pathlib import Path
import queue
import secrets
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.parse


class Manager:
    def __init__(self, process, origin, token):
        self.process = process
        self.origin = origin
        port = urllib.parse.urlsplit(origin).port
        assert origin == f"http://127.0.0.1:{port}"
        self.conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
        self.conn.request("GET", "/bootstrap?token=" + token)
        r = self.conn.getresponse()
        r.read()
        assert r.status == 303
        self.cookie = r.getheader("Set-Cookie").split(";")[0]
        self.csrf = None
        self.csrf = self.read("/session")["csrf_token"]

    def raw(self, path, method="GET", data=None, tag=None, auth=True, csrf=True):
        headers = {"Origin": self.origin, "Content-Type": "application/json"}
        if auth:
            headers["Cookie"] = self.cookie
        if csrf and self.csrf:
            headers["X-CSRF-Token"] = self.csrf
        if tag:
            headers["If-None-Match"] = tag
        payload = json.dumps(data).encode() if data is not None else None
        self.conn.request(method, "/api/v1" + path, payload, headers)
        r = self.conn.getresponse()
        body = r.read()
        return r.status, r.getheader("ETag"), body

    def read(self, path, method="GET", data=None):
        status, _, body = self.raw(path, method, data)
        assert status == 200, (path, status)
        return json.loads(body)

    def create(self, index=0, auto=True):
        return self.read("/profiles", "POST", {
            "name": f"private-test-name-{index}", "enabled": True, "auto_start": auto,
            "version": "0.72.1",
            "config_toml": "serverAddr='127.0.0.1'\nserverPort=7000\nauth.token='test-only-secret'\n",
        })


@contextmanager
def isolated(pilot, root):
    token = secrets.token_hex(24)
    env = {k: v for k, v in os.environ.items() if not k.startswith("FRP_PILOT_")}
    env["FRP_PILOT_DESKTOP_TOKEN"] = token
    proc = subprocess.Popen(
        [str(pilot.resolve(strict=True)), "--desktop", "--bind", "127.0.0.1:0",
         "--no-auto-download", "--data-dir", str(root)], env=env,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, stdin=subprocess.PIPE)
    instance = None
    try:
        ready = queue.Queue()
        threading.Thread(target=lambda: ready.put(proc.stdout.readline()), daemon=True).start()
        line = ready.get(timeout=30).decode("ascii").strip()
        assert line.startswith("FRP_PILOT_READY http://127.0.0.1:")
        instance = Manager(proc, line.split()[1].rstrip("/"), token)
        yield instance
    finally:
        if instance:
            instance.conn.close()
        proc.stdin.close()
        try:
            if proc.poll() is None:
                assert proc.wait(timeout=45) == 0
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)
            proc.stdout.close()


def wait_for(predicate, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(.08)
    raise AssertionError("expected state was not reached")


def browser_check(m, screenshot):
    from playwright.sync_api import sync_playwright, expect
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.environ["CHROMIUM"])
        page = browser.new_page(viewport={"width": 1280, "height": 830})
        name, value = m.cookie.split("=", 1)
        page.context.add_cookies([dict(name=name, value=value, url=m.origin)])
        errors, validators = [], []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.on("response", lambda r: validators.append(r.status) if r.url.endswith("/runtime") else None)
        page.goto(m.origin)
        page.get_by_role("button", name="运行日志", exact=True).click()
        page.get_by_role("button", name="启动与诊断", exact=True).click()
        expect(page.get_by_text("存储正常", exact=True)).to_be_visible()
        expect(page.get_by_text("core_unavailable", exact=True).first).to_be_visible()
        page.get_by_label("诊断级别").select_option("error")
        expect(page.locator(".diagnostic-list .diagnostic-info")).to_have_count(0)
        with page.expect_download(timeout=10000) as download:
            page.get_by_role("button", name="下载脱敏诊断").click()
        report = download.value.path().read_text(encoding="utf-8")
        assert "core_unavailable" in report and "private-test" not in report
        assert m.read("/profiles")[0]["id"] not in report and "test-only-secret" not in report
        page.get_by_label("诊断级别").select_option("all")
        if screenshot:
            page.screenshot(path=str(screenshot), full_page=True)
        page.set_viewport_size({"width": 320, "height": 720})
        page.wait_for_timeout(450)
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
        page.set_viewport_size({"width": 1280, "height": 830})
        page.get_by_role("button", name="清空诊断历史").click()
        page.get_by_role("button", name="取消", exact=True).last.click()
        expect(page.get_by_text("core_unavailable", exact=True).first).to_be_visible()
        page.get_by_role("button", name="清空诊断历史").click()
        page.get_by_role("button", name="确认清空全部").click()
        expect(page.get_by_text("暂无历史事件。", exact=True)).to_be_visible()
        for _ in range(50):
            if 304 in validators:
                break
            page.wait_for_timeout(200)
        assert not errors and 304 in validators, (errors, validators)
        browser.close()
    print("PASS browser: real UI, 304 reuse, filtering, anonymous export, cancel, clear, 320px")


def diagnostics(args, root):
    with isolated(args.pilot, root) as m:
        assert m.raw("/diagnostics", auth=False)[0] == 401
        assert m.raw("/diagnostics/clear", "POST", csrf=False)[0] == 403
        initial = m.raw("/profiles")
        assert initial[0] == 200 and initial[1]
        p = m.create()
        assert m.raw("/profiles", tag=initial[1])[0] == 200
        old_tag = m.raw("/runtime")[1]
    private_db = root / "profiles" / "profiles.json"
    original = private_db.read_bytes()
    with isolated(args.pilot, root) as m:
        wait_for(lambda: m.read("/runtime")[0]["state"] == "error")
        assert m.raw("/runtime", tag=old_tag)[0] == 200
        logs = f"/profiles/{p['id']}/logs"
        for route in ("/profiles", "/runtime", logs):
            status, tag, data = m.raw(route)
            assert status == 200 and tag and json.loads(data)
            assert m.raw(route, tag=tag) == (304, tag, b"")
            assert m.raw(route, tag=tag, auth=False)[0] == 401
        d = m.read("/diagnostics")
        assert d["healthy"]
        assert {"shutdown", "core_unavailable", "auto_start"} <= {e["code"] for e in d["events"]}
        assert "private-test-name" not in str(d) and "test-only-secret" not in str(d)
        if args.browser:
            browser_check(m, args.screenshot)
        m.read("/diagnostics/clear", "POST")
        assert m.read("/diagnostics")["events"] == []
        assert m.read(logs)
        m.read(logs + "/clear", "POST")
        assert m.raw(logs, tag=tag)[0] == 200 and m.read(logs) == []
    assert private_db.read_bytes() == original
    with isolated(args.pilot, root) as m:
        wait_for(lambda: any(e["code"] == "core_unavailable" for e in m.read("/diagnostics")["events"]))
        wait_for(lambda: any("core_unavailable" in f.read_text() for f in (root/"diagnostics").glob("events-*.json")))
        # Simulate a crash of only this disposable process after a persisted event.
        m.process.kill()
        m.process.wait(10)
    with isolated(args.pilot, root) as m:
        assert "unclean_exit" in {e["code"] for e in m.read("/diagnostics")["events"]}
    daily = next((root / "diagnostics").glob("events-*.json"))
    daily.write_bytes(b'{"invalid":"do-not-echo"}')
    with isolated(args.pilot, root) as m:
        d = m.read("/diagnostics")
        assert not d["healthy"] and "do-not-echo" not in str(d)
        assert m.read("/profiles")[0]["id"] == p["id"]
        m.read("/diagnostics/clear", "POST")
        assert m.read("/diagnostics")["healthy"]
    assert private_db.read_bytes() == original
    print("PASS restart history, crash recovery marker, corrupt file fallback, authorization, no profile changes")


def usage(proc):
    if os.name == "nt":
        import ctypes as c
        from ctypes import wintypes as w

        class Memory(c.Structure):
            _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
                (n, c.c_size_t) for n in ("peak", "rss", "pp", "p", "np", "n", "swap", "peak_swap")]

        times = [c.c_uint64() for _ in range(4)]
        mem = Memory()
        mem.size = c.sizeof(mem)
        handle = w.HANDLE(int(proc._handle))
        assert c.windll.kernel32.GetProcessTimes(handle, *map(c.byref, times))
        assert c.windll.psapi.GetProcessMemoryInfo(handle, c.byref(mem), mem.size)
        return (times[2].value + times[3].value) / 1e4, mem.rss
    fields = Path(f"/proc/{proc.pid}/stat").read_text().rsplit(")", 1)[1].split()
    return ((int(fields[11]) + int(fields[12])) * 1000 / os.sysconf("SC_CLK_TCK"),
            int(fields[21]) * os.sysconf("SC_PAGE_SIZE"))


def bench(binary, root, rounds, expected):
    with isolated(binary, root) as m:
        version = m.read("/health")["version"]
        timers, tags = [], {}
        # The client sends no conditional headers until given a validator.
        # Include the first full payload of both routes in the byte total.
        routes = ("/profiles", "/runtime")
        for path in routes:
            assert len(m.read(path)) == 128
        payload = 0
        hits = 0
        before, start_rss = usage(m.process)
        for _ in range(rounds):
            start = time.perf_counter()
            for path in routes:
                status, tag, body = m.raw(path, tag=tags.get(path))
                if status == 304:
                    assert tags[path] == tag and not body
                    hits += 1
                else:
                    assert status == 200 and len(json.loads(body)) == 128
                payload += len(body)
                tags[path] = tag
            timers.append(1000 * (time.perf_counter() - start))
        after, end_rss = usage(m.process)
        if expected:
            assert hits == 2 * (rounds - 1)
        print(json.dumps(dict(version=version, rounds=rounds, payload_bytes=payload,
                              not_modified=hits, p50_ms=round(statistics.median(timers), 3),
                              p95_ms=round(sorted(timers)[int(.95*rounds)-1], 3),
                              service_cpu_ms=round(after-before, 3),
                              rss_mib=[round(v/1048576, 2) for v in (start_rss, end_rss)])), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pilot", type=Path, required=True)
    parser.add_argument("--browser", action="store_true")
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilot-reliability-") as temp:
        diagnostics(args, Path(temp) / "state")
        if args.baseline:
            root = Path(temp) / "bench"
            with isolated(args.baseline, root) as m:
                for i in range(128):
                    m.create(i, auto=False)
            for pilot in [args.baseline, args.pilot, args.pilot, args.baseline]:
                bench(pilot, root, 500, pilot == args.pilot)


if __name__ == "__main__":
    main()
