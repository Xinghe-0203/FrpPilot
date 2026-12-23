"""Real UI forwarding and screenshot check; isolated official loopback FRPS, no user data."""
import sys, os, time, socket, socketserver, threading, tempfile, secrets, subprocess, pathlib, json
base_repo=pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0,str(base_repo/'tests'))
from loopback_e2e import get_fixture, unused_port, Echo, eventually, terminate
from playwright.sync_api import sync_playwright, expect
dest=pathlib.Path(os.environ.get('SCREENSHOT_DIR',str(base_repo/'docs/screenshots')));dest.mkdir(parents=True,exist_ok=True)
with tempfile.TemporaryDirectory(prefix='frp-pilot-real-ui-') as tmp:
 base=pathlib.Path(tmp);frps=get_fixture(base,pathlib.Path(os.environ['FRP_ARCHIVE']) if os.environ.get('FRP_ARCHIVE') else None)
 echo=socketserver.ThreadingTCPServer(('127.0.0.1',0),Echo);echo.daemon_threads=True;threading.Thread(target=echo.serve_forever,daemon=True).start()
 sp,rp,ap,mp=[unused_port() for _ in range(4)]; assert len({sp,rp,ap,mp,echo.server_address[1]})==5
 pw=secrets.token_urlsafe(24);tok=secrets.token_urlsafe(24)
 config=base/'frps.toml';config.write_text(f'bindAddr = "127.0.0.1"\nproxyBindAddr = "127.0.0.1"\nbindPort = {sp}\nauth.token = "{tok}"\ntransport.tls.force = true\nwebServer.addr = "127.0.0.1"\nwebServer.port = {mp}\nwebServer.user = "monitor"\nwebServer.password = "{pw}"\nenablePrometheus = true\n')
 proc=pilot=None;page=None;pid=None
 with (base/'frps.log').open('wb') as l1,(base/'pilot.log').open('wb') as l2:
  try:
   proc=subprocess.Popen([str(frps),'-c',str(config)],stdout=l1,stderr=subprocess.STDOUT,cwd=base)
   pilot=subprocess.Popen([os.environ.get('PILOT_BINARY',str(base_repo/'target/debug/frp-pilot')),'--bind',f'127.0.0.1:{ap}','--data-dir',str(base/'data'),'--no-auto-download'],stdout=l2,stderr=subprocess.STDOUT,env=dict(os.environ,FRP_PILOT_PASSWORD=pw))
   def can_connect(port):
      with socket.create_connection(('127.0.0.1',port),1):return True
   eventually(lambda: can_connect(ap))
   with sync_playwright() as p:
    b=p.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox']);page=b.new_page(viewport={'width':1440,'height':900});errs=[];page.on('pageerror',lambda e:errs.append(str(e)))
    page.goto(f'http://127.0.0.1:{ap}/');page.get_by_label('管理员密码').fill(pw);page.get_by_role('button',name='登录',exact=True).click();expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
    def api(path,method='GET',data=None):
      return page.evaluate("""async ([path,method,data])=>{const s=await (await fetch('/api/v1/session')).json();const headers={'Content-Type':'application/json','X-CSRF-Token':s.csrf_token};const r=await fetch('/api/v1'+path,{method,headers,...(data===null?{}:{body:JSON.stringify(data)})});const v=await r.json();if(!r.ok)throw Error(v.error);return v}""",[path,method,data])
    api('/versions/install','POST',{'version':'0.72.1'});api('/metrics/settings','PUT',{'server_url':f'http://127.0.0.1:{mp}/metrics','username':'monitor','password':pw})
    page.get_by_role('button',name='新建连接').first.click();page.get_by_label('配置名称').fill('本地回环连接 · TCP');page.get_by_label('服务器地址').fill('127.0.0.1');page.get_by_label('服务器端口').fill(str(sp));page.get_by_label('Token',exact=True).fill(tok);page.get_by_role('button',name='添加',exact=True).click();page.get_by_label('名称',exact=True).fill('loopback-echo');page.get_by_label('本地端口').fill(str(echo.server_address[1]));page.get_by_label('远程端口').fill(str(rp));page.get_by_label('代理传输压缩').check();page.get_by_label('代理传输加密').check();page.locator('.modal').evaluate('(el) => el.scrollTop = 0');page.wait_for_timeout(200);page.screenshot(path=str(dest/'editor.png'));page.get_by_role('button',name='保存配置').click();expect(page.get_by_text('连接配置已保存')).to_be_visible()
    row=api('/profiles')[0];pid=row['id'];page.get_by_role('button',name='连接与隧道').click();page.get_by_role('button',name='启动',exact=True).click()
    def forward():
     payload=secrets.token_bytes(131072)
     with socket.create_connection(('127.0.0.1',rp),2) as s:
      s.settimeout(4);s.sendall(payload);buf=b''
      while len(buf)<len(payload):buf+=s.recv(65536)
      return buf==payload
    eventually(forward);eventually(lambda: api('/metrics').get('proxies'));expect(page.locator('.profile-card').get_by_text('已登录 FRPS',exact=True)).to_be_visible(timeout=20000)
    page.get_by_role('button',name='检测服务器 TCP').click();expect(page.get_by_text('TCP 握手成功',exact=True)).to_be_visible(timeout=20000)
    page.get_by_role('tab',name='代理',exact=True).click()
    page.get_by_role('button',name='检测 TCP',exact=True).click();expect(page.get_by_text('握手成功',exact=False).last).to_be_visible(timeout=20000)
    page.get_by_label('选择代理 loopback-echo').check();page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='批量禁用代理').click()
    expect(page.get_by_text('配置已禁用',exact=True)).to_be_visible(timeout=30000)
    def closed():
     try:return not can_connect(rp)
     except OSError:return True
    eventually(closed)
    page.get_by_label('选择代理 loopback-echo').check();page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='批量启用代理').click()
    expect(page.get_by_text('配置已启用',exact=True)).to_be_visible(timeout=30000);eventually(forward)
    page.get_by_role('button',name='查看实时状态').click();expect(page.get_by_text('loopback-echo',exact=True).last).to_be_visible(timeout=20000)
    if page.get_by_role('button',name='关闭通知').is_visible(): page.get_by_role('button',name='关闭通知').click()
    page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'connections.png'),full_page=True)
    page.get_by_role('button',name='总览',exact=True).click();expect(page.get_by_text('loopback-echo',exact=True)).to_be_visible(timeout=30000);page.wait_for_timeout(12000);forward();page.wait_for_timeout(12000)
    stats=api('/metrics');assert any(x['traffic_in_bytes']>0 and x['traffic_out_bytes']>0 for x in stats['proxies']);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'overview.png'),full_page=True)
    page.get_by_role('button',name='切换明暗主题').click();page.wait_for_timeout(350);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'overview-dark.png'),full_page=True)
    page.get_by_role('button',name='切换明暗主题').click();page.get_by_role('button',name='FRP 版本').click();expect(page.get_by_text('0.72.1',exact=True).first).to_be_visible();page.wait_for_timeout(4000);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'versions.png'),full_page=True)
    page.get_by_role('button',name='运行日志').click();page.wait_for_timeout(2500);assert page.locator('.log-box').inner_text().find(tok)<0 and page.locator('.log-box').inner_text().find(pw)<0;page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'logs.png'))
    page.get_by_role('button',name='设置 / 关于').click()
    page.get_by_role('tab',name='备份与更新').click();expect(page.get_by_role('heading',name='备份与恢复')).to_be_visible()
    with page.expect_download() as download:
     page.get_by_role('button',name='脱敏模板').click()
    dl=download.value;assert dl.suggested_filename.endswith('template.json')
    exported=json.loads(dl.path().read_text());assert exported['redacted'] and tok not in json.dumps(exported)
    backup=api('/backup?redacted=false');assert backup['schema_version']==1 and len(backup['profiles'])==1 and not backup['redacted']
    page.get_by_label('选择 JSON 备份').set_input_files({'name':'local-private-backup.json','mimeType':'application/json','buffer':json.dumps(backup).encode()})
    page.get_by_label('重复名称处理').select_option('rename');page.get_by_role('button',name='检查 / 预演').click()
    expect(page.get_by_text('1 个待新增，0 个跳过。')).to_be_visible();assert len(api('/profiles'))==1
    page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='确认导入').click()
    expect(page.get_by_text('导入完成：新增 1，跳过 0。')).to_be_visible()
    clone=next(x for x in api('/profiles') if x['id']!=pid);assert not clone['enabled'] and not clone['auto_start'];api('/profiles/'+clone['id'],'DELETE')
    page.get_by_role('button',name='检查软件更新').click();expect(page.get_by_role('button',name='检查软件更新')).to_be_visible(timeout=60000)
    # The update status is real network response/error, not simulated. Capture either.
    page.wait_for_timeout(600);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'settings.png'),full_page=True)
    api('/profiles/'+pid+'/stop','POST');api('/profiles/'+pid,'DELETE');pid=None;assert not errs,errs;b.close()
    print('PASS real browser auth / config / official frpc install / start / TCP echo / metrics / registry / backup export, preview and import / app-update UI / screenshots / stop/delete')
  finally:
   if pid and page:
    try:api('/profiles/'+pid+'/stop','POST')
    except:pass
   terminate(pilot);terminate(proc);echo.shutdown();echo.server_close()
