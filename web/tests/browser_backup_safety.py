"""Real compiled renderer against a local fixture, never modifies user data."""
import json
import os
import threading
from playwright.sync_api import expect,sync_playwright
import browser_fixture as f


def item(name):
    return {"name":name,"version":"0.72.1","enabled":True,"auto_start":True,
            "config_toml":'serverAddr="127.0.0.1"'}


def content(name):
    return {"schema_version":1,"redacted":False,"profiles":[item(name)]}


def main():
    f.desktop_mode=True
    server=f.ThreadingHTTPServer(("127.0.0.1",0),f.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser=pw.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"])
            page=browser.new_page(user_agent="TestRenderer FrpPilotElectron/1")
            page.add_init_script("""(() => {
                const normal=File.prototype.text;
                window.delayedBackupReads={};
                File.prototype.text=function(){
                    if(this.name.startsWith("held-")){
                        const f=this;
                        return new Promise(resolve=>{window.delayedBackupReads[f.name]=()=>normal.call(f).then(resolve)});
                    }
                    return normal.call(this);
                };
            })()""")
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            page.get_by_role("button",name="设置 / 关于").click()
            panel=lambda name: page.get_by_role("tab",name=name,exact=True).click()
            panel("备份与更新")
            source=page.get_by_label("选择 JSON 备份")
            dry=page.get_by_role("button",name="检查 / 预演")
            actual=page.get_by_role("button",name="确认导入")
            def choose(fname,obj):
                source.set_input_files({"name":fname,"mimeType":"application/json","buffer":json.dumps(obj).encode()})
            def held(name,config):
                choose(name,config)
                page.wait_for_function("n=>n in window.delayedBackupReads",arg=name)
            def release(name):
                page.evaluate("n=>window.delayedBackupReads[n]()",name)
                page.wait_for_timeout(100)
            def plan(name):
                expect(dry).to_be_enabled()
                dry.click()
                expect(page.get_by_text("新增："+name,exact=True)).to_be_visible()
                expect(actual).to_be_enabled()
            held("held-old.json",content("Obsolete secret"))
            expect(dry).to_be_disabled()
            expect(actual).to_be_disabled()
            choose("new.json",content("Latest verified configuration"))
            plan("Latest verified configuration")
            release("held-old.json")
            expect(page.get_by_text("新增：Latest verified configuration",exact=True)).to_be_visible()
            expect(page.get_by_text("新增：Obsolete secret",exact=True)).to_have_count(0)
            sent=[]
            mode="normal"
            def intercept(route):
                payload=route.request.post_data_json
                sent.append(payload)
                if mode=="reject-preview":
                    route.fulfill(status=503,json={"error":"fixture cannot preview"})
                elif mode=="malformed-commit" and not payload["dry_run"]:
                    # Simulate a mutation which did commit but had an invalid
                    # successful reply. Do not issue it twice.
                    f.profiles.append({**payload["backup"]["profiles"][0],"id":"committed","enabled":False,"auto_start":False})
                    route.fulfill(status=200,json={"dry_run":True,"imported":[],"skipped":[],"warnings":[]})
                else:route.continue_()
            page.route("**/api/v1/backup/import",intercept)
            page.once("dialog",lambda d:d.accept())
            actual.click()
            expect(page.get_by_text("导入完成：新增 1，跳过 0。")).to_be_visible()
            assert sent[-1]["backup"]["profiles"][0]["name"]=="Latest verified configuration"
            assert all(not x["enabled"] and not x["auto_start"] for x in f.profiles)

            held("held-hidden.json",content("No retention"))
            panel("常规")
            panel("备份与更新")
            release("held-hidden.json")
            expect(dry).to_be_disabled()
            expect(actual).to_be_disabled()
            held("held-cancel.json",content("No resurrection"))
            page.get_by_role("button",name="取消读取备份").click()
            release("held-cancel.json")
            expect(dry).to_be_disabled()
            expect(actual).to_be_disabled()
            source.set_input_files({"name":"bad.json","mimeType":"application/json","buffer":b'super-secret-private-content='})
            expect(page.get_by_text("不是有效的 JSON 备份文件")).to_be_visible()
            assert "super-secret-private-content" not in page.locator("body").inner_text()

            choose("retry.json",content("Preview can retry"))
            expect(dry).to_be_enabled()
            mode="reject-preview";dry.click()
            expect(page.get_by_text("预演失败",exact=False)).to_be_visible()
            mode="normal";plan("Preview can retry")
            page.get_by_label("重复名称处理").select_option("rename")
            expect(actual).to_be_disabled()
            plan("Preview can retry")

            mode="malformed-commit"
            page.once("dialog",lambda d:d.accept());actual.click()
            expect(page.get_by_text("本次操作结果未知",exact=False)).to_be_visible()
            plan("Preview can retry")
            page.once("dialog",lambda d:d.accept());actual.click()
            expect(page.get_by_text("本次操作结果未知",exact=False)).to_be_visible()
            assert sum(not row["dry_run"] for row in sent)==2,"ambiguous mutation was re-submitted"
            browser.close()
    finally:
        server.shutdown();server.server_close()
    print("PASS latest backup read wins, hidden/cancelled draft discarded, no parse secret, preview tied to selection, dry-run retry and ambiguous commit blocking")


if __name__=="__main__":
    main()
