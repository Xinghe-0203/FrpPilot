// Opt-in native backend contract. Fresh data dir + generated one-use token;
// no user secrets, real FRP peers, or network clients are involved.
'use strict';
const {test}=require('node:test'),assert=require('node:assert/strict');
const {spawn}=require('node:child_process'),{once}=require('node:events');
const fs=require('node:fs/promises'),os=require('node:os'),path=require('node:path');
const {randomBytes}=require('node:crypto'),{createInterface}=require('node:readline');
test('real Rust backup dry-run, strict bool, atomic rejection, disabled restore and logout', {
  skip: !process.env.FRP_PILOT_TEST_BINARY && 'FRP_PILOT_TEST_BINARY not supplied',timeout:50_000
}, async t=>{
 const dir=await fs.mkdtemp(path.join(os.tmpdir(),'frp-electron-real-backup-'));
 const initial=randomBytes(24).toString('hex');
 const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!/^FRP_PILOT_/i.test(k)));
 env.FRP_PILOT_DESKTOP_TOKEN=initial;
 const child=spawn(process.env.FRP_PILOT_TEST_BINARY,['--desktop','--bind','127.0.0.1:0','--data-dir',dir,'--no-auto-download'],{env,stdio:['pipe','pipe','ignore'],windowsHide:true});
 const closed=once(child,'close');
 t.after(async()=>{
   child.stdin.end();const timeout=setTimeout(()=>child.kill(),8_000);
   try{const [code]=await closed;assert.equal(code,0);}finally{clearTimeout(timeout);await fs.rm(dir,{recursive:true,force:true});}
 });
 const reader=createInterface({input:child.stdout});
 const line=await Promise.race([once(reader,'line').then(([line])=>line),closed.then(()=>{throw Error('daemon not ready');})]);
 const match=/^FRP_PILOT_READY (http:\/\/127\.0\.0\.1:[1-9]\d*)\/?$/.exec(line);assert.ok(match);const origin=match[1];
 const boot=await fetch(origin+'/bootstrap?token='+initial,{redirect:'manual'});assert.equal(boot.status,303);
 const cookie=boot.headers.getSetCookie().find(x=>x.startsWith('frppilot_session=')).split(';')[0];
 const session=await (await fetch(origin+'/api/v1/session',{headers:{Cookie:cookie}})).json();
 assert.equal(session.authenticated,true);
 const h={Cookie:cookie,Origin:origin,'Content-Type':'application/json','X-CSRF-Token':session.csrf_token};
 const profiles=async()=>{
   const r=await fetch(origin+'/api/v1/profiles',{headers:h});assert.equal(r.status,200);return r.json();
 };
 const row=name=>({name,version:'0.72.1',enabled:true,auto_start:true,config_toml:'serverAddr="127.0.0.1"\nserverPort=7000'});
 const prep=(dry_run,rows,duplicates='reject')=>fetch(origin+'/api/v1/backup/import',{method:'POST',headers:h,body:JSON.stringify({backup:{schema_version:1,redacted:false,profiles:rows},dry_run,duplicates})});
 assert.equal((await profiles()).length,0);
 let r=await prep(true,[row('Audit fixture')]);assert.equal(r.status,200);
 const preview=await r.json();assert.equal(preview.dry_run,true);assert.equal(preview.imported.length,1);assert.equal(preview.imported[0].id,undefined);
 assert.equal((await profiles()).length,0);
 r=await prep('true',[row('Malformed bool')]);assert.ok(r.status>=400&&r.status<500);assert.equal((await profiles()).length,0);
 r=await prep(false,[row('Valid row'),{...row('Invalid row'),config_toml:'invalid = ]'}]);assert.ok(r.status>=400);assert.equal((await profiles()).length,0);
 r=await prep(false,[row('Audit fixture')]);assert.equal(r.status,200);const committed=await r.json();
 assert.equal(committed.dry_run,false);assert.equal(committed.imported.length,1);assert.ok(committed.imported[0].id);
 const rows=await profiles();assert.equal(rows.length,1);assert.equal(rows[0].enabled,false);assert.equal(rows[0].auto_start,false);
 r=await prep(false,[row('audit fixture')]);assert.ok(r.status>=400);assert.deepEqual(await profiles(),rows);
 assert.equal((await fetch(origin+'/api/v1/logout',{method:'POST',headers:h})).status,200);
 assert.equal((await prep(false,[row('Revoked identity')])).status,401);
});
