'use strict';
const fs=require('node:fs');
const path=require('node:path');
const unsafe=['no-sandbox','disable-setuid-sandbox','disable-gpu-sandbox','disable-web-security','allow-running-insecure-content','ignore-certificate-errors','ignore-certificate-errors-spki-list','remote-debugging-port','remote-debugging-pipe','inspect','inspect-brk'];
function launchAllowed(packaged, argv, hasSwitch){
  if(unsafe.some(hasSwitch))return false;
  // The packaged shell exposes only these switches. In particular Chromium
  // debugging, feature override and arbitrary extra startup switches are not
  // supported in a process which owns the bootstrap token.
  return !packaged || argv.length===0 || (argv.length===1 && ['--tray','--smoke-test'].includes(argv[0]));
}
function localAppData(value){
  if(typeof value!=='string' || !/^[A-Za-z]:\\[^:*?"<>|\x00-\x1f]*$/.test(value) || /(?:^|\\)\.{1,2}(?:\\|$)/.test(value) || value.includes('/'))
    throw Error('LOCALAPPDATA is not a valid local drive directory');
  const normalized=path.win32.normalize(value);
  if(path.win32.parse(normalized).root===normalized)throw Error('LOCALAPPDATA may not be a drive root');
  return normalized;
}
function assertDirectoryUnder(parent,name,create){
  const target=path.join(parent,name);
  if(create) {
    try{fs.mkdirSync(target,{mode:0o700});}catch(e){if(e.code!=='EEXIST')throw e;}
  }
  let stat;
  try{stat=fs.lstatSync(target);}catch(e){if(!create && e.code==='ENOENT')return target;throw e;}
  if(!stat.isDirectory()||stat.isSymbolicLink()||path.relative(target,fs.realpathSync.native(target))!=='')
    throw Error('Refusing redirected application directory');
  return target;
}
function prepareRoot(platform, appData, localData){
  const base=platform==='win32'?localAppData(localData):appData;
  if(!path.isAbsolute(base))throw Error('Invalid application data directory');
  // LocalAppData must exist; do not repair Windows profile layout or accept
  // roaming/UNC or local junction redirection implicitly.
  if(platform!=='win32')fs.mkdirSync(base,{recursive:true,mode:0o700});
  const resolved=fs.realpathSync.native(base);
  if(platform==='win32'){
    localAppData(resolved);
    if(path.relative(base,resolved)!=='')throw Error('Redirected LocalAppData is unsupported');
  }
  if(!fs.statSync(resolved).isDirectory())throw Error('Invalid application data directory');
  const root=assertDirectoryUnder(resolved,'FrpPilot-Electron',true);
  assertDirectoryUnder(root,'data',false);
  return root;
}
function activationState(trayOnly){
  let requested=!trayOnly, ready=false;
  return {
    request(){requested=true;return ready;},
    finish(trayAvailable){ready=true;return requested||!trayAvailable;},
  };
}
function bindSessionEnd(window,onEnd,service){
  // Confirmed native session end only. Never intercept query-session-end,
  // delay OS shutdown, or await work in the event callback.
  window.once('session-end',()=>{
    onEnd();
    try{void Promise.resolve(service.stop()).catch(()=>{});}catch{/* best effort; OS is ending the session */}
  });
}
module.exports={launchAllowed,localAppData,prepareRoot,activationState,bindSessionEnd};
