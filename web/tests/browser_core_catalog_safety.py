"""Compiled core management UI against isolated, deterministic manager fixture."""
import os
import threading
from playwright.sync_api import sync_playwright,expect
import browser_fixture as f

def main():
    f.desktop_mode=True
    server=f.ThreadingHTTPServer(("127.0.0.1",0),f.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as p:
            browser=p.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"])
            page=browser.new_page()
            receipt={"version":"0.72.1","sha256":"a"*64,"installed_at":1760000000}
            bundle={**receipt,"is_latest":False,"verification_source":"bundled_official_archive"}
            catalog=[]; calls=[]; held=[]; hold=False; downloading=False; broken=False
            def installed(route):
                calls.append(list(catalog))
                if hold: held.append((route,list(catalog)))
                else: route.fulfill(status=200,json=list(catalog))
            def version_status(route):
                route.fulfill(status=200,json={"state":"downloading" if downloading else "ready",
                    "message":"Installed official frpc 0.72.1" if not downloading else None})
            def installs(route):
                assert route.request.method=="POST"
                assert route.request.post_data_json["version"]=="0.72.1"
                catalog[:]=[receipt]
                route.fulfill(status=200,json=([] if broken else receipt))
            def health(route):
                route.fulfill(status=200,json={"mode":"desktop","version":"fixture","platform":"linux","arch":"x86_64",
                    "setup_required":False,"bundled_core":bundle})
            page.route("**/api/v1/versions/installed",installed)
            page.route("**/api/v1/versions/status",version_status)
            page.route("**/api/v1/versions/install",installs)
            page.route("**/api/v1/health",health)
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
            # Status has already reached ready for an earlier successful install;
            # an external manager could later remove that version.
            page.get_by_role("button",name="FRP 版本").click()
            expect(page.get_by_text("核心安装任务 · 已就绪",exact=False)).to_be_visible()
            offline=page.get_by_role("button",name="内置 0.72.1 离线安装",exact=True)
            expect(offline).to_be_enabled()
            page.wait_for_timeout(500)
            offline.click()
            expect(page.get_by_text("内置核心已安装",exact=True)).to_be_visible()
            expect(page.get_by_role("button",name="内置 0.72.1 已安装",exact=True)).to_be_disabled(timeout=2500)

            # Force a held older catalog response. A later explicit refresh must
            # observe current state without waiting for its 30-second deadline.
            hold=True
            refresh=page.get_by_role("button",name="刷新本地核心",exact=True)
            refresh.click()
            page.wait_for_timeout(250)
            assert held
            hold=False;catalog.clear()
            refresh.click()
            expect(offline).to_be_enabled(timeout=2500)
            # Late result from the superseded request cannot bring the removed
            # version back into the displayed installed list.
            for route,snapshot in held:
                try:route.fulfill(status=200,json=snapshot)
                except Exception:pass
            held.clear();page.wait_for_timeout(250)
            expect(offline).to_be_enabled()

            # Auto-install in progress: do not issue a concurrent install from
            # the release table even if the manual action lock is free.
            downloading=True
            expect(page.get_by_text("核心安装任务 · 正在安装",exact=False)).to_be_visible(timeout=7000)
            expect(offline).to_be_disabled()
            expect(page.get_by_role("button",name="下载并安装",exact=True).first).to_be_disabled()
            downloading=False
            expect(offline).to_be_enabled(timeout=7000)

            # A syntactically valid but not an InstalledVersion success reply
            # cannot acknowledge or allow another mutation of the same path.
            broken=True
            offline.click()
            expect(page.get_by_text("操作响应异常，结果未知",exact=False)).to_be_visible()
            page.get_by_role("button",name="刷新本地核心",exact=True).click()
            expect(page.get_by_role("button",name="内置 0.72.1 已安装",exact=True)).to_be_disabled()
            browser.close()
    finally:
        server.shutdown();server.server_close()
    print("PASS offline reinstall ready-state catalog refresh, superseded GET, auto-install disable, malformed successful receipt unknown result")

if __name__=="__main__":
    main()
