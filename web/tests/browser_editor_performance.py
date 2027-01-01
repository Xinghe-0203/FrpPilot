"""Compiled React editor large synthetic config interaction; loopback fixtures only."""
import os
import sys
import statistics
import threading
import tomllib
from pathlib import Path
from playwright.sync_api import sync_playwright, expect
sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser_fixture as fixture

def main():
    if os.getenv("EDITOR_DIST"):
        fixture.ROOT = Path(os.environ["EDITOR_DIST"]).resolve()
    fixture.desktop_mode=True
    fixture.profiles.clear()
    server=fixture.ThreadingHTTPServer(("127.0.0.1",0),fixture.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    errors=[]
    try:
        with sync_playwright() as p:
            browser=p.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"), args=["--no-sandbox"])
            page=browser.new_page(viewport={"width":1280,"height":800})
            page.on("pageerror",lambda e:errors.append(str(e)))
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            expect(page.get_by_text("服务已连接",exact=True)).to_be_visible()
            page.get_by_role("button",name="新建连接").first.click()
            dialog=page.get_by_role("dialog",name="连接配置")
            dialog.get_by_label("配置名称").fill("perf-structured-fixture")
            dialog.get_by_role("button",name="原始 TOML").click()
            raw=dialog.get_by_label("原始 frpc.toml")
            config='serverAddr="127.0.0.1"\nserverPort=7000\n[auth]\nmethod="token"\ntoken="fixture"\n'+''.join(
                f'[[proxies]]\nname="fixture-{i}"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort=8080\nremotePort={10000+i}\n[proxies.metadatas]\ncustom="{"x"*250}"\n'
                for i in range(512))
            assert 180*1024<len(config.encode())<256*1024,len(config.encode())
            raw.evaluate("""(el,text)=>{Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(el,text);el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertFromPaste',data:text}));}""",config)
            dialog.get_by_role("button",name="结构化编辑").click()
            server_addr=dialog.get_by_label("服务器地址")
            proxy_addr=dialog.get_by_label("本地地址").first
            def edits(input_,value):
                input_.focus()
                timings=[];handler=[]
                for i in range(20):
                    duration=input_.evaluate("""async (el,value)=>{
                        const start=performance.now();
                        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,value);
                        el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertText',data:value}));
                        const dispatch=performance.now()-start;
                        // Two frames include React's committed controlled-input rerender.
                        await new Promise(requestAnimationFrame);
                        await new Promise(requestAnimationFrame);
                        if(el!==document.activeElement||el.value!==value)throw Error('focus/value lost');
                        return [dispatch,performance.now()-start];
                    }""",f"{value}{i}")
                    handler.append(duration[0]);timings.append(duration[1])
                return handler,timings
            for label, inp, value in (("server",server_addr,"example-"),("proxy",proxy_addr,"127.0.0.")):
                handler,times=edits(inp,value)
                print(f"{label}: dispatch median={statistics.median(handler):.2f}ms p95={sorted(handler)[18]:.2f}ms; 2-frame median={statistics.median(times):.2f}ms p95={sorted(times)[18]:.2f}ms")
            # Toggle twice preserves edits and unknown metadata; serialize once at mode switch.
            dialog.get_by_role("button",name="原始 TOML").click()
            parsed=tomllib.loads(raw.input_value())
            assert parsed["serverAddr"]=="example-19" and parsed["proxies"][0]["localIP"]=="127.0.0.19"
            assert len(parsed["proxies"])==512 and parsed["proxies"][-1]["metadatas"]["custom"]=="x"*250
            dialog.get_by_role("button",name="结构化编辑").click()
            # New structured change must be serialized when saving, not only at mode switch.
            server_addr.fill("save-fixture")
            dialog.get_by_role("button",name="保存配置").click()
            expect(dialog).to_be_hidden()
            stored=tomllib.loads(fixture.profiles[0]["config_toml"])
            assert stored["serverAddr"]=="save-fixture" and stored["proxies"][0]["localIP"]=="127.0.0.19"
            assert stored["proxies"][-1]["metadatas"]["custom"]=="x"*250
            # Large redacted preview remains entirely readable with bounded DOM.
            redacted=config.replace('token="fixture"','token="<redacted>"')
            page.route("**/api/v1/profiles/*/config-preview",lambda route:route.fulfill(json={"config_toml":redacted,"redacted":True}))
            page.get_by_role("button",name="配置文件",exact=True).click()
            preview=page.get_by_role("region",name="脱敏配置预览")
            expect(preview).to_contain_text("fixture-511")
            descendants=preview.locator("*").count()
            if not os.getenv("EDITOR_DIST"):
                assert descendants<=3,descendants
                assert preview.locator("pre").text_content()==redacted
            print(f"preview descendants: {descendants}")
            assert not errors,errors
            print(f"PASS structured edits and raw roundtrip: {len(config.encode())} bytes, 512 proxies")
            browser.close()
    finally:server.shutdown()
if __name__=="__main__": main()
