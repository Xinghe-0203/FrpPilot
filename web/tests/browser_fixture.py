"""Browser integration test against a TEST-ONLY contract fixture. Never ships or contacts network."""
import json, threading, time, os, tempfile
from pathlib import Path
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
from playwright.sync_api import sync_playwright, expect
ROOT = Path(__file__).resolve().parents[1] / "dist"
profiles, runtime, calls = [], {}, []
telemetry_sources, telemetry_bindings = [], {}
class Handler(SimpleHTTPRequestHandler):
    def __init__(self,*a,**k): super().__init__(*a,directory=str(ROOT),**k)
    def log_message(self,*a): pass
    def do_GET(self):
        self.path=self.path.removeprefix("/apps/pilot")
        if self.path.startswith('/api/v1/'): return self.route()
        return super().do_GET()
    do_POST=lambda self:self.route()
    do_PATCH=lambda self:self.route()
    do_PUT=lambda self:self.route()
    do_DELETE=lambda self:self.route()
    def route(self):
        path=self.path.removeprefix('/apps/pilot').removeprefix('/api/v1')
        body=json.loads(self.rfile.read(int(self.headers.get('Content-Length','0'))) or b'{}')
        calls.append((self.command,path))
        if self.command != 'GET': assert self.headers.get('X-CSRF-Token')=='fixture-token'
        result={}
        if path=='/session': result={'authenticated':True,'csrf_token':'fixture-token','setup_required':False}
        elif path=='/health': result={'version':'fixture-test','platform':'linux','arch':'x86_64','setup_required':False}
        elif path=='/runtime':result=list(runtime.values())
        elif path=='/metrics':result={'source':'fixture','sampled_at':int(time.time()*1000),'proxies':[],'warning':'测试：未设置服务器统计'}
        elif path=='/metrics/settings':result={'server_url':'','username':''}
        elif path=='/telemetry/settings': result={'sources':telemetry_sources,'bindings':telemetry_bindings}
        elif path=='/telemetry/sources' and self.command=='POST':
            result={'id':f'fixture-source-{len(telemetry_sources)+1}','name':body['name'],'server_url':body['server_url'],'username':body.get('username'),'has_password':bool(body.get('password'))};telemetry_sources.append(result)
        elif path.startswith('/telemetry/sources/'):
            sid=path.split('/')[-1];source=next(x for x in telemetry_sources if x['id']==sid)
            if self.command=='DELETE':
                assert sid not in telemetry_bindings.values();telemetry_sources.remove(source);result={'ok':True}
            else:
                source.update({'name':body['name'],'server_url':body['server_url'],'username':None if body.get('clear_password') else body.get('username',source['username']),'has_password':False if body.get('clear_password') else bool(body.get('password')) or source['has_password']});result=source
        elif path.startswith('/telemetry/bindings/'):
            pid=path.split('/')[-1]
            if body.get('source_id'):telemetry_bindings[pid]=body['source_id']
            else:telemetry_bindings.pop(pid,None)
            result={'ok':True}
        elif path=='/telemetry':
            now=int(time.time()*1000);owner=telemetry_bindings.get('profile-1')
            assert owner, 'Unbound inspector must never sample telemetry'
            result={'sampled_at':now,'sources':[{'source_id':owner,'name':'Fixture source','status':'available','sampled_at':now,'server_started_at':now-60000,'warning':None}],'profiles':[{'profile_id':'profile-1','expected_proxies':2,'verified_proxies':1,'delta_coverage':1,'observed_delta_in_bytes':None,'observed_delta_out_bytes':None}],'proxies':[{'profile_id':'profile-1','source_id':owner,'name':'fixture-tcp','effective_name':'fixture-user.fixture-tcp','proxy_type':'tcp','attribution':'verified_current_owner','warning':None,'status':'online','current_connections':0,'server_series_in_bytes':8192,'server_series_out_bytes':8192,'observed_delta_in_bytes':1024,'observed_delta_out_bytes':2048,'sampled_at':now,'interval_start_at':now-8000},{'profile_id':'profile-1','source_id':owner,'name':'fixture-xtcp','effective_name':'fixture-xtcp','proxy_type':'xtcp','attribution':'unsupported_direct','warning':'Direct XTCP traffic bypasses FRPS','status':None,'current_connections':None,'server_series_in_bytes':None,'server_series_out_bytes':None,'observed_delta_in_bytes':None,'observed_delta_out_bytes':None,'sampled_at':None,'interval_start_at':None}],'counter_scope':'frps_series_and_verified_observed_deltas','warning':'Server series may include older owners; fixture test'}
        elif path=='/app-update':result={'current_version':'0.1.0','latest_version':'0.2.0','update_available':True,'release_url':'https://github.com/Xinghe-0203/FrpPilot/releases/tag/v0.2.0','published_at':None,'asset':{'name':'fixture.zip','url':'https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.2.0/fixture.zip','size':123,'sha256':'a'*64,'checksums_url':'https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.2.0/SHA256SUMS'},'status':'available'}
        elif path.startswith('/backup?'):result={'schema_version':1,'redacted':path.endswith('true'),'profiles':[]}
        elif path=='/backup/import':
            draft=body['backup']['profiles'][0];result={'dry_run':body['dry_run'],'imported':[{'name':draft['name']}],'skipped':[],'warnings':[]}
            if not body['dry_run']:profiles.append({**draft,'id':'backup-restore','enabled':False,'auto_start':False})
        elif path=='/versions/status':result={'state':'ready'}
        elif path.startswith('/versions/'):result=[{'version':'0.72.1','sha256':'fixture','installed_at':int(time.time()),'asset_size':500,'is_latest':True}]
        elif path=='/profiles':
            if self.command=='POST':
                result={**body,'id':'profile-1'};profiles.append(result)
            else:result=[{k:v for k,v in p.items() if k!='config_toml'} for p in profiles]
        elif path.startswith('/profiles/'):
            seg=path.split('/')
            p=next((x for x in profiles if x['id']==seg[2]),None)
            if len(seg)==3:
                if self.command=='PATCH':p.update(body)
                if self.command=='DELETE':profiles.remove(p)
                result=p
            elif seg[3] in ('start','restart','stop'):
                b=seg[3]!='stop';result={'profile_id':p['id'],'state':'running' if b else 'stopped','pid':1234 if b else None,'process_ready':b,'connection_state':'connected' if b else 'idle','admin_ready':b,'started_at':int(time.time())};runtime[p['id']]=result
            elif seg[3]=='logs':result=[{'timestamp':int(time.time()*1000),'level':'INFO','message':'fixture log, not actual FRP; token=fixture-secret'}]
        data=json.dumps(result).encode()
        self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
