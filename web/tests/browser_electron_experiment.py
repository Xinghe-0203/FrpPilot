"""Render Electron-specific disclosures from the shared React build.
This browser contract test does not claim an Electron or Windows native run.
"""
import os
import threading
from playwright.sync_api import sync_playwright, expect
import browser_fixture as fixture


def main():
    fixture.authenticated = True
    server = fixture.ThreadingHTTPServer(("127.0.0.1", 0), fixture.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.getenv("CHROMIUM", "/usr/bin/chromium"), args=["--no-sandbox"])
            for desktop, marker in [(True, True), (True, False), (False, True)]:
                fixture.desktop_mode = desktop
                ua = "Mozilla/5.0 (Renderer contract)" + (" FrpPilotElectron/1" if marker else "")
                page = browser.new_page(user_agent=ua)
                page.goto(f"http://127.0.0.1:{server.server_port}/")
                expect(page.get_by_role("heading", name="连接总览")).to_be_visible()
                page.get_by_role("button", name="设置 / 关于").click()
                if desktop and marker:
                    expect(page.get_by_text("此 Electron 实验版使用独立数据目录", exact=False)).to_be_visible()
                else:
                    expect(page.get_by_text("此 Electron 实验版使用独立数据目录", exact=False)).to_have_count(0)
                page.get_by_role("tab", name="备份与更新").click()
                check = page.get_by_role("button", name="检查软件更新")
                if desktop and marker:
                    expect(check).to_have_count(0)
                    expect(page.get_by_role("link", name="查看正式版发行说明")).to_have_attribute(
                        "href", "https://github.com/Xinghe-0203/FrpPilot/releases")
                else:
                    expect(check).to_be_visible()
                page.get_by_role("tab", name="关于", exact=True).click()
                expect(page.get_by_text("Electron · React · TypeScript · Lucide", exact=True)).to_have_count(
                    1 if desktop and marker else 0)
                page.close()
            browser.close()
    finally:
        server.shutdown()
    print("PASS Electron experiment disclosures, Tauri update preservation, ordinary Web fallback")


if __name__ == "__main__":
    main()
