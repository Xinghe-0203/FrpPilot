// TEST-ONLY Electron entry: loads the real shell unmodified, with no packaged hooks,
// preload/Node APIs in the renderer, open debug port, or relaxed sandbox settings.
'use strict';
const { app, BrowserWindow }=require('electron');
const fs=require('node:fs'), net=require('node:net'), path=require('node:path');
const {randomBytes}=require('node:crypto');
const assert=require('node:assert/strict');
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
const out=process.env.TEST_OUT;
const results={platform:process.platform,electron:process.versions.electron,chromium:process.versions.chrome,
  source_commit:require('node:child_process').execFileSync('git',['-C',process.env.TEST_REPO,'rev-parse','HEAD'],{encoding:'utf8'}).trim(),
  rust_binary_sha256:process.env.TEST_BINARY_SHA256,
  scope:'Linux Ozone headless; synthetic text insertion; not physical Windows, IME or WebView2'};
const testPreferences=process.env.TEST_PREFERENCES==='1',reopened=process.env.TEST_REOPEN==='1';
results.preferences_expected=testPreferences;
results.mode=reopened?'reopen':'broad';
results.shell_file_sha256=Object.fromEntries(fs.readdirSync(path.join(process.env.TEST_REPO,'electron')).filter(n=>n.endsWith('.cjs')).sort().map(n=>[n,require('node:crypto').createHash('sha256').update(fs.readFileSync(path.join(process.env.TEST_REPO,'electron',n))).digest('hex')]));
const t0=performance.now();

