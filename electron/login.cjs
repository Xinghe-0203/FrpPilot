'use strict';
const path=require('node:path');
const {promisify}=require('node:util');
const execFile=promisify(require('node:child_process').execFile);
const keyName='FrpPilotElectronExperiment';
// Electron's launchItems can be filtered by executable, so cannot prove that a
// same-name registration for another executable is absent. Fixed read-only
// PowerShell inspects both registry views/hives; no values or credentials logged.
const probe=`
$ErrorActionPreference='Stop'
$found=$false;$denied=$false
foreach($view in @([Microsoft.Win32.RegistryView]::Registry32,[Microsoft.Win32.RegistryView]::Registry64)){
 foreach($hive in @([Microsoft.Win32.RegistryHive]::CurrentUser,[Microsoft.Win32.RegistryHive]::LocalMachine)){
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view)
  try{
   $key=$base.OpenSubKey('Software\\Microsoft\\Windows\\CurrentVersion\\Run',$false)
   if($null -ne $key){
    try{
     if($key.GetValueNames() -contains 'FrpPilotElectronExperiment'){
      $v=$key.GetValue('FrpPilotElectronExperiment',$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
      $expected=@(('"'+$env:FRPPILOT_CHECK_EXE+'" --tray'),('"'+$env:FRPPILOT_CHECK_EXE+'" "--tray"'))
      if($env:FRPPILOT_CHECK_EXE -notmatch '\\s'){$expected+=($env:FRPPILOT_CHECK_EXE+' --tray')}
      if(($hive -ne [Microsoft.Win32.RegistryHive]::CurrentUser) -or ($key.GetValueKind('FrpPilotElectronExperiment') -ne [Microsoft.Win32.RegistryValueKind]::String) -or ($expected -inotcontains $v)){
       [Console]::Write('conflict');exit 0
      }
      $found=$true
     }
    }finally{$key.Dispose()}
   }
   foreach($bucket in @('Run','Run32')){
    $approval=$base.OpenSubKey(('Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\'+$bucket),$false)
    if($null -ne $approval){try{
     if($approval.GetValueNames() -contains 'FrpPilotElectronExperiment'){
      $val=$approval.GetValue('FrpPilotElectronExperiment')
      if($hive -ne [Microsoft.Win32.RegistryHive]::CurrentUser -or !($val -is [byte[]]) -or $val.Length -lt 1 -or ($val[0] -notin @(2,6))){$denied=$true}
     }
    }finally{$approval.Dispose()}}
   }
  }finally{$base.Dispose()}
 }
}
if($denied){[Console]::Write('disabled')}elseif($found){[Console]::Write('on')}else{[Console]::Write('off')}
`;
function options(){return {path:process.execPath,args:['--tray'],name:keyName};}
async function loginStatus(){
  const sysroot=process.env.SystemRoot;
  if(!sysroot || !path.win32.isAbsolute(sysroot))throw Error('无法读取系统启动设置');
  const {stdout}=await execFile(path.join(sysroot,'System32','WindowsPowerShell','v1.0','powershell.exe'),['-NoLogo','-NoProfile','-NonInteractive','-Command',probe],{timeout:6000,windowsHide:true,maxBuffer:2048,env:{...process.env,FRPPILOT_CHECK_EXE:process.execPath}});
  const s=stdout.trim(); if(!['on','off','conflict','disabled'].includes(s))throw Error('无法核对启动项');return s;
}
async function setVerified(app,before,read=loginStatus,canWrite=()=>true) {
  if(!['on','off'].includes(before) || await read()!==before || !canWrite())throw Error('启动设置已更改');
  const want=before==='off'?'on':'off'; const write=desired=>app.setLoginItemSettings({...options(),openAtLogin:desired==='on'});
  try{write(want); if(await read()!==want)throw Error('未完成');}
  catch(error){
    // Restore only a currently verified registration for this precise path/args;
    // never touch a foreign, disabled or indeterminate entry.
    if(await read().catch(()=>null)===want){write(before); if(await read()!==before)throw Error('启动设置未恢复，请核对系统启动项');}
    throw Error('未能确认启动设置，请核对系统启动项');
  }
}
module.exports={loginStatus,setVerified};
