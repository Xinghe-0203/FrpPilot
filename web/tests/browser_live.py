"""Real API browser smoke. Use a disposable, isolated FRP Pilot server only.
Set PILOT_URL (including trailing slash), PILOT_PASSWORD; optionally CHROMIUM and SCREENSHOT_DIR.
Creates and removes a disposable profile, never starts it or contacts a real remote proxy.
"""
import os, time
from pathlib import Path
from playwright.sync_api import sync_playwright, expect

def main():
    url, password = os.environ['PILOT_URL'], os.environ['PILOT_PASSWORD']
    dest = Path(os.environ.get('SCREENSHOT_DIR','/tmp/frp-pilot-screenshots'))
    dest.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        browser=p.chromium.launch(executable_path=os.getenv('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox'])
        page=browser.new_page(viewport={'width':1440,'height':1000},device_scale_factor=1)
        errors=[]; page.on('pageerror',lambda e:errors.append(str(e)))
        page.goto(url)
        page.get_by_label('管理员密码').fill(password)
        page.get_by_role('button',name='登录',exact=True).click()
        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        expect(page.get_by_text('服务已连接',exact=True)).to_be_visible()
        name=f'本地测试连接 {int(time.time())}'
        page.get_by_role('button',name='新建连接').first.click()
        page.get_by_label('配置名称').fill(name)
        page.get_by_role('button',name='添加',exact=True).click()
        page.get_by_label('本地端口').fill('18080')
        page.get_by_label('远程端口').fill('18081')
        page.get_by_label('代理传输压缩').check()
        page.get_by_label('代理传输加密').check()
        page.screenshot(path=str(dest/'editor.png'),full_page=True)
        page.get_by_role('button',name='保存配置').click()
        expect(page.get_by_text('连接配置已保存')).to_be_visible()
        try:
            page.screenshot(path=str(dest/'overview.png'),full_page=True)
            page.get_by_role('button',name='连接与隧道').click()
            expect(page.get_by_role('heading',name=name)).to_be_visible()
            page.screenshot(path=str(dest/'connections.png'),full_page=True)
            page.get_by_role('button',name='编辑 / 切换版本').first.click()
            expect(page.get_by_label('代理传输压缩')).to_be_checked()
            expect(page.get_by_label('代理传输加密')).to_be_checked()
            page.get_by_role('button',name='取消',exact=True).click()
            page.get_by_role('button',name='FRP 版本').click()
            expect(page.get_by_role('heading',name='已安装版本')).to_be_visible()
            page.screenshot(path=str(dest/'versions.png'),full_page=True)
            page.get_by_role('button',name='设置 / 关于').click()
            page.get_by_role('button',name='夜间模式').click()
            page.get_by_role('button',name='总览',exact=True).click()
            page.screenshot(path=str(dest/'overview-dark.png'),full_page=True)
            assert not errors,errors
        finally:
            page.get_by_role('button',name='连接与隧道').click()
            row=page.locator('section.card').filter(has=page.get_by_role('heading',name=name,exact=True))
            row.get_by_role('button',name='删除',exact=True).click()
            page.get_by_role('button',name='确认操作',exact=True).click()
            expect(page.get_by_role('heading',name=name)).to_have_count(0)
        print('PASS: real login, profile create/read/delete and persisted options, theme, actual screenshot capture')
        browser.close()
if __name__=='__main__': main()
