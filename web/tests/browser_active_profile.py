"""Loopback production-entry test. No real tunnel or customer data."""
import json, os, threading
import browser_fixture as f
from playwright.sync_api import sync_playwright, expect

def main():
    f.desktop_mode=False  # Real HTTP download; native file handoff is tested separately.
    for pid in ('alpha','bravo'):
        p=dict(id=pid,name='Fixture '+pid,enabled=True,auto_start=False,version='0.72.1',
               server_addr='127.0.0.1',server_port=7000,config_toml='serverPort=7000')
        f.bump(p);f.profiles.append(p)
    hold_reads=threading.Event()
    read_started=threading.Event()
    release=threading.Event()
    full_hold=threading.Event();full_started=threading.Event();full_release=threading.Event()
    class Handler(f.Handler):
        def route(self):
            if self.command=='GET' and self.path.endswith('/logs'):
                pid=self.path.split('/')[-2]
                if hold_reads.is_set():
                    read_started.set();release.wait(10)
                data=json.dumps([] if pid in f.cleared_logs else [
                    dict(timestamp=1700000000000,level='ERROR' if pid=='alpha' else 'INFO',message=pid+'-diagnostic')
                ]).encode()
                self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers()
                try:self.wfile.write(data)
                except (BrokenPipeError,ConnectionResetError):pass  # stale read was aborted
            else:
                if self.command=='GET' and self.path.endswith('/profiles/alpha') and full_hold.is_set():
                    full_started.set();full_release.wait(10)
                try:super().route()
                except (BrokenPipeError,ConnectionResetError):pass  # navigation aborted the read
    server=f.ThreadingHTTPServer(('127.0.0.1',0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser=pw.chromium.launch(executable_path=os.getenv('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox'])
            page=browser.new_page(viewport={'width':1200,'height':768})
            page.goto(f'http://127.0.0.1:{server.server_port}/')
            quick=page.get_by_label('快速定位配置')
            hero=page.get_by_role('region',name='当前连接')
            logbox=page.get_by_role('region',name='运行日志')
            quick.select_option('bravo');expect(hero).to_contain_text('Fixture bravo')
            page.get_by_role('button',name='运行日志',exact=True).click()
            local=page.get_by_role('combobox',name='客户端',exact=True)
            expect(local).to_have_value('bravo');expect(logbox).to_contain_text('bravo-diagnostic')
            local.select_option('alpha');expect(quick).to_have_value('alpha');expect(logbox).to_contain_text('alpha-diagnostic')
            page.get_by_role('button',name='总览',exact=True).click()
            expect(hero).to_contain_text('Fixture alpha')
            page.get_by_role('button',name='运行日志',exact=True).click()
            expect(logbox).to_contain_text('alpha-diagnostic')
            level=page.get_by_role('combobox',name='日志级别',exact=True)
            level.select_option('error')
            page.get_by_role('button',name='暂停轮询',exact=True).click()
            quick.select_option('bravo')
            expect(level).to_have_value('all')
            expect(page.get_by_role('button',name='暂停轮询',exact=True)).to_be_visible()
            expect(logbox).to_contain_text('bravo-diagnostic')
            quick.select_option('alpha')
            expect(logbox).to_contain_text('alpha-diagnostic')
            hold_reads.set();page.get_by_role('button',name='立即刷新',exact=True).click()
            assert read_started.wait(3),'did not inject in-flight read'
            quick.select_option('bravo')
            expect(local).to_have_value('bravo');expect(logbox).not_to_contain_text('alpha-diagnostic')
            expect(page.get_by_role('button',name='复制脱敏日志')).to_be_disabled()
            clear=page.get_by_role('button',name='清空日志');expect(clear).to_be_disabled()
            hold_reads.clear();release.set()
            expect(logbox).to_contain_text('bravo-diagnostic');expect(logbox).not_to_contain_text('alpha-diagnostic')
            page.once('dialog',lambda d:d.accept());clear.click()
            expect(logbox).to_contain_text('没有日志记录')
            assert f.cleared_logs=={'bravo'},f.cleared_logs
            # Read-only reveal must not hold navigation hostage or disclose a
            # late response in a different profile's editor.
            quick.select_option('alpha');page.get_by_role('button',name='配置文件',exact=True).click()
            reveal=page.get_by_role('button',name='查看 / 编辑完整 TOML')
            raw=page.get_by_label('完整 frpc.toml')
            full_hold.set();page.once('dialog',lambda d:d.accept());reveal.click()
            assert full_started.wait(3)
            page.get_by_role('button',name='总览',exact=True).click()
            expect(hero).to_be_visible(timeout=2000)
            full_hold.clear();full_release.set()
            page.get_by_role('button',name='配置文件',exact=True).click()
            expect(raw).to_have_count(0)
            page.once('dialog',lambda d:d.accept());reveal.click()
            draft='serverPort=7001\n# unsaved local draft'
            raw.fill(draft)
            f.profiles[:]=[p for p in f.profiles if p['id']!='alpha']
            page.get_by_role('button',name='刷新状态').click()
            expect(page.get_by_role('alert').filter(has_text='此配置已在别处删除')).to_be_visible()
            expect(raw).to_have_value(draft);expect(quick).to_have_value('alpha')
            expect(page.get_by_role('button',name='保存配置',exact=True)).to_be_disabled()
            page.once('dialog',lambda d:d.accept())
            with page.expect_download() as saved:
                page.get_by_role('button',name='导出完整配置').click()
            assert saved.value.path().read_text()==draft
            page.get_by_role('button',name='隐藏 / 放弃编辑').click()
            expect(quick).to_have_value('bravo');expect(raw).to_have_count(0)
            assert not any(method=='PATCH' and path.endswith('/bravo') for method,path in f.calls)
            browser.close()
        print('PASS current profile follows global and log selectors; aborted stale log snapshot and correct single clear target; held raw read navigates immediately; deleted profile draft can export/discard, not save')
    finally:release.set();full_release.set();server.shutdown()
if __name__=='__main__':main()
