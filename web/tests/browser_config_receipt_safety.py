"""Compiled browser proof that a corrupt successful receipt cannot lose a draft."""
import os
import threading
from playwright.sync_api import expect,sync_playwright
import browser_fixture as f

def main():
    f.desktop_mode=True
    row=dict(id="profile-1",name="Receipt fixture",enabled=False,auto_start=False,
             version="0.72.1",server_addr="127.0.0.1",server_port=7000,
             proxy_types=[],proxy_count=0,config_toml='serverAddr="127.0.0.1"\nserverPort=7000')
    f.bump(row);f.profiles.append(row)
    server=f.ThreadingHTTPServer(("127.0.0.1",0),f.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as p:
            browser=p.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"])
            page=browser.new_page()
            patched=[];created=[]
            def patch(route):
                if route.request.method!="PATCH":return route.continue_()
                patched.append(route.request.post_data_json)
                # Empty HTTP 200 JSON is not evidence of a successful save.
                route.fulfill(status=200,json={})
            def create(route):
                if route.request.method!="POST":return route.continue_()
                created.append(route.request.post_data_json)
                route.fulfill(status=200,json={})
            page.route("**/api/v1/profiles/profile-1",patch)
            page.route("**/api/v1/profiles",create)
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            page.get_by_role("button",name="配置文件").click()
            page.once("dialog",lambda d:d.accept())
            page.get_by_role("button",name="查看 / 编辑完整 TOML").click()
            editor=page.get_by_label("完整 frpc.toml")
            draft=editor.input_value()+"\n# user-edited-draft"
            editor.fill(draft)
            save=page.get_by_role("button",name="保存配置",exact=True)
            page.once("dialog",lambda d:d.accept());save.click()
            expect(page.get_by_text("操作响应异常，结果未知",exact=False)).to_be_visible()
            expect(editor).to_have_value(draft)
            page.once("dialog",lambda d:d.accept());save.click()
            expect(page.get_by_text("上一次操作结果未知",exact=False)).to_be_visible()
            expect(editor).to_have_value(draft)
            assert len(patched)==1 and row["config_toml"]!=draft
            page.once("dialog",lambda d:d.accept())
            page.get_by_role("button",name="总览",exact=True).click()
            page.get_by_role("button",name="新建连接").first.click()
            dialog=page.get_by_role("dialog",name="连接配置")
            name=dialog.get_by_label("配置名称")
            name.fill("New unsaved configuration")
            submit=dialog.get_by_role("button",name="保存配置",exact=True)
            submit.click()
            expect(dialog.get_by_text("操作响应异常，结果未知",exact=False)).to_be_visible()
            expect(name).to_have_value("New unsaved configuration")
            submit.click()
            expect(dialog.get_by_text("上一次操作结果未知",exact=False)).to_be_visible()
            assert len(created)==1 and len(f.profiles)==1
            browser.close()
    finally:
        server.shutdown();server.server_close()
    print("PASS malformed PATCH/create success receipts preserve exact private drafts and block duplicate writes")

if __name__=="__main__":
    main()
