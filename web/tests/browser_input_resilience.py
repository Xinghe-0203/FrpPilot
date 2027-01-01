"""Desktop UI stress regression: actual compiled app with local HTTP contract fixture.
No real FRP, GitHub, or credential data. Native WebView2 behavior is separately tested.
"""
import os
import sys
from pathlib import Path
import threading
import time
from playwright.sync_api import sync_playwright, expect
sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser_fixture as fixture

def main():
    fixture.desktop_mode = True
    server = fixture.ThreadingHTTPServer(('127.0.0.1', 0), fixture.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    failures=[]
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"), args=["--no-sandbox"])
        page = browser.new_page(viewport={"width":1280,"height":800})
        errors=[]
        page.on("pageerror", lambda e:errors.append(str(e)))
        page.goto(f"http://127.0.0.1:{server.server_port}/")
        expect(page.get_by_text("服务已连接", exact=True)).to_be_visible()
        # The compact menu contains navigation only. Leave it before opening an editor.
        page.set_viewport_size({"width": 690,"height":800})
        page.get_by_role("button",name="打开菜单").click()
        expect(page.locator('.sidebar-shortcuts, #quick-profile')).to_have_count(0)
        page.get_by_role("button",name="总览",exact=True).click()
        page.locator('[data-action="create-profile"]').click()
        compact_dialog=page.locator('[role="dialog"][aria-label="连接配置"]')
        expect(compact_dialog).to_be_visible()
        compact_name=compact_dialog.get_by_label("配置名称")
        compact_name.evaluate("(e)=>e.focus()")
        page.keyboard.insert_text("compact-中文")
        if compact_name.input_value()!="compact-中文":
            failures.append("mobile create mounted an inert/unfocusable editor")
            page.keyboard.press("Escape")
            # Reset the narrow menu without affecting ordinary desktop flow.
            page.reload()
            expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
        else:
            compact_dialog.get_by_role("button",name="取消",exact=True).click()
        page.set_viewport_size({"width":1280,"height":800})
        # Full effects by default, with an explicit reduced setting persisted.
        expect(page.locator("html")).to_have_attribute("data-effects","full")
        page.get_by_role("button",name="设置 / 关于").click()
        effects=page.get_by_label("视觉效果")
        effects.select_option("full")
        expect(page.locator("html")).to_have_attribute("data-effects","full")
        # Check computed styles of the compiled CSS, not source prefix strings.
        # The old minifier retained a live filter even in reduced mode.
        def no_live_blur():
            assert page.evaluate("""()=>Array.from(document.querySelectorAll('.sidebar,.control-dock,.settings-tabs,.modal-backdrop')).every(el=>getComputedStyle(el).backdropFilter==='none')""")
        no_live_blur()
        effects.select_option("reduced")
        expect(page.locator("html")).to_have_attribute("data-effects","reduced")
        no_live_blur()
        page.reload()
        expect(page.locator("html")).to_have_attribute("data-effects","reduced")
        expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
        # Continuous typing, native webview page mode and normal polls while editor open.
        page.get_by_role("button",name="新建连接").first.click()
        dialog=page.get_by_role("dialog",name="连接配置")
        no_live_blur()
        name=page.get_by_label("配置名称")
        name.fill("开始")
        name.focus()
        for i in range(24):
            page.keyboard.insert_text("测")
            page.wait_for_timeout(200)
            assert name.evaluate("(e)=>document.activeElement===e"),f"focus lost at iteration {i}"
        expect(name).to_have_value("开始"+"测"*24)
        print("PASS: desktop loopback mode continuous typing across process refresh")
        # Synthetic composing Escape models candidate close, not native IME selection.
        name.evaluate("""el=>{
           el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true,data:'测试'}));
           el.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',code:'Escape',isComposing:true,bubbles:true,cancelable:true}));
           el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:'测试'}));
        }""")
        if not dialog.is_visible():
            failures.append("composing Escape closed and discarded editor")
            page.get_by_role("button",name="新建连接").first.click()
        else:
            expect(name).to_have_value("开始"+"测"*24)
        name.fill("refresh-hang-fixture")
        # Hold a GET *after* successful POST; request must not leave the editor stuck.
        held=[]
        def stall(route):
            if fixture.profiles and route.request.method=="GET":
                held.append(route)
            else:
                route.continue_()
        page.route("**/api/v1/runtime",stall)
        page.get_by_role("button",name="保存配置",exact=True).click()
        page.wait_for_timeout(2200)
        assert fixture.profiles and fixture.profiles[0]["name"]=="refresh-hang-fixture","mutation did not reach backend"
        assert held,"refresh fault injection did not run"
        if dialog.is_visible():
            failures.append("successful save followed by hung background GET leaves editor open; cancel disabled="+str(dialog.get_by_role("button",name="取消",exact=True).is_disabled()))
        else:
            page.get_by_role("button",name="连接与隧道").click()
            expect(page.locator(".profile-item").filter(has_text="refresh-hang-fixture")).to_be_visible(timeout=2000)
        # Test releasing network recovers original state and close/reopen.
        for route in held[:]:
            try: route.continue_()
            except Exception: pass
        page.unroute("**/api/v1/runtime",stall)
        expect(dialog).to_be_hidden(timeout=8000)
        page.get_by_role("button",name="连接与隧道").click()
        page.get_by_role("button",name="总览",exact=True).click()
        page.get_by_role("button",name="新建连接").first.click()
        name.fill("reopen-中文-fixture")
        expect(name).to_have_value("reopen-中文-fixture")
        dialog.get_by_role("button",name="取消",exact=True).click()
        print("PASS: network recovery, navigation, close/reopen, no JS errors")
        # Edit a realistic 512-proxy synthetic configuration, near the supported
        # import bound, with updates racing ordinary process polling. No actual
        # FRP connection is started. Report timings, not hardware-specific SLA.
        page.get_by_role("button",name="新建连接").first.click()
        dialog.get_by_role("button",name="原始 TOML").click()
        raw=page.get_by_label("原始 frpc.toml")
        config='serverAddr = "127.0.0.1"\n'+''.join(
            f'[[proxies]]\nname="fixture-{i}"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort=8080\nremotePort={10000+i}\n'
            for i in range(512))
        config += ('# synthetic bounded comment '+('x'*90)+'\n')*1550
        assert 220*1024 < len(config.encode()) < 256*1024, len(config)
        start=time.monotonic()
        # Inject a single paste-sized DOM input event (Playwright fill sends
        # the giant value through keyboard transport and times out on this browser).
        raw.evaluate("""(el,text)=>{Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(el,text);el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertFromPaste',data:text}));}""", config)
        assert raw.evaluate("(el,length)=>el.value.length===length",len(config))
        fill_ms=(time.monotonic()-start)*1000
        raw.focus(); page.keyboard.press("Control+End")
        edit_ms=[]
        for suffix in ("# 字", "符", "编", "辑", "测", "试"):
            t=time.monotonic(); page.keyboard.insert_text(suffix); edit_ms.append((time.monotonic()-t)*1000)
            page.wait_for_timeout(700)
            assert raw.evaluate("(e)=>document.activeElement===e")
        assert raw.evaluate("(el,len)=>el.value.length===len+8&&el.value.endsWith('# 字符编辑测试')",len(config))
        dialog.get_by_role("button",name="取消",exact=True).click()
        print(f"PASS: {len(config)} byte TOML, 512 proxies, Unicode edits over polling; fill={fill_ms:.0f}ms input max={max(edit_ms):.0f}ms")
        # A slow accepted file import cannot overwrite a newer editor draft.
        page.evaluate("""()=>{
          const original=File.prototype.text;window.__restoreFileText=()=>{File.prototype.text=original};
          File.prototype.text=function(){return new Promise(resolve=>{window.__finishImport=()=>resolve('serverAddr="stale-import.example"')})}
        }""")
        page.get_by_role("button",name="新建连接").first.click()
        page.once("dialog",lambda d:d.accept())
        dialog.locator('input[type="file"]').set_input_files({"name":"slow.toml","mimeType":"text/plain","buffer":b"serverAddr='unused'"})
        expect(dialog.get_by_text("正在读取配置文件…")).to_be_visible()
        expect(dialog.get_by_label("配置名称")).to_be_disabled()
        expect(dialog.get_by_role("button",name="保存配置")).to_be_disabled()
        dialog.get_by_role("button",name="取消",exact=True).click()
        expect(dialog).to_be_hidden()
        page.get_by_role("button",name="新建连接").first.click()
        name.fill("new-draft")
        page.evaluate("()=>{window.__finishImport();window.__restoreFileText()}")
        expect(name).to_have_value("new-draft")
        expect(dialog.get_by_label("服务器地址")).to_be_visible()
        dialog.get_by_role("button",name="取消",exact=True).click()
        print("PASS delayed import cannot overwrite reopened editor")
        # Simulate a network loss on a mutation with no response. Product must
        # bound the waiting time and never silently submit the same action twice.
        page.clock.install()
        blocked_writes=[]
        def stall_write(route):
            if route.request.method=="POST": blocked_writes.append(route)
            else: route.continue_()
        page.route("**/api/v1/profiles",stall_write)
        page.get_by_role("button",name="新建连接").first.click()
        name.fill("timeout-unknown-fixture")
        dialog.get_by_role("button",name="保存配置",exact=True).click()
        page.wait_for_timeout(100)
        assert len(blocked_writes)==1, len(blocked_writes)
        page.clock.fast_forward(46_000)
        expect(dialog.get_by_text("结果未知",exact=False)).to_be_visible(timeout=2000)
        expect(dialog.get_by_role("button",name="取消",exact=True)).to_be_enabled()
        # Deliberate retry must still not send a duplicate request in this UI session.
        expect(name).to_have_value("timeout-unknown-fixture")
        dialog.get_by_role("button",name="保存配置",exact=True).click()
        page.wait_for_timeout(100)
        assert len(blocked_writes)==1, "duplicate unknown mutation sent"
        expect(dialog.get_by_text("上一次操作结果未知",exact=False)).to_be_visible()
        dialog.get_by_role("button",name="取消",exact=True).click()
        for route in blocked_writes:
            try: route.abort()
            except Exception: pass
        page.unroute("**/api/v1/profiles",stall_write)
        print("PASS: 45 second mutation timeout releases editor, preserves draft, prevents duplicate write")
        # A malformed successful response cannot be treated as a known success
        # or blindly retried. Reload deliberately resets the UI session guard.
        page.reload()
        expect(page.get_by_role("heading",name="连接总览")).to_be_visible()
        malformed=[]
        def bad_response(route):
            if route.request.method=="POST":
                malformed.append(route.request.url)
                route.fulfill(status=200,content_type="application/json",body="{malformed")
            else:route.continue_()
        page.route("**/api/v1/profiles", bad_response)
        page.get_by_role("button",name="新建连接").first.click()
        name.fill("malformed-success-fixture")
        dialog.get_by_role("button",name="保存配置",exact=True).click()
        expect(dialog.get_by_text("结果未知",exact=False)).to_be_visible()
        dialog.get_by_role("button",name="保存配置",exact=True).click()
        expect(dialog.get_by_text("上一次操作结果未知",exact=False)).to_be_visible()
        assert len(malformed)==1, malformed
        expect(name).to_have_value("malformed-success-fixture")
        dialog.get_by_role("button",name="取消",exact=True).click()
        assert not errors,errors
        print("PASS: malformed success response leaves draft and rejects duplicate mutation")
        browser.close()
    server.shutdown()
    assert not failures, failures
if __name__=="__main__":
    main()
