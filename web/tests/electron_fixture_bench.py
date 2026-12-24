"""Paired sandboxed Linux headless Electron / Chromium log view regression.
Uses identical compiled web assets, a loopback-only fixture and a two-frame
sampling window. Baseline is Linux Chromium, NOT Tauri's Windows WebView2.
Python dependencies: playwright. Node script lives outside packaged Electron.
"""
from pathlib import Path
import argparse, json, os, subprocess, tempfile, threading, statistics
from playwright.sync_api import sync_playwright
import browser_fixture as f

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ('electron','chromium','dist','out'):
        parser.add_argument('--'+name,type=Path,required=True)
    args=parser.parse_args()
    root=Path(__file__).resolve().parent
    js=root/'electron_fixture_perf.js'
    f.ROOT=args.dist.resolve(); assert (f.ROOT/'index.html').is_file();f.desktop_mode=True
    for i in range(128):
        p=dict(id=f'profile-{i+1}',name=f'Test {i+1}',enabled=True,auto_start=False,
               version='0.72.1',server_addr='127.0.0.1',server_port=7000,auth_method='token',
               protocol='tcp',proxy_count=1,proxy_types=['tcp'],config_toml='serverAddr="127.0.0.1"')
        f.bump(p);f.profiles.append(p)
    class Handler(f.Handler):
        def route(self):
            if not (self.path.endswith('/logs') and self.command=='GET'):
                return super().route()
            t=self.server.tick;self.server.tick+=1
            data=json.dumps([dict(timestamp=1700000000000+i,level='INFO',message=f'QA row {i:06} '+'sample '*16) for i in range(t,t+300)]).encode()
            self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
    server=f.ThreadingHTTPServer(('127.0.0.1',0),Handler);server.tick=0
    threading.Thread(target=server.serve_forever,daemon=True).start()
    url=f'http://127.0.0.1:{server.server_port}/';results={'electron':[],'chromium':[]};versions={}
    try:
        with sync_playwright() as pw:
            for label in ('electron','chromium','chromium','electron'):
                with tempfile.TemporaryDirectory() as tmp:
                    if label=='electron':
                        tmp=Path(tmp);target=tmp/'result.json'
                        env={'PATH':os.environ['PATH'],'HOME':str(tmp),'XDG_CONFIG_HOME':str(tmp),'XDG_CACHE_HOME':str(tmp),'XDG_RUNTIME_DIR':str(tmp),'QA_JS':str(js),'QA_RESULT':str(target),'QA_FIXTURE':url}
                        subprocess.run([str(args.electron.resolve()),'--headless','--disable-gpu','--ozone-platform=headless',str(root/'electron_fixture_shell.cjs')],env=env,check=True,timeout=120)
                        v=json.loads(target.read_text())
                    else:
                        browser=pw.chromium.launch(executable_path=str(args.chromium.resolve()),chromium_sandbox=True,args=['--disable-gpu'])
                        try:
                            page=browser.new_page(viewport={'width':1280,'height':800});page.route('**/*',lambda r:r.continue_() if r.request.url.startswith(url) else r.abort());page.goto(url)
                            v=page.evaluate(js.read_text())
                        finally:browser.close()
                    results[label].extend(v['samples_ms']);versions[label]=v['userAgent']
        data={'scope':'synthetic Linux CPU-only headless; not Windows or native physical input; 128 profiles, 300 rolling logs, alternating ABBA, 1 warm-up+5 samples per batch',
              'versions':versions,'log_open_two_frames_ms':results,'medians_ms':{k:statistics.median(v) for k,v in results.items()}}
        args.out.write_text(json.dumps(data,indent=2));print(json.dumps(data))
    finally:server.shutdown();server.server_close()
if __name__=='__main__':main()
