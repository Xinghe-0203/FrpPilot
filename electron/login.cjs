'use strict';
const path=require('node:path');
const {promisify}=require('node:util');
const execFile=promisify(require('node:child_process').execFile);
const keyName='FrpPilotElectronExperiment';
// Electron's launchItems can be filtered by executable, and its setter can
// delete/replace StartupApproved. Inspect both registry views/hives before
// any mutation. The explicitly requested repair writes only the missing
// literal HKCU Run value, never an approval value.
const probe=`
$ErrorActionPreference='Stop'
$name='FrpPilotElectronExperiment'
$runPath='Software\\Microsoft\\Windows\\CurrentVersion\\Run'
$approvalRoot='Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\'
$user=[Microsoft.Win32.RegistryHive]::CurrentUser
$native=[Microsoft.Win32.RegistryView]::Registry64
$kindString=[Microsoft.Win32.RegistryValueKind]::String
$expected=@(('"'+$env:FRPPILOT_CHECK_EXE+'" --tray'),('"'+$env:FRPPILOT_CHECK_EXE+'" "--tray"'))
if($env:FRPPILOT_CHECK_EXE -notmatch '\\s'){$expected+=($env:FRPPILOT_CHECK_EXE+' --tray')}
function Get-RegistrationState {
 $found=$false;$denied=$false;$entries=@()
 foreach($view in @([Microsoft.Win32.RegistryView]::Registry32,$native)){
  foreach($hive in @($user,[Microsoft.Win32.RegistryHive]::LocalMachine)){
   $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view)
   try{
    $key=$base.OpenSubKey($runPath,$false)
    if($null -ne $key){
     try{
      if($key.GetValueNames() -contains $name){
       $v=$key.GetValue($name,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
       if(($hive -ne $user) -or ($key.GetValueKind($name) -ne $kindString) -or ($expected -inotcontains $v)){
        return [pscustomobject]@{State='conflict';Approval=$null}
       }
       $found=$true
      }
     }finally{$key.Dispose()}
    }
    foreach($bucket in @('Run','Run32')){
     $approval=$base.OpenSubKey(($approvalRoot+$bucket),$false)
     if($null -ne $approval){try{
      if($approval.GetValueNames() -contains $name){
       $val=$approval.GetValue($name)
       $binary=($approval.GetValueKind($name) -eq [Microsoft.Win32.RegistryValueKind]::Binary -and $val -is [byte[]] -and $val.Length -eq 12)
       $encoded=$null;$first=-1
       if($binary){$encoded=[Convert]::ToBase64String($val);$first=[int]$val[0]}
       $entries+= [pscustomobject]@{Hive=$hive;View=$view;Bucket=$bucket;Bytes=$encoded;First=$first}
       if($hive -ne $user -or !$binary -or ($first -notin @(2,6))){$denied=$true}
      }
     }finally{$approval.Dispose()}}
    }
   }finally{$base.Dispose()}
  }
 }
 # The pinned Electron native implementation writes a 12-byte binary entry
 # beginning with 0x03 when disabled. Accept only that unambiguous disabled
 # representation in the canonical HKCU Run bucket. The shared 32-bit view
 # may expose the same record, but no differing/machine/Run32 record is safe.
 $canonical=@($entries|Where-Object {$_.Hive -eq $user -and $_.View -eq $native -and $_.Bucket -eq 'Run' -and $_.First -eq 3})
 $proof=$null
 if($canonical.Count -eq 1){
  $bytes=$canonical[0].Bytes
  if(@($entries|Where-Object {$_.Hive -ne $user -or $_.Bucket -ne 'Run' -or $_.Bytes -cne $bytes}).Count -eq 0){$proof=$bytes}
 }
 if($denied){
  if($found){return [pscustomobject]@{State='disabled';Approval=$proof}}
  if($null -ne $proof){return [pscustomobject]@{State='disabled_missing';Approval=$proof}}
  return [pscustomobject]@{State='blocked';Approval=$null}
 }
 if($found){return [pscustomobject]@{State='on';Approval=$null}}
 return [pscustomobject]@{State='off';Approval=$null}
}
$state=Get-RegistrationState
if($env:FRPPILOT_REPAIR_DISABLED -ne '1'){[Console]::Write($state.State);exit 0}
if($state.State -ne 'disabled_missing'){throw 'Expected an absent Run value and exact disabled approval'}
$base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($user,$native)
try{
 $run=$base.OpenSubKey($runPath,$true)
 if($null -eq $run){$run=$base.CreateSubKey($runPath)}
 try{
  $before=Get-RegistrationState
  if($before.State -ne 'disabled_missing' -or $before.Approval -cne $state.Approval -or ($run.GetValueNames() -contains $name)){throw 'Registration changed'}
  $command='"'+$env:FRPPILOT_CHECK_EXE+'" "--tray"'
  $run.SetValue($name,$command,$kindString)
  try{
   $after=Get-RegistrationState
   if($after.State -ne 'disabled' -or $after.Approval -cne $state.Approval){throw 'Disabled approval changed'}
   [Console]::Write('disabled')
  }catch{
   # Best effort exact rollback: never modify a foreign or edited value, nor
   # create/delete/alter any StartupApproved record.
   if(($run.GetValueNames() -contains $name) -and ($run.GetValueKind($name) -eq $kindString) -and ($run.GetValue($name,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) -ceq $command)){
    $run.DeleteValue($name,$true)
   }
   throw 'Repair could not be confirmed'
  }
 }finally{$run.Dispose()}
}finally{$base.Dispose()}
`;
function options(){return {path:process.execPath,args:['--tray'],name:keyName};}
async function runLoginProbe(executable,repair=false){
  const sysroot=process.env.SystemRoot;
  if(process.platform!=='win32'||!sysroot||!path.win32.isAbsolute(sysroot)||typeof executable!=='string'||!/^[A-Za-z]:\\[^"\x00-\x1f]*\.exe$/i.test(executable))throw Error('无法读取系统启动设置');
  const {stdout}=await execFile(path.join(sysroot,'System32','WindowsPowerShell','v1.0','powershell.exe'),['-NoLogo','-NoProfile','-NonInteractive','-EncodedCommand',Buffer.from(probe,'utf16le').toString('base64')],{timeout:6000,windowsHide:true,maxBuffer:2048,env:{...process.env,FRPPILOT_CHECK_EXE:executable,FRPPILOT_REPAIR_DISABLED:repair?'1':'0'}});
  const s=stdout.trim(); if(!['on','off','conflict','disabled','disabled_missing','blocked'].includes(s))throw Error('无法核对启动项');return s;
}
async function loginStatus(){return runLoginProbe(process.execPath);}
async function repairDisabled(before,read=loginStatus,canWrite=()=>true,repair=()=>runLoginProbe(process.execPath,true)){
  // The dialog may have stayed open while Windows Settings changed. Recheck
  // after consent; repair restores registration, not permission to launch.
  if(before!=='disabled_missing'||await read()!==before||!canWrite())throw Error('启动设置已更改');
  if(await repair()!=='disabled'||await read()!=='disabled')throw Error('无法确认恢复结果，请在 Windows 启动应用中核对');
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
module.exports={loginStatus,setVerified,repairDisabled,runLoginProbe};
