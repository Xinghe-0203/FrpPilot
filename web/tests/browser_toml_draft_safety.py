"""Compiled desktop route: never silently drop an edited TOML on navigation or a late save."""
import os
import threading
from pathlib import Path

from playwright.sync_api import expect,sync_playwright
import browser_fixture as f


def main():
    if os.environ.get("EDITOR_DIST"):
        f.ROOT = Path(os.environ["EDITOR_DIST"]).resolve()
    f.desktop_mode = True
    for i in range(2):
        p=dict(id=f"profile-{i+1}",name=f"Draft fixture {i+1}",enabled=False,
               auto_start=False,server_addr="127.0.0.1",server_port=7000,
               version="0.72.1",auth_method="token",protocol="tcp",proxy_count=0,
               proxy_types=[],config_toml='serverAddr="127.0.0.1"\nserverPort=7000')
        f.bump(p)
        f.profiles.append(p)
    server = f.ThreadingHTTPServer(("127.0.0.1",0),f.Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser=pw.chromium.launch(executable_path=os.getenv("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox"])
            page=browser.new_page(viewport={"width":1280,"height":800})
            def btn(label):
                return page.get_by_role("button",name=label,exact=True)
            page.goto(f"http://127.0.0.1:{server.server_port}/")
            btn("配置文件").click()
            expect(btn("查看 / 编辑完整 TOML")).to_be_enabled()
            page.once("dialog",lambda d:d.accept())
            btn("查看 / 编辑完整 TOML").click()
            editor=page.get_by_label("完整 frpc.toml")
            value=editor.input_value()+"\n# draft 应保留"
            editor.fill(value)
            prompts=[]
            def reject_leave(d):
                prompts.append(d.message)
                d.dismiss()
            page.on("dialog",reject_leave)
            btn("运行日志").click()
            assert prompts,"navigation silently discarded an unsaved config"
            expect(editor).to_have_value(value)
            quick=page.locator("#quick-profile")
            quick.select_option("profile-2")
            assert len(prompts)==2,"profile switch did not guard the same draft"
            expect(quick).to_have_value("profile-1")
            expect(editor).to_have_value(value)
            page.remove_listener("dialog",reject_leave)
            f.hold_next_patch=True
            page.once("dialog",lambda d:d.accept())
            btn("保存配置").click()
            assert f.held_patch.wait(5),"save did not reach fixture"
            assert editor.is_visible() and not editor.is_editable(),"typing while save pending can silently lose new input"
            assert btn("刷新脱敏预览").is_disabled() and btn("隐藏 / 放弃编辑").is_disabled()
            # No concurrent mutation and no page change while submitted result is unknown.
            nav=btn("运行日志")
            if nav.is_enabled():
                nav.click()
            expect(editor).to_be_visible()
            f.release_patch.set()
            expect(editor).to_have_count(0)
            assert f.profiles[0]["config_toml"]==value
            assert sum(m=="PATCH" and p=="/profiles/profile-1" for m,p in f.calls)==1
            btn("运行日志").click()
            expect(page.get_by_role("region",name="运行日志")).to_be_visible()
            # Unlike an expired session, explicit lock can warn before
            # discarding the raw draft. Accept still clears plaintext.
            btn("配置文件").click()
            page.once("dialog",lambda d:d.accept())
            btn("查看 / 编辑完整 TOML").click()
            lock_draft=editor.input_value()+"\n# lock-draft-secret"
            editor.fill(lock_draft)
            page.once("dialog",lambda d:d.dismiss())
            btn("锁定界面").click()
            expect(editor).to_have_value(lock_draft)
            assert f.authenticated
            page.once("dialog",lambda d:d.accept())
            btn("锁定界面").click()
            expect(page.get_by_role("heading",name="重新连接本机服务")).to_be_visible()
            expect(editor).to_have_count(0)
            assert not f.authenticated and "lock-draft-secret" not in page.locator("body").inner_text()
            print("PASS: dirty navigation/profile/explicit lock guard, in-flight edit block, single confirmed save")
            browser.close()
    finally:
        f.release_patch.set()
        server.shutdown()
        server.server_close()


if __name__=="__main__":
    main()
