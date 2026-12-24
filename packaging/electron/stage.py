"""Stage a fresh Windows x64 experiment from pinned official Electron and built Rust.
Never runs any binary from the downloaded archive. Do not pass an existing stage.
"""
from __future__ import annotations
import argparse, hashlib, json, shutil, struct, subprocess, tempfile, urllib.request, zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ELECTRON = '45.8.2'
ARCHIVE = f'electron-v{ELECTRON}-win32-x64.zip'
URL = f'https://github.com/electron/electron/releases/download/v{ELECTRON}/{ARCHIVE}'
PIN = '995589212d0daceb6e37e828dcc565765c343aba9bf2b7acbc4f912c8b1be3b3'
SIZE = 158598101
APP_FILES = ('main.cjs','service.cjs','lifecycle.cjs','login.cjs','policy.cjs','save.cjs','icon.png')

def digest(p):
    with p.open('rb') as f:
        return hashlib.file_digest(f,'sha256').hexdigest()

def require_x64(path):
    with path.open('rb') as f:
        if f.read(2) != b'MZ': raise ValueError(f'Not a Windows executable: {path}')
        f.seek(0x3c); f.seek(struct.unpack('<I',f.read(4))[0])
        if f.read(6) != b'PE\0\0\x64\x86': raise ValueError(f'Not x64 PE: {path}')

def stage(stage,sidecar,archive):
    if archive.stat().st_size != SIZE or digest(archive) != PIN:
        raise ValueError('Official Electron archive length or SHA-256 mismatch')
    require_x64(sidecar)
    stage.mkdir(parents=True,exist_ok=False)
    with zipfile.ZipFile(archive) as z:
        for name in ('electron.exe','resources/default_app.asar','LICENSE','LICENSES.chromium.html'):
            if name not in z.namelist(): raise ValueError('Incomplete pinned Electron distribution')
        z.extractall(stage) # exact complete archive verified above against the pinned official digest
    (stage/'resources/default_app.asar').unlink()
    exe=stage/'FrpPilotElectron.exe'
    (stage/'electron.exe').rename(exe)
    require_x64(exe)
    subprocess.run(['node',str(Path(__file__).with_name('harden.mjs')),str(exe)],check=True)
    app=stage/'resources/app'; app.mkdir()
    for name in APP_FILES:
        shutil.copyfile(ROOT/'electron'/name,app/name)
    (app/'package.json').write_text(json.dumps({'name':'frppilot-electron-experiment','version':'1.0.0-experiment.1','private':True,'main':'main.cjs','productName':'FRP Pilot Electron Experiment'}),encoding='utf-8')
    shutil.copyfile(sidecar, stage/'resources/frp-pilot.exe')
    shutil.copyfile(ROOT/'licenses/FRP-LICENSE.txt',stage/'resources/FRP-LICENSE.txt')
    shutil.copyfile(ROOT/'LICENSE',stage/'resources/FrpPilot-LICENSE.txt')
    shutil.copyfile(ROOT/'desktop/icons/icon.ico',stage/'resources/FrpPilot.ico')
    if digest(sidecar)!=digest(stage/'resources/frp-pilot.exe'): raise ValueError('Sidecar copy mismatch')
    print(f'Verified Electron {ELECTRON} {PIN}; sidecar {digest(sidecar)}')

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--stage',type=Path,required=True)
    p.add_argument('--sidecar',type=Path,required=True)
    p.add_argument('--archive',type=Path,help='Reuse pinned Electron archive for an offline build')
    args=p.parse_args()
    if args.archive: return stage(args.stage,args.sidecar,args.archive)
    with tempfile.TemporaryDirectory() as temp:
        archive=Path(temp)/ARCHIVE
        with urllib.request.urlopen(URL,timeout=120) as source,archive.open('xb') as out:
            remaining=SIZE
            while remaining:
                data=source.read(min(remaining,1024*1024))
                if not data: raise ValueError('Truncated Electron archive')
                out.write(data); remaining-=len(data)
            if source.read(1): raise ValueError('Oversized Electron archive')
        stage(args.stage,args.sidecar,archive)

if __name__=='__main__': main()
