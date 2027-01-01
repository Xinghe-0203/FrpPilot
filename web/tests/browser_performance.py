"""Repeatable compiled browser UI workload. Synthetic loopback only, never real FRP.
Usage: CHROMIUM=/path/to/chromium python browser_performance.py [--dist path] [--cpu 4]
CPU throttle is Chromium main thread emulation, not native WebView2/GPU proof.
Metrics report real clock samples without environment-dependent SLA assertions.
"""
import argparse
import collections
import json
import os
import sys
from pathlib import Path
import threading
import time
from playwright.sync_api import sync_playwright, expect
sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser_fixture as f

def report(values):
    values=sorted(values)
    if not values: return {'n':0}
    return {'n':len(values),'median':round(values[len(values)//2],1),
            'p95':round(values[min(len(values)-1,int(.95*len(values)))],1),
            'max':round(values[-1],1)}

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--dist',type=Path,default=f.ROOT)
    parser.add_argument('--cpu',type=float,default=4)
    args=parser.parse_args()
    f.ROOT=args.dist.resolve()
    assert (f.ROOT/'index.html').is_file(),f.ROOT
    f.desktop_mode=True; f.stress_tables=True
    names=['fixture-proxy']+[f'fixture-proxy-{i:03d}' for i in range(1,512)]
    config='serverAddr="127.0.0.1"\nserverPort=7000\n'+''.join(f'[[proxies]]\nname="{n}"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort=9090\nremotePort={10090+i}\n' for i,n in enumerate(names))
    for i in range(1,129):
        pid=f'profile-{i}'
        p={'id':pid,'name':f'Fixture {i:03d}', 'enabled':True,'auto_start':False,'version':'0.72.1','server_addr':'127.0.0.1','server_port':7000,'auth_method':'token','protocol':'tcp','proxy_count':512 if i==1 else 1,'proxy_types':['tcp'],'config_toml':config if i==1 else 'serverAddr="127.0.0.1"\nserverPort=7000'}
        f.bump(p); f.profiles.append(p)
        f.runtime[pid]={'profile_id':pid,'state':'running','connection_state':'connected','pid':1000+i,'process_ready':True,'admin_ready':True,'started_at':int(time.time())}
    class Handler(f.Handler):
        def route(self):
            path=self.path.split('?',1)[0]
            if self.command=='GET' and (path.endswith('/runtime') or path.endswith('/logs')):
                f.calls.append(('GET',path.removeprefix('/api/v1')))
                if path.endswith('/runtime'):
                    time.sleep(.15)
                    f.runtime['profile-128']['connect_attempts']=sum(p=='/runtime' for _,p in f.calls)
                    result=list(f.runtime.values())
                else:
                    # Sliding buffer 300 logs; some new records each poll.
                    tick=sum(p.endswith('/logs') for _,p in f.calls)
                    result=[{'timestamp':1700000000000+(i+tick)*1000,'level':'INFO' if i%7 else 'WARN','message':f'fixture log {i+tick:04d} '+('message payload segment '*16)} for i in range(300)]
                data=json.dumps(result).encode()
                self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers()
                try:self.wfile.write(data)
                except (BrokenPipeError,ConnectionResetError):pass
            else: super().route()
    server=f.ThreadingHTTPServer(('127.0.0.1',0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    results={}
    try:
      with sync_playwright() as p:
        browser=p.chromium.launch(executable_path=os.getenv('CHROMIUM','/usr/bin/chromium'),args=['--no-sandbox'])
        page=browser.new_page(viewport={'width':1280,'height':800})
        cdp=page.context.new_cdp_session(page)
        cdp.send('Emulation.setCPUThrottlingRate',{'rate':args.cpu})
        cdp.send('Performance.enable')
        errors=[]; page.on('pageerror',lambda e:errors.append(str(e)))
        page.add_init_script("""(() => {
          let phase='warmup', previous=0, rows={};
          const bucket=(key=phase)=>rows[key]??=( {frame:[],input:[],click:[],long:[],event:[]} );
          new PerformanceObserver(l=>{for(const e of l.getEntries())bucket().long.push(e.duration)}).observe({type:'longtask',buffered:false});
          try{new PerformanceObserver(l=>{for(const e of l.getEntries())if(e.interactionId)bucket().event.push(e.duration)}).observe({type:'event',durationThreshold:16})}catch{}
          for(const type of ['input','click'])document.addEventListener(type,()=>{const t=performance.now(),key=phase;requestAnimationFrame(()=>requestAnimationFrame(()=>bucket(key)[type].push(performance.now()-t)))},true);
          function tick(t){if(previous)bucket().frame.push(t-previous);previous=t;requestAnimationFrame(tick)}
          requestAnimationFrame(tick);
          window.benchPhase=p=>{phase=p;previous=0;rows[p]={frame:[],input:[],click:[],long:[],event:[]};};
          window.benchRows=()=>rows;
        })()""")
        page.goto(f'http://127.0.0.1:{server.server_port}/')
        expect(page.get_by_text('服务已连接',exact=True)).to_be_visible()
        page.wait_for_timeout(1000)
        def phase(name):
            page.evaluate("(name)=>window.benchPhase(name)",name)
        def switch(name):
            page.get_by_role('button',name=name,exact=True).click()
        def typing(locator,chars,delay=180):
            locator.focus()
            for char in chars:
                page.keyboard.insert_text(char);page.wait_for_timeout(delay)
                assert locator.evaluate('(e)=>document.activeElement===e')
        phase('overview-poll')
        page.wait_for_timeout(8500)
        phase('profiles-input')
        switch('连接与隧道')
        expect(page.get_by_text('显示 128 / 128 个连接')).to_be_visible()
        field=page.get_by_label('搜索连接')
        typing(field,'Fixture 001',350);expect(field).to_have_value('Fixture 001')
        field.fill('');page.get_by_role('button',name='下一页').click()
        page.get_by_role('button',name='上一页').click()
        phase('proxies-input')
        switch('代理管理')
        area=page.get_by_role('region',name='代理配置管理')
        expect(area.get_by_text('显示 512 / 512 个代理',exact=False)).to_be_visible()
        field=page.get_by_label('搜索代理')
        typing(field,'fixture-proxy-511',240)
        expect(area.get_by_role('row').filter(has_text='fixture-proxy-511')).to_be_visible()
        phase('structured-editor')
        area.get_by_role('row').filter(has_text='fixture-proxy-511').get_by_role('button',name='编辑').click()
        focus=page.locator('#editor-proxy-fixture-proxy-511')
        expect(focus).to_be_visible()
        port=focus.get_by_label('远程端口')
        port.focus()
        for i in range(8):
            page.keyboard.press('Control+A');page.keyboard.insert_text(str(24000+i))
            expect(port).to_have_value(str(24000+i))
            page.wait_for_timeout(350)
        page.get_by_role('dialog',name='连接配置').get_by_role('button',name='取消',exact=True).click()
        phase('logs-scroll-input')
        switch('运行日志')
        page.get_by_label('客户端').select_option('profile-1')
        expect(page.locator('.log-line')).to_have_count(300)
        page.locator('.log-box').hover()
        for i in range(12):
            page.mouse.wheel(0,500 if i<6 else -500);page.wait_for_timeout(180)
        field=page.get_by_label('搜索日志')
        typing(field,'fixture log',300)
        expect(field).to_have_value('fixture log')
        page.wait_for_timeout(550)
        results['phases']={k:{n:report(v) for n,v in row.items()} for k,row in page.evaluate('window.benchRows()').items()}
        results['cpu_throttle']=args.cpu
        results['requests']=dict(collections.Counter(path for _,path in f.calls))
        results['cdp_metrics']={r['name']:r['value'] for r in cdp.send('Performance.getMetrics')['metrics'] if r['name'] in ('TaskDuration','ScriptDuration','LayoutDuration','RecalcStyleDuration','JSHeapUsedSize','Nodes')}
        assert not errors,errors
        assert results['requests'].get('/runtime',0)>=2
        browser.close()
    finally:server.shutdown()
    print(json.dumps(results,ensure_ascii=False,indent=2))
if __name__=='__main__': main()
