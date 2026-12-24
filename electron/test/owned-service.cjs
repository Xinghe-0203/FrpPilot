'use strict';
// Integration: use a built Rust service (not a mocked daemon) against temporary state.
const assert=require('node:assert/strict');
const fs=require('node:fs/promises'),path=require('node:path'),os=require('node:os');
const {OwnedService}=require('../service.cjs');
(async()=>{
  const exe=process.argv[2]; if(!exe)throw Error('Usage: node owned-service.cjs <frp-pilot executable>');
  const root=await fs.mkdtemp(path.join(os.tmpdir(),'frppilot-owned-test-'));
  let s;
  try{
    s=new OwnedService(path.resolve(exe),path.join(root,'data'),true);
    const bootstrap=await s.ready;assert(s.live());
    const origin=new URL(bootstrap).origin;
    async function verify(url){
      const auth=await fetch(url,{redirect:'manual'});assert.equal(auth.status,303);
      const cookie=auth.headers.get('set-cookie').split(';')[0];
      const reply=await fetch(origin+'/api/v1/session',{headers:{cookie}});assert.equal((await reply.json()).authenticated,true);
    }
    await verify(bootstrap);
    assert.equal((await fetch(bootstrap,{redirect:'manual'})).status,403); // one use only
    const first=s.reconnect();await assert.rejects(s.reconnect(),/繁忙/);
    await verify(await first);assert.equal(await (await fetch(origin+'/api/v1/session')).json().then(v=>v.authenticated),false);
    console.log('real Rust service: authenticated session, single-use bootstrap, serialized reattach passed');
  }finally{
    if(s) await s.stop();
    assert(!s || (!s.live() && s.cleanlyClosed));
    await fs.rm(root,{recursive:true,force:true});
  }
})().catch(err=>{console.error(err.message);process.exitCode=1;});
