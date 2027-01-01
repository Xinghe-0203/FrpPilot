import assert from 'node:assert/strict';
import {test} from 'node:test';
import {nextLocalHistory,pickInterface,rateBetween,validLocalSnapshot} from '../src/local-rates.ts';
import {latestInterval,nextServerTraffic} from '../src/server-traffic.ts';
test('monitor rejects malformed counters, preserves zero, and labels resets and hot unplug',()=>{
 const nic={id:'eth0',name:'LAN',up:true,received_bytes:0,sent_bytes:0};
 const sample=(t,n=nic)=>({sampled_at:t,interfaces:[n],profiles:[]});
 assert.ok(validLocalSnapshot(sample(1000)));
 for(const value of [sample(1000,{...nic,sent_bytes:Infinity}),sample(1000,{...nic,received_bytes:-1}),
     sample(9e15),{...sample(1000),profiles:[null]}]) assert.ok(!validLocalSnapshot(value));
 const first=nextLocalHistory({samples:[]},sample(1000,{...nic,received_bytes:300}),'',5000);
 const reset=nextLocalHistory(first,sample(2000),'',5000);
 assert.match(reset.restart,/重置/);
 assert.equal(reset.samples.length,0);
 assert.deepEqual(nextLocalHistory(reset,sample(3000),'',5000).samples,[{t:3000,input:0,output:0}]);
 const changed=sample(4000,{...nic,id:'eth1'});
 assert.match(nextLocalHistory(first,changed,'',5000).restart,/切换/);
 assert.equal(nextLocalHistory(first,changed,'eth0',5000).reading,undefined);
 assert.match(nextLocalHistory(first,sample(19000,{...nic,received_bytes:400}),'',5000).restart,/中断/);
});
test('FRPS interval deltas tolerate row order but never count prior traffic on a new or reset proxy',()=>{
 const m=(t,rows)=>({sampled_at:1700000000000+t,source:'frps_prometheus',
   proxies:rows.map(([name,x])=>({name,proxy_type:'tcp',traffic_in_bytes:x,traffic_out_bytes:1}))});
 const first=nextServerTraffic(null,m(0,[['a',100],['b',10]]),5000);
 const next=nextServerTraffic(first,m(5000,[['b',10],['a',120]]),5000);
 assert.deepEqual(latestInterval(next.samples),{input:20,output:0,seconds:5});
 for (const rows of [[['a',200],['c',10]],[['a',200],['b',1]],[['a',200],['b',-1]],[['a',200],['a',210]]])
   assert.equal(latestInterval(nextServerTraffic(next,m(10000,rows),5000).samples),null);
});
test('local sampling resumes from a cached reading without duplicating or losing the trend',()=>{
 const snapshot=(t,id='eth0')=>({sampled_at:t,interfaces:[{id,up:true,received_bytes:t*4,sent_bytes:t*2}]});
 let history={samples:[]};
 for (const t of [1000,2500,4000]) history=nextLocalHistory(history,snapshot(t),'',5000);
 assert.equal(history.samples.length,2);
 const cached=nextLocalHistory(history,snapshot(4000),'',5000);
 assert.equal(cached.samples,history.samples);
 const resumed=nextLocalHistory(cached,snapshot(7000),'',5000);
 assert.deepEqual(resumed.samples.at(-1),{t:7000,input:4000,output:2000});
 assert.equal(resumed.samples.length,3);
 for (const other of [snapshot(8000,'eth1'),snapshot(21000),snapshot(3000)])
   assert.deepEqual(nextLocalHistory(resumed,other,'',5000).samples,[]);
});
test('FRPS trends keep short pauses and cached samples, reset after interrupted or changed series',()=>{
 const start=1700000000000;
 const sample=(ms,rx=1200)=>({sampled_at:start+ms,source:'frps_prometheus',server_started_at:123,
   proxies:[{traffic_in_bytes:rx,traffic_out_bytes:200,current_connections:0}]});
 const first=nextServerTraffic(null,sample(0,1000),5000);
 const next=nextServerTraffic(first,sample(5000),5000);
 assert.equal(next.samples.length,2);
 assert.equal(next.connections,0);
 assert.equal(nextServerTraffic(next,sample(5000),5000).samples,next.samples);
 assert.equal(nextServerTraffic(next,sample(10000),5000).samples.length,3);
 for(const changed of [sample(19000),sample(10000,100),sample(1000),{...sample(10000),server_started_at:456}])
   assert.equal(nextServerTraffic(next,changed,5000).samples.length,1);
 const dashboard=nextServerTraffic(next,{...sample(10000),source:'frps_dashboard',
   totals:{traffic_in_bytes:3000,traffic_out_bytes:4000,current_connections:3}},5000);
 assert.deepEqual(dashboard.samples,[{t:start+10000,input:3000,output:4000}]);
 assert.equal(dashboard.connections,3);
 for (const invalid of [sample(10000,null),{...sample(10000),sampled_at:'invalid'}, {...sample(10000),source:'unconfigured'}])
   assert.deepEqual(nextServerTraffic(next,invalid,5000).samples,[]);
 let history=next;
 for(let i=2;i<80;i++) history=nextServerTraffic(history,sample(i*5000),5000);
 assert.equal(history.samples.length,60);
});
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
import {dailyProxyTotals,dashboardAddress,logSeverity,classifyConnection,connectionCounts,filterConnections,redactDiagnostic,safeLogText} from '../src/operations.ts';
import {readDiagnostics,diagnosticReport} from '../src/operations.ts';
test('diagnostic export keeps event ordering and anonymous attribution, strips credentials and extra fields',()=>{
  const fixture={enabled:true,healthy:true,dropped:0,retention_days:7,daily_limit:512,max_bytes:917504,
    checks:[{code:'ready',level:'info',message:'ok',profile_id:'private-id',path:'private-path'}],
    events:[{code:'startup',level:'warn',message:'token=secret-token\nsynthetic',timestamp:1670000000000,profile_id:'private-id'},
      {code:'offline',level:'error',message:'password=sensitive',timestamp:1670000001000,profile_id:'private-id-2'},
      {code:'ready',level:'info',message:'就绪',timestamp:1670000002000}]};
  const data=readDiagnostics(fixture);
  const text=diagnosticReport(data.checks,data.events);
  assert.doesNotMatch(text,/private-|secret-token|sensitive/);
  assert.match(text,/\[连接 1\] \[ready\]/);
  assert.match(text,/\[连接 1\] \[startup\] token=\[REDACTED\] synthetic/);
  assert.match(text,/\[连接 2\] \[offline\]/);
  assert.match(text,/\[系统\] \[ready\]/);
  assert.ok(text.indexOf('[startup]')<text.indexOf('[offline]'));
  assert.throws(()=>diagnosticReport([{...data.checks[0],message:'测'.repeat(200000)}],[]),/512 KiB/);
  for (const invalid of [null,{}, {...fixture,events:[null]}, {...fixture,events:Array(501).fill(fixture.events[0])},
    ...[{timestamp:1e20},{level:'malformed'},{profile_id:0},{message:12},{code:'bad\nheader'}]
      .map(bad=>({...fixture,events:[{...fixture.events[0],...bad}]}))]) {
    assert.throws(()=>readDiagnostics(invalid),/响应格式异常/);
  }
});
test('Dashboard daily summary needs every proxy verified and counted, including zero',()=>{
 const row={attribution:'verified_current_owner',server_series_in_bytes:1024,server_series_out_bytes:0};
 assert.deepEqual(dailyProxyTotals([row,row],2),{input:2048,output:0,coverage:2});
 for(const invalid of [{...row,attribution:'ambiguous'},{...row,server_series_out_bytes:null},null])
   assert.deepEqual(dailyProxyTotals(invalid?[row,invalid]:[row],2),{input:null,output:null,coverage:1});
 assert.deepEqual(dailyProxyTotals([],0),{input:null,output:null,coverage:0});
});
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

