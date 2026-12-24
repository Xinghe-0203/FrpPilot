"""Real UI forwarding and screenshot check; isolated official loopback FRPS, no user data."""
import sys, os, time, socket, socketserver, threading, tempfile, secrets, subprocess, pathlib, json
from contextlib import ExitStack
base_repo=pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0,str(base_repo/'tests'))
from loopback_e2e import get_fixture, unused_port, Echo, eventually, terminate, daemon_env
from playwright.sync_api import sync_playwright, expect
dest=pathlib.Path(os.environ.get('SCREENSHOT_DIR',str(base_repo/'docs/screenshots')));dest.mkdir(parents=True,exist_ok=True)
with tempfile.TemporaryDirectory(prefix='frp-pilot-real-ui-') as tmp:
 base=pathlib.Path(tmp);frps=get_fixture(base,pathlib.Path(os.environ['FRP_ARCHIVE']) if os.environ.get('FRP_ARCHIVE') else None)
 echo=socketserver.ThreadingTCPServer(('127.0.0.1',0),Echo);echo.daemon_threads=True;threading.Thread(target=echo.serve_forever,daemon=True).start()
 # Hold all four reservations at once: repeatedly opening and closing a socket
 # allows the kernel to reissue a just-returned port to this very fixture.
 with ExitStack() as reservations:
  slots=[reservations.enter_context(socket.socket()) for _ in range(4)]
  for slot in slots:slot.bind(('127.0.0.1',0))
  sp,rp,ap,mp=(slot.getsockname()[1] for slot in slots)
 assert len({sp,rp,ap,mp,echo.server_address[1]})==5
 pw=secrets.token_urlsafe(24);tok=secrets.token_urlsafe(24)
 config=base/'frps.toml';config.write_text(f'bindAddr = "127.0.0.1"\nproxyBindAddr = "127.0.0.1"\nbindPort = {sp}\nauth.token = "{tok}"\ntransport.tls.force = true\nwebServer.addr = "127.0.0.1"\nwebServer.port = {mp}\nwebServer.user = "monitor"\nwebServer.password = "{pw}"\nenablePrometheus = true\n')
 proc=pilot=None;page=None;pid=None
 with (base/'frps.log').open('wb') as l1,(base/'pilot.log').open('wb') as l2:
  try:
   proc=subprocess.Popen([str(frps),'-c',str(config)],stdout=l1,stderr=subprocess.STDOUT,cwd=base)
   pilot=subprocess.Popen([os.environ.get('PILOT_BINARY',str(base_repo/'target/debug/frp-pilot')),'--bind',f'127.0.0.1:{ap}','--data-dir',str(base/'data'),'--no-auto-download'],stdout=l2,stderr=subprocess.STDOUT,env=daemon_env(FRP_PILOT_PASSWORD=pw))
   def can_connect(port):
      with socket.create_connection(('127.0.0.1',port),1):return True
   eventually(lambda: can_connect(ap))
   with sync_playwright() as p:
    b=p.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox']);page=b.new_page(viewport={'width':1440,'height':900});errs=[];page.on('pageerror',lambda e:errs.append(str(e)))
    page.goto(f'http://127.0.0.1:{ap}/');page.get_by_label('管理员密码').fill(pw);page.get_by_role('button',name='登录',exact=True).click();expect(page.get_by_role('heading',name='连接总览')).to_be_visible()
    def api(path,method='GET',data=None):
      return page.evaluate("""async ([path,method,data])=>{const s=await (await fetch('/api/v1/session')).json();const headers={'Content-Type':'application/json','X-CSRF-Token':s.csrf_token};if(method==='DELETE'&&/^\/profiles\/[^/]+$/.test(path)){const v=await (await fetch('/api/v1'+path)).json();headers['If-Match']='"'+v.revision+'"';}const r=await fetch('/api/v1'+path,{method,headers,...(data===null?{}:{body:JSON.stringify(data)})});const v=await r.json();if(!r.ok)throw Error(v.error);return v}""",[path,method,data])
    api('/versions/install','POST',{'version':'0.72.1'});api('/metrics/settings','PUT',{'server_url':f'http://127.0.0.1:{mp}/metrics','username':'monitor','password':pw})
    page.get_by_role('button',name='新建连接').first.click();page.get_by_label('配置名称').fill('本地回环连接 · TCP');page.get_by_label('服务器地址').fill('127.0.0.1');page.get_by_label('服务器端口').fill(str(sp));page.get_by_label('Token',exact=True).fill(tok);page.get_by_role('button',name='添加',exact=True).click();page.get_by_label('名称',exact=True).fill('loopback-echo');page.get_by_label('本地端口').fill(str(echo.server_address[1]));page.get_by_label('远程端口').fill(str(rp));page.get_by_label('代理传输压缩').check();page.get_by_label('代理传输加密').check();page.locator('.modal').evaluate('(el) => el.scrollTop = 0');page.wait_for_timeout(200);page.screenshot(path=str(dest/'editor.png'));page.once('dialog',lambda d:d.accept())
    with page.expect_download() as editor_export:
     page.get_by_role('button',name='导出 TOML').click()
    assert editor_export.value.suggested_filename=='frpc.toml' and tok in editor_export.value.path().read_text()
    page.get_by_role('button',name='保存配置').click();expect(page.get_by_text('连接配置已保存')).to_be_visible()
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
    # Dedicated proxy workspace: quick-add second real proxy while running, confirmed atomic restart.
    page.get_by_role('button',name='代理管理',exact=True).click()
    expect(page.get_by_role('heading',name='代理管理',exact=True)).to_be_visible()
    extra_port=unused_port()
    page.get_by_role('button',name='TCP',exact=True).click()
    extra=page.locator('#editor-proxy-proxy-2')
    expect(extra).to_be_visible()
    extra.get_by_label('本地端口').fill(str(echo.server_address[1]))
    extra.get_by_label('远程端口').fill(str(extra_port))
    page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='保存配置').click()
    expect(page.get_by_text('连接配置已保存；客户端已重新启动',exact=True)).to_be_visible(timeout=30000)
    def extra_forward():
     with socket.create_connection(('127.0.0.1',extra_port),2) as sock:
      sock.sendall(b'actual-extra-proxy');return sock.recv(64)==b'actual-extra-proxy'
    eventually(extra_forward)
    page.get_by_role('button',name='全部 TCP 检测').click()
    expect(page.get_by_text('握手成功',exact=False).first).to_be_visible(timeout=30000)
    expect(page.get_by_role('row').filter(has_text='proxy-2').get_by_text('running',exact=True)).to_be_visible(timeout=30000)
    if page.get_by_role('button',name='关闭通知').is_visible():page.get_by_role('button',name='关闭通知').click()
    page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'proxy-management.png'),full_page=True)
    # Delete second proxy via explicit two confirmations and verify port gone.
    def accept_dialog(dialog):dialog.accept()
    page.on('dialog',accept_dialog)
    page.get_by_role('row').filter(has_text='proxy-2').get_by_role('button',name='删除',exact=True).click()
    expect(page.get_by_text('代理已删除',exact=True)).to_be_visible(timeout=30000)
    def extra_closed():
     try:return not can_connect(extra_port)
     except OSError:return True
    eventually(extra_closed);eventually(forward)
    # The default preview never loads full client TOML. Full reveal is explicit.
    page.get_by_role('button',name='配置文件',exact=True).click()
    preview=page.get_by_role('region',name='脱敏配置预览')
    expect(preview).to_contain_text('serverPort',timeout=15000)
    assert tok not in preview.inner_text() and pw not in preview.inner_text()
    with page.expect_download() as masked:
     page.get_by_role('button',name='导出脱敏').click()
    assert masked.value.suggested_filename=='frpc.redacted.toml'
    assert tok not in masked.value.path().read_text() and 'serverPort' in masked.value.path().read_text()
    if page.get_by_role('button',name='关闭通知').is_visible():page.get_by_role('button',name='关闭通知').click()
    page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'config-preview.png'),full_page=True)
    page.get_by_role('button',name='查看 / 编辑完整 TOML').click()
    raw=page.get_by_label('完整 frpc.toml');assert tok in raw.input_value()
    with page.expect_download() as raw_export:
     page.get_by_role('button',name='导出完整配置').click()
    assert raw_export.value.suggested_filename=='frpc.toml' and raw_export.value.path().read_text()==raw.input_value()
    page.get_by_role('button',name='隐藏 / 放弃编辑').click()
    expect(preview).to_be_visible()
    page.remove_listener('dialog',accept_dialog)
    page.get_by_role('button',name='总览',exact=True).click();expect(page.get_by_text('loopback-echo',exact=True)).to_be_visible(timeout=30000);page.wait_for_timeout(12000);forward();page.wait_for_timeout(12000)
    stats=api('/metrics');assert any(x['traffic_in_bytes']>0 and x['traffic_out_bytes']>0 for x in stats['proxies']);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'overview.png'),full_page=True)
    page.get_by_role('button',name='切换明暗主题').click();page.wait_for_timeout(350);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'overview-dark.png'),full_page=True)
    page.get_by_role('button',name='切换明暗主题').click();page.get_by_role('button',name='FRP 版本').click();expect(page.get_by_text('0.72.1',exact=True).first).to_be_visible();page.wait_for_timeout(4000);page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'versions.png'),full_page=True)
    page.get_by_role('button',name='运行日志').click();page.wait_for_timeout(2500);assert page.locator('.log-box').inner_text().find(tok)<0 and page.locator('.log-box').inner_text().find(pw)<0;page.evaluate('window.scrollTo(0,0)');page.screenshot(path=str(dest/'logs.png'))
    with page.expect_download() as diagnostics:
     page.get_by_role('button',name='下载脱敏日志').click()
    assert diagnostics.value.suggested_filename=='frp-pilot-diagnostics.txt' and tok not in diagnostics.value.path().read_text()
    page.get_by_role('button',name='暂停轮询').click()
    page.get_by_role('button',name='立即刷新').click()
    page.once('dialog',lambda d:d.accept());page.get_by_role('button',name='清空日志').click()
    expect(page.get_by_text('已清空发起操作时所选客户端的日志',exact=True)).to_be_visible()
    expect(page.get_by_text('没有日志记录。',exact=True)).to_be_visible(timeout=10000)
    page.get_by_role('button',name='设置 / 关于').click()
    page.get_by_role('tab',name='备份与更新').click();expect(page.get_by_role('heading',name='备份与恢复')).to_be_visible()
    with page.expect_download() as download:
     page.get_by_role('button',name='脱敏模板').click()
    dl=download.value;assert dl.suggested_filename.endswith('template.json')
    exported=json.loads(dl.path().read_text());assert exported['redacted'] and tok not in json.dumps(exported)
    page.once('dialog',lambda d:d.accept())
    with page.expect_download() as private_backup:
     page.get_by_role('button',name='完整私有备份').click()
    assert private_backup.value.suggested_filename=='frp-pilot-private-backup.json'
    assert tok in private_backup.value.path().read_text()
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
