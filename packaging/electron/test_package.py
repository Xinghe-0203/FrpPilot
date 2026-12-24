"""Offline packaging contracts. The Windows job additionally installs the actual artifact."""
import hashlib, importlib.util, io, struct, tempfile, unittest, zipfile
from pathlib import Path
from unittest.mock import patch
spec=importlib.util.spec_from_file_location('stage',Path(__file__).with_name('stage.py'))
s=importlib.util.module_from_spec(spec); spec.loader.exec_module(s)
def pe(machine=b'\x64\x86'):
    b=bytearray(160); b[:2]=b'MZ'; struct.pack_into('<I',b,0x3c,100); b[100:106]=b'PE\0\0'+machine
    # Real Electron fuses V1 format; fixture is not a runnable binary.
    return b+b'dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX'+bytes([1,9])+b'111100010'
class Packaging(unittest.TestCase):
 def setUp(self):
    x=tempfile.TemporaryDirectory(); self.addCleanup(x.cleanup); self.root=Path(x.name)
    self.side=self.root/'manager.exe'; self.side.write_bytes(pe())
    self.z=self.root/'runtime.zip'
    with zipfile.ZipFile(self.z,'w') as f:
        for name,content in [('electron.exe',pe()),('LICENSE','test'),('LICENSES.chromium.html','test'),('resources/default_app.asar','fixture')]:f.writestr(name,content)
    for name in [*('electron/'+n for n in s.APP_FILES),'licenses/FRP-LICENSE.txt','LICENSE','desktop/icons/icon.ico','electron/tests/DO-NOT-PACK.cjs']:
        p=self.root/name; p.parent.mkdir(exist_ok=True,parents=True); p.write_text(name,encoding='utf-8')
    self.out=self.root/'stage'
 def test_bad_digest_leaves_destination_absent(self):
    with patch.object(s,'SIZE',self.z.stat().st_size),self.assertRaises(ValueError): s.stage(self.out,self.side,self.z)
    self.assertFalse(self.out.exists())
 def test_wrong_arch_rejected(self):
    self.side.write_bytes(pe(b'\x4c\x01'))
    with self.assertRaises(ValueError): s.require_x64(self.side)
 def test_validated_staging_isolated_allowlist_and_fuses(self):
    with patch.object(s,'SIZE',self.z.stat().st_size),patch.object(s,'PIN',s.digest(self.z)),patch.object(s,'ROOT',self.root):
        s.stage(self.out,self.side,self.z)
        with self.assertRaises(FileExistsError): s.stage(self.out,self.side,self.z)
    self.assertEqual((self.out/'resources/frp-pilot.exe').read_bytes(),self.side.read_bytes())
    self.assertEqual({p.name for p in (self.out/'resources/app').iterdir()},set(s.APP_FILES)|{'package.json'})
    self.assertFalse((self.out/'resources/default_app.asar').exists())
    self.assertTrue((self.out/'FrpPilotElectron.exe').read_bytes().endswith(b'010000000'))
