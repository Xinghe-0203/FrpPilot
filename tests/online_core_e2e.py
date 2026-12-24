#!/usr/bin/env python3
"""An explicit official online core install; independent of offline first launch.

Only run on a trusted native qualification push/dispatch. Requests to official
GitHub metadata use the existing scoped metadata bearer, if supplied; all
checks use an isolated manager and test password, never a real connection.
"""
import argparse
import hashlib
import http.cookiejar
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import urllib.request

from loopback_e2e import daemon_env, eventually, terminate, unused_port


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pilot', type=Path, required=True)
    args = parser.parse_args()
    pilot = args.pilot.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='pilot-online-core-') as tmp:
        root = Path(tmp)
        data = root / 'data'
        password = secrets.token_urlsafe(32)
        url = f'http://127.0.0.1:{unused_port()}'
        env = daemon_env(FRP_PILOT_PASSWORD=password)
        env.pop('FRP_PILOT_DESKTOP_TOKEN', None)
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        csrf = None

        def api(method, path, payload=None, timeout=210):
            request = urllib.request.Request(url + '/api/v1' + path,
                method=method, data=json.dumps(payload).encode() if payload is not None else None)
            request.add_header('Origin', url)
            request.add_header('Content-Type', 'application/json')
            if csrf:
                request.add_header('X-CSRF-Token', csrf)
            with opener.open(request, timeout=timeout) as response:
                return json.loads(response.read())

        def verify_version(row):
            version = row['version']
            receipt = json.loads((data / 'versions' / version / 'receipt.json').read_text(encoding='utf-8'))
            binary = data / 'versions' / version / ('frpc.exe' if os.name == 'nt' else 'frpc')
            assert row['sha256'] == receipt['sha256']
            with binary.open('rb') as stream:
                assert hashlib.file_digest(stream, 'sha256').hexdigest() == receipt['binary_sha256']
            assert subprocess.check_output([str(binary), '--version'], text=True, timeout=10).strip() == version

        with (root / 'daemon.log').open('wb') as log:
            manager = subprocess.Popen([str(pilot), '--desktop', '--no-auto-download',
                '--bind', url.removeprefix('http://'), '--data-dir', str(data)],
                env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT)
            try:
                health = eventually(lambda: api('GET', '/health', timeout=2), timeout=30)
                assert health['bundled_core']['version'] == '0.72.1'
                api('POST', '/login', {'password': password})
                session = api('GET', '/session')
                assert session['authenticated']
                csrf = session['csrf_token']
                assert api('GET', '/versions/installed') == []
                catalog = api('GET', '/versions/releases')
                assert not any(row.get('catalog_warning') for row in catalog), 'Official online catalog unavailable or inconsistent'
                latest = next(row for row in catalog if row['is_latest'])
                # Deliberately different from the compiled-in version, so this
                # exercises a genuine official archive transfer, not extraction.
                candidate = next(row for row in catalog if row['version'] == '0.71.1')
                assert candidate['version'] != health['bundled_core']['version']
                downloaded = api('POST', '/versions/install', {'version': candidate['version']})
                assert downloaded['version'] == candidate['version']
                if candidate.get('sha256'):
                    assert downloaded['sha256'] == candidate['sha256']
                verify_version(downloaded)
                selected_latest = api('POST', '/versions/install', {'version': 'latest'})
                assert selected_latest['version'] == latest['version']
                if latest.get('sha256'):
                    assert selected_latest['sha256'] == latest['sha256']
                verify_version(selected_latest)
                versions = {row['version'] for row in api('GET', '/versions/installed')}
                assert versions == {candidate['version'], latest['version']}
                for version in versions:
                    assert api('DELETE', '/versions/' + version)['ok']
                assert api('GET', '/versions/installed') == []
                print('PASS official online catalog, non-bundled archive download, exact latest selection, coexistence, native version and removal')
            finally:
                if manager.poll() is None:
                    manager.stdin.close()
                    try:
                        assert manager.wait(timeout=95) == 0
                    finally:
                        if manager.poll() is None:
                            terminate(manager)


if __name__ == '__main__':
    main()
