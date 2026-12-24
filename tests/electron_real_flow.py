"""Real *unpackaged* Electron shell + isolated Rust service + official FRP echo.
Requires: built sidecar in electron/dev-bin, Electron executable, verified frp archive.
Usage: python tests/electron_real_flow.py --electron /path/to/electron --frp-archive ... [--out results]
Requires disposable Linux; no CDP port, no changes to an installed user profile.
"""
import argparse, os, pathlib, secrets, signal, socket, socketserver, subprocess, tempfile, threading, time
from loopback_e2e import get_fixture, unused_port, Echo, eventually, terminate

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--electron',type=pathlib.Path,required=True)
    ap.add_argument('--frp-archive',type=pathlib.Path,required=True)
    ap.add_argument('--mock-single-instance',action='store_true',help='Cloud-only: skip singleton check where the host disallows Unix sockets. Not a test of the native lock.')
    ap.add_argument('--out',type=pathlib.Path,required=True)
    args=ap.parse_args()
    if os.name!='posix' or not pathlib.Path('/proc/self').is_dir():
        ap.error('This QA harness requires disposable Linux; do not run against a real desktop profile.')
    repo=pathlib.Path(__file__).resolve().parents[1]
    exe=args.electron.resolve(strict=True)
    archive=args.frp_archive.resolve(strict=True)
    out=args.out.resolve();out.mkdir(parents=True,exist_ok=True)
    if any((out/name).exists() for name in ('observations.json','failure.txt')): ap.error('Use a new, empty result directory')
    with tempfile.TemporaryDirectory(prefix='pilot-e2e-') as tmp:
        tmp=pathlib.Path(tmp); frps=get_fixture(tmp,archive); token=secrets.token_hex(32)
        # OS allocates distinct ephemeral ports. The listener is loopback-only.
        with socketserver.ThreadingTCPServer(('127.0.0.1',0),Echo) as echo:
            echo.daemon_threads=True
            threading.Thread(target=echo.serve_forever,daemon=True).start()
            sp=unused_port();rp=unused_port()
            while rp==sp:rp=unused_port()
            (tmp/'frps.toml').write_text(f'bindAddr="127.0.0.1"\nproxyBindAddr="127.0.0.1"\nbindPort={sp}\nauth.token="{token}"\ntransport.tls.force=true\n')
            proc=None
            try:
                with open(tmp/'frps.log','w') as f:
                    proc=subprocess.Popen([str(frps),'-c',str(tmp/'frps.toml')],cwd=tmp,stdout=f,stderr=subprocess.STDOUT)
                    def ready():
                        with socket.create_connection(('127.0.0.1',sp),1):return True
                    eventually(ready)
                    env={k:v for k,v in os.environ.items() if k in ('PATH','LANG','LC_ALL','LD_LIBRARY_PATH','SSL_CERT_FILE','SSL_CERT_DIR')}
                    for n in ('HOME','XDG_CONFIG_HOME','XDG_CACHE_HOME','XDG_DATA_HOME','XDG_RUNTIME_DIR','TMPDIR'):
                        d=tmp/n;d.mkdir(mode=0o700);env[n]=str(d)
                    env.update(TEST_MOCK_LOCK='1' if args.mock_single_instance else '0',TEST_REPO=str(repo),TEST_FRPS=str(sp),TEST_LOCAL=str(echo.server_address[1]),TEST_REMOTE=str(rp),TEST_TOKEN=token,TEST_OUT=str(out))
                    t=time.perf_counter()
                    cmd = [str(exe),'--headless','--ozone-platform=headless','--ozone-override-screen-size=1440,1000','--disable-gpu',str(repo/'tests/electron_real_flow.cjs')]
                    with subprocess.Popen(cmd,env=env,start_new_session=True) as app:
                        try:
                            assert app.wait(timeout=130)==0, app.returncode
                        finally:
                            # Kill only our isolated child group, never an unrelated installed app.
                            try: os.killpg(app.pid,signal.SIGTERM)
                            except ProcessLookupError: pass
                    assert (out/'observations.json').is_file() and not (out/'failure.txt').is_file()
                    assert proc.poll() is None, 'test FRPS exited unexpectedly'
                    with socket.socket() as s:
                        s.settimeout(2);assert s.connect_ex(('127.0.0.1',rp))!=0,'relay still listening after app quit'
                    print('PASS: actual Electron shell authenticated; TLS/encrypted/compressed echo stopped on exit; total test seconds:',round(time.perf_counter()-t,2))
            finally:
                terminate(proc);echo.shutdown()

if __name__=='__main__': main()