const failed=async(s)=>{ const safe=String(s.stack??s).replaceAll(process.env.TEST_TOKEN,'[REDACTED]');fs.writeFileSync(path.join(out,'failure.txt'),safe);console.error(safe);app.quit();};
let win,wc,saveDirectory=process.env.TEST_SAVE,savePickerCalls=0,holdPicker=false,pickerResolve=null;
const checks=[];
const pass=name=>{checks.push(name);console.log('PASS '+name);};
const changedValue=(selector,value)=>js(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(!e)return false;const proto=e instanceof HTMLSelectElement?HTMLSelectElement.prototype:e instanceof HTMLTextAreaElement?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;Object.getOwnPropertyDescriptor(proto,'value').set.call(e,${JSON.stringify(value)});e.dispatchEvent(new Event(e instanceof HTMLSelectElement?'change':'input',{bubbles:true}));return true})()`);
async function pickFile(selector,file){
  wc.debugger.attach('1.3');
  try{
    const {root}=await wc.debugger.sendCommand('DOM.getDocument');
    const {nodeId}=await wc.debugger.sendCommand('DOM.querySelector',{nodeId:root.nodeId,selector});
    assert.ok(nodeId,'file input absent');
    await wc.debugger.sendCommand('DOM.setFileInputFiles',{nodeId,files:[file]});
  }finally{wc.debugger.detach()}
}
async function allowConfirm(answer=true){
  // Headless Chromium has no usable native confirmation UI. The test accepts
  // only the next scripted confirmation, then restores normal behavior.
  await js(`(()=>{const prior=window.confirm;window.confirm=()=>{window.confirm=prior;return ${answer}}})()`);
}
async function realClickButton(text){
  const p=await js(`(()=>{const b=[...document.querySelectorAll('button')].find(b=>b.textContent.trim()===${JSON.stringify(text)}&&!b.disabled);if(!b)return null;b.scrollIntoView({block:'center'});const r=b.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()`);
  assert.ok(p);
  wc.debugger.attach('1.3');
  try{
    await wc.debugger.sendCommand('Input.dispatchMouseEvent',{type:'mousePressed',button:'left',clickCount:1,...p});
    await wc.debugger.sendCommand('Input.dispatchMouseEvent',{type:'mouseReleased',button:'left',clickCount:1,...p});
  }finally{wc.debugger.detach()}
}
async function saved(name){
  const file=path.join(saveDirectory,name);
  await until(()=>fs.existsSync(file),'native export '+name);
  return fs.readFileSync(file,'utf8');
}
async function waitClosed(port){
  return until(async()=>{try{return !await echo(port)}catch{return true}},'relay stopped');
}

async function until(test,name,n=200) {
  for(let i=0;i<n;i++) { try {const r=await test(); if(r)return r;}catch{} await sleep(100);}
  throw new Error('Timeout: '+name);
}
const js=code=>wc.executeJavaScript(code);
const btn=(text,scope='document')=>js(`(()=>{const b=Array.from(${scope}.querySelectorAll('button')).find(b=>b.textContent.trim()===${JSON.stringify(text)}&&!b.disabled&&b.getClientRects().length>0);if(!b)return false;b.click();return true})()`);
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
async function echo(port=process.env.TEST_REMOTE){
 const payload=randomBytes(131072);
 return new Promise((ok,no)=>{let chunks=[],bytes=0;
 const s=net.createConnection({host:'127.0.0.1',port:+port});s.setTimeout(5000);
 s.once('connect',()=>s.write(payload));s.on('data',b=>{chunks.push(b);bytes+=b.length;if(bytes>=payload.length){const same=Buffer.concat(chunks).equals(payload);s.destroy();ok(same);}});
 s.once('error',no);s.once('timeout',()=>s.destroy(Error('echo timeout')));s.once('close',()=>ok(false));});
}
async function assertPrefs(){
  assert.deepEqual(await api('/desktop-preferences'),{theme:'dark',effects:'reduced',metrics_interval_ms:30000});
  await until(()=>js("document.documentElement.dataset.theme==='dark' && document.documentElement.dataset.effects==='reduced'"),'persisted rendered preference');
}
async function run(){
 await until(async()=>{win=BrowserWindow.getAllWindows()[0];wc=win?.webContents;
 return wc&&/^http:\/\/127\.0\.0\.1:\d+\/$/.test(wc.getURL())&&await js("!!document.querySelector('.sidebar')");},'authenticated dashboard');
 const origin=wc.getURL();
 results.entry_to_ready_ms=Math.round(performance.now()-t0);results.started_at=new Date().toISOString();
 // rust-embed debug builds may read the dist directory rather than embed
 // bytes. Record which JS/CSS the real authenticated browser actually loaded.
 results.renderer_asset_sha256=await js(`(async()=>{
    const urls=[...document.querySelectorAll('script[src],link[rel=stylesheet][href]')].map(e=>new URL(e.src||e.href));
    const result={};
    for(const u of urls){
      if(u.origin!==location.origin||!u.pathname.startsWith('/assets/')||!new RegExp('^[A-Za-z0-9_.-]+[.](js|css)$').test(u.pathname.slice(8)))continue;
      const r=await fetch(u.href);if(!r.ok)throw Error('renderer asset unavailable');
      result[u.pathname]=Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',await r.arrayBuffer())),b=>b.toString(16).padStart(2,'0')).join('');
    }
    return result;
 })()`);
 assert.ok(Object.keys(results.renderer_asset_sha256).some(n=>n.endsWith('.js')));
 assert.ok(Object.keys(results.renderer_asset_sha256).some(n=>n.endsWith('.css')));
 wc.enableDeviceEmulation({screenPosition:'desktop',screenSize:{width:1280,height:800},viewSize:{width:1280,height:800},deviceScaleFactor:1,scale:1});
 await until(()=>js('innerWidth===1280&&innerHeight===800'),'controlled CSS viewport');
 const prefs=wc.getLastWebPreferences();
 assert.equal(prefs.sandbox,true);assert.equal(prefs.contextIsolation,true);
 assert.equal(await js("typeof require +':'+typeof process"),'undefined:undefined');assert.equal((await api('/session')).authenticated,true);
 if(reopened){
  const profiles=await api('/profiles');assert.equal(profiles.length,4);
  assert.equal(profiles.filter(p=>p.enabled).length,2);assert.ok(profiles.every(p=>!p.auto_start));
  const original=profiles.find(p=>p.name==='Electron · 导入回环');assert.ok(original);
  const stored=await api('/profiles/'+original.id);assert.ok(stored.config_toml.includes('长配置校验'));
  assert.equal((await api('/runtime')).filter(p=>p.pid).length,0);pass('same isolated profile reopens with four persisted configs; no unintended auto-start');
  if(testPreferences){await assertPrefs();pass('persisted theme, effects and sampling after complete process relaunch');}
  results.checks=checks;fs.writeFileSync(path.join(out,'reopened.json'),JSON.stringify(results,null,2));console.log(JSON.stringify(results));app.quit();return;
 }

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
 pass('renderer isolated; synthetic text/IME handling; bundled core installed');
 const config='serverAddr="127.0.0.1"\nserverPort='+process.env.TEST_FRPS+'\nauth.token="'+process.env.TEST_TOKEN+'"\ntransport.tls.enable=true\n[[proxies]]\nname="electron-echo"\ntype="tcp"\nlocalIP="127.0.0.1"\nlocalPort='+process.env.TEST_LOCAL+'\nremotePort='+process.env.TEST_REMOTE+'\ntransport.useCompression=true\ntransport.useEncryption=true\n';

 const first=await api('/profiles','POST',{name:'Electron · 本机回环验收',enabled:true,auto_start:false,version:'0.72.1',config_toml:config});
 const config2=config.replace('electron-echo','electron-echo-two').replace('remotePort='+process.env.TEST_REMOTE,'remotePort='+process.env.TEST_REMOTE2)+'# '+('长配置校验 '.repeat(4000))+'\n';
 // Real file import through Chromium's File input and React's onChange.
 // The native picker is unavailable in this headless environment; CDP grants
 // only this disposable fixture file. Use synthetic confirmation once.
 const importFile=path.join(saveDirectory,'import.toml');fs.writeFileSync(importFile,config2,{mode:0o600});
 await until(()=>btn('新建连接'),'second editor');
 await until(()=>js(`!!${input}`),'second editor ready');
 await changedValue('[role=dialog] input[maxlength="128"]','Electron · 导入回环');
 await changedValue('[role=dialog] select','latest');
 const over=path.join(saveDirectory,'oversize.toml');fs.writeFileSync(over,Buffer.alloc(262145,65),{mode:0o600});
 await pickFile('[role=dialog] input[type=file]',over);
 await until(()=>js("document.querySelector('[role=dialog] [role=alert]')?.innerText.includes('256 KiB')"),'oversize rejected');fs.unlinkSync(over);pass('oversize TOML rejected before save');
 if(testPreferences){
  // Exact-integrated frontend sanitizes malformed TOML parser details; tokens
  // must not show in error messages even if the draft itself includes them.
  const malformed=path.join(saveDirectory,'malformed.toml');fs.writeFileSync(malformed,'auth.token = "'+process.env.TEST_TOKEN,{mode:0o600});
  await allowConfirm();await pickFile('[role=dialog] input[type=file]',malformed);
  await until(()=>js("!!document.querySelector('[role=dialog] textarea')"),'malformed draft loaded');
  await until(()=>btn('保存配置',"document.querySelector('[role=dialog]')"),'malformed attempt');
  const hasAlert=await until(()=>js("!!document.querySelector('[role=dialog] [role=alert]')"),'parse validation alert');assert.ok(hasAlert);
  assert.equal(await js("document.querySelector('[role=dialog] [role=alert]').innerText.includes("+JSON.stringify(process.env.TEST_TOKEN)+")"),false);
  assert.equal((await api('/profiles')).length,1);fs.unlinkSync(malformed);pass('malformed TOML rejected without leaking fixture token');
 }
 await allowConfirm();await pickFile('[role=dialog] input[type=file]',importFile);
 await until(()=>js(`document.querySelector('[role=dialog] textarea')?.value===${JSON.stringify(config2)}`),'imported TOML exact content');
 await until(()=>btn('保存配置',"document.querySelector('[role=dialog]')"),'save imported profile');
 await until(()=>js("!document.querySelector('[role=dialog]')"),'profile editor saved');
 const list=await api('/profiles');
 assert.equal(list.length,2);const second=list.find(x=>x.name==='Electron · 导入回环');assert.ok(second);
 const readback=await api('/profiles/'+second.id);assert.ok(readback.config_toml.includes('electron-echo-two'));assert.ok(readback.config_toml===config2,'long fixture import altered');
 fs.unlinkSync(importFile);pass('second independent config imported through File input and saved');
 wc.reload();

 await until(()=>js("!!document.querySelector('#quick-profile')"),'profile selector');await changedValue('#quick-profile',first.id);await sleep(200);await until(()=>btn('启动连接'), 'homepage start');await until(echo,'real TCP echo');
 await until(()=>js("document.querySelector('.connection-hero')?.textContent.includes('已登录 FRPS')"),'connection registered');

 await writeShot('electron-connected.png');
 // Both distinct real profiles are selected from the connection list.
 await until(()=>btn('连接与隧道'),'connection list');
 await until(()=>js("!!document.querySelector('[aria-label=选择当前页全部连接]')"),'selection checkbox');
 await attr('[aria-label="选择当前页全部连接"]');
 await until(()=>btn('批量启动'),'bulk start');

 await until(()=>echo(process.env.TEST_REMOTE2),'second real relay');
 assert.ok(await echo());pass('two live concurrent TLS encrypted/compressed tunnels');
 const ownPids=new Set((await api('/runtime')).filter(r=>r.pid).map(r=>r.pid));
 // Existing relay processes are real and independently owned by our test
 // sidecar; PIDs are later checked after all tunnels have stopped.
 assert.equal(ownPids.size,2);results.initial_owned_frpc_pids=[...ownPids];
 // Fault injection is restricted to our own temporary, verified frpc child;
 // never signal a PID merely because a service returned an integer.
 const active=await until(async()=>(await api('/runtime')).find(r=>r.profile_id===first.id&&r.connection_state==='connected'&&r.pid),'first authenticated runtime');
 const ownedExe=fs.readlinkSync('/proc/'+active.pid+'/exe');
 const ownData=path.join(process.env.XDG_CONFIG_HOME,'FrpPilot-Electron','data')+path.sep;
 assert.ok(ownedExe.startsWith(ownData)&&path.basename(ownedExe)==='frpc','fault injection is not the temporary bundled core');
 const cmdline=fs.readFileSync('/proc/'+active.pid+'/cmdline','utf8');
 assert.ok(cmdline.includes(ownData),'fault injection child does not use our temporary data');
 process.kill(active.pid,'SIGKILL');
 const recovered=await until(async()=>(await api('/runtime')).find(r=>r.profile_id===first.id&&r.pid&&r.pid!==active.pid&&r.connection_state==='connected'&&r.crash_restarts>=1),'automatic crash recovery',300);
 ownPids.add(recovered.pid);assert.ok(await echo());assert.ok(await echo(process.env.TEST_REMOTE2));pass('isolated frpc crash recovered with new PID; second relay retained');
 assert.ok(await btn('运行日志'));await until(()=>js("document.querySelectorAll('.log-line').length>0"),'real frpc logs');
 assert.equal(await js("document.body.innerText.includes("+JSON.stringify(process.env.TEST_TOKEN)+")"),false);
 await until(()=>btn('下载脱敏日志'),'native diagnostics download');
 const diag=await saved('frp-pilot-diagnostics.txt');assert.ok(diag.length>0);assert.ok(!diag.includes(process.env.TEST_TOKEN),'diagnostics leaks secret');
 pass('native diagnostic export');
 // Verify real renderer log filter and actual pause control. Only a benign
 // one-off diagnostic is placed on the disposable cloud clipboard.
 await changedValue('input[placeholder="输入关键词或级别"]','no-match-qa-'+randomBytes(4).toString('hex'));
 await until(()=>js("document.querySelectorAll('.log-line').length===0"),'log search no matches');
 await changedValue('input[placeholder="输入关键词或级别"]','');
 await until(()=>btn('暂停轮询'),'pause logs');
 await until(()=>js("document.querySelector('.log-box')?.children.length>0"),'paused snapshot');
 await until(()=>btn('继续轮询'),'resume logs');pass('real log filter and pause/resume');
 // Test clipboard only through trusted CDP click. OS clipboard itself is
 // unavailable in many Linux headless environments; assert renderer result,
 // record host readback separately, and never expose clipboard contents.
 const clip=require('electron').clipboard;clip.clear();
 await realClickButton('复制脱敏日志');await sleep(300);
 results.clipboard_has_diagnostics=clip.readText().length>0;
 results.clipboard_focus=await js('document.hasFocus()');
 results.clipboard_notice=await js("Array.from(document.querySelectorAll('[role=status],[role=alert]')).map(n=>n.innerText).filter(x=>x.includes('复制')||x.includes('剪贴板')||x.includes('permission')).slice(-3)");
 results.clipboard_write_permission=await js("(async()=>{try{return (await navigator.permissions.query({name:'clipboard-write'})).state}catch{return 'unsupported'}})()");
 results.clipboard_write_probe=await wc.executeJavaScript("(async()=>{try{await navigator.clipboard.writeText('frppilot-qa-canary');return 'resolved'}catch(e){return e.name+': '+e.message}})()",true);
 results.clipboard_read_permission=await js("(async()=>{try{return (await navigator.permissions.query({name:'clipboard-read'})).state}catch{return 'unsupported'}})()");
 assert.equal(results.clipboard_write_permission,'granted');assert.equal(results.clipboard_write_probe,'resolved');
 assert.ok(results.clipboard_notice.some(x=>x.includes('已复制脱敏诊断日志')));
 assert.equal(results.clipboard_read_permission,'denied');pass('renderer clipboard sanitized-write allowed; clipboard-read denied; OS headless clipboard not asserted');
 console.log('CLIPBOARD '+JSON.stringify({has_diagnostics:results.clipboard_has_diagnostics,focus:results.clipboard_focus,notice:results.clipboard_notice,permission:results.clipboard_write_permission,probe:results.clipboard_write_probe}));
 clip.clear();
 await btn('配置文件');
 const select=await until(()=>js("!!document.querySelector('.toml-preview')"),'redacted config preview');
 assert.ok(select);
 const redacted=await until(()=>js("document.querySelector('.toml-preview')?.innerText.includes('serverPort')"),'redacted TOML content');
 assert.ok(redacted);assert.equal(await js("document.querySelector('.toml-preview').innerText.includes("+JSON.stringify(process.env.TEST_TOKEN)+")"),false);
 await until(()=>btn('导出脱敏'),'redacted TOML export');
 assert.ok(!(await saved('frpc.redacted.toml')).includes(process.env.TEST_TOKEN));
 const counters=savePickerCalls;fs.writeFileSync(path.join(saveDirectory,'frpc.redacted.toml'),'collision must remain');
 await until(()=>btn('导出脱敏'),'collision attempt');
 await until(()=>savePickerCalls>counters,'second picker');
 await sleep(600);assert.equal(await saved('frpc.redacted.toml'),'collision must remain');
 await allowConfirm();await until(()=>btn('查看 / 编辑完整 TOML'),'full TOML');
 await until(()=>js("!!document.querySelector('textarea.toml-editor')"),'raw editor');
 await allowConfirm();await until(()=>btn('导出完整配置'),'full export');
 assert.ok((await saved('frpc.toml')).includes(process.env.TEST_TOKEN),'explicit export absent expected fixture credential');
 pass('redacted + full TOML exports and duplicate-path refusal');
 if(testPreferences){
  const originalRaw=await js("document.querySelector('textarea.toml-editor').value");
  await changedValue('textarea.toml-editor',originalRaw+'\n# unsaved-qa-marker\n');
  // Cancel a lock with an unsaved draft, then explicitly accept discarding
  // that draft. The backend retains its prior config and locked DOM exposes
  // neither the editable textarea nor the generated token.
  await allowConfirm(false);await attr('[aria-label="锁定界面"]');await sleep(250);
  assert.equal((await api('/session')).authenticated,true);
  assert.equal(await js("document.querySelector('textarea.toml-editor').value.includes('unsaved-qa-marker')"),true);
  await allowConfirm();await attr('[aria-label="锁定界面"]');
  await until(()=>js("!!document.querySelector('a[href*=reconnect]')"),'dirty draft locked after explicit consent');
  assert.equal(await js("!!document.querySelector('textarea.toml-editor') || document.body.innerText.includes("+JSON.stringify(process.env.TEST_TOKEN)+")"),false);
  await attr('a[href*=reconnect]');await until(async()=>wc.getURL()===origin&&await js("!!document.querySelector('.sidebar')"),'post-draft reconnect');
  const storedProfiles=await Promise.all([api('/profiles/'+first.id),api('/profiles/'+second.id)]);
  assert.ok(storedProfiles.every(p=>!p.config_toml.includes('unsaved-qa-marker')));pass('dirty lock warns; cancel retains local draft; accept locks and clears uncommitted secret');
 }else await btn('隐藏 / 放弃编辑');
 await until(()=>btn('设置 / 关于'),'settings');
 await until(()=>btn('备份与更新'),'backup tab');await until(()=>js("document.querySelector('#settings-panel-backup')?.hidden===false"),'visible backup panel');
 // The first action after native reconnect must still use the native
 // route even while the slower core catalog / health snapshot is pending.
 await js("(()=>{const prior=HTMLAnchorElement.prototype.click;HTMLAnchorElement.prototype.click=function(){HTMLAnchorElement.prototype.click=prior;window.__qaExportKind=this.pathname.includes('/__native/')?'native':this.pathname.includes('/exports/download/')?'web':'other';return prior.call(this)}})()");
 await until(()=>btn('脱敏模板'),'redacted backup');
 await until(()=>js("typeof window.__qaExportKind==='string'"),'first backup handoff route');
 assert.equal(await js("window.__qaExportKind"),'native','backup incorrectly selected web route after native reconnect');
 pass('early post-reconnect backup uses native handoff');
 const temple=await saved('frp-pilot-template.json');assert.ok(!temple.includes(process.env.TEST_TOKEN));assert.equal(JSON.parse(temple).redacted,true);
 await allowConfirm();await until(()=>btn('完整私有备份'),'private backup');
 const priv=await saved('frp-pilot-private-backup.json');assert.ok(priv.includes(process.env.TEST_TOKEN));assert.equal(JSON.parse(priv).profiles.length,2);
 await pickFile('input[aria-label="选择 JSON 备份"]',path.join(saveDirectory,'frp-pilot-private-backup.json'));
 await until(()=>js("document.body.innerText.includes('2 个配置已选择')"),'JSON backup loaded');
 await changedValue('#settings-panel-backup select','rename');
 await until(()=>btn('检查 / 预演'),'dry run');
 await until(()=>js("document.body.innerText.includes('2 个待新增')"),'backup preview');
 assert.equal((await api('/profiles')).length,2,'preview must not write');
 if(testPreferences){
   await changedValue('#settings-panel-backup select','skip');
   assert.ok(await js("Array.from(document.querySelectorAll('#settings-panel-backup button')).find(b=>b.textContent.trim()==='确认导入').disabled"));
   await changedValue('#settings-panel-backup select','rename');
   assert.ok(await js("Array.from(document.querySelectorAll('#settings-panel-backup button')).find(b=>b.textContent.trim()==='确认导入').disabled"));
   await until(()=>btn('检查 / 预演'),'fresh dry run after policy change');
   await until(()=>js("document.body.innerText.includes('2 个待新增')"),'new policy preview required');
   assert.equal((await api('/profiles')).length,2);pass('backup duplicate-policy change invalidates previous approval');
 }
 await allowConfirm();await until(()=>btn('确认导入'),'apply import');
 await until(async()=>(await api('/profiles')).length===4,'two restored copies');
 const copies=(await api('/profiles')).filter(p=>p.id!==first.id&&p.id!==second.id);assert.ok(copies.every(p=>!p.enabled&&!p.auto_start),'restore unexpectedly enabled');
 pass('native backups and real dry-run / renamed disabled restore');
 if(testPreferences){
  await until(()=>btn('常规'),'settings general');
  await until(()=>btn('夜间模式'),'dark theme');
  await until(async()=>(await api('/desktop-preferences')).theme==='dark','saved dark theme');
  await until(()=>js("!document.querySelector('#settings-panel-general select').disabled"),'effects selector ready');
  await changedValue('#settings-panel-general select','reduced');
  await until(async()=>(await api('/desktop-preferences')).effects==='reduced','saved visual effects');
  await until(()=>btn('监控'),'monitor settings');
  await until(()=>js("!!document.querySelector('#settings-panel-monitor select:has(option[value=\"30000\"])') && !document.querySelector('#settings-panel-monitor select:has(option[value=\"30000\"])').disabled"),'sampling controls ready');
  await changedValue('#settings-panel-monitor select:has(option[value="30000"])','30000');
  await until(async()=>(await api('/desktop-preferences')).metrics_interval_ms===30000,'saved sampling preference');
  await assertPrefs();await btn('备份与更新');pass('actual UI preference controls persisted in Rust service');
 }

 // Hold a *test-only* directory picker callback so the backend session
 // can be revoked while the saved attachment is waiting. The previous
 // destination is removed only inside our isolated test output directory.
 fs.unlinkSync(path.join(saveDirectory,'frp-pilot-private-backup.json'));
 holdPicker=true;await allowConfirm();await until(()=>btn('完整私有备份'),'pending backup export');
 await until(()=>!!pickerResolve,'pending native directory picker');
 await attr('[aria-label="锁定界面"]');
 await until(()=>js("!!document.querySelector('a[href*=reconnect]')"),'locked during pending export');
 pickerResolve({canceled:false,filePaths:[saveDirectory]});pickerResolve=null;holdPicker=false;await sleep(400);
 assert.ok(!fs.existsSync(path.join(saveDirectory,'frp-pilot-private-backup.json')),'revoked export published file');
 assert.equal(fs.readdirSync(saveDirectory).filter(f=>f.startsWith('.frppilot-')).length,0);
 await attr('a[href*=reconnect]');await until(async()=>wc.getURL()===origin&&await js("!!document.querySelector('.sidebar')"),'post-export reconnect');
 pass('native save revoked across lock; no leaked file or temp');
 await btn('总览');
 for(let n=0;n<3;n++){
 await attr('[aria-label="锁定界面"]');
 await until(()=>js("!!document.querySelector('a[href*=reconnect]')"),'locked');assert.equal((await api('/session')).authenticated,false);
 assert.equal(await js("(async()=>{const r=await fetch('/api/v1/profiles');return r.status})()"),401);
 await attr('a[href*=reconnect]'); await until(async()=>wc.getURL()===origin&&await js("!!document.querySelector('.sidebar')"),'native reconnect');assert.equal((await api('/session')).authenticated,true);
 if(!await echo()||!await echo(process.env.TEST_REMOTE2))throw Error('relay interrupted by lock/reconnect');
 }
 pass('three lock/reconnect cycles; both relays retained');
 if(testPreferences){await assertPrefs();pass('theme, effects and sampling retained across native reconnect');}

 // Exercise renderer protections against harmless disallowed navigations and
 // permissions. Never attempt remote network requests; use closed loopback.
 assert.equal(await js("!!window.open('http://127.0.0.1:1/')"),false);
 assert.equal(BrowserWindow.getAllWindows().length,1);
 assert.equal(await js("(async()=>{try{await fetch('http://127.0.0.1:1/');return false}catch{return true}})()"),true);
 await js("location.href='/__native/reconnect?extraneous=1'");
 await sleep(450);assert.equal(wc.getURL(),origin);
 assert.equal(await js("document.cookie.includes('frppilot_session')"),false);
 const geolocation=await js("(async()=>{try{return (await navigator.permissions.query({name:'geolocation'})).state}catch{return 'unsupported'}})()");
 assert.ok(geolocation==='denied'||geolocation==='unsupported');results.geolocation_permission=geolocation;
 assert.equal(await js("(async()=>{try{await fetch('/__native/startup');return false}catch{return true}})()"),true);
 pass('blocked untrusted window/navigation/fetch, direct native subresource, denied geolocation; HttpOnly session');

 // Cumulative CPU deltas for the same PIDs only; RSS sums double-count shared pages.
 const clk=Number(require('node:child_process').execFileSync('getconf',['CLK_TCK'],{encoding:'utf8'}));assert.ok(clk>0);
 const ticks=pid=>{try{const rest=fs.readFileSync('/proc/'+pid+'/stat','utf8').split(') ').at(-1).split(' ');return +rest[11]+ +rest[12]}catch{return null}};
 const before=new Map(app.getAppMetrics().map(m=>[m.pid,ticks(m.pid)]));
 const wall=performance.now();await sleep(2000);
 const metrics=app.getAppMetrics();
 const delta=metrics.reduce((s,m)=>{const a=before.get(m.pid),b=ticks(m.pid);return s+(Number.isFinite(a)&&Number.isFinite(b)?Math.max(0,b-a)/clk:0)},0);
 results.idle_cpu_sample={window_ms:Math.round(performance.now()-wall),same_pid_cpu_seconds_delta:+delta.toFixed(4)};results.electron_working_set_kib=metrics.reduce((a,v)=>a+(v.memory.workingSetSize??0),0);
 results.electron_process_count=metrics.length;
 await until(()=>btn('连接与隧道'),'connections again');
 await until(()=>js("!!document.querySelector('[aria-label=选择当前页全部连接]')"),'controls');
 await attr('[aria-label="选择当前页全部连接"]');await until(()=>btn('批量停止'),'batch stop');
 await waitClosed(process.env.TEST_REMOTE);await waitClosed(process.env.TEST_REMOTE2);pass('bulk stop closes both relay ports');
 await until(async()=>(await api('/runtime')).filter(r=>r.pid).length===0,'all frpc stopped');
 await until(()=>btn('清除选择'),'clear disabled restores from selection');
 await attr('[aria-label="选择 Electron · 本机回环验收"]');await attr('[aria-label="选择 Electron · 导入回环"]');
 await until(()=>btn('批量启动'),'retry after stop');
 await until(()=>echo(),'first tunnel restarted');await until(()=>echo(process.env.TEST_REMOTE2),'second tunnel restarted');
 const freshPids=(await api('/runtime')).filter(r=>r.pid).map(r=>r.pid);
 assert.equal(freshPids.length,2);freshPids.forEach(p=>ownPids.add(p));results.all_owned_frpc_pids=[...ownPids];
 pass('bulk restart after stop; app quit must close live tunnels');
 results.checks=checks;results.native_dialogs_mocked=true;results.verified_payload_bytes_minimum=13*131072;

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
    if(key==='dialog')return {...target.dialog,showOpenDialog:async()=>{savePickerCalls++;if(holdPicker)return await new Promise(r=>pickerResolve=r);return {canceled:false,filePaths:[saveDirectory]}},showMessageBox:(...a)=>{console.error('Native dialog substituted for headless test:',a.at(-1).message);return Promise.resolve({response:0});}};
    return Reflect.get(target,key);
  }});
};
require(path.join(process.env.TEST_REPO,'electron','main.cjs'));
results.native_dialogs_and_tray='headless substitutions for native picker, message boxes, one-shot confirmations and missing tray; real export service and writes';
app.whenReady().then(run).catch(failed);