def main():
    server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
      with sync_playwright() as p:
        browser=p.chromium.launch(executable_path=os.getenv('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox'])
        page=browser.new_page(viewport={'width':1360,'height':900})
        errors=[];page.on('pageerror',lambda e:errors.append(str(e)))
        page.goto(f'http://127.0.0.1:{server.server_port}/apps/pilot/')
        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        expect(page.get_by_text('服务已连接',exact=True)).to_be_visible()
        page.wait_for_timeout(5000)
        assert sum(path=='/runtime' for method,path in calls)>=2
        assert sum(path=='/versions/installed' for method,path in calls)==1, calls
        page.get_by_role('button',name='新建连接').first.click()
        page.get_by_label('配置名称').fill('测试隧道')
        page.get_by_label('FRP 用户 (user)').fill('fixture-user')
        page.get_by_label('FRP 客户端标识 (clientID)').fill('fixture-client')
        page.get_by_role('button',name='添加',exact=True).click()
        page.get_by_label('本地端口').fill('9090')
        page.get_by_label('代理传输加密').check()
        page.get_by_label('代理传输压缩').check()
        page.get_by_role('button',name='保存配置').click()
        expect(page.get_by_text('连接配置已保存')).to_be_visible()
        assert 'fixture-user' in profiles[0]['config_toml'] and 'fixture-client' in profiles[0]['config_toml']
        assert 'useEncryption = true' in profiles[0]['config_toml']
        assert 'useCompression = true' in profiles[0]['config_toml']
        page.get_by_role('button',name='连接与隧道').click()
        page.get_by_role('button',name='启动',exact=True).click()
        expect(page.locator('.profile-card').get_by_text('已登录 FRPS',exact=True)).to_be_visible()
        # Optional multi-server settings; no /telemetry poll without explicit binding.
        expect(page.get_by_label('关联 FRPS 监控源')).to_be_enabled()
        assert not any(path=='/telemetry' for method,path in calls)
        page.get_by_role('button',name='管理监控源').click()
        for n in (1,2):
            page.get_by_role('button',name='新增监控源').click()
            page.get_by_label('监控源名称').fill(f'Fixture server {n}')
            page.get_by_label('FRPS Dashboard 地址').fill(f'https://example{n}.invalid')
            page.get_by_label('监控源用户名').fill('fixture-monitor')
            page.get_by_label('监控源密码').fill('fixture-telemetry-password')
            page.get_by_role('button',name='保存监控源').click()
            expect(page.get_by_text(f'Fixture server {n}',exact=True)).to_be_visible()
        page.get_by_role('button',name='连接与隧道').click()
        page.get_by_label('关联 FRPS 监控源').select_option('fixture-source-2')
        page.get_by_role('button',name='保存关联').click()
        page.get_by_role('region',name='连接使用流量').scroll_into_view_if_needed()
        expect(page.get_by_text('归属已核实',exact=True)).to_be_visible(timeout=15000)
        expect(page.get_by_text('直连不可统计',exact=True)).to_be_visible()
        expect(page.locator('[aria-label="观测期间入站增量数值"]')).to_have_text('—')
        expect(page.get_by_text('1.0 KiB / 2.0 KiB',exact=True)).to_be_visible()
        assert telemetry_bindings['profile-1']=='fixture-source-2'
        page.get_by_label('关联 FRPS 监控源').select_option('')
        page.get_by_role('button',name='保存关联').click()
        expect(page.get_by_text('先关联您拥有权限的监控源',exact=False)).to_be_visible()
        after=sum(path=='/telemetry' for method,path in calls)
        page.wait_for_timeout(8500)
        assert sum(path=='/telemetry' for method,path in calls)==after
        page.get_by_role('button',name='管理监控源').click()
        source_row=page.locator('.telemetry-source-row').filter(has_text='Fixture server 1')
        source_row.get_by_role('button',name='编辑').click()
        page.get_by_label('监控源名称').fill('Fixture server 1 renamed')
        page.get_by_label('清除已保存认证信息').check()
        page.get_by_role('button',name='保存监控源').click()
        expect(page.get_by_text('Fixture server 1 renamed',exact=True)).to_be_visible()
        assert not telemetry_sources[0]['has_password']
        page.once('dialog',lambda d:d.accept())
        page.locator('.telemetry-source-row').filter(has_text='Fixture server 1 renamed').get_by_role('button',name='删除').click()
        expect(page.get_by_text('Fixture server 1 renamed',exact=True)).to_have_count(0)
        page.get_by_role('button',name='连接与隧道').click()
        page.get_by_role('button',name='日志',exact=True).click()
        expect(page.get_by_text('fixture log, not actual FRP',exact=False)).to_be_visible()
        assert 'fixture-secret' not in page.locator('.log-box').inner_text()
        page.get_by_role('button',name='暂停轮询').click()
        expect(page.get_by_text('已暂停自动轮询，当前日志快照保持不变。')).to_be_visible()
        page.get_by_label('搜索日志').fill('不存在的日志')
        expect(page.get_by_text('没有匹配的日志记录。')).to_be_visible()
        page.get_by_label('搜索日志').fill('')
        page.get_by_role('button',name='FRP 版本').click()
        expect(page.get_by_role('heading',name='已安装版本')).to_be_visible()
        page.get_by_role('button',name='设置 / 关于').click()
        page.get_by_role('tab',name='常规').click()
        page.get_by_role('button',name='夜间模式').click()
        page.get_by_role('tab',name='备份与更新').click()
        page.get_by_role('button',name='检查软件更新').click()
        expect(page.get_by_role('link',name='下载安装包')).to_have_attribute('href','https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.2.0/fixture.zip')
        page.get_by_label('选择 JSON 备份').set_input_files({'name':'fixture.json','mimeType':'application/json','buffer':json.dumps({'schema_version':1,'redacted':False,'profiles':[{'name':'Fixture restore','version':'0.72.1','enabled':True,'auto_start':True,'config_toml':'serverAddr="127.0.0.1"'}]}).encode()})
        expect(page.get_by_role('button',name='确认导入')).to_be_disabled()
        page.get_by_role('button',name='检查 / 预演').click()
        expect(page.get_by_text('1 个待新增，0 个跳过。')).to_be_visible()
        assert not any(x['id']=='backup-restore' for x in profiles)
        page.once('dialog',lambda d:d.accept())
        page.get_by_role('button',name='确认导入').click()
        expect(page.get_by_text('导入完成：新增 1，跳过 0。')).to_be_visible()
        assert not next(x for x in profiles if x['id']=='backup-restore')['enabled']
        with page.expect_download() as download:
            page.get_by_role('button',name='脱敏模板').click()
        assert download.value.suggested_filename=='frp-pilot-template.json'
        profiles[:]=[x for x in profiles if x['id']!='backup-restore']
        assert page.locator('html').get_attribute('data-theme')=='dark'
        page.set_viewport_size({'width':390,'height':844})
        page.get_by_role('button',name='打开菜单').click()
        page.get_by_role('button',name='总览',exact=True).click()
        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        assert page.evaluate('document.documentElement.scrollWidth <= window.innerWidth')
        # Fixture stress: 35 unique profiles and extremely long names. No actual network.
        for i in range(35):
            profiles.append({'id':f'profile-{i+2}', 'name':f'连接 {i} '+('extremely-long-unbroken-name-'*12 if i==34 else ''),'version':'0.72.1','enabled':i%2==0,'auto_start':False,'config_toml':'serverAddr="127.0.0.1"'})
        page.get_by_role('button',name='刷新状态').click()
        page.get_by_role('button',name='打开菜单').click();page.keyboard.press('Escape')
        expect(page.get_by_role('button',name='打开菜单')).to_be_focused()
        page.get_by_role('button',name='打开菜单').click();page.get_by_role('button',name='连接与隧道').click()
        expect(page.get_by_text('显示 36 / 36 个连接')).to_be_visible()
        expect(page.get_by_text('第 1 / 3 页')).to_be_visible()
        page.get_by_role('button',name='下一页').click()
        expect(page.get_by_text('第 2 / 3 页')).to_be_visible()
        page.get_by_label('搜索连接').fill('extremely-long-unbroken-name')
        expect(page.get_by_text('显示 1 / 36 个连接')).to_be_visible()
        page.set_viewport_size({'width':1280,'height':720})
        assert page.evaluate('document.documentElement.scrollWidth <= window.innerWidth')
        page.set_viewport_size({'width':900,'height':680})
        assert page.evaluate('document.documentElement.scrollWidth <= window.innerWidth')
        page.set_viewport_size({'width':320,'height':720})
        assert page.evaluate('document.documentElement.scrollWidth <= window.innerWidth')
        page.get_by_label('筛选连接状态').select_option('disabled')
        expect(page.get_by_text('没有匹配的连接')).to_be_visible()
        assert not errors, errors
        print('PASS: rendered dashboard, CRUD create/transport flags, start/logs, versions, theme, two telemetry sources and explicit binding, no unbound polls, partial/XTCP unknown, backup preview+import, update link check, redacted export, log filtering/redaction/pause, 36-profile pagination/filter, mobile keyboard focus and 320px no overflow')
        browser.close()
    finally: server.shutdown()
if __name__=='__main__':main()
