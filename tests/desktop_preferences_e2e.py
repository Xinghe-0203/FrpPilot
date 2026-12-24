"""Real authenticated Rust API + actual React UI restart persistence.
Use a disposable local data directory and separate Chromium context per launch.
Never uses existing configuration, credentials, or external servers.
"""
import argparse, contextlib, json, os, pathlib, queue, re, secrets, subprocess, tempfile, threading
from playwright.sync_api import sync_playwright, expect
ROUTE="/api/v1/desktop-preferences"
DEFAULT={"theme":"system","effects":"auto","metrics_interval_ms":10000}
UPDATED={"theme":"dark","effects":"full","metrics_interval_ms":30000}

@contextlib.contextmanager
def daemon(exe,root,desktop=True,prefs=True):
    token=secrets.token_hex(24)
    env={k:v for k,v in os.environ.items() if not k.upper().startswith("FRP_PILOT_")}
    args=["--bind","127.0.0.1:0","--no-auto-download","--data-dir",str(root)]
    pwd=secrets.token_urlsafe(24)
    if desktop:
        env["FRP_PILOT_DESKTOP_TOKEN"]=token; args.append("--desktop")
        if prefs: args.append("--desktop-ui-preferences")
    else: env["FRP_PILOT_PASSWORD"]=pwd
    child=subprocess.Popen([str(exe),*args],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True)
    lines=queue.Queue()
    def drain():
        for line in child.stdout:
            if line.startswith("FRP_PILOT_READY "):lines.put(line.strip())
        lines.put(None)
    threading.Thread(target=drain,daemon=True).start()
    try:
        m=re.fullmatch(r"FRP_PILOT_READY (http://127\.0\.0\.1:[1-9]\d*)/",lines.get(timeout=45) or "")
        assert m,"Rust manager not ready"
        yield m[1],token if desktop else pwd
    finally:
        if desktop:
            child.stdin.close()
            rc=child.wait(timeout=60)
            assert rc==0,f"desktop manager failed to drain on EOF: {rc}"
        else:
            child.terminate();child.wait(timeout=40)

def saved(page,origin):
    r=page.request.get(origin+ROUTE)
    assert r.ok,r.status
    return r.json()
def session_page(browser,origin,token,marker):
    ua="Mozilla/5.0 FRP-Test"+(" FrpPilotElectron/1" if marker else "")
    page=browser.new_page(user_agent=ua,viewport={"width":1280,"height":820})
    page.goto(origin+"/bootstrap?token="+token)
    expect(page.get_by_role("heading",name="连接总览")).to_be_visible(timeout=15000)
    return page
