"""Compiled UI with an isolated simulated Windows bridge. Never runs an installer."""
import os
import sys
import threading
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser_fixture as f


def main():
    f.desktop_mode = True
    server = f.FixtureServer(("127.0.0.1", 0), f.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ["CHROMIUM"])
            page = browser.new_page(viewport={"width": 1050, "height": 760})
            page.add_init_script("""window.calls = [];
                window.__FRP_PILOT_DESKTOP__ = {
                  platform:'windows', customTitlebar:true, installUpdate:true,
                  async request(operation, payload) {
                    if (operation === 'install-update') {
                      calls.push(payload);
                      if (calls.length === 1) throw Error('已取消 Windows 安装授权');
                      return {started:true};
                    }
                    return {platform:'windows',login:{supported:true,enabled:false},
                        boot:{supported:true,enabled:false,registered:false,running:false,state:'missing',requiresElevation:true},busy:false};
                  }
                };""")
            page.route("**/api/v1/session", lambda r: r.fulfill(json={
                "authenticated": True, "csrf_token": "fixture", "desktop_session": True, "setup_required": False}))
            name = "FRP-Pilot-windows-x64.exe"
            prefix = "https://github.com/Xinghe-0203/FrpPilot/releases/download/v9.2.0/"
            ticket = {"name": name, "sha256": "a"*64, "size": 1234, "expires_in_seconds": 90, "ticket":"b"*43}
            page.route("**/api/v1/app-update", lambda r: r.fulfill(json={
                "current_version":"1.0.7", "latest_version":"9.2.1", "compatible_version":"9.2.0",
                "update_available":True, "status":"available", "published_at":None,
                "asset":{"name":name, "size":1234, "url":prefix+name, "sha256":"a"*64, "checksums_url":prefix+"SHA256SUMS"}}))
            pending = []
            def prepare(route):
                assert route.request.post_data_json == {"version": "9.2.0"}
                pending.append(route)
                if len(pending) > 1:
                    route.fulfill(json={**ticket,"sha256":"f"*64} if len(pending)==2 else ticket)
            page.route("**/api/v1/app-update/prepare", prepare)
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            page.get_by_role("button", name="设置 / 关于").click()
            page.get_by_role("tab", name="备份与更新").click()
            page.get_by_role("button", name="检查软件更新").click()
            install = page.get_by_role("button", name="立即下载并安装")
            install.click()
            expect(install).to_be_disabled()
            page.get_by_role("button", name="取消本次更新").click()
            expect(install).to_be_enabled()
            pending[0].fulfill(json=ticket)
            install.click()
            expect(page.get_by_text("下载校验回执",exact=False)).to_be_visible()
            assert page.evaluate("calls.length") == 0
            page.get_by_role("button", name="仅下载安装包").click()
            expect(page.get_by_role("link", name="保存已校验安装包")).to_be_visible()
            assert page.evaluate("calls.length") == 0
            install.click()
            expect(page.get_by_text("已取消 Windows 安装授权", exact=True)).to_be_visible()
            expect(install).to_be_enabled()
            install.click()
            expect(page.get_by_role("button", name="安装程序已启动")).to_be_disabled()
            assert page.evaluate("calls") == [{"ticket":"b"*43,"version":"9.2.0"}]*2
            print("PASS Windows handoff, explicit install, cancel, digest mismatch, save only, UAC cancellation and retry")
            browser.close()
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
