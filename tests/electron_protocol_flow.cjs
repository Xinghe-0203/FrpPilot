// TEST ONLY. Real isolated Electron main + Rust backend, no remote debug port.
'use strict';
const {app,BrowserWindow}=require('electron');
const fs=require('node:fs'),path=require('node:path'),net=require('node:net'),dgram=require('node:dgram'),http=require('node:http'),https=require('node:https');
const assert=require('node:assert/strict'),{randomBytes}=require('node:crypto');
const f=JSON.parse(process.env.TEST_FIXTURE),p=f.ports,l=f.local,host='qa-protocol.example.invalid',out=process.env.TEST_OUT;
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
let win,wc;const checks=[],pass=s=>{checks.push(s);console.log('PASS '+s)};
async function until(fn,label,seconds=35){const deadline=Date.now()+seconds*1000;while(Date.now()<deadline){try{const v=await fn();if(v)return v}catch{}await sleep(150)}throw Error('Timed out '+label);}
const js=code=>wc.executeJavaScript(code);
async function api(endpoint,method='GET',body,rev,expected=200){
 const response=await js(`(async()=>{const s=await fetch('/api/v1/session').then(r=>r.json());const r=await fetch('/api/v1'+${JSON.stringify(endpoint)},{method:${JSON.stringify(method)},headers:{'X-CSRF-Token':s.csrf_token,'Content-Type':'application/json',...${JSON.stringify(rev?{'If-Match':'"'+rev+'"'}:{})}},...${JSON.stringify(body===undefined?{}:{body:JSON.stringify(body)})}});return {status:r.status,data:await r.json().catch(()=>null)}})()`);
 assert.equal(response.status,expected,'unexpected HTTP status '+endpoint);return response.data;
}
const click=(text,scope='document')=>until(()=>js(`(()=>{const b=[...${scope}.querySelectorAll('button')].find(e=>e.textContent.trim()===${JSON.stringify(text)}&&!e.disabled&&e.getClientRects().length);if(!b)return false;b.click();return true})()`),text);
const change=(sel,value)=>js(`(()=>{const el=document.querySelector(${JSON.stringify(sel)});if(!el)return false;const proto=el instanceof HTMLSelectElement?HTMLSelectElement.prototype:HTMLInputElement.prototype;Object.getOwnPropertyDescriptor(proto,'value').set.call(el,${JSON.stringify(value)});el.dispatchEvent(new Event(el instanceof HTMLSelectElement?'change':'input',{bubbles:true}));return true})()`);
const attr=selector=>js(`document.querySelector(${JSON.stringify(selector)})?.click()`);
const confirmNext=()=>js("(()=>{const prior=window.confirm;window.confirm=()=>{window.confirm=prior;return true}})()");
const base=id=>`serverAddr="127.0.0.1"\nserverPort=${p.bind}\nclientID="${id}"\nauth.token="${f.token}"\ntransport.tls.enable=true\n`;
const proxy=(name,type,localPort,extra)=>`\n[[proxies]]\nname="${name}"\ntype="${type}"\nlocalIP="127.0.0.1"\nlocalPort=${localPort}\ntransport.useCompression=true\ntransport.useEncryption=true\n`+extra+'\n';
const visitor=(name,type,serverName,port,secret)=>`\n[[visitors]]\nname="${name}"\ntype="${type}"\nserverName="${serverName}"\nsecretKey="${secret}"\nbindAddr="127.0.0.1"\nbindPort=${port}\ntransport.useCompression=true\ntransport.useEncryption=true\n`;
const pub=base('qa-publisher')+proxy('qa-tcp','tcp',l.tcp,'remotePort='+p.remote_tcp)+proxy('qa-udp','udp',l.udp,'remotePort='+p.udp)+proxy('qa-http','http',l.http,'customDomains=["'+host+'"]')+proxy('qa-https','https',l.https,'customDomains=["'+host+'"]')+proxy('qa-mux','tcpmux',l.tcp,'multiplexer="httpconnect"\ncustomDomains=["qa-mux.example.invalid"]\nhttpPassword="'+f.muxpass+'"')+proxy('qa-stcp','stcp',l.tcp,'secretKey="'+f.secret+'"')+proxy('qa-sudp','sudp',l.udp,'secretKey="'+f.secret+'"');
const vis=base('qa-visitor')+visitor('local-stcp','stcp','qa-stcp',p.stcp,f.secret)+visitor('local-sudp','sudp','qa-sudp',p.sudp,f.secret);
const wrong=base('qa-wrong-visitor')+visitor('wrong-stcp','stcp','qa-stcp',p.wrong_stcp,randomBytes(24).toString('hex'));
const create=(name,config_toml)=>api('/profiles','POST',{name,enabled:true,auto_start:false,version:'0.72.1',config_toml});
function tcp(port,payload=randomBytes(32768),connect=null){return new Promise(resolve=>{
 const s=net.createConnection({host:'127.0.0.1',port});let initial=!!connect,buffer=Buffer.alloc(0),done=false;
 function finish(ok){if(!done){done=true;s.destroy();resolve(ok)}}
 s.on('connect',()=>s.write(connect||payload));s.on('data',b=>{buffer=Buffer.concat([buffer,b]);if(initial){const i=buffer.indexOf('\r\n\r\n');if(i<0)return;const header=buffer.slice(0,i).toString();if(!/^HTTP\/1\.[01] 200/.test(header)){finish(false);return}initial=false;buffer=buffer.slice(i+4);s.write(payload)}if(buffer.length>=payload.length)finish(buffer.equals(payload))});
 s.setTimeout(1800,()=>finish(false));s.on('error',()=>finish(false));s.on('end',()=>finish(false));s.on('close',()=>finish(false));
})}
function udp(port,payload=randomBytes(512)){return new Promise(resolve=>{
 const s=dgram.createSocket('udp4');let done=false;const t=setTimeout(()=>finish(false),1800);
 function finish(ok){if(!done){done=true;clearTimeout(t);s.close();resolve(ok)}}
 s.on('error',()=>finish(false));s.once('message',(b,r)=>finish(r.address==='127.0.0.1'&&r.port===port&&b.equals(payload)));s.send(payload,port,'127.0.0.1',e=>{if(e)finish(false)});
})}
function web(port,tls=false,hostname=host){return new Promise(resolve=>{
 const opts={host:'127.0.0.1',port,path:'/qa?real=1',headers:{Host:hostname},timeout:1800};
 if(tls)Object.assign(opts,{servername:hostname,ca:fs.readFileSync(f.cert),rejectUnauthorized:true});
 const req=(tls?https:http).get(opts,res=>{let b=[];res.on('data',x=>b.push(x));res.on('end',()=>resolve(res.statusCode===200&&Buffer.concat(b).toString()===hostname+'\n/qa?real=1'))});
 req.on('error',()=>resolve(false));req.on('timeout',()=>req.destroy());
})}
const mux=(authorized=true)=>tcp(p.mux,randomBytes(8192),'CONNECT qa-mux.example.invalid HTTP/1.1\r\nHost: qa-mux.example.invalid\r\n'+(authorized?'Proxy-Authorization: Basic '+Buffer.from(':'+f.muxpass).toString('base64')+'\r\n':'')+'\r\n');
async function run(){
 await until(async()=>{win=BrowserWindow.getAllWindows()[0];wc=win?.webContents;return wc&&await js("!!document.querySelector('.sidebar')")},'authenticated dashboard');
 assert.equal((await api('/session')).authenticated,true);assert.equal(wc.getLastWebPreferences().sandbox,true);
 win.setContentSize(1280,800);wc.enableDeviceEmulation({screenPosition:'desktop',screenSize:{width:1280,height:800},viewSize:{width:1280,height:800},deviceScaleFactor:1,scale:1});
 await until(async()=>(await api('/versions/installed')).some(x=>x.version==='0.72.1'),'bundled core');
 const publisher=await create('QA seven protocol publisher',pub),visitorProfile=await create('QA private visitors',vis),wrongProfile=await create('QA wrong-key visitor',wrong);
 await api('/profiles/batch','POST',{ids:[publisher.id,visitorProfile.id,wrongProfile.id],action:'start'});
 await until(async()=>{const s=await api('/profiles/'+publisher.id+'/client-status');return s.proxies?.filter(x=>x.status.toLowerCase()==='running').length===7},'all seven native proxies registered',45);
 await until(()=>tcp(p.remote_tcp),'real TCP data');pass('TCP real echo');
 await until(()=>udp(p.udp),'real UDP data');pass('UDP real datagram echo');
 await until(()=>web(p.http),'HTTP virtual host');assert.equal(await web(p.http,false,'wrong.example.invalid'),false);pass('HTTP virtual host and wrong Host rejection');
 await until(()=>web(p.https,true),'HTTPS end-to-end certificate/SNI');assert.equal(await web(p.https,true,'wrong.example.invalid'),false);pass('HTTPS valid fixture certificate/SNI and wrong SNI rejection');
 await until(()=>mux(true),'TCPMux password-only auth');assert.equal(await mux(false),false);pass('TCPMUX real CONNECT echo and missing password rejection');
 await until(()=>tcp(p.stcp),'private STCP');assert.equal(await tcp(p.wrong_stcp),false);pass('STCP visitor correct key; wrong key cannot forward');
 await until(()=>udp(p.sudp),'private SUDP');pass('SUDP private visitor datagram echo');
 // Actual dedicated Prometheus listener: neither mock endpoint nor a Dashboard.
 const auth={server_url:'http://127.0.0.1:'+p.metrics+'/metrics',username:'monitor',password:f.dashpass};
 await api('/metrics/settings','PUT',auth);
 await until(async()=>{const s=await api('/metrics');return s.proxies?.some(x=>x.name==='qa-tcp'&&x.traffic_in_bytes>0)},'real dedicated metrics');
 assert.ok(!JSON.stringify(await api('/metrics/settings')).includes(f.dashpass));pass('dedicated FRPS metricsServer endpoint; real global counters and password not returned');
 const badSource=await api('/telemetry/sources','POST',{name:'Dedicated metrics only',...auth});
 await api('/telemetry/bindings/'+publisher.id,'PUT',{source_id:badSource.id});
 await until(async()=>{const x=await api('/telemetry');return x.sources?.some(s=>s.source_id===badSource.id&&s.status==='unavailable')},'metrics-only source cannot assert ownership');
 pass('metrics-only source rejected for per-profile ownership rather than falsely attributing bytes');
 // Create real authenticated Dashboard source through actual renderer form.
 wc.reload();await until(()=>js("!!document.querySelector('.sidebar')"),'reload UI');win.setContentSize(1280,800);wc.enableDeviceEmulation({screenPosition:'desktop',screenSize:{width:1280,height:800},viewSize:{width:1280,height:800},deviceScaleFactor:1,scale:1});await until(()=>js('innerWidth===1280&&innerHeight===800'),'reload viewport');
 await click('设置 / 关于');await click('监控');await click('新增监控源');
 await until(()=>js("!!document.querySelector('[role=dialog] input[type=url]')"),'source modal');
 assert.ok(await change('[role=dialog] input[placeholder*="家用"]','QA Dashboard ownership'));
 assert.ok(await change('[role=dialog] input[type=url]','http://127.0.0.1:'+p.dashboard+'/metrics'));
 const setInputs=await js(`(()=>{const d=document.querySelector('[role=dialog]');let inputs=[...d.querySelectorAll('input')];let user=inputs.find(e=>e.type==='text'&&e!==inputs[0]);let pass=inputs.find(e=>e.type==='password');if(!user||!pass)return false;const set=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;set.call(user,'monitor');user.dispatchEvent(new Event('input',{bubbles:true}));set.call(pass,${JSON.stringify(f.dashpass)});pass.dispatchEvent(new Event('input',{bubbles:true}));return true})()`);
 assert.ok(setInputs);await click('保存监控源',"document.querySelector('[role=dialog]')");
 const source=await until(async()=>(await api('/telemetry/settings')).sources.find(s=>s.name==='QA Dashboard ownership'),'Dashboard source created');
 assert.ok(source.has_password);pass('actual GUI saves authorized Dashboard source');
 // Configure exact profile source through API then view actual UI to validate
 // no accidental association by server address and no secret in source views.
 await api('/telemetry/bindings/'+publisher.id,'PUT',{source_id:source.id});
 const baseline=await until(async()=>{const s=await api('/telemetry');return s.proxies?.find(x=>x.profile_id===publisher.id&&x.name==='qa-tcp'&&x.attribution==='verified_current_owner'&&Number.isFinite(x.server_series_in_bytes)&&Number.isFinite(x.server_series_out_bytes))},'real ownership baseline',45);
 const payload=randomBytes(32768);assert.ok(await tcp(p.remote_tcp,payload));
 const delta=await until(async()=>{const s=await api('/telemetry');return s.proxies?.find(x=>x.profile_id===publisher.id&&x.name==='qa-tcp'&&x.observed_delta_in_bytes===payload.length&&x.observed_delta_out_bytes===payload.length)},'exact telemetry payload delta',30);
 assert.ok(delta.server_series_in_bytes>=baseline.server_series_in_bytes+payload.length);
 pass('verified actual FRPS owner and exact 32768-byte observed delta in each direction');
 // Real server and proxy probe, non-TCP cannot be falsely labeled TCP.
 assert.equal((await api('/profiles/'+publisher.id+'/probe','POST',{})).ok,true);
 assert.equal((await api('/profiles/'+publisher.id+'/probe','POST',{proxy_name:'qa-tcp'})).ok,true);
 assert.equal((await api('/profiles/'+publisher.id+'/probe','POST',{proxy_name:'qa-udp'})).ok,false);
 pass('server and fixed TCP remote probe succeed; UDP TCP probe refused');
 await click('连接与隧道');await change('#quick-profile',publisher.id);
 await click('流量');await until(()=>js("!!document.querySelector('.profile-telemetry')"),'real telemetry inspector');
 await js("document.querySelector('.profile-telemetry').scrollIntoView({block:'start'})");
 await until(()=>js("document.querySelector('.profile-telemetry')?.innerText.includes('归属已核实')"),'rendered verified telemetry inspector',40);
 assert.equal(await js("document.body.innerText.includes("+JSON.stringify(f.dashpass)+")"),false);pass('actual UI shows verified attributed telemetry; no dashboard credential rendered');
 // Proxy manager batch disable / restart then restore. Do not test HTTP TCP
 // probe against a fictional DNS domain; real HTTP Host/SNI tested above.
 await click('代理管理');await change('#quick-profile',publisher.id);
 await until(()=>js("!!document.querySelector('[aria-label=\"选择代理 qa-http\"]')"),'proxy rows');
 await attr('[aria-label="选择代理 qa-http"]');await attr('[aria-label="选择代理 qa-udp"]');
 await confirmNext();await click('批量禁用代理');
 await until(async()=>{const q=await api('/profiles/'+publisher.id+'/proxies');return q.proxies.filter(x=>['qa-http','qa-udp'].includes(x.name)).every(x=>!x.enabled)},'disabled selection durable');
 await until(()=>tcp(p.remote_tcp),'unrelated TCP after restart');
 assert.equal(await web(p.http),false);assert.equal(await udp(p.udp),false);pass('actual batch disables two configured protocols and retains unrelated TCP');
 await until(()=>js("!!document.querySelector('[aria-label=\"选择代理 qa-http\"]:not(:disabled)')"),'batch enable ready');
 await attr('[aria-label="选择代理 qa-http"]');await attr('[aria-label="选择代理 qa-udp"]');
 await confirmNext();await click('批量启用代理');
 await until(()=>web(p.http),'HTTP restored');await until(()=>udp(p.udp),'UDP restored');pass('actual batch re-enable restores live HTTP and UDP');
 // User explicitly entered fixture credentials; API summaries/logs must not leak them.
 for(const id of [publisher.id,visitorProfile.id,wrongProfile.id]){
  let dump=JSON.stringify(await api('/profiles/'+id+'/logs'));
  for(const secret of [f.secret,f.token,f.muxpass,f.dashpass])assert.ok(!dump.includes(secret),'captured log contains secret');
 }
 // Failed monitor credentials should return unavailable rather than stale zero;
 // no app profiles are modified as part of this read-only poll.
 await api('/telemetry/sources/'+source.id,'PUT',{name:source.name,server_url:source.server_url,username:'monitor',password:'invalid-test-only'});
 await until(async()=>{const s=await api('/telemetry');return s.sources?.some(x=>x.source_id===source.id&&x.status==='unavailable')},'wrong Dashboard creds rejected');
 assert.ok(await tcp(p.remote_tcp));pass('wrong telemetry credentials unavailable; real tunnel remains alive');
 // Stop and remove via authenticated APIs; Python independently verifies ports.
 await api('/profiles/batch','POST',{ids:[publisher.id,visitorProfile.id,wrongProfile.id],action:'stop'});
 await until(async()=>(await api('/runtime')).every(x=>!x.pid),'all managed frpc stopped');
 assert.equal(await tcp(p.remote_tcp),false);assert.equal(await tcp(p.stcp),false);assert.equal(await udp(p.sudp),false);assert.equal(await web(p.http),false);
 for(const id of [publisher.id,visitorProfile.id,wrongProfile.id]){const row=await api('/profiles/'+id);await api('/profiles/'+id,'DELETE',undefined,row.revision)}
 assert.equal((await api('/profiles')).length,0);assert.equal(Object.keys((await api('/telemetry/settings')).bindings).length,0);
 pass('all real forwarding stopped; three profiles removed and bindings cleaned');
 fs.writeFileSync(path.join(out,'protocol-results.json'),JSON.stringify({checks,scope:'Linux Ozone headless, real FRP and sanitized dialog substitutes; not native Windows or NAT',source_commit:require('node:child_process').execFileSync('git',['-C',process.env.TEST_REPO,'rev-parse','HEAD'],{encoding:'utf8'}).trim(),binary_sha256:process.env.TEST_BINARY_SHA256},null,2));app.quit();
}
if(process.env.TEST_MOCK_LOCK==='1')app.requestSingleInstanceLock=()=>true;
const Module=require('node:module'),load=Module._load,electron=require('electron');
Module._load=function(r,...args){if(r!=='electron')return load.call(this,r,...args);return new Proxy(electron,{get(t,k){if(k==='Tray')return class{constructor(){throw Error('headless no tray')}};if(k==='dialog')return {...t.dialog,showMessageBox:async()=>({response:0})};return Reflect.get(t,k)}})};
require(path.join(process.env.TEST_REPO,'electron/main.cjs'));
app.whenReady().then(run).catch(e=>{let safe=String(e.stack??e);for(const s of [f.token,f.secret,f.dashpass,f.muxpass])safe=safe.replaceAll(s,'[REDACTED]');console.error(safe);fs.writeFileSync(path.join(out,'protocol-error.txt'),safe);app.quit()});
