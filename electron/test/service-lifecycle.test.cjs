'use strict';
const {test}=require('node:test'),assert=require('node:assert/strict'),{EventEmitter}=require('node:events'),{PassThrough}=require('node:stream');
const {OwnedService}=require('../service.cjs');
function fixture(){
 const child=new EventEmitter();
 child.pid=123;child.exitCode=null;child.signalCode=null;child.stdin=new PassThrough();child.stdout=new PassThrough();
 const owned=new OwnedService('test-owned','test-profile',true,()=>child);
 child.stdout.write('FRP_PILOT_READY http://127.0.0.1:33333/\n');
 return {child,owned};
}
test('process exit revokes authority immediately, stop waits for actual stdio close',async()=>{
 const {child,owned}=fixture();await owned.ready;
 const stopping=owned.stop();let closed=false;
 stopping.then(()=>{closed=true;});
 child.exitCode=0;child.emit('exit',0,null);
 assert(!owned.live());assert(owned.dead);assert(owned.cleanlyClosed);
 await assert.rejects(owned.reconnect(),/未就绪/);
 const another=owned.stop();let second=false;another.then(()=>{second=true;});
 await new Promise(r=>setImmediate(r));assert(!closed);assert(!second);
 child.stdout.end();child.emit('close',0,null);
 await Promise.all([stopping,another]);assert(closed);assert(second);
});
test('failed child remains an unconfirmed graceful cleanup until close',async()=>{
 const {child,owned}=fixture();await owned.ready;
 const stopping=owned.stop();child.exitCode=1;child.emit('exit',1,null);
 assert(!owned.live());assert(!owned.cleanlyClosed);
 child.stdout.end();child.emit('close',1,null);
 await stopping;assert(!owned.cleanlyClosed);
});
