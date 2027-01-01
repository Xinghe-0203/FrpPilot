"""Browser integration test against a TEST-ONLY contract fixture. Never ships or contacts network."""
import json, threading, time, os, tempfile, hashlib, secrets, sys
from pathlib import Path
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
from playwright.sync_api import sync_playwright, expect
ROOT = Path(__file__).resolve().parents[1] / "dist"


class FixtureServer(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        # Switching pages or cancelling a log refresh can close a socket
        # while the local fixture is finishing a response.
        if not isinstance(sys.exception(), (BrokenPipeError, ConnectionAbortedError, ConnectionResetError)):
            super().handle_error(request, client_address)


profiles, runtime, calls = [], {}, []
telemetry_sources, telemetry_bindings = [], {}
proxy_states = {}
cleared_logs = set()
export_tickets = {}
desktop_mode = False
stress_tables=False
hold_next_profiles=False
hold_next_patch=False
held_patch=threading.Event()
release_patch=threading.Event()
held_profiles=threading.Event()
release_profiles=threading.Event()
authenticated=True
manifest_missing=False
bundle_mismatch=False
problem_rows=[{"version":"0.41.0","reason":"fixture invalid bytes","can_quarantine":True,"blocked_by_profiles":False},{"version":"0.40.0","reason":"fixture referenced","can_quarantine":False,"blocked_by_profiles":True}]
def bump(p):p["revision"]=hashlib.sha256((p.get("revision","")+str(time.time_ns())).encode()).hexdigest()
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
        global hold_next_profiles,hold_next_patch,authenticated
        path=self.path.removeprefix('/apps/pilot').removeprefix('/api/v1')
        body=json.loads(self.rfile.read(int(self.headers.get('Content-Length','0'))) or b'{}')
        calls.append((self.command,path))
        if self.command != 'GET' and path!='/login': assert self.headers.get('X-CSRF-Token')=='fixture-token'
        if not authenticated and path not in ('/session','/login','/health'):
            data=json.dumps({'error':'Authentication required'}).encode();self.send_response(401);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data);return
        result={}
        if path.startswith('/exports/download/'):
            item=export_tickets.pop(path.rsplit('/',1)[1],None)
            if item is None:self.send_error(410);return
            data=item['text'].encode()
            self.send_response(200);self.send_header('Content-Type','application/octet-stream');self.send_header('Content-Disposition',f'attachment; filename="{item["name"]}"');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data);return
        if path=='/exports/prepare':
            if body['name'] in ('frp-pilot-template.json','frp-pilot-private-backup.json'):
                assert set(body)=={'name'}
                body={**body,'text':json.dumps({'schema_version':1,'redacted':body['name']=='frp-pilot-template.json','profiles':[]})}
            else:assert set(body)=={'name','text'}
            if body['name']=='frpc.toml':time.sleep(.7)
            ticket=secrets.token_urlsafe(32);export_tickets[ticket]=body
            result={'ticket':ticket,'name':body['name'],'size':len(body['text'].encode()),'expires_in_seconds':60}
        elif path=='/session': result={'authenticated':authenticated,'csrf_token':'fixture-token' if authenticated else None,'setup_required':False}
        elif path=='/login':authenticated=True;result={'ok':True}
        elif path=='/logout':authenticated=False;result={'ok':True}
        elif path=='/health': result={'version':'fixture-test','platform':'linux','arch':'x86_64','setup_required':False,'mode':'desktop' if desktop_mode else 'web','bundled_core':{'version':'0.72.1','sha256':'fixture-other' if bundle_mismatch else 'fixture','is_latest':False,'verification_source':'bundled_official_archive'}}
        elif path=='/runtime':result=list(runtime.values())
        elif path=='/metrics':result={'source':'frps_prometheus' if stress_tables else 'unconfigured','sampled_at':int(time.time()*1000),'proxies':[{'name':f'stress-{i:03d}','status':'online','traffic_in_bytes':i,'traffic_out_bytes':i*2,'current_connections':0} for i in range(250)] if stress_tables else [],'warning':'测试：未设置服务器统计'}
        elif path=='/metrics/settings':result={'server_url':'','username':''}
        elif path=='/telemetry/local':
            now=int(time.time()*1000)
            result={'sampled_at':now,'interfaces':[{'id':'eth0','name':'Local LAN','up':True,'received_bytes':now*4,'sent_bytes':now*2}],
                    'profiles':[{'profile_id':r['profile_id'],'pid':r['pid'],'started_at':r['started_at'],'cpu_percent':2.5,'memory_bytes':10485760,'tcp_connections':3} for r in runtime.values() if r.get('pid')]}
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
        elif path=='/app-update':result={'current_version':'0.1.0','latest_version':'0.3.0','compatible_version':'0.2.0','update_available':True,'release_url':'https://github.com/Xinghe-0203/FrpPilot/releases/tag/v0.2.0','published_at':None,'asset':{'name':'fixture.zip','url':'https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.2.0/fixture.zip','size':123,'sha256':'a'*64,'checksums_url':None if manifest_missing else 'https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.2.0/SHA256SUMS'},'status':'available'}
        elif path=='/app-update/prepare':
            assert body['version']=='0.2.0'
            result={'ticket':'a'*43,'name':'fixture.zip','size':123,'sha256':'a'*64,'expires_in_seconds':600}
        elif path.startswith('/backup?'):result={'schema_version':1,'redacted':path.endswith('true'),'profiles':[]}
        elif path=='/backup/import':
            assert body.get('preview_revision') == (None if body['dry_run'] else 'a'*64)
            draft=body['backup']['profiles'][0];result={'dry_run':body['dry_run'],'preview_revision':'a'*64,'imported':[{'name':draft['name']}],'skipped':[],'warnings':[]}
            if not body['dry_run']:profiles.append({**draft,'id':'backup-restore','enabled':False,'auto_start':False})
        elif path=='/versions/status':result={'state':'ready'}
        elif path=='/versions/problems':result=problem_rows
        elif path.endswith('/quarantine') and path.startswith('/versions/'):
            version=path.split('/')[2];row=next(p for p in problem_rows if p['version']==version);assert row['can_quarantine'] and not row['blocked_by_profiles'];problem_rows.remove(row);result={'version':version,'status':'quarantined'}
        elif path=='/versions/releases':result=[{'version':'0.72.1','sha256':'fixture','is_latest':True},{'version':'0.50.0','verification_source':'official_manifest_pending','is_latest':False}]+([{'version':f'0.40.{i}','verification_source':'official_manifest_pending'} for i in range(50)] if stress_tables else [])
        elif path=='/versions/installed':
            # Simulate the stale empty catalog racing the first fast bundled ready
            # poll. Returning ready must trigger exactly one fresh local read.
            if sum(p=='/versions/installed' for _,p in calls)==1:
                time.sleep(.5);result=[]
            else:result=[{'version':'0.72.1','sha256':'fixture','installed_at':int(time.time()),'asset_size':500,'is_latest':True}]
        elif path.startswith('/versions/'):result=[{'version':'0.72.1','sha256':'fixture','installed_at':int(time.time()),'asset_size':500,'is_latest':True}]
        elif path=='/profiles/batch':
            items=[]
            for pid in body['ids']:
                p=next((x for x in profiles if x['id']==pid),None)
                if not p or (body['action']!='stop' and not p['enabled']):
                    items.append({'id':pid,'ok':False,'error':'Configuration disabled' if p else 'Not found'});continue
                b=body['action']!='stop';status={'profile_id':pid,'state':'running' if b else 'stopped','pid':1234 if b else None,'process_ready':b,'connection_state':'connected' if b else 'idle','admin_ready':b,'started_at':int(time.time())};runtime[pid]=status
                items.append({'id':pid,'ok':True,'status':status})
            result={'action':body['action'],'results':items}
        elif path=='/profiles':
            if self.command=='POST':
                result={**body,'id':'profile-1','server_addr':'127.0.0.1','server_port':7000,'protocol':'tcp','auth_method':'token','proxy_count':1,'proxy_types':['tcp']};bump(result);profiles.append(result)
            else:
                result=[{k:v for k,v in p.items() if k!='config_toml'} for p in profiles]
                if hold_next_profiles:
                    hold_next_profiles=False;held_profiles.set();release_profiles.wait(10)
        elif path.startswith('/profiles/'):
            seg=path.split('/')
            p=next((x for x in profiles if x['id']==seg[2]),None)
            if p and not p.get('revision'):bump(p)
            requires_revision=(len(seg)==3 and self.command in ('PATCH','DELETE')) or (len(seg)==4 and seg[3] in ('config-apply','auto-start')) or (len(seg)==5 and seg[3:]==['proxies','batch'])
            if requires_revision and self.headers.get('If-Match')!=f'"{p["revision"]}"':
                data=json.dumps({'error':'configuration changed, refresh and review'}).encode()
                self.send_response(409);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data);return
            if len(seg)==3:
                if self.command=='PATCH':
                    if hold_next_patch:
                        hold_next_patch=False;held_patch.set();release_patch.wait(15)
                    p.update(body);bump(p)
                if self.command=='DELETE':profiles.remove(p)
                result=p
            elif seg[3] in ('start','restart','stop'):
                b=seg[3]!='stop';result={'profile_id':p['id'],'state':'running' if b else 'stopped','pid':1234 if b else None,'process_ready':b,'connection_state':'connected' if b else 'idle','admin_ready':b,'started_at':int(time.time())};runtime[p['id']]=result
            elif seg[3]=='auto-start':
                assert self.command=='PUT' and set(body)=={'auto_start'} and p['enabled']
                p.update(body);bump(p);result={'auto_start':p['auto_start'],'revision':p['revision']}
            elif seg[3]=='config-apply':p.update(body['profile']);bump(p);result={'ok':True,'saved':True,'restarted':True}
            elif seg[3]=='config-preview':result={'revision':p['revision'],'config_toml':'serverPort = 7000\n[auth]\ntoken = "<redacted>"','redacted':True,'omitted_fields':1}
            elif seg[3]=='client-status':result={'sampled_at':int(time.time()*1000),'proxies':[{'name':'fixture-proxy','status':'running'}]}
            elif seg[3]=='probe':
                assert body=={} or body.get('proxy_name')=='fixture-proxy'
                result={'ok':True,'latency_ms':0,'error':None}
            elif seg[3]=='proxies':
                row={'name':'fixture-proxy','type':'tcp','enabled':proxy_states.get(p['id'],True),'local_ip':'127.0.0.1','local_port':9090,'remote_port':10090}
                if len(seg)==5 and seg[4]=='batch':
                    assert body['names']==['fixture-proxy'] and body['restart']==(runtime.get(p['id'],{}).get('state')=='running')
                    row['enabled']=body['enabled'];proxy_states[p['id']]=body['enabled'];bump(p)
                    result={'ok':True,'saved':True,'restarted':body['restart'],'proxies':[row]}
                else:result={'proxies':[row]+([{**row,'name':f'fixture-proxy-{i:03d}'} for i in range(1,512)] if stress_tables else []),'revision':p['revision']}
            elif seg[3]=='logs':
                if len(seg)==5 and seg[4]=='clear':cleared_logs.add(p['id']);result={'ok':True,'cleared':1}
                else:result=[] if p['id'] in cleared_logs else [
                    {'timestamp':int(time.time()*1000),'level':level,
                     'message':'fixture log, not actual FRP; token=fixture-secret' if level=='INFO' else 'example event '+level}
                    for level in ('INFO','ERROR','WARN','DEBUG','TRACE','verify','stderr')]
        data=json.dumps(result).encode()
        self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