test('Dashboard accepts HTTP, HTTPS and explicit host:port without downgrading HTTPS',()=>{
 for(const value of ['example.org:7500','localhost:1234/metrics','[::1]:7500','192.0.2.1:7500/'])
   assert.equal(dashboardAddress(' '+value+' '),'http://'+value);
 for(const value of ['http://example.org','https://example.org:7500/metrics'])
   assert.equal(dashboardAddress(value),value);
 for(const value of ['', 'abc', 'https://', 'http://u:p@example.org', 'example.org:65536', 'example.org:0',
   'ftp://example.org:7500', 'https://example.org/private', 'https://example.org/?token=secret', 'http://example.org#secret'])
   assert.equal(dashboardAddress(value),null,value);
});
test('old FRP stdout/stderr headers are recognized without reclassifying arbitrary message text',()=>{
 for(const [tag,kind] of Object.entries({T:'trace',D:'debug',I:'info',W:'warn',E:'error',F:'fatal'}))
   assert.equal(logSeverity({level:'INFO',message:'2026-04-01 01:02:03.245 ['+tag+'] [client/service.go:42] example'}),kind);
 assert.equal(logSeverity({level:'WARNING', message:'warn'}),'warn');
 assert.equal(logSeverity({level:'stderr',message:'[W] [client/service.go:42] test'}),'warn');
 assert.equal(logSeverity({level:'stderr',message:'diagnostic'}),'stderr');
 assert.equal(logSeverity({level:'error',message:'[I] [client/service.go:42] test'}),'error');
 assert.equal(logSeverity({level:'info',message:'proxy [E] [client/service.go:42] test'}),'info');
});
