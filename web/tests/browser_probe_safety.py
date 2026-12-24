"""Deterministic frontend probe cancellation/retry and stale endpoint regression."""
import os, threading
from playwright.sync_api import sync_playwright, expect
import browser_fixture as f

def main():
    f.desktop_mode=True
    cfg={"id":"qa-probe","name":"QA probe profile","version":"0.72.1","enabled":True,"auto_start":False,
         "server_addr":"127.0.0.1","server_port":23456,"protocol":"tcp","proxy_count":1,"proxy_types":["tcp"],"config_toml":'serverAddr="127.0.0.1"'}
    f.bump(cfg);f.profiles[:]=[cfg]
    s=f.ThreadingHTTPServer(("127.0.0.1",0),f.Handler)
    threading.Thread(target=s.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as p:
            b=p.chromium.launch(executable_path=os.environ["CHROMIUM"],args=["--no-sandbox"])
            page=b.new_page()
            page.goto(f"http://127.0.0.1:{s.server_port}/")
            page.get_by_role("button",name="代理管理",exact=True).click()
            expect(page.get_by_text("fixture-proxy",exact=True)).to_be_visible()
            seen=[];held=[];wait=True
            def route(r):
                nonlocal wait
                seen.append(r.request.post_data_json)
                if wait:held.append(r)
                else:r.fulfill(status=200,json={"ok":True,"latency_ms":7,"error":None})
            page.route("**/api/v1/profiles/qa-probe/probe",route)
            page.get_by_role("button",name="全部 TCP 检测").click()
            expect(page.get_by_role("button",name="取消检测")).to_be_visible()
            for _ in range(25):
                if held:break
                page.wait_for_timeout(40)
            assert held,"probe request not issued"
            page.get_by_role("button",name="取消检测").click()
            expect(page.get_by_role("button",name="全部 TCP 检测")).to_be_enabled()
            wait=False
            page.get_by_role("button",name="检测 TCP",exact=True).click()
            page.wait_for_timeout(500)
            if len(seen)!=2:
                assert False,"cancelled read-only probe blocked retry: "+page.locator("[aria-label='代理配置管理']").inner_text()[-450:]
            expect(page.get_by_text("握手成功 · 7 ms",exact=True)).to_be_visible()
            for r in held:
                try:r.abort()
                except Exception:pass
            held.clear()
            # Completed server probe must disappear if the same profile ID
            # points to a newer saved endpoint; an in-flight probe from the
            # old endpoint must not publish a late success.
            page.get_by_role("button",name="连接与隧道").click()
            page.get_by_role("button",name="检测服务器 TCP").click()
            expect(page.get_by_text("TCP 握手成功",exact=True)).to_be_visible()
            cfg["server_port"]=23457;f.bump(cfg)
            page.get_by_role("button",name="刷新状态").click()
            expect(page.get_by_text("127.0.0.1:23457",exact=True).first).to_be_visible()
            expect(page.get_by_text("TCP 握手成功",exact=True)).to_have_count(0,timeout=1200)
            wait=True
            page.get_by_role("button",name="检测服务器 TCP").click()
            for _ in range(25):
                if held:break
                page.wait_for_timeout(40)
            assert held
            cfg["server_port"]=23458;f.bump(cfg)
            page.get_by_role("button",name="刷新状态").click()
            expect(page.get_by_text("127.0.0.1:23458",exact=True).first).to_be_visible()
            try:held[0].fulfill(status=200,json={"ok":True,"latency_ms":9,"error":None})
            except Exception:pass
            expect(page.get_by_text("TCP 握手成功",exact=True)).to_have_count(0,timeout=1200)
            wait=False
            expect(page.get_by_role("button",name="检测服务器 TCP")).to_be_enabled()
            page.get_by_role("button",name="检测服务器 TCP").click()
            expect(page.get_by_text("TCP 握手成功",exact=True)).to_be_visible()
            b.close()
    finally:s.shutdown();s.server_close()
    print("PASS cancelled probe retry, completed stale probe invalidation and in-flight stale response suppression")
if __name__=="__main__":main()
