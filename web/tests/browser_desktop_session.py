"""UI contract regression: desktop reattach is explicit; Web login unchanged.
The native reconnect navigation is mocked here, never an authentication proof.
"""
import os, threading
from playwright.sync_api import sync_playwright, expect
import browser_fixture as fixture

def main():
    fixture.desktop_mode=True
    fixture.authenticated=False
    server=fixture.ThreadingHTTPServer(("127.0.0.1",0),fixture.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    url=f"http://127.0.0.1:{server.server_port}/"
    try:
        with sync_playwright() as p:
            browser=p.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"])
            page=browser.new_page(viewport={"width":1280,"height":800})
            errors=[]
            page.on("pageerror",lambda e: errors.append(str(e)))
            reconnect=[]
            def native(route):
                reconnect.append(route.request.url)
                fixture.authenticated=True
                route.fulfill(status=302,headers={"Location":url},body="")
            page.route("**/__native/reconnect",native)
            # If service mode cannot be read, report the failure and make
            # retry explicit instead of displaying the wrong password form.
            page.route("**/api/v1/health",lambda route:route.fulfill(status=503,json={"error":"fixture health unavailable"}))
            page.goto(url)
            expect(page.get_by_role("alert")).to_contain_text("无法识别管理服务")
            expect(page.get_by_label("管理员密码")).to_have_count(0)
            page.unroute("**/api/v1/health")
            page.get_by_role("button",name="重试连接").click()
            expect(page.get_by_role("heading",name="重新连接本机服务")).to_be_visible()
            expect(page.get_by_label("管理员密码")).to_have_count(0)
            assert not reconnect
            page.get_by_role("link",name="重新连接本机服务").click()
            expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
            assert len(reconnect)==1
            page.get_by_role("button",name="锁定界面").click()
            expect(page.get_by_role("heading",name="重新连接本机服务")).to_be_visible()
            expect(page.get_by_label("管理员密码")).to_have_count(0)
            page.wait_for_timeout(500)
            assert len(reconnect)==1,"explicit lock cannot auto-reconnect"
            page.get_by_role("link",name="重新连接本机服务").click()
            expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
            assert len(reconnect)==2

            # Independent Linux Web entry retains the password challenge and
            # does not expose a native reconnect control.
            fixture.desktop_mode=False
            fixture.authenticated=False
            web=browser.new_page()
            web.goto(url)
            expect(web.get_by_role("heading",name="登录管理中心")).to_be_visible()
            expect(web.get_by_role("link",name="重新连接本机服务")).to_have_count(0)
            web.get_by_label("管理员密码").fill("fixture-password")
            web.get_by_role("button",name="登录",exact=True).click()
            expect(web.get_by_role("heading",name="连接总览")).to_be_visible()
            expect(web.get_by_role("button",name="退出登录")).to_be_visible()
            assert not errors,errors
            browser.close()
    finally: server.shutdown()
    print("PASS explicit desktop reconnect UX and separate Web login")
if __name__=="__main__": main()
