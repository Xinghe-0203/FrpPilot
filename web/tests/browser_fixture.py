"""Browser integration test against a TEST-ONLY contract fixture. Never ships or contacts network."""
import json, threading, time, os, tempfile
from pathlib import Path
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
from playwright.sync_api import sync_playwright, expect
ROOT = Path(__file__).resolve().parents[1] / "dist"
profiles, runtime, calls = [], {}, []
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
                b=seg[3]!='stop';result={'profile_id':p['id'],'state':'running' if b else 'stopped','pid':1234 if b else None,'process_ready':b,'started_at':int(time.time())};runtime[p['id']]=result
            elif seg[3]=='logs':result=[{'timestamp':int(time.time()*1000),'level':'INFO','message':'fixture log, not actual FRP'}]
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
        page.get_by_role('button',name='新建连接').first.click()
        page.get_by_label('配置名称').fill('测试隧道')
        page.get_by_role('button',name='添加',exact=True).click()
        page.get_by_label('本地端口').fill('9090')
        page.get_by_label('代理传输加密').check()
        page.get_by_label('代理传输压缩').check()
        page.get_by_role('button',name='保存配置').click()
        expect(page.get_by_text('连接配置已保存')).to_be_visible()
        assert 'useEncryption = true' in profiles[0]['config_toml']
        assert 'useCompression = true' in profiles[0]['config_toml']
        page.get_by_role('button',name='连接与隧道').click()
        page.get_by_role('button',name='启动',exact=True).click()
        expect(page.get_by_text('进程就绪',exact=True)).to_be_visible()
        page.get_by_role('button',name='日志',exact=True).click()
        expect(page.get_by_text('fixture log, not actual FRP',exact=False)).to_be_visible()
        page.get_by_role('button',name='FRP 版本').click()
        expect(page.get_by_role('heading',name='已安装版本')).to_be_visible()
        page.get_by_role('button',name='设置 / 关于').click()
        page.get_by_role('button',name='夜间模式').click()
        assert page.locator('html').get_attribute('data-theme')=='dark'
        page.set_viewport_size({'width':390,'height':844})
        page.get_by_role('button',name='打开菜单').click()
        page.get_by_role('button',name='总览',exact=True).click()
        expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
        assert page.evaluate('document.documentElement.scrollWidth <= window.innerWidth')
        assert not errors, errors
        print('PASS: rendered dashboard, CRUD create/transport flags, start/logs, versions, theme, mobile navigation/no overflow')
        browser.close()
    finally: server.shutdown()
if __name__=='__main__':main()
