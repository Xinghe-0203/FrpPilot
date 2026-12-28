"""Render current embedded Linux startup settings with a disposable test bridge.

No OS registration, elevation, real proxy or system task is invoked. Windows
switch/removal confirmation is covered by browser_desktop_session.py.
"""
import json
import os
from pathlib import Path
import sys
import threading

sys.path.insert(0, str(Path(__file__).resolve().parent))
from playwright.sync_api import sync_playwright, expect
import browser_fixture as fixture
from browser_desktop import FixtureServer


def main():
    fixture.desktop_mode = True
    fixture.authenticated = True
    server = FixtureServer(("127.0.0.1", 0), fixture.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.getenv("CHROMIUM", "/usr/bin/chromium"), args=["--no-sandbox"])
            page = browser.new_page(viewport={"width": 1280, "height": 820})
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.route("**/api/v1/session", lambda route: route.fulfill(status=200, content_type="application/json", body=json.dumps({
                "authenticated": True, "csrf_token": "fixture-token", "setup_required": False, "desktop_session": True,
            })))
            page.add_init_script("""(() => {
              const state={platform:'linux',login:{supported:true,enabled:false},boot:{supported:false,enabled:false,registered:false,running:false,state:'unsupported',requiresElevation:false},busy:false};
              window.__FRP_PILOT_DESKTOP__={platform:'linux',customTitlebar:false,request:async(action,payload)=>{
                if(action==='set-login-startup')state.login.enabled=payload.enabled;
                if(action!=='get-startup'&&action!=='set-login-startup')throw new Error('Unexpected Linux startup action');
                return structuredClone(state);
              }};
            })();""")
            page.goto(f"http://127.0.0.1:{server.server_port}/apps/pilot/")
            expect(page.get_by_role("heading", name="连接总览")).to_be_visible()
            page.get_by_role("button", name="设置 / 关于", exact=True).click()
            expect(page.get_by_role("heading", name="启动与后台运行", exact=True)).to_be_visible()
            expect(page.locator(".desktop-titlebar")).to_have_count(0)
            expect(page.get_by_role("heading", name="系统后台服务", exact=True)).to_be_visible()
            expect(page.get_by_text("Linux 桌面使用登录自启", exact=False)).to_be_visible()
            expect(page.get_by_role("button", name="启用开机自启", exact=True)).to_have_count(0)
            expect(page.get_by_role("button", name="授权并启用开机自启", exact=True)).to_have_count(0)
            page.get_by_role("button", name="启用登录自启", exact=True).click()
            expect(page.get_by_role("button", name="关闭登录自启", exact=True)).to_be_visible()
            page.get_by_role("button", name="关闭登录自启", exact=True).click()
            expect(page.get_by_role("button", name="启用登录自启", exact=True)).to_be_visible()
            for width in (380, 320):
                page.set_viewport_size({"width": width, "height": 760})
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), f"Startup settings overflow at {width}px"
            page.emulate_media(color_scheme="dark")
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
            assert len(page.context.pages) == 1, "Embedded settings must not open another window"
            assert not errors, errors
            browser.close()
            print("PASS embedded Linux login startup switches, native frame preservation, platform-specific service guidance, reverse-proxy base path, dark mode and 320px layout; no actual OS registration")
    finally:
        server.shutdown()


if __name__ == "__main__":
    main()
