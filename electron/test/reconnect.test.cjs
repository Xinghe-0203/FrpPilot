'use strict';
const {test}=require('node:test'),assert=require('node:assert/strict');
const {ReconnectChannel}=require('../service.cjs');
const origin='http://127.0.0.1:34343',token='b'.repeat(64);
test('timed out or malformed response does not poison future reattach; stale nonce rejected',async()=>{
 const sent=[],c=new ReconnectChannel(n=>sent.push(n),15);
 const first=c.request(origin);
 await assert.rejects(c.request(origin),/繁忙/);
 c.accept('FRP_PILOT_RECONNECT '+sent[0]+' malformed');
 await assert.rejects(first,/超时/);
 const second=c.request(origin);c.accept('FRP_PILOT_RECONNECT '+sent[0]+' '+token);
 assert.equal(c.pending.nonce,sent[1]);
 c.accept('FRP_PILOT_RECONNECT '+sent[1]+' '+token);
 assert.equal(await second,origin+'/bootstrap?token='+token);
});
test('write error rejects immediately and does not retry an unusable pipe',async()=>{
 let callback,calls=0;const c=new ReconnectChannel((_n,cb)=>{calls++;callback=cb;});
 const p=c.request(origin);callback(Error('closed'));await assert.rejects(p,/断开/);
 await assert.rejects(c.request(origin),/断开/);assert.equal(calls,1);
});
test('burst cap permits new reattach only after 30 second expiry',async()=>{
 let now=0,sent=[],c=new ReconnectChannel(n=>sent.push(n),50,()=>now);
 for(let i=0;i<6;i++){const p=c.request(origin);c.accept('FRP_PILOT_RECONNECT '+sent.at(-1)+' '+token);await p;}
 await assert.rejects(c.request(origin),/频繁/);
 now=30001;const p=c.request(origin);c.accept('FRP_PILOT_RECONNECT '+sent.at(-1)+' '+token);await p;
});
