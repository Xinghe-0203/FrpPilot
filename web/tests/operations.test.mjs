import assert from 'node:assert/strict';
import {test} from 'node:test';
import {pickInterface,rateBetween} from '../src/local-rates.ts';
test('network rates use actual intervals, stay on one adapter and reset on discontinuities',()=>{
 const nic={id:'nic-a',up:true,received_bytes:4000,sent_bytes:6000};
 const a={nic,at:1000}, b={nic:{...nic,received_bytes:8000},at:3000};
 assert.deepEqual(rateBetween(a,b,5000),{t:3000,input:2000,output:0});
 for (const bad of [a,{...b,at:90000},{...b,nic:{...nic,up:false}},{...b,nic:{...nic,id:'nic-b'}},{...b,nic:{...nic,sent_bytes:5}}])
   assert.equal(rateBetween(a,bad,5000),null);
 const all=[nic,{...nic,id:'nic-b',received_bytes:80000}];
 assert.equal(pickInterface(all,'').id,'nic-b');
 assert.equal(pickInterface(all,'','nic-a').id,'nic-a');
 assert.equal(pickInterface(all,'missing'),undefined);
});
import {classifyConnection,connectionCounts,filterConnections,redactDiagnostic,safeLogText} from '../src/operations.ts';
const profiles=[
 {id:'a',name:'家里 NAS',version:'0.72.1',enabled:true,auto_start:false},
 {id:'b',name:'远程服务',version:'0.71.0',enabled:true,auto_start:true},
 {id:'c',name:'旧连接',version:'latest',enabled:false,auto_start:false},
];
const runtime=[{profile_id:'a',state:'running',process_ready:true},{profile_id:'b',state:'error',process_ready:false}];
test('actual profile counts, filtering and unknown-runtime handling',()=>{
 assert.deepEqual(connectionCounts(profiles,runtime),{all:3,ready:1,busy:0,retry:0,stopped:0,error:1,disabled:1});
 assert.equal(filterConnections(profiles,runtime,'NAS','ready')[0].id,'a');
 assert.equal(filterConnections(profiles,runtime,'0.71','error')[0].id,'b');
 assert.equal(filterConnections(profiles,runtime,'不存在','all').length,0);
 assert.equal(classifyConnection({...profiles[0]},undefined),'stopped');
 assert.equal(classifyConnection(profiles[0],{...runtime[0],connection_state:'reconnecting',process_ready:false}),'retry');
});
test('log export sanitizes common credentials without suppressing diagnosis',()=>{
 const samples=[
 ['auth.token=abc-secret','abc-secret'],
 ['password="A B C"','A B C'],
 ['Authorization: Bearer foo.bar.baz','foo.bar.baz'],
 ['https://user:pwd@example.org/path','user:pwd'],
 ['GET /?access_token=xyz123&v=1','xyz123'],
 ['Set-Cookie: session=abc123; HttpOnly','abc123'],
 ['{"client_secret":"secret123"}','secret123'],
 ];
 for(const [source,secret] of samples){const out=redactDiagnostic(source);assert(!out.includes(secret),out);assert(out.includes('[REDACTED]'),out)}
 assert.equal(redactDiagnostic('2026 tcp proxy online'),'2026 tcp proxy online');
 assert(safeLogText([{timestamp:Date.now(),level:'INFO',message:'token=VALUE'}]).includes('[REDACTED]'));
});