def main():
    global desktop_mode,stress_tables,hold_next_profiles,hold_next_patch,authenticated,manifest_missing,bundle_mismatch
    server=FixtureServer(('127.0.0.1',0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
      with sync_playwright() as p:
        browser=p.chromium.launch(executable_path=os.getenv('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox'])
        page=browser.new_page(viewport={'width':1360,'height':900})
        errors=[];page.on('pageerror',lambda e:errors.append(str(e)))
        page.goto(f'http://127.0.0.1:{server.server_port}/apps/pilot/')
        def resume_page(path):
            page.evaluate("""async () => {
                Object.defineProperty(document,'visibilityState',{configurable:true,value:'hidden'});
                document.dispatchEvent(new Event('visibilitychange'));
                await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            }""")
            with page.expect_response(lambda r: r.url.endswith(path),timeout=4000):
                page.evaluate("Object.defineProperty(document,'visibilityState',{configurable:true,value:'visible'}); document.dispatchEvent(new Event('visibilitychange'))")

        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        expect(page.get_by_text('服务已连接',exact=True)).to_be_visible()
        expect(page.get_by_role('heading',name='本机网速')).to_be_visible()
        expect(page.get_by_text('Local LAN',exact=True)).to_be_visible()
        expect(page.get_by_role('img',name='本机网卡速率趋势，接收实线，发送虚线')).to_be_visible(timeout=12000)
        expect(page.locator('.local-rates strong').first).to_have_text("3.9 KiB/s")
        trend=page.get_by_role('slider',name='查看历史采样')
        trend.press('Home')
        expect(trend).to_have_attribute('aria-valuenow','1')
        trend.press('End')
        expect(trend).to_have_attribute('aria-valuenow',trend.get_attribute('aria-valuemax'))
        with page.expect_response(lambda r:r.url.endswith('/telemetry/local')):
            page.get_by_role('button',name='立即采样本机网络').click()
        page.get_by_label('总览网卡').select_option('eth0')
        expect(page.get_by_label('总览网卡')).to_have_value('eth0')
        page.wait_for_timeout(5000)
        assert sum(path=='/runtime' for method,path in calls)>=2
        assert sum(path=='/versions/installed' for method,path in calls)==2, calls
        page.get_by_role('button',name='新建连接').first.click()
        page.get_by_label('配置名称').fill('测试隧道')
        page.get_by_label('FRP 用户 (user)').fill('fixture-user')
        page.get_by_label('FRP 客户端标识 (clientID)').fill('fixture-client')
        page.get_by_role('button',name='添加',exact=True).click()
        page.get_by_label('本地端口').fill('9090')
        page.get_by_label('代理传输加密').check()
        page.get_by_label('代理传输压缩').check()
        page.once('dialog',lambda d:d.accept())
        with page.expect_download() as editor_export:
            page.get_by_role('button',name='导出 TOML').click()
            page.keyboard.press('Escape')
            expect(page.get_by_role('dialog',name='连接配置')).to_be_visible()
        assert editor_export.value.suggested_filename=='frpc.toml'
        assert 'useCompression = true' in editor_export.value.path().read_text()
        page.get_by_role('button',name='保存配置').click()
        expect(page.get_by_text('连接配置已保存')).to_be_visible()
        assert 'fixture-user' in profiles[0]['config_toml'] and 'fixture-client' in profiles[0]['config_toml']
        assert 'useEncryption = true' in profiles[0]['config_toml']
        assert 'useCompression = true' in profiles[0]['config_toml']
        page.get_by_role('button',name='连接与隧道').click()
        page.get_by_role('button',name='启动',exact=True).click()
        expect(page.locator('.profile-card').get_by_text('已登录 FRPS',exact=True)).to_be_visible()
        page.get_by_role('button',name='检测服务器 TCP').click()
        expect(page.get_by_text('TCP 握手成功',exact=True)).to_be_visible()
        expect(page.get_by_text('0 ms',exact=True)).to_be_visible()
        page.get_by_role('tab',name='代理',exact=True).click()
        page.get_by_role('button',name='检测 TCP',exact=True).click()
        expect(page.get_by_text('握手成功 · 0 ms',exact=True)).to_be_visible()
        page.get_by_label('选择代理 fixture-proxy').check()
        page.once('dialog',lambda d:d.accept())
        page.get_by_role('button',name='批量禁用代理').click()
        expect(page.get_by_text('配置已禁用',exact=True)).to_be_visible()
        page.get_by_label('选择代理 fixture-proxy').check()
        page.once('dialog',lambda d:d.accept())
        page.get_by_role('button',name='批量启用代理').click()
        expect(page.get_by_text('配置已启用',exact=True)).to_be_visible()
        page.get_by_role('tab',name='流量',exact=True).click()
        # Optional multi-server settings; no /telemetry poll without explicit binding.
        expect(page.get_by_label('关联 FRPS 监控源')).to_be_enabled()
        expect(page.get_by_role('region',name='本地客户端监控').get_by_text('10.0 MiB')).to_be_visible()
        assert not any(path=='/telemetry' for method,path in calls)
        page.get_by_role('button',name='管理监控源').click()
        expect(page.locator('.sidebar-shortcuts, #quick-profile')).to_have_count(0)
        expect(page.get_by_role('heading',name='本地监控',exact=True)).to_be_visible()
        expect(page.locator('.nic-preview')).to_contain_text('Local LAN')
        for n in (1,2):
            page.get_by_role('button',name='新增监控源').click()
            page.get_by_label('监控源名称').fill(f'Fixture server {n}')
            page.get_by_label('FRPS Dashboard 地址').fill('https://example1.invalid' if n == 1 else 'example2.invalid:7500')
            page.get_by_label('监控源用户名').fill('fixture-monitor')
            page.get_by_label('监控源密码').fill('fixture-telemetry-password')
            page.get_by_role('button',name='保存监控源').click()
            expect(page.get_by_text(f'Fixture server {n}',exact=True)).to_be_visible()
        expect(page.get_by_text('http://example2.invalid:7500',exact=True)).to_be_visible()
        page.get_by_role('button',name='连接与隧道').click()
        page.get_by_label('关联 FRPS 监控源').select_option('fixture-source-2')
        page.get_by_role('button',name='保存关联').click()
        page.get_by_role('region',name='连接使用流量').scroll_into_view_if_needed()
        expect(page.get_by_text('归属已核实',exact=True)).to_be_visible(timeout=15000)
        expect(page.get_by_text('直连不可统计',exact=True)).to_be_visible()
        expect(page.locator('[aria-label="观测期间入站增量数值"]')).to_have_text('—')
        expect(page.get_by_text('1.0 KiB / 2.0 KiB',exact=True)).to_be_visible()
        assert telemetry_bindings['profile-1']=='fixture-source-2'
        # A Dashboard without Prometheus returns daily counters, never interval deltas.
        panel=page.get_by_role('region',name='连接使用流量')
        panel.get_by_role('button',name='收起统计').click()
        page.route('**/api/v1/telemetry',lambda route:route.fulfill(json={
            'sampled_at':1700000000000, 'counter_scope':'frps_series_and_verified_observed_deltas',
            'sources':[{'source_id':'fixture-source-2','counter_scope':'dashboard_daily','status':'available'}],
            'profiles':[{'profile_id':'profile-1','expected_proxies':1,'verified_proxies':1,'delta_coverage':0}],
            'proxies':[{'profile_id':'profile-1','source_id':'fixture-source-2','name':'fixture-tcp',
                        'effective_name':'fixture-user.fixture-tcp','proxy_type':'tcp','attribution':'verified_current_owner',
                        'server_series_in_bytes':32768,'server_series_out_bytes':16384,'current_connections':2}],
        }))
        panel.get_by_role('button',name='显示统计').click()
        expect(panel.get_by_label('代理今日入站数值')).to_have_text('32.0 KiB')
        expect(panel.get_by_label('代理今日出站数值')).to_have_text('16.0 KiB')
        expect(panel.get_by_text('连续有效采样待确认')).to_have_count(0)
        expect(panel.get_by_text('32.0 KiB / 16.0 KiB',exact=True)).to_be_visible()
        page.unroute('**/api/v1/telemetry')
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
        # Batch selection stays separate from inspector focus; backend returns actual per-item results.
        profiles.append({'id':'batch-disabled','name':'测试批量禁用','version':'0.72.1','enabled':False,'auto_start':True,'config_toml':'serverAddr="127.0.0.1"','server_addr':'127.0.0.2','server_port':7001,'protocol':'quic','auth_method':'token','proxy_count':2,'proxy_types':['tcp','udp']})
        page.get_by_role('button',name='刷新状态').click()
        expect(page.get_by_text('127.0.0.2:7001',exact=True)).to_be_visible()
        page.get_by_role('button',name='停止',exact=True).click()
        page.get_by_label('选择当前页全部连接').check()
        expect(page.get_by_text('已选择 2 个连接')).to_be_visible()
        page.locator('.profile-item').filter(has_text='测试批量禁用').click()
        expect(page.get_by_label('选择 测试隧道',exact=True)).to_be_checked()
        expect(page.get_by_label('选择 测试批量禁用',exact=True)).to_be_checked()
        page.get_by_role('button',name='批量启动').click()
        expect(page.get_by_text('1 项成功',exact=True)).to_be_visible()
        expect(page.get_by_text('1 项失败或未知',exact=True)).to_be_visible()
        expect(page.get_by_text('Configuration disabled',exact=True)).to_be_visible()
        page.get_by_role('button',name='批量重启').click()
        expect(page.get_by_text('批量重启结果',exact=True)).to_be_visible()
        page.get_by_role('button',name='批量停止').click()
        expect(page.get_by_text('2 项成功',exact=True)).to_be_visible()
        page.get_by_role('button',name='关闭结果').click()
        page.get_by_role('button',name='清除选择').click()
        profiles[:]=[x for x in profiles if x['id']!='batch-disabled'];runtime.pop('batch-disabled',None)
        page.get_by_role('button',name='刷新状态').click()
        page.locator('.profile-item').filter(has_text='测试隧道').click()
        page.get_by_role('button',name='日志',exact=True).click()
        expect(page.get_by_text('fixture log, not actual FRP',exact=False)).to_be_visible()
        assert 'fixture-secret' not in page.locator('.log-box').inner_text()
        colors=page.locator('.log-level').evaluate_all('els=>els.map(e=>getComputedStyle(e).color)')
        assert len(set(colors))==7,colors
        expect(page.locator('.log-error')).to_have_count(1)
        expect(page.locator('.log-warn')).to_have_count(1)
        page.get_by_label('日志级别').select_option('error')
        expect(page.locator('.log-line')).to_have_count(1)
        page.get_by_label('日志级别').select_option('all')
        page.get_by_role('button',name='暂停轮询').click()
        expect(page.get_by_text('已暂停自动轮询，当前日志快照保持不变。')).to_be_visible()
        paused_reads=sum(method=='GET' and path.endswith('/logs') for method,path in calls)
        page.wait_for_timeout(3200)
        assert sum(method=='GET' and path.endswith('/logs') for method,path in calls)==paused_reads
        page.get_by_label('搜索日志').fill('不存在的日志')
        expect(page.get_by_text('没有匹配的日志记录。')).to_be_visible()
        page.get_by_label('搜索日志').fill('')
        with page.expect_download() as diagnostics:
            page.get_by_role('button',name='下载脱敏日志').click()
        assert diagnostics.value.suggested_filename=='frp-pilot-diagnostics.txt'
        assert 'fixture-secret' not in diagnostics.value.path().read_text()
        page.get_by_role('button',name='立即刷新').click()
        page.wait_for_timeout(250)
        assert sum(method=='GET' and path.endswith('/logs') for method,path in calls)==paused_reads+1
        # Hold a parsed body after transport completion so even an aborted
        # request really does return a late result to the application.
        def hold_log_read():
            page.evaluate("""() => {
                const read = Response.prototype.json;
                Response.prototype.json = async function() {
                    if (!this.url.endsWith('/logs')) return read.call(this);
                    Response.prototype.json = read;
                    const rows = await read.call(this);
                    return new Promise(done => {
                        window.releaseLogs = () => { delete window.releaseLogs; done(rows); };
                    });
                };
            }""")
            page.get_by_role('button',name='立即刷新').click()
            page.wait_for_function("typeof window.releaseLogs === 'function'")

        hold_log_read()
        rows=[{'timestamp':1700000000000+i,'level':'INFO','message':f'follow {i:03d}'} for i in range(80)]
        page.route('**/api/v1/profiles/profile-1/logs',lambda route:route.fulfill(json=rows),times=1)
        resume_page('/profiles/profile-1/logs')
        expect(page.locator('.log-line')).to_have_count(80)
        page.evaluate('window.releaseLogs()')
        expect(page.get_by_role('button',name='继续轮询')).to_be_visible()
        page.get_by_label('跟随最新日志').check()
        page.get_by_label('搜索日志').fill('follow 005')
        expect(page.locator('.log-line')).to_have_count(1)
        page.get_by_label('搜索日志').fill('')
        expect(page.locator('.log-line')).to_have_count(80)
        assert page.locator('.log-box').evaluate('e=>e.scrollTop>0 && e.scrollHeight-e.clientHeight-e.scrollTop<2')
        hold_log_read()
        page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='清空日志').click()
        expect(page.get_by_text('没有日志记录。')).to_be_visible()
        page.evaluate('window.releaseLogs()')
        expect(page.locator('.log-line')).to_have_count(0)
        page.get_by_role('button',name='配置文件',exact=True).click()
        expect(page.get_by_role('region',name='脱敏配置预览')).to_contain_text('<redacted>')
        with page.expect_download() as masked:
            page.get_by_role('button',name='导出脱敏').click()
        assert masked.value.suggested_filename=='frpc.redacted.toml'
        assert '<redacted>' in masked.value.path().read_text()
        page.route('**/api/v1/profiles/*/config-preview',lambda r:r.fulfill(json={
            'config_toml':'token="synthetic-plaintext"','redacted':False,
        }),times=1)
        page.get_by_role('button',name='刷新脱敏预览').click()
        preview=page.get_by_role('region',name='脱敏配置预览')
        expect(preview).to_contain_text('脱敏预览读取失败')
        expect(preview).not_to_contain_text('synthetic-plaintext')
        expect(page.get_by_role('button',name='导出脱敏')).to_be_disabled()
        page.get_by_role('button',name='刷新脱敏预览').click()
        expect(preview).to_contain_text('<redacted>')
        page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='查看 / 编辑完整 TOML').click()
        expect(page.get_by_label('完整 frpc.toml')).to_be_visible()
        original=profiles[0].get('config_toml');old=page.get_by_label('完整 frpc.toml').input_value()
        page.once('dialog',lambda d:d.dismiss())
        before=sum(path=='/exports/prepare' for method,path in calls)
        page.get_by_role('button',name='导出完整配置').click()
        assert sum(path=='/exports/prepare' for method,path in calls)==before
        page.once('dialog',lambda d:d.accept())
        with page.expect_download() as raw_export:
            page.get_by_role('button',name='导出完整配置').click()
        assert raw_export.value.suggested_filename=='frpc.toml' and raw_export.value.path().read_text()==old

        # The raw configuration page must stay hidden even if a file read
        # resolves after the user has discarded the plaintext editor.
        page.evaluate("""() => {
            const original = File.prototype.text;
            File.prototype.text = () => new Promise(resolve => {
                window.finishConfigRead = () => {File.prototype.text=original;resolve('serverAddr="stale.example"')};
            });
        }""")
        page.once('dialog',lambda d:d.accept())
        page.locator('input[type=file][accept*=".toml"]').set_input_files(
            {'name':'slow.toml','mimeType':'text/plain','buffer':b'# temporary'})
        expect(page.get_by_text('正在读取配置文件…')).to_be_visible()
        expect(page.get_by_role('button',name='保存配置',exact=True)).to_be_disabled()
        page.get_by_role('button',name='隐藏 / 放弃编辑').click()
        page.evaluate('window.finishConfigRead()')
        expect(page.get_by_role('region',name='脱敏配置预览')).to_be_visible()
        page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='查看 / 编辑完整 TOML').click()
        expect(page.get_by_label('完整 frpc.toml')).to_have_value(old)
        page.get_by_label('完整 frpc.toml').fill(old+'\n# stale edit test')
        page.once('dialog',lambda d:d.dismiss());page.get_by_role('button',name='刷新脱敏预览').click()
        expect(page.get_by_label('完整 frpc.toml')).to_have_value(old+'\n# stale edit test')
        bump(profiles[0])
        page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='保存配置',exact=True).click()
        expect(page.get_by_text('配置已在别处修改。',exact=False)).to_be_visible()
        assert profiles[0]['config_toml']==original and 'stale edit test' in page.get_by_label('完整 frpc.toml').input_value()
        page.get_by_role('button',name='隐藏 / 放弃编辑').click()
        expect(page.get_by_role('region',name='脱敏配置预览')).to_be_visible()
        page.get_by_role('button',name='代理管理',exact=True).click()
        expect(page.get_by_role('heading',name='代理管理',exact=True)).to_be_visible()
        expect(page.get_by_role('button',name='TCPMUX',exact=True)).to_be_visible()
        # A cancelled probe is a read and must never lock the next probe.
        held_probes=[]
        page.route('**/api/v1/profiles/*/probe',lambda r:held_probes.append(r),times=1)
        with page.expect_request('**/api/v1/profiles/*/probe'):
            page.get_by_role('button',name='全部 TCP 检测').click()
        page.get_by_role('button',name='取消检测',exact=True).click()
        expect(page.get_by_role('button',name='全部 TCP 检测')).to_be_enabled()
        for route in held_probes:
            try: route.abort()
            except Exception: pass
        page.get_by_role('button',name='全部 TCP 检测').click()
        expect(page.get_by_text('握手成功 · 0 ms',exact=True)).to_be_visible()
        # Legal proxy names may overlap inherited JS properties.
        page.route('**/api/v1/profiles/*/proxies',lambda r:r.fulfill(json={
            'revision':'synthetic','proxies':[{'name':n,'type':'tcp','enabled':True,'local_ip':'127.0.0.1',
                                                'local_port':9090,'remote_port':10090} for n in ['constructor','__proto__']]
        }),times=1)
        page.get_by_role('button',name='刷新代理列表').click()
        for proxy_name in ['constructor','__proto__']:
            row=page.get_by_role('row').filter(has_text=proxy_name)
            expect(row.get_by_text('未核实',exact=True)).to_be_visible()
            expect(row.get_by_text('未核实连通',exact=True)).to_have_count(0)
        page.route('**/api/v1/profiles/*/proxies',lambda r:r.fulfill(json={
            'revision':'synthetic','proxies':[{'name':'incomplete'}],
        }),times=1)
        page.get_by_role('button',name='刷新代理列表').click()
        expect(page.get_by_text('代理列表或配置版本不完整',exact=False)).to_be_visible()
        page.get_by_role('button',name='刷新代理列表').click()
        expect(page.get_by_label('选择代理 fixture-proxy',exact=True)).to_be_visible()
        page.get_by_role('button',name='FRP 版本').click()
        expect(page.get_by_role('heading',name='已安装版本')).to_be_visible()
        expect(page.get_by_text('安装时校验官方清单',exact=True)).to_be_visible()
        page.get_by_role('button',name='设置 / 关于').click()
        page.get_by_role('tab',name='常规').click()
        page.get_by_role('button',name='夜间模式').click()
        page.get_by_role('tab',name='备份与更新').click()
        expect(page.get_by_role('link',name='查看所有版本（含预发行版）')).to_have_attribute('href','https://github.com/Xinghe-0203/FrpPilot/releases')
        page.route('**/api/v1/app-update',lambda route: route.fulfill(json={
            'current_version':'1.0.4','status':'available','update_available':True,'asset':{'name':{}},
        }),times=1)
        page.get_by_role('button',name='检查软件更新').click()
        expect(page.get_by_text('版本信息不完整，请重新检查软件更新。')).to_be_visible()
        page.route('**/api/v1/app-update',lambda route: route.fulfill(status=400,json={'error':'GitHub public release API rate limit reached; retry later'}),times=1)
        page.get_by_role('button',name='检查软件更新').click()
        expect(page.get_by_text('GitHub 请求次数已达上限，请稍后再检查更新。')).to_be_visible()
        page.route('**/api/v1/app-update',lambda route: route.fulfill(json={
            'current_version':'1.0.4','latest_version':'1.0.0','status':'up_to_date',
            'update_available':False,'release_url':'https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0',
        }),times=1)
        page.get_by_role('button',name='检查软件更新').click()
        expect(page.get_by_text('暂无更新的正式版',exact=True)).to_be_visible()
        expect(page.get_by_role('button',name='下载并校验安装包')).to_have_count(0)
        page.get_by_role('button',name='检查软件更新').click()
        expect(page.get_by_role('link',name='官方直接下载')).to_have_attribute('href','https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.2.0/fixture.zip')
        expect(page.get_by_text('可下载兼容版本',exact=True)).to_be_visible()
        page.route('**/api/v1/app-update/prepare',lambda route:route.abort(),times=1)
        page.get_by_role('button',name='下载并校验安装包').click()
        expect(page.get_by_text('与管理服务的连接中断',exact=False)).to_be_visible()
        page.get_by_role('button',name='下载并校验安装包').click()
        expect(page.get_by_role('link',name='保存已校验安装包')).to_have_attribute('href',f'http://127.0.0.1:{server.server_port}/apps/pilot/api/v1/app-update/download/'+('a'*43))
        page.get_by_label('选择 JSON 备份').set_input_files({'name':'broken.json','mimeType':'application/json','buffer':b'private-example-token invalid'})
        expect(page.get_by_text('备份不是有效的 JSON 文件',exact=False)).to_be_visible()
        assert 'private-example-token' not in page.locator('body').inner_text()
        page.get_by_label('选择 JSON 备份').set_input_files({'name':'fixture.json','mimeType':'application/json','buffer':json.dumps({'schema_version':1,'redacted':False,'profiles':[{'name':'Fixture restore','version':'0.72.1','enabled':True,'auto_start':True,'config_toml':'serverAddr="127.0.0.1"'}]}).encode()})
        expect(page.get_by_role('button',name='确认导入')).to_be_disabled()
        page.route('**/api/v1/backup/import',lambda route:route.abort(),times=1)
        page.get_by_role('button',name='检查 / 预演').click()
        expect(page.get_by_text('与管理服务的连接中断',exact=False)).to_be_visible()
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
        assert download.value.suggested_filename=='frp-pilot-template.json' and json.loads(download.value.path().read_text())['redacted']
        page.once('dialog',lambda d:d.accept())
        with page.expect_download() as backup_export:
            page.get_by_role('button',name='完整私有备份').click()
        assert backup_export.value.suggested_filename=='frp-pilot-private-backup.json' and not json.loads(backup_export.value.path().read_text())['redacted']
        assert not export_tickets

        profiles[:]=[x for x in profiles if x['id']!='backup-restore']
        assert page.locator('html').get_attribute('data-theme')=='dark'
        def contrast_token(fg,bg):
            vals=page.evaluate('(args)=>args.map(x=>getComputedStyle(document.documentElement).getPropertyValue(x).trim())',[fg,bg])
            def lum(s):
                s=s.lstrip('#');s=''.join(c*2 for c in s) if len(s)==3 else s;rgb=[int(s[i:i+2],16)/255 for i in (0,2,4)]
                rgb=[v/12.92 if v<=.04045 else ((v+.055)/1.055)**2.4 for v in rgb]
                return .2126*rgb[0]+.7152*rgb[1]+.0722*rgb[2]
            a,b=map(lum,vals);return (max(a,b)+.05)/(min(a,b)+.05)
        assert contrast_token('--text','--canvas')>=4.5 and contrast_token('--muted','--canvas')>=4.5
        assert contrast_token('--focus','--canvas')>=3
        page.emulate_media(reduced_motion='reduce',contrast='more')
        assert page.locator('.sidebar').evaluate('(el)=>getComputedStyle(el).backdropFilter')=='none'
        page.emulate_media(reduced_motion='no-preference',contrast='no-preference')
        page.get_by_role('tab',name='常规').click();page.get_by_role('button',name='日间模式').click()
        assert contrast_token('--text','--canvas')>=4.5 and contrast_token('--muted','--canvas')>=4.5
        assert contrast_token('--control-border','--raised')>=3
        page.get_by_role('button',name='夜间模式').click()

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
        page.get_by_label('选择当前页全部连接').check()
        expect(page.get_by_text('已选择 12 个连接')).to_be_visible()
        page.get_by_role('button',name='下一页').click()
        expect(page.get_by_text('第 2 / 3 页')).to_be_visible()
        expect(page.get_by_text('已选择 12 个连接')).to_be_visible()
        page.get_by_label('选择当前页全部连接').check()
        expect(page.get_by_text('已选择 24 个连接')).to_be_visible()
        page.get_by_role('button',name='下一页').click()
        expect(page.get_by_label('选择当前页全部连接')).to_be_disabled()
        page.get_by_role('button',name='清除选择').click()
        page.get_by_role('button',name='上一页').click()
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
        # Repro: a slow poll returns an older profile list after a manual refresh.
        page.set_viewport_size({'width':1440,'height':900})
        page.get_by_role('button',name='刷新状态').click()
        page.wait_for_timeout(300)
        page.get_by_label('搜索连接').fill('')
        page.get_by_label('筛选连接状态').select_option('all')
        hold_next_profiles=True
        page.get_by_role('button',name='刷新状态').click()
        assert held_profiles.wait(5),'held older request did not start'
        profiles[0]['name']='更新后的配置'
        page.get_by_role('button',name='刷新状态').click()
        expect(page.locator('.profile-item').filter(has_text='更新后的配置')).to_have_count(1,timeout=9000)
        release_profiles.set();page.wait_for_timeout(400)
        expect(page.locator('.profile-item').filter(has_text='更新后的配置')).to_have_count(1,timeout=9000)
        page.evaluate("Object.defineProperty(document,'visibilityState',{configurable:true,value:'hidden'}); document.dispatchEvent(new Event('visibilitychange'))")
        page.wait_for_timeout(250)
        hidden_reads=sum(path=='/runtime' for method,path in calls)
        page.wait_for_timeout(3900)
        assert sum(path=='/runtime' for method,path in calls)==hidden_reads
        page.evaluate("Object.defineProperty(document,'visibilityState',{configurable:true,value:'visible'}); document.dispatchEvent(new Event('visibilitychange'))")
        page.wait_for_timeout(500)
        assert sum(path=='/runtime' for method,path in calls)>hidden_reads
        # 512 saved proxies and 250 FRPS rows: bounded DOM, search, selection retained.
        stress_tables=True
        page.get_by_role('button',name='代理管理',exact=True).click()
        proxy_area=page.get_by_role('region',name='代理配置管理')
        expect(proxy_area.get_by_text('显示 512 / 512 个代理',exact=False)).to_be_visible()
        assert proxy_area.get_by_role('row').count()==25
        page.get_by_label('选择代理 fixture-proxy',exact=True).check()
        proxy_area.get_by_role('button',name='下一页').click()
        expect(proxy_area.get_by_text('已选择 1 个代理')).to_be_visible()
        page.get_by_label('搜索代理').fill('fixture-proxy-511')
        expect(proxy_area.get_by_role('row').filter(has_text='fixture-proxy-511')).to_be_visible()
        assert proxy_area.get_by_role('row').count()==2
        page.get_by_label('选择全部筛选代理').check()
        expect(proxy_area.get_by_text('已选择 2 个代理')).to_be_visible()
        # Focus a distant structured editor entry; only six complex cards mount.
        profiles[0]['config_toml']='serverAddr="127.0.0.1"\n'+''.join(f'[[proxies]]\nname="{name}"\ntype="tcp"\nlocalPort=9090\nremotePort=10090\n' for name in ['fixture-proxy']+[f'fixture-proxy-{i:03d}' for i in range(1,512)])
        bump(profiles[0])
        proxy_area.get_by_role('row').filter(has_text='fixture-proxy-511').get_by_role('button',name='编辑').click()
        focused=page.locator('#editor-proxy-fixture-proxy-511')
        expect(focused).to_be_visible()
        assert page.locator('[id^=editor-proxy-]').count()<=6
        focused.get_by_label('远程端口').fill('23456')
        editor_pager=page.locator('[aria-label="编辑代理分页"]')
        editor_pager.get_by_role('button',name='上一页').click()
        assert page.locator('[id^=editor-proxy-]').count()==6
        editor_pager.get_by_role('button',name='下一页').click()
        expect(focused.get_by_label('远程端口')).to_have_value('23456')
        page.get_by_role('dialog',name='连接配置').get_by_role('button',name='取消',exact=True).click()
        page.get_by_role('button',name='总览',exact=True).click()
        panel=page.locator('.card').filter(has=page.get_by_role('heading',name='服务器代理信息'))
        expect(panel.get_by_label('筛选服务器代理')).to_be_visible()
        assert panel.get_by_role('row').count()==13
        panel.get_by_label('筛选服务器代理').fill('stress-249')
        expect(panel.get_by_text('stress-249',exact=True)).to_be_visible()
        assert panel.get_by_role('row').count()==2
        # Explicit source changes start an immediate read. Resuming only
        # refreshes the visible source, and a short pause keeps chart history.
        with page.expect_response(lambda r: r.url.endswith('/telemetry/local'),timeout=4000):
            page.get_by_role('button',name='本机网卡',exact=True).click()
        before=calls.count(('GET','/metrics'))
        resume_page('/telemetry/local')
        expect(page.get_by_text('Local LAN',exact=True)).to_be_visible()
        assert calls.count(('GET','/metrics'))==before
        with page.expect_response(lambda r: r.url.endswith('/metrics'),timeout=4000):
            page.get_by_role('button',name='FRPS',exact=True).click()
        chart=page.get_by_role('img',name='服务器累计流量采样趋势，入站实线，出站虚线')
        expect(chart).to_be_visible()
        before=calls.count(('GET','/telemetry/local'))
        resume_page('/metrics')
        expect(page.get_by_text('最新采样 · ',exact=False)).to_be_visible()
        expect(chart).to_be_visible()
        assert calls.count(('GET','/telemetry/local'))==before
        page.get_by_role('button',name='FRP 版本').click()
        release_panel=page.locator('.card').filter(has=page.get_by_role('heading',name='官方发布版本'))
        expect(page.get_by_role('button',name='内置 0.72.1 已安装')).to_be_disabled()
        expect(release_panel.get_by_label('搜索核心版本')).to_be_visible()
        assert release_panel.get_by_role('row').count()==17
        release_panel.get_by_label('搜索核心版本').fill('0.50.0')
        expect(release_panel.get_by_role('row').filter(has_text='0.50.0')).to_be_visible()
        assert release_panel.get_by_role('row').count()==2
        assert not any(path=='/versions/problems' for method,path in calls)
        page.get_by_role('button',name='扫描损坏核心').click()
        safe_problem=page.get_by_role('row').filter(has_text='fixture invalid bytes')
        blocked_problem=page.get_by_role('row').filter(has_text='fixture referenced')
        expect(blocked_problem.get_by_role('button',name='隔离损坏核心')).to_be_disabled()
        page.once('dialog',lambda d:d.accept());safe_problem.get_by_role('button',name='隔离损坏核心').click()
        expect(page.get_by_text('损坏核心已隔离，可重新下载')).to_be_visible()
        assert len(problem_rows)==1
        page.get_by_role('button',name='总览',exact=True).click()
        bundle_mismatch=True
        page.get_by_role('button',name='FRP 版本').click()
        expect(page.get_by_role('button',name='内置 0.72.1 同版本摘要不同')).to_be_disabled()
        expect(page.get_by_text('已有相同版本，但归档校验值',exact=False)).to_be_visible()
        bundle_mismatch=False
        page.get_by_role('button',name='总览',exact=True).click()
        # Authentication expiration must discard the plaintext modal draft.
        page.get_by_role('button',name='新建连接').first.click()
        page.get_by_label('配置名称').fill('previous-session-secret-draft')
        authenticated=False
        expect(page.get_by_label('管理员密码')).to_be_visible(timeout=12000)
        page.get_by_label('管理员密码').fill('fixture-login')
        page.get_by_role('button',name='登录',exact=True).click()
        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        assert page.get_by_role('dialog').count()==0
        # An authorized old save may complete after session expiration. Its close
        # callback must not close an entirely different editor in the new login.
        page.get_by_role('button',name='连接与隧道').click()
        page.locator('.profile-item').filter(has_text='更新后的配置').click()
        page.get_by_role('button',name='编辑 / 切换版本').click()
        page.get_by_label('配置名称').fill('old-session-saving')
        hold_next_patch=True
        page.get_by_role('button',name='保存配置',exact=True).click()
        assert held_patch.wait(5),'old mutation must be in flight'
        authenticated=False
        expect(page.get_by_label('管理员密码')).to_be_visible(timeout=12000)
        page.get_by_label('管理员密码').fill('fixture-login')
        page.get_by_role('button',name='登录',exact=True).click()
        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        page.get_by_role('button',name='新建连接').first.click()
        page.get_by_label('配置名称').fill('new-session-editor-preserved')
        release_patch.set();page.wait_for_timeout(600)
        expect(page.get_by_label('配置名称')).to_have_value('new-session-editor-preserved')
        page.get_by_role('dialog',name='连接配置').get_by_role('button',name='取消',exact=True).click()
        stress_tables=False
        manifest_missing=True
        page.get_by_role('button',name='设置 / 关于').click()
        page.get_by_role('tab',name='备份与更新').click()
        page.get_by_role('button',name='检查软件更新').click()
        expect(page.get_by_role('button',name='下载并校验安装包')).to_be_disabled()
        expect(page.get_by_role('link',name='官方直接下载')).to_be_visible()
        manifest_missing=False
        assert not errors, errors
        print('PASS stale refresh ordering, paused poll count, 512 proxies→24 DOM rows, 250 metrics→12 rows, search/cross-page selection, expired-session draft disposal, missing manifest gate')
        print('PASS: rendered dashboard, CRUD create/transport flags, start/logs, versions, theme, batch select across pages, 32 cap, partial failure, batch start/restart/stop, metadata, server/proxy TCP probes, confirmed proxy toggles, verified update ticket, contrast/reduced-motion, two telemetry sources and explicit binding, no unbound polls, partial/XTCP unknown, backup preview+import, update link check, redacted export, log filtering/redaction/pause, 36-profile pagination/filter, mobile keyboard focus and 320px no overflow')
        # Desktop mode deliberately delegates through native route, not WebKit downloads.
        desktop_mode=True
        native=browser.new_page(viewport={'width':1280,'height':800})
        native.route('**/api/v1/session',lambda route:route.fulfill(status=200,content_type='application/json',body=json.dumps({'authenticated':True,'csrf_token':'fixture-token','setup_required':False,'desktop_session':True})))
        native.add_init_script("""window.__FRP_PILOT_DESKTOP__={platform:'linux',customTitlebar:false,request:async()=>({platform:'linux',login:{supported:true,enabled:false},boot:{supported:false,enabled:false,registered:false,running:false,state:'unsupported',requiresElevation:false},busy:false})};""")
        intercepted=[]
        def intercept(route):
            intercepted.append(route.request.url);route.fulfill(status=204,body="")
        native.route('**/__native/download/**',intercept)
        native.goto(f'http://127.0.0.1:{server.server_port}/')
        expect(native.get_by_role('heading',name='连接总览')).to_be_visible()
        native.get_by_role('button',name='设置 / 关于').click()
        native.get_by_role('tab',name='备份与更新').click()
        native.get_by_role('button',name='脱敏模板').click()
        native.wait_for_timeout(500)
        assert len(intercepted)==1 and '/__native/download/exports/' in intercepted[0],intercepted
        native.get_by_role('button',name='检查软件更新').click()
        native.get_by_role('button',name='下载并校验安装包').click()
        expect(native.get_by_role('link',name='保存已校验安装包')).to_have_attribute('href',f'http://127.0.0.1:{server.server_port}/__native/download/app-update/'+('a'*43))
        native.close()
        print('PASS desktop native same-origin download route delegation, browser /apps/pilot HTTP attachment unchanged')
        browser.close()
    finally: server.shutdown()
if __name__=='__main__':main()
