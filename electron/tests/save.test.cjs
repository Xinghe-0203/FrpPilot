'use strict';
const {test}=require('node:test');
const {EventEmitter}=require('node:events');
const assert=require('node:assert/strict');
const fs=require('node:fs/promises'),os=require('node:os'),path=require('node:path'),http=require('node:http');
const {saveExport,readMetadata}=require('../save.cjs');
const ticket='f'.repeat(43), cookie='a'.repeat(64);
const name='frp-pilot-diagnostics.txt', data=Buffer.from('管理器测试\n');
const headers={'content-disposition':`attachment; filename="${name}"`,'content-type':'application/octet-stream','content-length':String(data.length),'cache-control':'no-store'};
test('exports require one bounded, typed, unencoded attachment',()=>{
 const metadata = Object.fromEntries(Object.entries(headers).map(([k,v])=>[k,[v]]));
 assert.deepEqual(readMetadata(metadata),{name,size:data.length});
 for(const override of [{'content-disposition':['attachment; filename="other.exe"']},{'content-length':['123','123']},{'content-length':['20000000']},{'transfer-encoding':['chunked']},{'content-encoding':['gzip']}]) assert.throws(()=>readMetadata({...metadata,...override}));
});
test('native export selected directory, exact authenticated live origin, ownership and cancellation',async t=>{
 let calls=0, dialogs=0,authenticated=true;
 const server=http.createServer((req,res)=>{
   assert.equal(req.method,'GET');assert.equal(req.headers.cookie,'frppilot_session='+cookie);
   if(req.url==='/api/v1/session'){res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({authenticated}));return;}
   calls++;assert.equal(req.url,'/api/v1/exports/download/'+ticket);
   res.writeHead(200,headers);res.end(data);
 });
 await new Promise(r=>server.listen(0,'127.0.0.1',r));
 t.after(()=>new Promise(r=>server.close(r)));
 const dir=await fs.mkdtemp(path.join(os.tmpdir(),'electron-save-'));t.after(()=>fs.rm(dir,{recursive:true,force:true}));
 const origin='http://127.0.0.1:'+server.address().port;
 const jar=Object.assign(new EventEmitter(),{get:async ({url,name})=>{
   assert.equal(url,origin+'/');assert.equal(name,'frppilot_session');return [{name,value:cookie,httpOnly:true}];
 }});
 const opts={kind:'exports',origin,ticket,assertOwned:()=>true,window:{isDestroyed:()=>false},session:{cookies:jar}};
 const dialog={showOpenDialog:async()=>{dialogs++;return {canceled:false,filePaths:[dir]};}};
 const target=await saveExport(opts,dialog);assert.equal(target,path.join(dir,name));assert.deepEqual(await fs.readFile(target),data);
 await assert.rejects(saveExport(opts,dialog),/已存在/);assert.deepEqual(await fs.readdir(dir),[name]);
 assert.equal(await saveExport(opts,{showOpenDialog:async()=>({canceled:true,filePaths:[]})}),null);
 await assert.rejects(saveExport({...opts,kind:'app-update'},dialog));
 await assert.rejects(saveExport({...opts,assertOwned:()=>false},dialog));
 await assert.rejects(saveExport({...opts,session:{cookies:Object.assign(new EventEmitter(),{get:async()=>[]})}},dialog));
 assert.equal(calls,3);assert.equal(dialogs,2);
 const second=await fs.mkdtemp(path.join(dir,'fresh-'));
 // Auth cookie changes, then is replaced before user accepts the picker.
 await assert.rejects(saveExport(opts,{showOpenDialog:async()=>{
   jar.emit('changed',{}, {name:'frppilot_session'});
   return {canceled:false,filePaths:[second]};
 }}),/会话已关闭/);
 assert.deepEqual(await fs.readdir(second),[]);
 // Backend revocation without a cookie-change event, e.g. password reset.
 await assert.rejects(saveExport(opts,{showOpenDialog:async()=>{
   authenticated=false;return {canceled:false,filePaths:[second]};
 }}),/原导出会话已失效/);
 assert.deepEqual(await fs.readdir(second),[]);
 assert.equal(jar.listenerCount('changed'),0);
});
