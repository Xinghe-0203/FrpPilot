"""UI work-count regression for unchanged and sliding bounded log snapshots.
Uses actual compiled app on test-only loopback; no OS keyboard/GPU claims.
Optional dist path allows comparison with baseline.
"""
import os,sys,threading,json
from pathlib import Path
from playwright.sync_api import sync_playwright,expect
sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser_fixture as f
if len(sys.argv)>1:f.ROOT=f.Path(sys.argv[1]).resolve()
f.desktop_mode=True
for i in range(128):
 p={'id':f'profile-{i}','name':f'Profile {i}','version':'0.72.1','enabled':True,'auto_start':False,'server_addr':'127.0.0.1','server_port':7000,'protocol':'tcp','auth_method':'token','proxy_count':1,'proxy_types':['tcp']};f.bump(p);f.profiles.append(p)
 f.runtime[p['id']]={'profile_id':p['id'],'state':'running','process_ready':True,'connection_state':'connected','pid':1000+i,'started_at':1700000000+i}
server=f.ThreadingHTTPServer(('127.0.0.1',0),f.Handler);threading.Thread(target=server.serve_forever,daemon=True).start()
with sync_playwright() as p:
 b=p.chromium.launch(executable_path=os.environ['CHROMIUM'],args=['--no-sandbox'])
 page=b.new_page(viewport={'width':1280,'height':820})
 page.add_init_script("""window.__bench={redactions:0,long:0}; const repl=String.prototype.replace;String.prototype.replace=function(...a){if(this.startsWith('BENCH-') && a[0] instanceof RegExp && a[0].source.startsWith('\\\\b(Authorization'))window.__bench.redactions++;return repl.apply(this,a)};new PerformanceObserver(list=>{for(const e of list.getEntries())window.__bench.long+=1}).observe({entryTypes:['longtask']});""")
 i=0
 def runtime(route):
  global i
  i+=1
  f.runtime['profile-0']['connect_attempts']=i
  route.fulfill(status=200,json=list(f.runtime.values()))
 page.route('**/api/v1/runtime',runtime)
 # Hold an optional status GET beyond normal polling. It must not pile up
 # repeated calls or stop the primary process-state observation.
 slow_status=[]
 page.route('**/api/v1/versions/status',lambda route:slow_status.append(route))
 logs=[{'timestamp':1700000000000+i*1000,'level':'INFO','message':f'BENCH-{i} '+('ordinary message token=synthetic-secret '*12)} for i in range(300)]
 page.route('**/api/v1/profiles/*/logs',lambda route:route.fulfill(status=200,json=logs))
 page.goto(f'http://127.0.0.1:{server.server_port}/')
 expect(page.get_by_text('服务已连接',exact=True)).to_be_visible()
 # A failed optional telemetry request must not silently make this benchmark cheaper.
 telemetry=page.request.get(f'http://127.0.0.1:{server.server_port}/api/v1/telemetry/local')
 assert telemetry.ok and len(telemetry.json()['profiles'])==len(f.profiles)
 page.get_by_role('button',name='运行日志').click()
 expect(page.locator('.log-line')).to_have_count(300)
 assert 'synthetic-secret' not in page.locator('.log-box').inner_text()
 base=page.evaluate('window.__bench.redactions');before=i
 for _ in range(80):
  if i-before>=3:break
  page.wait_for_timeout(250)
 page.wait_for_timeout(300)
 delta=page.evaluate('window.__bench.redactions')-base
 assert i-before>=3,(i,before)
 # One sliding-buffer update must retain surviving rows, redact only new message.
 before_slide=page.evaluate('window.__bench.redactions')
 logs.pop(0);logs.append({'timestamp':1700000300000,'level':'INFO','message':'BENCH-300 token=synthetic-secret'})
 page.get_by_role('button',name='立即刷新').click()
 expect(page.locator('.log-box')).to_contain_text('BENCH-300')
 assert 'synthetic-secret' not in page.locator('.log-box').inner_text()
 slide_delta=page.evaluate('window.__bench.redactions')-before_slide
 print(json.dumps({'slow_optional_status_requests':len(slow_status),'rows':300,'profiles':128,'runtime_changes':i-before,'redaction_calls_while_logs_unchanged':delta,'sliding_update_redactions':slide_delta,'initial_redactions':base,'longtasks':page.evaluate('window.__bench.long')}),flush=True)
 if len(sys.argv)==1:
  assert len(slow_status)==1,len(slow_status)
  assert delta==0,delta
  assert slide_delta==1,slide_delta
 for route in slow_status:
  try:route.fulfill(status=200,json={"state":"ready"})
  except Exception:pass
 page.unroute("**/api/v1/versions/status")
 b.close()
server.shutdown()
