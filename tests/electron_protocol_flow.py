"""Actual Electron + official FRP non-TCP protocol and telemetry integration.
All listeners and fixtures are loopback-only; requires isolated Linux and existing verified FRP archive.
"""
import argparse, hashlib, json, os, pathlib, secrets, signal, socket, socketserver, ssl, subprocess, tempfile, threading, time
from http.server import ThreadingHTTPServer
from loopback_e2e import get_fixture, unused_port, eventually, Echo, terminate
from protocol_e2e import UdpEcho, HttpEcho, udp_port

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--electron',type=pathlib.Path,required=True)
    ap.add_argument('--archive',type=pathlib.Path,required=True)
    ap.add_argument('--out',type=pathlib.Path,required=True)
    ap.add_argument('--mock-single-instance',action='store_true')
    a=ap.parse_args()
    if os.name!='posix' or not pathlib.Path('/proc/self').exists():ap.error('Linux disposable environment required')
    root=pathlib.Path(__file__).resolve().parents[1]
    exe=a.electron.resolve(strict=True);arc=a.archive.resolve(strict=True);out=a.out.resolve()
    out.mkdir(parents=True,exist_ok=True);assert not any(out.iterdir())
    token,secret,muxpass,dashpass=[secrets.token_hex(24) for _ in range(4)]
    # Avoid constrained /tmp; only generated, owner-private temporary data here.
    with tempfile.TemporaryDirectory(prefix='protocol-e2e-',dir=out.parent) as td:
        temp=pathlib.Path(td);frps=get_fixture(temp,arc)
        tcp=socketserver.ThreadingTCPServer(('127.0.0.1',0),Echo)
        udp=socketserver.ThreadingUDPServer(('127.0.0.1',0),UdpEcho)
        http=ThreadingHTTPServer(('127.0.0.1',0),HttpEcho)
        https=ThreadingHTTPServer(('127.0.0.1',0),HttpEcho)
        services=(tcp,udp,http,https)
        for service in services:service.daemon_threads=True
        cert=temp/'cert.pem';key=temp/'key.pem'
        subprocess.run(['openssl','req','-x509','-nodes','-newkey','rsa:2048','-days','1','-subj','/CN=qa-protocol.example.invalid',
             '-addext','subjectAltName=DNS:qa-protocol.example.invalid','-keyout',str(key),'-out',str(cert)],
             stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
        ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);ctx.load_cert_chain(cert,key);https.socket=ctx.wrap_socket(https.socket,server_side=True)
        for service in services:threading.Thread(target=service.serve_forever,daemon=True).start()
        ports={}
        already={s.server_address[1] for s in services}
        for name in ('bind','remote_tcp','http','https','mux','dashboard','metrics','stcp','wrong_stcp','udp','sudp'):
            while True:
                port=(udp_port() if name in ('udp','sudp') else unused_port())
                if port not in already:already.add(port);ports[name]=port;break
        cfg=temp/'frps.toml'
        cfg.write_text(f'''bindAddr="127.0.0.1"
proxyBindAddr="127.0.0.1"
bindPort={ports['bind']}
vhostHTTPPort={ports['http']}
vhostHTTPSPort={ports['https']}
tcpmuxHTTPConnectPort={ports['mux']}
auth.token="{token}"
transport.tls.force=true
webServer.addr="127.0.0.1"
webServer.port={ports['dashboard']}
webServer.user="monitor"
webServer.password="{dashpass}"
enablePrometheus=true
metricsServer.addr="127.0.0.1"
metricsServer.port={ports['metrics']}
metricsServer.user="monitor"
metricsServer.password="{dashpass}"
''')
        cfg.chmod(0o600)
        local={'tcp':tcp.server_address[1],'udp':udp.server_address[1],'http':http.server_address[1],'https':https.server_address[1]}
        env={k:v for k,v in os.environ.items() if k in ('PATH','LANG','LC_ALL','LD_LIBRARY_PATH','SSL_CERT_FILE','SSL_CERT_DIR')}
        for n in ('HOME','XDG_CONFIG_HOME','XDG_CACHE_HOME','XDG_DATA_HOME','XDG_RUNTIME_DIR','TMPDIR'):
            d=temp/n;d.mkdir(mode=0o700);env[n]=str(d)
        with (root/'electron/dev-bin/frp-pilot').open('rb') as binary:sha=hashlib.file_digest(binary,'sha256').hexdigest()
        env.update(TEST_REPO=str(root),TEST_OUT=str(out),TEST_FIXTURE=json.dumps({'ports':ports,'local':local,'cert':str(cert),'token':token,'secret':secret,'muxpass':muxpass,'dashpass':dashpass}),
            TEST_MOCK_LOCK='1' if a.mock_single_instance else '0',TEST_BINARY_SHA256=sha)
        proc=None
        try:
            with (temp/'frps.log').open('wb') as log:
                proc=subprocess.Popen([str(frps),'-c',str(cfg)],cwd=temp,stdout=log,stderr=subprocess.STDOUT)
                def ready():
                    with socket.create_connection(('127.0.0.1',ports['bind']),1):return True
                eventually(ready)
                cmd=[str(exe),'--headless','--ozone-platform=headless','--ozone-override-screen-size=1440,1000','--disable-gpu',str(root/'tests/electron_protocol_flow.cjs')]
                started=time.monotonic()
                with subprocess.Popen(cmd,env=env,start_new_session=True) as app:
                    try:assert app.wait(timeout=220)==0
                    finally:
                        try:os.killpg(app.pid,signal.SIGTERM)
                        except ProcessLookupError:pass
                assert (out/'protocol-results.json').exists() and not (out/'protocol-error.txt').exists()
                for name in ('remote_tcp','stcp','wrong_stcp'):
                    with socket.socket() as sock:
                        sock.settimeout(1);assert sock.connect_ex(('127.0.0.1',ports[name]))!=0,f'{name} listener remains'
                print('PASS: actual Electron protocol flow; verified cleanup; elapsed seconds:',round(time.monotonic()-started,2))
        except BaseException:
            if proc and proc.poll() is not None:
                # All fixture credentials are random; redact before printing.
                tail=(temp/'frps.log').read_text(errors='replace')[-2000:]
                for value in (token,secret,muxpass,dashpass):tail=tail.replace(value,'[REDACTED]')
                print(tail)
            raise
        finally:
            terminate(proc)
            for service in services:service.shutdown();service.server_close()
if __name__=='__main__':main()
