// FRP Pilot Electron experiment. No preload, no renderer IPC and no remote content.
'use strict';
const {app, BrowserWindow, session, Menu, Tray, dialog, shell} = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { randomUUID } = require('node:crypto');
const { OwnedService } = require('./service.cjs');
const { classifyNavigation, allowExternal } = require('./policy.cjs');
const { saveExport } = require('./save.cjs');
const smoke = process.argv.includes('--smoke-test');
const smokeDir = smoke ? fs.mkdtempSync(path.join(os.tmpdir(),'frppilot-electron-smoke-')) : null;
const root = smokeDir ?? path.join(app.getPath('appData'),'FrpPilot-Electron');
app.setName('FRP Pilot Electron'); app.setPath('userData',root); app.enableSandbox();
const data = path.join(root,'data');
const icon = path.join(__dirname,'icon.png');
const binary = path.join(app.isPackaged ? process.resourcesPath : path.join(__dirname,'dev-bin'), 'frp-pilot'+(process.platform==='win32'?'.exe':''));
let win, tray, service, closing=false, exitReady=false, exitCode=0, prefsBusy=false, failureShown=false;
const {loginStatus,setVerified}=require('./login.cjs');
const message = (w,options) => w && !w.isDestroyed() ? dialog.showMessageBox(w,options) : dialog.showMessageBox(options);
function show(){if(win && !win.isDestroyed()){ if(win.isMinimized())win.restore(); win.show(); win.focus(); }}
async function preferences() {
  if(smoke || prefsBusy || closing || !win) return;
  prefsBusy=true;
  try {
    const installedWindows=process.platform==='win32' && app.isPackaged;
    const status=installedWindows?await loginStatus():'off';
    const enabled=status==='on';
    const supported=installedWindows && (status==='on'||status==='off');
    const r=await message(win,{type:'info',title:'启动设置',message:'Electron 实验版启动设置',detail:(supported?'登录后启动：'+(enabled?'已开启':'已关闭'):(status==='disabled'?'登录后启动已在 Windows 启动应用中禁用，请在系统设置中更改':status==='conflict'?'登录启动项与当前安装不符，保持不变':'当前环境不提供登录启动设置'))+'。关闭窗口会保留托盘与隧道；从托盘退出才停止本实验版的连接。实验版使用独立数据，不接管正式版的登录前计划任务。',buttons:supported?['关闭',enabled?'关闭登录后启动':'开启登录后启动']:['关闭'],defaultId:0,cancelId:0});
    if(!closing && supported && r.response===1)await setVerified(app,status);
  } finally {prefsBusy=false;}
}
function brief(text){ if(!closing && win && !win.isDestroyed()) void message(win,{type:'info',message:text,buttons:['好']}); }
async function shutdown(code=0) {
  if(closing) return;
  closing=true; exitCode=code;
  if(win && !win.isDestroyed()) win.destroy();
  tray?.destroy();
  // Never force-kill frpc or terminate an independently owned service.
  if(service) {
    const stopped=service.stop();
    for(;;){
      let t;const done=await Promise.race([stopped.then(()=>true),new Promise(r=>{t=setTimeout(()=>r(false),15000);})]);
      clearTimeout(t);
      if(done){
        if(exitCode===0 && !service.cleanlyClosed){
          exitCode=5;
          if(!smoke)await message(null,{type:'warning',message:'本机服务未正常退出',detail:'无法确认所有隧道已停止。请在任务管理器中核对实验版进程。',buttons:['关闭']});
        }
        break;
      }
      if(smoke){console.error('Rust service graceful shutdown timed out');exitCode=4;break;}
      const r=await message(null,{type:'warning',message:'仍在等待本机服务安全停止',detail:'已请求关闭本实验版的后台连接。可以继续等待，或先退出界面；不会强杀其他服务。',buttons:['继续等待','仅退出界面'],defaultId:0,cancelId:0});
      if(r.response===1)break;
    }
  }
  exitReady=true; app.exit(exitCode);
}
function renderFailure(text) {
  if(closing || failureShown)return;
  failureShown=true;
  if(smoke) { console.error(text); void shutdown(3); return; }
  void message(null,{type:'error',message:text,detail:'现有正式版的数据与启动任务没有改动。',buttons:['退出']}).finally(()=>shutdown(1));
}
async function main() {
  if(process.platform==='win32') app.setAppUserModelId('io.frppilot.electron.experiment');
  const owned = new OwnedService(binary,data,smoke); service=owned;
  let boot;
  try {boot=await owned.ready;} catch {renderFailure('无法启动实验版的本机服务，请检查安装文件和数据目录。');return;}
  if(closing)return;
  if(!owned.live()){renderFailure('本机服务在连接之前退出。');return;}
  const expected=owned.origin;
  const ses=session.fromPartition('frppilot-'+randomUUID(),{cache:false});
  await ses.setProxy({mode:'direct'});
  if(!owned.live() || closing){if(!closing)renderFailure('服务在连接之前已停止。');return;}
  const w = new BrowserWindow({title:'FRP Pilot · Electron',width:1280,height:820,minWidth:560,minHeight:420,icon,show:false,backgroundColor:'#f6f8fc',webPreferences:{session:ses,contextIsolation:true,sandbox:true,nodeIntegration:false,nodeIntegrationInWorker:false,nodeIntegrationInSubFrames:false,webSecurity:true,allowRunningInsecureContent:false,webviewTag:false,devTools:false,navigateOnDragDrop:false,spellcheck:false}});
  win=w;
  const wc=w.webContents;
  const live=()=>!closing && owned.live() && win===w && !w.isDestroyed();
  const isRoot=()=> live() && wc.getURL()===expected+'/';
  const assertOwned=()=>{ if(!isRoot())throw Error('桌面会话已经改变');return true; };
  let bootstrapURL=boot, reconnecting=false, saving=false, allowShow=!process.argv.includes('--tray');
  wc.setUserAgent(wc.getUserAgent()+' FrpPilotElectron/1');
  ses.setPermissionRequestHandler((_w,_p,reply)=>reply(false)); ses.setPermissionCheckHandler(()=>false);
  ses.setDevicePermissionHandler(()=>false);
  ses.on('will-download',e=>e.preventDefault());
  wc.on('will-attach-webview',e=>e.preventDefault());
  // Block all requests outside this exact loopback service, including subresources, redirects
  // and subframes. The native bootstrap URL is one-use and never exposed to another renderer.
  ses.webRequest.onBeforeRequest((d,cb)=>{
    let ok=false;
    try {
      const u=new URL(d.url);
      if(live() && (d.webContentsId==null || d.webContentsId===wc.id) && u.origin===expected && !u.username && !u.password && d.resourceType!=='subFrame'){
        if(d.resourceType==='mainFrame'){
          ok=d.method==='GET' && (d.url===expected+'/' || d.url===bootstrapURL);
          if(ok && d.url===bootstrapURL) bootstrapURL=null;
        }else ok=!u.pathname.startsWith('/__native/') && u.pathname!=='/bootstrap' && !u.pathname.startsWith('/api/v1/desktop/');
      }
    }catch{}
    cb({cancel:!ok});
  });
  wc.setWindowOpenHandler(details=>{
    if(isRoot() && allowExternal(details.url)) void shell.openExternal(details.url).catch(()=>brief('未能在浏览器中打开官方链接。'));
    return {action:'deny'};
  });
  // Electron 45 exposes trusted frame metadata on the event itself; its
  // second (legacy) argument is a URL string, not a details object.
  wc.on('will-frame-navigate',e=>{if(e.isMainFrame!==true)e.preventDefault();});
  wc.on('will-redirect',(e,raw)=>{if(!live() || (typeof raw==='string'?raw:e.url)!==expected+'/')e.preventDefault();});
  wc.on('will-navigate',(e,raw)=>{
    const target=typeof raw==='string'?raw:e.url;
    const action=live() ? classifyNavigation(target,expected) : null;
    if(action?.kind==='page')return;
    e.preventDefault();
    if(!action || !isRoot() || e.isMainFrame!==true || (e.initiator!=null && e.initiator!==wc.mainFrame))return;
    void (async()=>{
      if(action.kind==='startup') return preferences();
      if(action.kind==='data-dir') {
        const info=await fs.promises.lstat(data), resolved=await fs.promises.realpath(data);
        if(!info.isDirectory() || info.isSymbolicLink() || path.relative(path.resolve(data),resolved)!=='')throw Error('数据目录已改变');
        assertOwned();const error=await shell.openPath(data); if(error)brief('无法打开数据目录。');return;
      }
      if(action.kind==='reconnect' && !reconnecting){
        reconnecting=true;
        try{const url=await owned.reconnect();assertOwned();bootstrapURL=url;await wc.loadURL(url);}
        finally{reconnecting=false; bootstrapURL=null;}return;
      }
      if(action.kind==='exports' && !saving){
        saving=true;
        try{const result=await saveExport({origin:expected,ticket:action.ticket,kind:action.kind,session:ses,window:w,assertOwned}); if(result)brief('所选文件已保存。');}
        finally{saving=false;}
      }
    })().catch(()=>brief('操作未完成。请确认服务和保存位置后再试。'));
  });
  owned.onExit=()=>{
    if(closing)return;
    if(!w.isDestroyed())w.destroy();
    void ses.clearStorageData().catch(()=>{});
    renderFailure('本机服务意外停止，界面已断开。请重新启动实验版。');
  };
  wc.on('render-process-gone',()=>{if(live())renderFailure('界面进程意外停止，请重新启动实验版。');});
  w.on('closed',()=>{if(win===w)win=null;});
  w.on('close',e=>{if(!closing && tray && !smoke){e.preventDefault();w.hide();}});
  Menu.setApplicationMenu(null);
  if(!smoke) {
    try{
      tray=new Tray(icon);tray.setToolTip('FRP Pilot · Electron');
      tray.setContextMenu(Menu.buildFromTemplate([{label:'打开管理界面',click:show},{label:'启动设置',click:()=>{show();void preferences().catch(()=>brief('启动设置未能更改。'));}},{type:'separator'},{label:'退出并停止实验版连接',click:()=>void shutdown()}]));
      tray.on('click',show);tray.on('double-click',show);
    }catch{tray=null;allowShow=true;}
  }
  try {
    await wc.loadURL(boot);boot=null;
    if(!live())return;
    if(allowShow && !smoke)w.show();
    if(smoke) {
      // Verify the actual authenticated React dashboard, lock, and the native
      // link-driven reattachment handshake; assertions run only in temp profile.
      const waitFor=async script=>{
        for(let n=0;n<120 && live();n++){
          if(isRoot()){
            try{if(await wc.executeJavaScript(script))return true;}catch{/* a navigation may have replaced the frame */}
          }
          await new Promise(ok=>setTimeout(ok,100));
        }
        return false;
      };
      const authenticated="(async()=>{const s=await fetch('/api/v1/session').then(r=>r.json());return s.authenticated===true && !!document.querySelector('.sidebar')})()";
      if(!await waitFor(authenticated))throw Error('authenticated dashboard not ready');
      if(!await wc.executeJavaScript("(()=>{const b=document.querySelector('button[aria-label=锁定界面]');if(!b)return false;b.click();return true})()"))throw Error('lock action missing');
      if(!await waitFor("(async()=>{const s=await fetch('/api/v1/session').then(r=>r.json());return !s.authenticated && !!document.querySelector('a[href$=reconnect]')})()"))throw Error('dashboard did not lock');
      if(!await wc.executeJavaScript("(()=>{const a=document.querySelector('a[href$=reconnect]');if(!a)return false;a.click();return true})()"))throw Error('reattach link missing');
      if(!await waitFor(authenticated))throw Error('dashboard failed to reattach');
      console.log('Electron authenticated desktop smoke passed (lock and native reconnect verified)'); await shutdown(0);
    }
  }catch{renderFailure('管理界面未通过本机会话验证。');}
}
app.on('before-quit',e=>{if(!exitReady){e.preventDefault();void shutdown();}});
app.on('window-all-closed',()=>{if(!tray && !closing && !smoke)app.quit();});
if(!smoke && !app.requestSingleInstanceLock()){app.exit(0);}
else{
  app.on('second-instance',show);app.on('activate',show);
  app.whenReady().then(main).catch(()=>renderFailure('应用启动失败。'));
}
