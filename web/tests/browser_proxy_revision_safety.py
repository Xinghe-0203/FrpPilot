"""A same-ID profile revision must invalidate proxy list and probe observations."""
import os, threading
from playwright.sync_api import sync_playwright, expect
import browser_fixture as f

def main():
    f.desktop_mode=True
    cfg={"id":"qa-proxy","name":"QA proxy revision","version":"0.72.1","enabled":True,"auto_start":False,"server_addr":"127.0.0.1","server_port":23456,"protocol":"tcp","proxy_count":1,"proxy_types":["tcp"],"config_toml":'serverAddr="127.0.0.1"'}
    f.bump(cfg);f.profiles[:]=[cfg]
    remote=10090;enabled=True;probe_held=[];hold_probe=False;batch_held=[];hold_batch=False;proxy_reads=[];hold_list=False;list_held=[]
    s=f.ThreadingHTTPServer(("127.0.0.1",0),f.Handler)
    threading.Thread(target=s.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as p:
            b=p.chromium.launch(executable_path=os.environ["CHROMIUM"],args=["--no-sandbox"])
            page=b.new_page()
            def proxy_row():
                return {"name":"fixture-proxy","type":"tcp","enabled":enabled,"local_ip":"127.0.0.1","local_port":9090,"remote_port":remote}
            def proxies(r):
                proxy_reads.append(cfg["revision"])
                body={"proxies":[proxy_row()],"revision":cfg["revision"]}
                if hold_list:list_held.append((r,body))
                else:r.fulfill(status=200,json=body)
            def probe(r):
                if hold_probe:probe_held.append(r)
                else:r.fulfill(status=200,json={"ok":True,"latency_ms":7,"error":None})
            def batch(r):
                if hold_batch:batch_held.append(r)
                else:r.abort()
            page.route("**/api/v1/profiles/qa-proxy/proxies",proxies)
            page.route("**/api/v1/profiles/qa-proxy/probe",probe)
            page.route("**/api/v1/profiles/qa-proxy/proxies/batch",batch)
            page.goto(f"http://127.0.0.1:{s.server_port}/")
            page.get_by_role("button",name="代理管理",exact=True).click()
            table=page.locator("[aria-label='代理配置管理']")
            expect(table.get_by_text("10090",exact=True)).to_be_visible()
            table.get_by_role("button",name="检测 TCP",exact=True).click()
            expect(table.get_by_text("握手成功 · 7 ms",exact=True)).to_be_visible()
            remote=10091;f.bump(cfg)
            page.get_by_role("button",name="刷新状态").click()
            expect(table.get_by_text("10091",exact=True)).to_be_visible(timeout=3500)
            expect(table.get_by_text("10090",exact=True)).to_have_count(0)
            expect(table.get_by_text("握手成功 · 7 ms",exact=True)).to_have_count(0)
            # A -> B -> A revision while B's list fetch is outstanding must
            # not leave a blank list or allow a late B snapshot to render.
            prior_revision=cfg["revision"];remote=10093;f.bump(cfg);hold_list=True
            page.get_by_role("button",name="刷新状态").click()
            for _ in range(30):
                if list_held:break
                page.wait_for_timeout(40)
            assert list_held
            remote=10091;cfg["revision"]=prior_revision;hold_list=False
            page.get_by_role("button",name="刷新状态").click()
            expect(table.get_by_text("10091",exact=True)).to_be_visible()
            try:list_held[0][0].fulfill(status=200,json=list_held[0][1])
            except Exception:pass
            expect(table.get_by_text("10093",exact=True)).to_have_count(0)
            # Late result for port 10091 must be cancelled/suppressed after a
            # subsequent revision with port 10092 becomes visible.
            hold_probe=True
            table.get_by_role("button",name="检测 TCP",exact=True).click()
            for _ in range(30):
                if probe_held:break
                page.wait_for_timeout(40)
            assert probe_held
            remote=10092;f.bump(cfg)
            page.get_by_role("button",name="刷新状态").click()
            expect(table.get_by_text("10092",exact=True)).to_be_visible()
            try:probe_held[0].fulfill(status=200,json={"ok":True,"latency_ms":99,"error":None})
            except Exception:pass
            expect(table.get_by_text("握手成功 · 99 ms",exact=True)).to_have_count(0)
            hold_probe=False
            expect(table.get_by_role("button",name="检测 TCP",exact=True)).to_be_enabled()
            table.get_by_role("button",name="检测 TCP",exact=True).click()
            expect(table.get_by_text("握手成功 · 7 ms",exact=True)).to_be_visible()
            # A pending mutation may cause the summary revision to update
            # before the POST resolves. It is not a read-only probe: do not
            # abort, reset busy state, or silently discard the confirmed result.
            hold_batch=True
            table.get_by_label("选择代理 fixture-proxy").check()
            table.get_by_role("button",name="批量禁用代理").click()
            for _ in range(30):
                if batch_held:break
                page.wait_for_timeout(40)
            assert batch_held
            enabled=False;f.bump(cfg)
            before=len(proxy_reads)
            # A real poll is independent of the mutation; force a synthetic
            # server summary refresh via the existing watchdog polling cycle.
            expect(table.get_by_role("button",name="批量禁用代理")).to_be_disabled()
            # Request remains outstanding during next summary poll.
            page.wait_for_timeout(4000)
            expect(table.get_by_role("button",name="批量禁用代理")).to_be_disabled()
            assert len(proxy_reads)==before,"summary change restarted the list fetch during pending mutation"
            batch_held[0].fulfill(status=200,json={"ok":True,"saved":True,"restarted":False,"proxies":[proxy_row()]})
            expect(table.get_by_text("代理配置已应用",exact=True)).to_be_visible()
            expect(table.get_by_text("配置已禁用",exact=True)).to_be_visible()
            # Even after parent refresh catches up to the mutation's returned
            # revision, final success feedback remains.
            page.wait_for_timeout(1000)
            expect(table.get_by_text("代理配置已应用",exact=True)).to_be_visible()
            b.close()
    finally:s.shutdown();s.server_close()
    print("PASS external same-ID proxy revision refresh, stale/late probe suppression, active mutation receipt preserved")
if __name__=="__main__":main()
