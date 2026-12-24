// TEST-ONLY Electron entry: loads the real shell unmodified, with no packaged hooks,
// preload/Node APIs in the renderer, open debug port, or relaxed sandbox settings.
'use strict';
const { app, BrowserWindow }=require('electron');
const fs=require('node:fs'), net=require('node:net'), path=require('node:path');
const {randomBytes}=require('node:crypto');
const assert=require('node:assert/strict');
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
const t0=performance.now(), out=process.env.TEST_OUT;
const results={platform:process.platform,electron:process.versions.electron,chromium:process.versions.chrome,
  scope:'Linux Ozone headless; synthetic text insertion; not physical Windows, IME or WebView2'};
const failed=async(s)=>{ fs.writeFileSync(path.join(out,'failure.txt'),String(s.stack??s));console.error(String(s.message??s)); process.exitCode=1;app.quit();};
let win,wc;
async function until(test,name,n=200) {
  for(let i=0;i<n;i++) { try {const r=await test(); if(r)return r;}catch{} await sleep(100);}
  throw new Error('Timeout: '+name);
}
const js=code=>wc.executeJavaScript(code);
const btn=(text,scope='document')=>js(`(()=>{const b=Array.from(${scope}.querySelectorAll('button')).find(b=>b.textContent.trim()===${JSON.stringify(text)}&&!b.disabled);if(!b)return false;b.click();return true})()`);
const attr=(css)=>js(`document.querySelector(${JSON.stringify(css)})?.click()`);
const api=(suffix,method='GET',body=null)=>js(`(async()=>{const sess=await fetch('/api/v1/session').then(r=>r.json());const r=await fetch('/api/v1'+${JSON.stringify(suffix)},{method:${JSON.stringify(method)},headers:{'Content-Type':'application/json','X-CSRF-Token':sess.csrf_token},...${body===null?'{}':JSON.stringify({body:JSON.stringify(body)})}});if(!r.ok)throw Error('HTTP '+r.status);return r.json()})()`);
const input="document.querySelector('[role=dialog] input[maxlength=\"128\"]')";
const writeShot=async(name)=>{
  win.setContentSize(1280,800);
  wc.enableDeviceEmulation({screenPosition:'desktop',screenSize:{width:1280,height:800},viewSize:{width:1280,height:800},deviceScaleFactor:1,scale:1});
  await until(()=>js('innerWidth===1280&&innerHeight===800'),'capture CSS viewport');
  // Use in-process screenshot capture only; never expose a debugging network port.
  wc.debugger.attach('1.3');
  try{
    const shot=await wc.debugger.sendCommand('Page.captureScreenshot',{format:'png',captureBeyondViewport:true,clip:{x:0,y:0,width:1280,height:800,scale:1}});
    const png=Buffer.from(shot.data,'base64');assert.equal(png.readUInt32BE(16),1280);assert.equal(png.readUInt32BE(20),800);
    fs.writeFileSync(path.join(out,name),png);
  }finally{wc.debugger.detach()}
};
async function echo(){
 const payload=randomBytes(131072);
 return new Promise((ok,no)=>{let chunks=[],bytes=0;
 const s=net.createConnection({host:'127.0.0.1',port:+process.env.TEST_REMOTE});s.setTimeout(5000);
 s.once('connect',()=>s.write(payload));s.on('data',b=>{chunks.push(b);bytes+=b.length;if(bytes>=payload.length){const same=Buffer.concat(chunks).equals(payload);s.destroy();ok(same);}});
 s.once('error',no);s.once('timeout',()=>s.destroy(Error('echo timeout')));s.once('close',()=>ok(false));});
}
async function run(){
 await until(async()=>{win=BrowserWindow.getAllWindows()[0];wc=win?.webContents;
 return wc&&/^http:\/\/127\.0\.0\.1:\d+\/$/.test(wc.getURL())&&await js("!!document.querySelector('.sidebar')");},'authenticated dashboard');
 const origin=wc.getURL();
 results.entry_to_ready_ms=Math.round(performance.now()-t0);results.started_at=new Date().toISOString();
 wc.enableDeviceEmulation({screenPosition:'desktop',screenSize:{width:1280,height:800},viewSize:{width:1280,height:800},deviceScaleFactor:1,scale:1});
 await until(()=>js('innerWidth===1280&&innerHeight===800'),'controlled CSS viewport');
 const prefs=wc.getLastWebPreferences();
 assert.equal(prefs.sandbox,true);assert.equal(prefs.contextIsolation,true);
 assert.equal(await js("typeof require +':'+typeof process"),'undefined:undefined');assert.equal((await api('/session')).authenticated,true);
 await until(()=>btn('新建连接'),'new client'); await until(()=>js(`!!${input}`),'editor');
 await js(`${input}.focus()`); const times=[];let typed='';
 for(const c of Array.from('测试输入流畅度·窗口保持焦点。')){
  const t=performance.now();await wc.insertText(c);typed+=c;
  assert.equal(await js(`document.activeElement===${input}&&${input}.value`),typed);times.push(performance.now()-t);await sleep(180);
 }
 results.insert_and_readback_median_ms=+times.sort((a,b)=>a-b)[Math.floor(times.length/2)].toFixed(1);
 await js(`const el=${input};el.dispatchEvent(new CompositionEvent('compositionstart',{data:'候选',bubbles:true}));el.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',isComposing:true,bubbles:true,cancelable:true}));el.dispatchEvent(new CompositionEvent('compositionend',{data:'候选',bubbles:true}));`);
 assert.equal(await js(`${input}.value`),typed);
 await btn('取消',"document.querySelector('[role=dialog]')");await until(()=>js("!document.querySelector('[role=dialog]')"),'close editor');
 await until(async()=>(await api('/versions/installed')).some(x=>x.version==='0.72.1'),'bundled core');
 const config='serverAddr="127.0.0.1"\nserverPort='+process.env.TEST_FRPS+'\nauth.token="'+process.env.TEST_TOKEN+'"\ntransport.tls.enable=true\n[[proxies]]\nname="electron-echo"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort='+process.env.TEST_LOCAL+'\nremotePort='+process.env.TEST_REMOTE+'\ntransport.useCompression=true\ntransport.useEncryption=true\n';
 await api('/profiles','POST',{name:'Electron · 本机回环验收',enabled:true,auto_start:false,version:'0.72.1',config_toml:config});wc.reload();
 await until(()=>btn('启动连接'), 'homepage start');await until(echo,'real TCP echo');
 await until(()=>js("document.querySelector('.connection-hero')?.textContent.includes('已登录 FRPS')"),'connection registered');
 await writeShot('electron-connected.png');assert.ok(await btn('运行日志'));await until(()=>js("document.querySelectorAll('.log-line').length>0"),'real frpc logs');
 assert.equal(await js("document.body.innerText.includes("+JSON.stringify(process.env.TEST_TOKEN)+")"),false);
 await btn('总览'); await attr('[aria-label="锁定界面"]');
 await until(()=>js("!!document.querySelector('a[href*=reconnect]')"),'locked');assert.equal((await api('/session')).authenticated,false);
 await attr('a[href*=reconnect]'); await until(async()=>wc.getURL()===origin&&await js("!!document.querySelector('.sidebar')"),'native reconnect');assert.equal((await api('/session')).authenticated,true);
 if(!await echo())throw Error('relay interrupted by lock/reconnect');
 // Cumulative CPU deltas for the same PIDs only; RSS sums double-count shared pages.
 const clk=Number(require('node:child_process').execFileSync('getconf',['CLK_TCK'],{encoding:'utf8'}));assert.ok(clk>0);
 const ticks=pid=>{try{const rest=fs.readFileSync('/proc/'+pid+'/stat','utf8').split(') ').at(-1).split(' ');return +rest[11]+ +rest[12]}catch{return null}};
 const before=new Map(app.getAppMetrics().map(m=>[m.pid,ticks(m.pid)]));
 const wall=performance.now();await sleep(2000);
 const metrics=app.getAppMetrics();
 const delta=metrics.reduce((s,m)=>{const a=before.get(m.pid),b=ticks(m.pid);return s+(Number.isFinite(a)&&Number.isFinite(b)?Math.max(0,b-a)/clk:0)},0);
 results.idle_cpu_sample={window_ms:Math.round(performance.now()-wall),same_pid_cpu_seconds_delta:+delta.toFixed(4)};results.electron_working_set_kib=metrics.reduce((a,v)=>a+(v.memory.workingSetSize??0),0);
 results.electron_process_count=metrics.length;
 await until(()=>btn('停止连接'),'homepage stop');await until(async()=>{try{return !await echo();}catch{return true;}},'relay stopped');
 await until(()=>btn('启动连接'),'homepage restart');await until(echo,'restart relay');
 results.verified_payload_bytes=3*131072;
 fs.writeFileSync(path.join(out,'observations.json'),JSON.stringify(results,null,2));
 console.log(JSON.stringify(results));app.quit();
}
if(process.env.TEST_MOCK_LOCK==='1'){
  // Test runner only: Cloud seccomp denies AF_UNIX. Separate temp HOME per test.
  assert.equal(process.platform,'linux');app.requestSingleInstanceLock=()=>true;
}
results.native_single_instance_gate=process.env.TEST_MOCK_LOCK==='1'?'not tested (Cloud AF_UNIX restriction)':'enabled';
// No desktop panel/display exists in Ozone headless; exercise the shell's
// real fallback for missing tray. No bridge/auth/navigation stubs are installed.
const Module=require('node:module'), load=Module._load, electron=require('electron');
Module._load=function(request,...args){
  if(request!=='electron')return load.call(this,request,...args);
  return new Proxy(electron,{get(target,key){
    if(key==='Tray')return class { constructor(){throw Error('headless: no desktop panel');} };
    if(key==='dialog')return {showMessageBox:(...a)=>{console.error('Native dialog unavailable in headless test:',a.at(-1).message);return Promise.resolve({response:0});}};
    return Reflect.get(target,key);
  }});
};
try{require(path.join(process.env.TEST_REPO,'electron','main.cjs'));}finally{Module._load=load;}
results.native_dialogs_and_tray='not exercised (Ozone headless)';
app.whenReady().then(run).catch(failed);