def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--pilot",type=pathlib.Path,required=True)
    ap.add_argument("--chromium",default=os.getenv("CHROMIUM","/usr/bin/chromium"))
    args=ap.parse_args()
    exe=args.pilot.resolve(strict=True)
    denied=subprocess.run([str(exe),"--desktop-ui-preferences"],capture_output=True,timeout=5)
    assert denied.returncode!=0 and b"--desktop" in denied.stderr
    with tempfile.TemporaryDirectory(prefix="electron-prefs-e2e-") as d,sync_playwright() as p:
        d=pathlib.Path(d);root=d/"experiment";other=d/"unrelated";other.mkdir()
        marker=other/"fixture";marker.write_bytes(b"keep")
        browser=p.chromium.launch(executable_path=args.chromium,args=["--no-sandbox"])
        with daemon(exe,root) as (origin,token):
            anon=browser.new_context()
            assert anon.request.get(origin+ROUTE).status==401
            assert anon.request.put(origin+ROUTE,data=UPDATED).status==401
            anon.close()
            page=session_page(browser,origin,token,True)
            expect(page.get_by_role("button",name="切换明暗主题")).to_be_enabled(timeout=15000)
            assert saved(page,origin)==DEFAULT
            csrf=page.request.get(origin+"/api/v1/session").json()["csrf_token"]
            headers={"Origin":origin,"X-CSRF-Token":csrf}
            assert page.request.put(origin+ROUTE,data=UPDATED).status==403
            assert page.request.put(origin+ROUTE,headers={**headers,"Origin":"http://127.0.0.1:1"},data=UPDATED).status==403
            assert page.request.put(origin+ROUTE,headers=headers,data={**UPDATED,"metrics_interval_ms":1}).status==400
            assert page.request.put(origin+ROUTE,headers=headers,data={**UPDATED,"token":"do-not-store"}).status in (400,422)
            assert page.request.put(origin+ROUTE,headers=headers,data={**UPDATED,"unknown":"x"*600}).status==413
            assert saved(page,origin)==DEFAULT
            page.get_by_role("button",name="设置 / 关于").click()
            page.get_by_role("button",name="夜间模式").click()
            expect(page.locator("html")).to_have_attribute("data-theme","dark")
            effect=page.get_by_label("视觉效果")
            expect(effect).to_be_enabled()
            effect.select_option("full")
            expect(effect).to_be_enabled()
            page.get_by_role("tab",name="监控",exact=True).click()
            sample=page.get_by_label("流量采样间隔",exact=False)
            expect(sample).to_be_enabled()
            sample.select_option("30000")
            expect(sample).to_have_value("30000");expect(sample).to_be_enabled()
            assert saved(page,origin)==UPDATED
            # The mutation actually commits, but the renderer loses its response.
            # It must reconcile visibly WITHOUT unlocking another ambiguous save.
            page.get_by_role("tab",name="常规",exact=True).click()
            intercepted=[]
            def lose_reply(route):
                if route.request.method=="PUT" and not intercepted:
                    response=route.fetch()
                    assert response.ok
                    intercepted.append(True)
                    route.abort()
                else:route.continue_()
            page.route("**"+ROUTE,lose_reply)
            page.get_by_role("button",name="日间模式").click()
            expect(page.get_by_text("保存结果不确定",exact=False)).to_be_visible()
            assert intercepted and saved(page,origin)["theme"]=="light"
            page.get_by_role("button",name="重新读取").click()
            expect(page.get_by_text("已重新读取当前设置",exact=False)).to_be_visible()
            expect(page.get_by_role("button",name="夜间模式")).to_be_disabled()
            expect(page.locator("html")).to_have_attribute("data-theme","light")
            page.unroute("**"+ROUTE)
            page.once("dialog",lambda dialog:dialog.accept())
            page.get_by_role("button",name="重新打开界面").click()
            expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
            page.get_by_role("button",name="设置 / 关于").click()
            expect(page.get_by_role("button",name="夜间模式")).to_be_enabled()
            page.get_by_role("button",name="夜间模式").click()
            expect(page.locator("html")).to_have_attribute("data-theme","dark")
            assert saved(page,origin)==UPDATED
            # A previously valid browser cookie/CSRF cannot read or write after logout.
            stale_cookie=next(x["value"] for x in page.context.cookies() if x["name"]=="frppilot_session")
            assert page.request.post(origin+"/api/v1/logout",headers=headers).ok
            stale=browser.new_context()
            stale_headers={**headers,"Cookie":"frppilot_session="+stale_cookie}
            assert stale.request.get(origin+ROUTE,headers=stale_headers).status==401
            assert stale.request.put(origin+ROUTE,headers=stale_headers,data=DEFAULT).status==401
            stale.close()
            page.close()
        assert json.loads((root/"desktop-ui-preferences.json").read_text())==UPDATED
        with daemon(exe,root) as (new_origin,token):
            # Fresh browser context/daemon startup, no cookies/localStorage carryover.
            page=session_page(browser,new_origin,token,True)
            expect(page.locator("html")).to_have_attribute("data-theme","dark",timeout=15000)
            page.get_by_role("button",name="设置 / 关于").click()
            expect(page.get_by_label("视觉效果")).to_have_value("full")
            page.get_by_role("tab",name="监控",exact=True).click()
            expect(page.get_by_label("流量采样间隔",exact=False)).to_have_value("30000")
            assert saved(page,new_origin)==UPDATED
            page.close()
        with daemon(exe,root,prefs=False) as (origin,token):
            # Non-Electron desktop keeps original browser-local behavior and
            # changing its browser preferences must not overwrite the file.
            page=session_page(browser,origin,token,False)
            page.get_by_role("button",name="设置 / 关于").click()
            page.get_by_role("button",name="日间模式").click()
            expect(page.locator("html")).to_have_attribute("data-theme","light")
            assert page.request.get(origin+ROUTE).status==404
            assert json.loads((root/"desktop-ui-preferences.json").read_text())==UPDATED
            page.close()
        with daemon(exe,d/"web",False) as (origin,password):
            web=browser.new_context()
            login=web.request.post(origin+"/api/v1/login",headers={"Origin":origin},data={"password":password})
            assert login.ok,login.status
            assert web.request.get(origin+ROUTE).status==404
            assert web.request.put(origin+ROUTE,headers={"Origin":origin,"X-CSRF-Token":login.json()["csrf_token"]},data=UPDATED).status==404
            web.close()
        browser.close()
        assert marker.read_bytes()==b"keep"
        assert not (d/"web"/"desktop-ui-preferences.json").exists()
        print("PASS typed authenticated CSRF-bound prefs, size/type rejection, actual React controls, fresh daemon/origin restored, non-Electron/Web unaffected")
if __name__=="__main__":main()
