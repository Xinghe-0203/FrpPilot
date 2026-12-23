"""Actual browser per-connection attribution test against two isolated official FRPS 0.72.1 instances.

No user data. Explicit distinct FRPS monitor sources, same proxy name, separate client IDs;
send different loopback byte counts, verify separate observed increments.
"""
import json
import os
import pathlib
import secrets
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from loopback_e2e import Echo, eventually, get_fixture, terminate, unused_port, daemon_env
from playwright.sync_api import expect, sync_playwright

OUT = pathlib.Path(os.environ.get("SCREENSHOT_DIR", "/tmp/frp-pilot-telemetry-screenshots"))
OUT.mkdir(parents=True, exist_ok=True)


def forward(port, count):
    payload = secrets.token_bytes(count)
    with socket.create_connection(("127.0.0.1", port), 2) as sock:
        sock.settimeout(6)
        sock.sendall(payload)
        buf = bytearray()
        while len(buf) < len(payload):
            chunk = sock.recv(65536)
            if not chunk:
                return False
            buf.extend(chunk)
        return bytes(buf) == payload


def main():
    with tempfile.TemporaryDirectory(prefix="frp-pilot-telemetry-ui-") as tmp:
        base = pathlib.Path(tmp)
        frps = get_fixture(base, pathlib.Path(os.environ["FRP_ARCHIVE"]) if os.environ.get("FRP_ARCHIVE") else None)
        echo = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Echo)
        echo.daemon_threads = True
        threading.Thread(target=echo.serve_forever, daemon=True).start()
        api_port = unused_port()
        admin_password = secrets.token_urlsafe(24)
        server_specs = []
        ports = {api_port, echo.server_address[1]}
        for label in ("A", "B"):
            control, remote, dashboard = [unused_port() for _ in range(3)]
            assert len(ports | {control, remote, dashboard}) == len(ports) + 3
            ports.update((control, remote, dashboard))
            token, password = secrets.token_urlsafe(24), secrets.token_urlsafe(24)
            cfg = base / f"server-{label}.toml"
            cfg.write_text(
                f'bindAddr = "127.0.0.1"\nproxyBindAddr = "127.0.0.1"\nbindPort = {control}\n'
                f'auth.token = "{token}"\ntransport.tls.force = true\nwebServer.addr = "127.0.0.1"\n'
                f'webServer.port = {dashboard}\nwebServer.user = "monitor"\nwebServer.password = "{password}"\nenablePrometheus = true\n',
                encoding="utf-8",
            )
            server_specs.append(dict(label=label, control=control, remote=remote, dashboard=dashboard, token=token, password=password, config=cfg))
        processes = []
        active_ids = []
        page = None
        api = None
        try:
            for spec in server_specs:
                with (base / f"server-{spec['label']}.log").open("wb") as log:
                    processes.append(subprocess.Popen([str(frps), "-c", str(spec["config"])], cwd=base, stdout=log, stderr=subprocess.STDOUT))
            with (base / "pilot.log").open("wb") as log:
                processes.append(subprocess.Popen(
                    [os.environ.get("PILOT_BINARY", str(ROOT / "target/debug/frp-pilot")), "--bind", f"127.0.0.1:{api_port}", "--data-dir", str(base / "data"), "--no-auto-download"],
                    env=daemon_env(FRP_PILOT_PASSWORD=admin_password), stdout=log, stderr=subprocess.STDOUT,
                ))

            def ready():
                with socket.create_connection(("127.0.0.1", api_port), 1):
                    return True
            eventually(ready)
            with sync_playwright() as p:
                browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM", "/usr/bin/chromium"), args=["--no-sandbox"])
                page = browser.new_page(viewport={"width":1440,"height":900})
                errors = []
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.goto(f"http://127.0.0.1:{api_port}/")
                page.get_by_label("管理员密码").fill(admin_password)
                page.get_by_role("button", name="登录", exact=True).click()
                expect(page.get_by_role("heading", name="连接总览")).to_be_visible()

                def call(path, method="GET", data=None):
                    return page.evaluate("""async ([path,method,data])=>{const s=await (await fetch('/api/v1/session')).json();const headers={'Content-Type':'application/json','X-CSRF-Token':s.csrf_token};if(method==='DELETE'&&/^\/profiles\/[^/]+$/.test(path)){const v=await (await fetch('/api/v1'+path)).json();headers['If-Match']='"'+v.revision+'"';}const r=await fetch('/api/v1'+path,{method,headers,...(data===null?{}:{body:JSON.stringify(data)})});const v=await r.json();if(!r.ok)throw Error(v.error);return v}""", [path, method, data])
                api = call
                api("/versions/install","POST",{"version":"0.72.1"})
                page.get_by_role("button", name="设置 / 关于").click()
                page.get_by_role("tab", name="监控").click()
                for spec in server_specs:
                    name=f"本地监控源 {spec['label']}"
                    page.get_by_role("button",name="新增监控源").click()
                    page.get_by_label("监控源名称").fill(name)
                    page.get_by_label("FRPS Dashboard 地址").fill(f"http://127.0.0.1:{spec['dashboard']}")
                    page.get_by_label("监控源用户名").fill("monitor")
                    page.get_by_label("监控源密码").fill(spec["password"])
                    page.get_by_role("button",name="保存监控源").click()
                    expect(page.get_by_text(name,exact=True)).to_be_visible()
                data=api("/telemetry/settings")
                assert len(data["sources"])==2
                assert all(spec["password"] not in json.dumps(data) for spec in server_specs)
                page.get_by_role("button", name="连接与隧道").click()
                for spec in server_specs:
                    label=spec["label"]
                    page.get_by_role("button",name="新建连接").first.click()
                    page.get_by_label("配置名称").fill(f"本地连接 {label}")
                    page.get_by_label("服务器地址").fill("127.0.0.1")
                    page.get_by_label("服务器端口").fill(str(spec["control"]))
                    page.get_by_label("FRP 客户端标识 (clientID)").fill(f"browser-owner-{label}")
                    page.get_by_label("Token",exact=True).fill(spec["token"])
                    page.get_by_role("button",name="添加",exact=True).click()
                    page.get_by_label("名称",exact=True).fill("loopback-echo")
                    page.get_by_label("本地端口").fill(str(echo.server_address[1]))
                    page.get_by_label("远程端口").fill(str(spec["remote"]))
                    page.get_by_role("button",name="保存配置").click()
                    expect(page.get_by_text("连接配置已保存")).to_be_visible()
                    row=next(x for x in api("/profiles") if x["name"]==f"本地连接 {label}")
                    spec["id"]=row["id"];active_ids.append(row["id"])
                    page.locator(".profile-item").filter(has_text=f"本地连接 {label}").click()
                    page.get_by_role("tab",name="流量",exact=True).click()
                    page.get_by_label("关联 FRPS 监控源").select_option(label=f"本地监控源 {label}")
                    page.get_by_role("button",name="保存关联").click()
                    expect(page.get_by_role("button",name="保存关联")).to_be_disabled()
                    # Real sanitized metadata is available without reading credentials for each row.
                    assert row["server_port"]==spec["control"] and row["proxy_count"]==1 and row["protocol"]=="tcp"
                    expect(page.get_by_text(f"127.0.0.1:{spec['control']}",exact=True).first).to_be_visible()
                # One UI request starts both independent configured clients together.
                page.get_by_role("tab",name="概况",exact=True).click()
                page.get_by_label("选择当前页全部连接").check()
                expect(page.get_by_text("已选择 2 个连接")).to_be_visible()
                page.get_by_role("button",name="批量启动",exact=True).click()
                expect(page.get_by_text("批量启动结果",exact=True)).to_be_visible(timeout=60000)
                expect(page.get_by_text("2 项成功",exact=True)).to_be_visible()
                for spec in server_specs:
                    eventually(lambda: forward(spec["remote"],1024))
                expect(page.locator(".profile-card").get_by_text("已登录 FRPS",exact=True)).to_be_visible(timeout=30000)
                expect(page.locator(".profile-table").get_by_text("已登录 FRPS",exact=True)).to_have_count(2,timeout=30000)
                page.evaluate("window.scrollTo(0,0)");page.screenshot(path=str(OUT/"multi-profiles.png"),full_page=True)
                binding=api("/telemetry/settings")
                assert len(binding["bindings"])==2 and len(set(binding["bindings"].values()))==2
                page.get_by_role("button",name="收起结果").click()
                page.get_by_role("tab",name="流量",exact=True).click()
                page.set_viewport_size({"width":1440,"height":1280})
                # Browser currently selected B; scroll its optional panel into view to start observation.
                panel=page.get_by_role("region",name="连接使用流量")
                panel.scroll_into_view_if_needed()
                expect(panel.get_by_text("归属已核实",exact=True)).to_be_visible(timeout=40000)
                expect(panel.locator('[aria-label="观测期间入站增量数值"]')).not_to_have_text("—",timeout=35000)
                # Both profiles have stable consecutive owner samples; actual transfer happens now.
                assert forward(server_specs[0]["remote"],131072)
                assert forward(server_specs[1]["remote"],49152)
                expect(panel.locator('[aria-label="观测期间入站增量数值"]')).to_have_text("48.0 KiB",timeout=30000)
                expect(panel.locator('[aria-label="观测期间出站增量数值"]')).to_have_text("48.0 KiB")
                screenshot=OUT/"telemetry-connection-b.png";page.evaluate("window.scrollTo(0,0)");expect(panel.locator('[aria-label="观测期间入站增量数值"]')).to_have_text("48.0 KiB");page.screenshot(path=str(screenshot),full_page=True)
                # Cached server observation is the same across both profiles, verify separation.
                sample=api("/telemetry")
                a=next(x for x in sample["profiles"] if x["profile_id"]==server_specs[0]["id"])
                b=next(x for x in sample["profiles"] if x["profile_id"]==server_specs[1]["id"])
                assert a["observed_delta_in_bytes"]==131072 and a["observed_delta_out_bytes"]==131072,a
                assert b["observed_delta_in_bytes"]==49152 and b["observed_delta_out_bytes"]==49152,b
                page.locator(".profile-item").filter(has_text="本地连接 A").click()
                panel=page.get_by_role("region",name="连接使用流量");panel.scroll_into_view_if_needed()
                expect(panel.locator('[aria-label="观测期间入站增量数值"]')).to_have_text("128.0 KiB",timeout=10000)
                page.evaluate("window.scrollTo(0,0)");page.screenshot(path=str(OUT/"telemetry-connection-a.png"),full_page=True)
                # Central source management lists both actual associations. Capture before removing one.
                page.get_by_role("button",name="管理监控源").click()
                expect(page.get_by_role("heading",name="当前关联")).to_be_visible()
                source_a=page.locator(".telemetry-source-row").filter(has_text="本地监控源 A")
                expect(source_a.get_by_role("button",name="删除")).to_be_disabled()
                page.evaluate("window.scrollTo(0,0)");page.screenshot(path=str(OUT/"telemetry-sources.png"),full_page=True)
                # Removal requires explicit unbinding. Central association list can also remove stale bindings.
                bound_a=page.get_by_role("row").filter(has_text="本地连接 A")
                page.once("dialog",lambda d:d.accept());bound_a.get_by_role("button",name="解除关联").click()
                expect(page.get_by_text("已解除监控关联",exact=True)).to_be_visible()
                expect(source_a.get_by_role("button",name="删除")).to_be_enabled()
                assert server_specs[0]["id"] not in api("/telemetry/settings")["bindings"]
                # Real simultaneous restart and stop via the same batch UI.
                page.get_by_role("button",name="连接与隧道").click()
                expect(page.get_by_text("已选择 2 个连接")).to_be_visible()
                page.get_by_role("button",name="批量重启",exact=True).click()
                expect(page.get_by_text("批量重启结果",exact=True)).to_be_visible(timeout=60000)
                expect(page.get_by_text("2 项成功",exact=True)).to_be_visible()
                for spec in server_specs:
                    eventually(lambda: forward(spec["remote"],1024))
                page.get_by_role("button",name="批量停止",exact=True).click()
                expect(page.get_by_text("批量停止结果",exact=True)).to_be_visible(timeout=60000)
                expect(page.get_by_text("2 项成功",exact=True)).to_be_visible()
                def closed(port):
                    try:
                        with socket.create_connection(("127.0.0.1",port),1): return False
                    except OSError: return True
                for spec in server_specs: eventually(lambda: closed(spec["remote"]))
                for pid in active_ids: api("/profiles/"+pid,"DELETE")
                active_ids.clear()
                assert not errors,errors
                browser.close()
                print("PASS actual browser batch start/restart/stop of two clients, sanitized summaries, two FRPS sources, explicit clientIDs, binding, same-name proxy attribution, 128 KiB vs 48 KiB distinct observed deltas, unbinding, cleanup")
        finally:
            if api:
                for pid in active_ids:
                    try: api("/profiles/"+pid+"/stop","POST")
                    except Exception: pass
            for proc in reversed(processes):
                terminate(proc)
            echo.shutdown()
            echo.server_close()

if __name__=="__main__":
    main()
