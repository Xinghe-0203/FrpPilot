'use strict';
const {test}=require('node:test'),assert=require('node:assert/strict'),fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const {launchAllowed,localAppData,prepareRoot,activationState}=require('../lifecycle.cjs');
test('packaged accepts only explicit safe entry switches, refuses debugging and sandbox weakening',()=>{
 const no=()=>false;
 for(const a of [[],['--tray'],['--smoke-test']])assert(launchAllowed(true,a,no));
 for(const a of [['--tray','--smoke-test'],['--remote-debugging-port=9333'],['--disable-features=Foo'],['--no-sandbox']])assert(!launchAllowed(true,a,no));
 for(const key of ['no-sandbox','remote-debugging-port','disable-web-security'])assert(!launchAllowed(false,[],v=>v===key));
 assert(launchAllowed(false,['--headless','--disable-gpu'],no));
});
test('LocalAppData requires a canonical local directory, not UNC, traversal or drive root',()=>{
 assert.equal(localAppData('C:\\Users\\Bob\\AppData\\Local'),'C:\\Users\\Bob\\AppData\\Local');
 for(const p of [undefined,'','C:relative','C:\\','C:\\Foo\\..\\Bar','C:\\Foo:ads','C:/Foo','\\\\server\\share','\\\\?\\C:\\Foo','C:\\Foo\n'])assert.throws(()=>localAppData(p));
});
test('normal app root is isolated, symlink/junction root and data are refused',t=>{
 const base=fs.mkdtempSync(path.join(os.tmpdir(),'frp-electron-root-'));
 t.after(()=>fs.rmSync(base,{recursive:true,force:true}));
 const outside=path.join(base,'stable');fs.mkdirSync(outside);
 const mark=path.join(outside,'fixture');fs.writeFileSync(mark,'keep');
 const root=path.join(base,'FrpPilot-Electron');
 fs.symlinkSync(outside,root,'junction');
 assert.throws(()=>prepareRoot(process.platform==='win32'?'win32':'linux',base,base),/redirected/);
 if(process.platform==='win32')fs.rmdirSync(root);else fs.unlinkSync(root);
 assert.equal(prepareRoot(process.platform==='win32'?'win32':'linux',base,base),root);
 fs.symlinkSync(outside,path.join(root,'data'),'junction');
 assert.throws(()=>prepareRoot(process.platform==='win32'?'win32':'linux',base,base),/redirected/);
 assert.equal(fs.readFileSync(mark,'utf8'),'keep');
});
test('second instance before slow launch records show intent and tray failure never hides app',()=>{
 const tray=activationState(true);assert.equal(tray.request(),false);assert.equal(tray.finish(true),true);
 const hidden=activationState(true);assert.equal(hidden.finish(true),false);assert.equal(hidden.request(),true);
 assert.equal(activationState(true).finish(false),true);assert.equal(activationState(false).finish(true),true);
});
