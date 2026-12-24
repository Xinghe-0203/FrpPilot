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
 // Windows TEMP can use an 8.3 alias (e.g. RUNNER~1). Resolve only this
 // newly allocated fixture, not an existing application directory; otherwise
 // the production base guard rejects our fixture before exercising the root
 // and data junction guards at all.
 const base=fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(),'frp-electron-root-')));
 t.after(()=>fs.rmSync(base,{recursive:true,force:true}));
 const outside=path.join(base,'stable');fs.mkdirSync(outside);
 const mark=path.join(outside,'fixture');fs.writeFileSync(mark,'keep');
 const root=path.join(base,'FrpPilot-Electron');
 assert.equal(prepareRoot(process.platform==='win32'?'win32':'linux',base,base),root);
 fs.rmdirSync(root);
 fs.symlinkSync(outside,root,'junction');
 assert.throws(()=>prepareRoot(process.platform==='win32'?'win32':'linux',base,base),/^Error: Refusing redirected application directory$/);
 if(process.platform==='win32')fs.rmdirSync(root);else fs.unlinkSync(root);
 assert.equal(prepareRoot(process.platform==='win32'?'win32':'linux',base,base),root);
 fs.symlinkSync(outside,path.join(root,'data'),'junction');
 assert.throws(()=>prepareRoot(process.platform==='win32'?'win32':'linux',base,base),/^Error: Refusing redirected application directory$/);
 assert.equal(fs.readFileSync(mark,'utf8'),'keep');
});
test('Windows refuses a redirected LocalAppData parent before creating experiment data',{
 skip:process.platform!=='win32'&&'Windows LocalAppData guard is platform-specific',
},t=>{
 const temp=fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(),'frp-electron-parent-')));
 t.after(()=>fs.rmSync(temp,{recursive:true,force:true}));
 const real=path.join(temp,'real');fs.mkdirSync(real);
 const local=path.join(real,'Local');fs.mkdirSync(local);
 const mark=path.join(local,'unchanged');fs.writeFileSync(mark,'keep');
 const alias=path.join(temp,'alias');fs.symlinkSync(real,alias,'junction');
 try{
  assert.throws(()=>prepareRoot('win32',local,path.join(alias,'Local')),/^Error: Redirected LocalAppData is unsupported$/);
  assert.equal(fs.existsSync(path.join(local,'FrpPilot-Electron')),false);
  assert.equal(fs.readFileSync(mark,'utf8'),'keep');
 }finally{fs.rmdirSync(alias);}
});
test('second instance before slow launch records show intent and tray failure never hides app',()=>{
 const tray=activationState(true);assert.equal(tray.request(),false);assert.equal(tray.finish(true),true);
 const hidden=activationState(true);assert.equal(hidden.finish(true),false);assert.equal(hidden.request(),true);
 assert.equal(activationState(true).finish(false),true);assert.equal(activationState(false).finish(true),true);
});
test('confirmed native session end requests owned EOF once without blocking or interpreting query event',()=>{
 const {EventEmitter}=require('node:events');
 const {bindSessionEnd}=require('../lifecycle.cjs');
 const w=new EventEmitter();let closing=false,stops=0;
 const service={stop(){assert(closing);stops++;return new Promise(()=>{});}};
 bindSessionEnd(w,()=>{closing=true;},service);
 assert.equal(w.listenerCount('query-session-end'),0);
 w.emit('query-session-end',{});assert(!closing);assert.equal(stops,0);
 const event={preventDefault(){assert.fail('must not block session end');}};
 w.emit('session-end',event);assert(closing);assert.equal(stops,1);
 w.emit('session-end',event);assert.equal(stops,1);
});
