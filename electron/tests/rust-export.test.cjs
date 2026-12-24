// Opt-in native backend test. An Electron host test still needs to exercise the
// real window, cookie jar and directory picker. Never uses user data or network peers.
'use strict';
const {test}=require('node:test'),assert=require('node:assert/strict');
const {spawn}=require('node:child_process'), {once,EventEmitter}=require('node:events');
const fs=require('node:fs/promises'), os=require('node:os'), path=require('node:path');
const {randomBytes}=require('node:crypto'), {createInterface}=require('node:readline');
const {saveExport}=require('../save.cjs');
test('real Rust bootstrap session + prepare + single-use native export to new file',{
  skip: !process.env.FRP_PILOT_TEST_BINARY && 'FRP_PILOT_TEST_BINARY not supplied', timeout:40_000,
},async t=>{
 const dir=await fs.mkdtemp(path.join(os.tmpdir(),'frp-electron-live-export-'));
 const initial=randomBytes(24).toString('hex'),env={...process.env,FRP_PILOT_DESKTOP_TOKEN:initial};
 for(const key of ['FRP_PILOT_PASSWORD','FRP_PILOT_UNIX_SOCKET','FRP_PILOT_SECURE_COOKIE','FRP_PILOT_COOKIE_PATH']) delete env[key];
 const child=spawn(process.env.FRP_PILOT_TEST_BINARY,['--desktop','--bind','127.0.0.1:0','--data-dir',path.join(dir,'state'),'--no-auto-download'],{env,stdio:['pipe','pipe','ignore'],windowsHide:true});
 const closed=once(child,'close');
 t.after(async()=>{child.stdin.end();const timer=setTimeout(()=>child.kill(),8_000);try{await closed;}finally{clearTimeout(timer);await fs.rm(dir,{recursive:true,force:true});}});
 const reader=createInterface({input:child.stdout});let origin;
 const ready=await Promise.race([once(reader,'line').then(([line])=>line),closed.then(()=>{throw Error('daemon not ready');})]);
 const match=/^FRP_PILOT_READY (http:\/\/127\.0\.0\.1:[1-9]\d*)\/?$/.exec(ready);assert.ok(match);origin=match[1];
 const boot=await fetch(origin+'/bootstrap?token='+initial,{redirect:'manual'});assert.ok(boot.status>=300&&boot.status<400);
 const header=boot.headers.getSetCookie().find(x=>x.startsWith('frppilot_session='));
 assert.ok(header&&/;\s*HttpOnly/i.test(header));
 const sessionCookie=header.split(';')[0],value=sessionCookie.split('=')[1];
 const headers={Cookie:sessionCookie,Origin:origin};
 const session=await (await fetch(origin+'/api/v1/session',{headers})).json();assert.equal(session.authenticated,true);
 const name='frp-pilot-diagnostics.txt',sample='验证导出 '+randomBytes(16).toString('hex');
 const prep=await fetch(origin+'/api/v1/exports/prepare',{method:'POST',headers:{...headers,'Content-Type':'application/json','X-CSRF-Token':session.csrf_token},body:JSON.stringify({name,text:sample})});
 assert.equal(prep.status,200);const {ticket}=await prep.json();
 const options={origin,ticket,kind:'exports',window:{isDestroyed:()=>false},assertOwned:()=>child.exitCode===null,session:{cookies:Object.assign(new EventEmitter(),{get:async()=>[{name:'frppilot_session',value,httpOnly:true}]})}};
 const output=await saveExport(options,{showOpenDialog:async()=>({canceled:false,filePaths:[dir]})});
 assert.equal(await fs.readFile(output,'utf8'),sample);
 await assert.rejects(saveExport(options,{showOpenDialog:async()=>{throw Error('no second dialog');}}),/未通过验证/);
});
