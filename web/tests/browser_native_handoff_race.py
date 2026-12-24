"""Native route selection before delayed core catalog/health.
Browser contract only; actual native save is covered by electron_real_flow."""
import os
import threading
from playwright.sync_api import sync_playwright, expect
import browser_fixture as fixture

def main():
    fixture.authenticated=True
    server=fixture.ThreadingHTTPServer(("127.0.0.1",0),fixture.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser=pw.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"])
            # Hold the catalog, which also prevents the health *snapshot* from
            # committing. Initial service mode is allowed independently.
            for desktop,marker,hold_health in [(True,True,False),(True,False,False),(False,True,False),(True,True,True)]:
                fixture.desktop_mode=desktop
                page=browser.new_page(user_agent="FRP test"+(" FrpPilotElectron/1" if marker else ""))
                held=[]
                page.route("**/api/v1/versions/installed",lambda r:held.append(r))
                if hold_health:
                    page.route("**/api/v1/health",lambda r:held.append(r))
                page.add_init_script("""(() => {
                    // Only classify the intended attachment target: never
                    // print or retain the actual one-shot authorization.
                    const old=HTMLAnchorElement.prototype.click;
                    window.qaExportKinds=[];
                    HTMLAnchorElement.prototype.click=function(){
                        if(this.pathname.includes('/__native/download/exports/')){
                            window.qaExportKinds.push('native');return;
                        }
                        if(this.pathname.includes('/api/v1/exports/download/')){
                            window.qaExportKinds.push('web');return;
                        }
                        return old.call(this);
                    };
                })()""")
                page.goto(f"http://127.0.0.1:{server.server_port}/")
                expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
                if not hold_health:
                    expect(page.get_by_role("button",name="锁定界面" if desktop else "退出登录")).to_be_visible()
                # Auth is ready; catalog is still blocked, so this old
                # health-based-only UI signal must remain unavailable.
                expect(page.locator(".sidebar-shortcuts a[href*=startup]")).to_have_count(0)
                page.get_by_role("button",name="设置 / 关于").click()
                page.get_by_role("tab",name="备份与更新").click()
                page.get_by_role("button",name="脱敏模板").click()
                page.wait_for_function("window.qaExportKinds.length===1")
                assert page.evaluate("window.qaExportKinds[0]")==("native" if desktop else "web"),(desktop,marker,hold_health)
                if desktop and marker:
                    expect(page.get_by_text("Electron 实验版更新",exact=True)).to_be_visible()
                else:
                    expect(page.get_by_role("button",name="检查软件更新")).to_be_visible()
                for route in held:
                    route.abort()
                page.close()
            browser.close()
    finally:
        server.shutdown();server.server_close()
    print("PASS native backup route during held catalog and unknown mode; Tauri and actual Web preserved")

if __name__=="__main__": main()
