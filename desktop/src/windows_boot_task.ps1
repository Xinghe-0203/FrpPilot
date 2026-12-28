param(
    [Parameter(Mandatory=$true)][ValidateSet('Status','Register','Start','Verify','Disable','Enable','Remove')][string]$Operation,
    [Parameter(Mandatory=$true)][string]$ExecutablePath,
    [Parameter(Mandatory=$true)][string]$DataDir,
    [Parameter(Mandatory=$true)][string]$ExpectedSid,
    [string]$TestId = ''
)
# Compiled into the desktop. Unelevated same-user task management; registration
# is performed explicitly by the protected administrative enrollment utility.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$script:FrpPhase = 'preflight'
trap { Write-Output ('FRP_TASK_ERROR '+$script:FrpPhase+' '+[string]$_.Exception.HResult); exit 1 }
$script:FrpPhase = 'identity'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
$sidMatch = $sid -ceq $ExpectedSid
$ordinarySid = $sid -match '^S-1-5-21-(\d+-){3}\d+$'
$builtinAdmin = $sid -match '-(500|501|503|504)$'
$whoami=Join-Path ([Environment]::SystemDirectory) 'whoami.exe'
$groups=@(& $whoami /groups /fo csv /nh)
if($LASTEXITCODE -ne 0){throw 'Cannot inspect actual user token groups.'}
$isElevated = [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$mediumIntegrity = @($groups | Where-Object { $_ -match 'S-1-16-8192(?:,|")' }).Count -eq 1
if (-not $sidMatch -or -not $ordinarySid -or $builtinAdmin -or $isElevated -or -not $mediumIntegrity) {
    Write-Output ("FRP_TASK_IDENTITY match={0} ordinary={1} rid500={2}" -f $sidMatch.ToString().ToLowerInvariant(),$ordinarySid.ToString().ToLowerInvariant(),$builtinAdmin.ToString().ToLowerInvariant())
    throw 'Current non-built-in user identity does not match intended task owner.'
}
if ($TestId -ne '' -and $TestId -cnotmatch '^[a-f0-9]{32}$') { throw 'Invalid isolated test ID.' }
$script:FrpPhase = 'paths'
$base = [IO.Path]::Combine([Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData), 'io.frppilot.desktop')
$expectedData = if ($TestId -eq '') { [IO.Path]::Combine($base,'service') } else { [IO.Path]::Combine($base, "boot-test-$TestId",'service') }
$DataDir = [IO.Path]::GetFullPath($DataDir)
$ExecutablePath = [IO.Path]::GetFullPath($ExecutablePath)
if ($DataDir -ine $expectedData -or $DataDir -match '["\r\n]' -or $ExecutablePath -match '["\r\n]' -or [IO.Path]::GetFileName($ExecutablePath) -ine 'frp-pilot.exe') {
    throw 'Unexpected fixed service or executable path.'
}
$expectedExe=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot\frp-pilot.exe'
if($ExecutablePath -ine $expectedExe){throw 'Only the protected machine-installed manager can own a boot task.'}
$exe = Get-Item -LiteralPath $ExecutablePath
if ($exe.PSIsContainer -or ($exe.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Not a regular manager executable.' }
# UAC-disabled or RID500 cannot guarantee LUA for an admin owner. Reject.
if ($Operation -eq 'Register') {
    $uac = Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name EnableLUA
    if ($uac -ne 1) { throw 'UAC is disabled; limited task token cannot be guaranteed.' }
}
$taskName = "FRP-Pilot-Boot-$sid"
if ($TestId -ne '') { $taskName = "$taskName-test-$TestId" }
$argsString = '--desktop-background --bind 127.0.0.1:0 --data-dir "' + $DataDir + '"'
$workingDir = [IO.Path]::GetDirectoryName($ExecutablePath)
$source = 'io.frppilot.desktop.boot.standard.v2'
$description = "FRP Pilot same-user pre-login manager ($sid)"
if(-not ('FrpTaskAcl' -as [type])){
Add-Type -TypeDefinition @'
using System;
using System.Security.AccessControl;
public static class FrpTaskAcl {
 public sealed class Facts {
  public bool Owner,Protected,Allowed,System,Admins,Target;
  public int Control,Inherited,SystemMask,AdminsMask,TargetMask;
  public bool ExactAcl {get{return Owner&&Allowed&&System&&Admins&&Target&&Inherited==0&&Full(SystemMask)&&Full(AdminsMask)&&Full(TargetMask);}}
  public bool Valid {get{return Protected&&ExactAcl;}}
 }
 static bool Full(int mask){return mask==0x1f01ff||mask==0x10000000||mask==0x101f01ff;}
 public static Facts Inspect(string sddl,string sid){
  var d=new RawSecurityDescriptor(sddl);var a=d.DiscretionaryAcl;var f=new Facts();
  string o=d.Owner==null?"":d.Owner.Value;
  f.Owner=o=="S-1-5-18"||o=="S-1-5-32-544"||o==sid;
  f.Control=(int)d.ControlFlags;f.Protected=(d.ControlFlags&ControlFlags.DiscretionaryAclProtected)!=0;
  f.Allowed=a!=null&&a.Count>0&&a.Count<=64;
  if(!f.Allowed)return f;
  for(int i=0;i<a.Count;i++){
   var e=a[i] as CommonAce;
   if(e==null||e.IsCallback||e.AceQualifier!=AceQualifier.AccessAllowed||e.AccessMask==0||(e.AceFlags&AceFlags.InheritOnly)!=0){f.Allowed=false;continue;}
   if((e.AceFlags&AceFlags.Inherited)!=0)f.Inherited++;
   string s=e.SecurityIdentifier.Value;
   if(s=="S-1-5-18"){f.System=true;f.SystemMask|=e.AccessMask;}
   else if(s=="S-1-5-32-544"){f.Admins=true;f.AdminsMask|=e.AccessMask;}
   else if(s==sid){f.Target=true;f.TargetMask|=e.AccessMask;}
   else f.Allowed=false;
  }
  return f;
 }
}
'@
}
$script:FrpPhase = 'scheduler'
$scheduler = New-Object -ComObject 'Schedule.Service'
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
function Get-Task {
    try { return $folder.GetTask($taskName) }
    catch {
        $e = $_.Exception
        while ($null -ne $e) {
            if ($e.HResult -in @(-2147024894,-2147024893,-2147216625)) { return $null }
            $e = $e.InnerException
        }
        throw
    }
}
function Resolve-Sid([string]$User) {
    if ($User -match '^S-1-') { return $User }
    return ([Security.Principal.NTAccount]::new($User)).Translate([Security.Principal.SecurityIdentifier]).Value
}
function Assert-Owned($Task) {
    $d = $Task.Definition
    $raw=[string]($Task.GetSecurityDescriptor(5))
    $facts=[FrpTaskAcl]::Inspect($raw,$sid)
    if(-not $facts.Valid){throw 'Task DACL owner, inheritance or identity is untrusted.'}
    if ($Task.Path -ine "\$taskName" -or $d.RegistrationInfo.Source -cne $source -or $d.RegistrationInfo.Description -cne $description -or
        (Resolve-Sid $d.Principal.UserId) -cne $sid -or $d.Principal.LogonType -ne 1 -or $d.Principal.RunLevel -ne 0 -or
        $d.Actions.Count -ne 1 -or $d.Triggers.Count -ne 1) { throw 'Conflicting scheduled task identity; no modification made.' }
    $a = $d.Actions.Item(1); $t = $d.Triggers.Item(1)
    if ($a.Type -ne 0 -or $a.Path -ine $ExecutablePath -or $a.Arguments -cne $argsString -or $a.WorkingDirectory -ine $workingDir -or
        $t.Type -ne 8 -or -not $t.Enabled -or [Xml.XmlConvert]::ToTimeSpan($t.Delay).TotalSeconds -ne 15 -or
        $d.Settings.MultipleInstances -ne 2 -or [Xml.XmlConvert]::ToTimeSpan($d.Settings.ExecutionTimeLimit).TotalSeconds -ne 0 -or
        [Xml.XmlConvert]::ToTimeSpan($d.Settings.RestartInterval).TotalSeconds -ne 60 -or $d.Settings.RestartCount -ne 3 -or
        $d.Settings.DisallowStartIfOnBatteries -or $d.Settings.StopIfGoingOnBatteries -or
        -not $d.Settings.AllowDemandStart -or -not $d.Settings.StartWhenAvailable -or $d.Settings.RunOnlyIfNetworkAvailable) {
        throw 'Conflicting scheduled task configuration; no modification made.'
    }
}
function Snapshot($Task, [bool]$Created) {
    if ($null -eq $Task) {
        return @{state='missing';enabled=$false;created=$Created;result=0;instances=0}
    }
    Assert-Owned $Task
    $state = switch ($Task.State) { 1 {'disabled'} 2 {'queued'} 3 {'ready'} 4 {'running'} default {throw 'Unknown scheduled task state.'} }
    return @{state=$state;enabled=[bool]$Task.Enabled;created=$Created;result=[long]$Task.LastTaskResult;instances=[int]$Task.GetInstances(0).Count}
}
$script:FrpPhase = 'lookup'
$task = Get-Task
$script:FrpPhase = 'ownership'
if ($null -ne $task) { Assert-Owned $task }
$created = $false
$script:FrpPhase = 'mutation'
switch ($Operation) {
    'Status' { }
    'Verify' {
        if ($null -eq $task -or -not $task.Enabled -or $task.State -ne 3 -or $task.GetInstances(0).Count) { throw 'Task not idle.' }
        $last = $task.LastRunTime
        $null = $task.Run($null)
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            Start-Sleep -Milliseconds 200
            $task = Get-Task
            if ($task.LastRunTime -ne $last -and $task.State -eq 3 -and !$task.GetInstances(0).Count) { break }
        } while ($timer.Elapsed.TotalSeconds -lt 15)
        if ($task.LastRunTime -eq $last) { throw 'No fresh task result.' }
    }
    'Register' { throw 'Use the protected administrative enrollment utility; desktop registration is disabled.' }
    'Start' {
        if ($null -eq $task -or -not $task.Enabled) { throw 'Owned task missing or disabled.' }
        if ($task.State -notin @(2,4)) { $null = $task.Run($null) }
        $task = Get-Task
    }
    'Disable' {
        if ($null -ne $task) { $task.Enabled = $false; $task = Get-Task }
    }
    'Enable' {
        if ($null -eq $task) { throw 'Owned task missing.' }
        $task.Enabled = $true; $task = Get-Task
    }
    'Remove' {
        if ($null -ne $task) {
            if ($task.State -in @(2,4) -or $task.GetInstances(0).Count -ne 0) { throw 'Owned task still active; request authenticated daemon shutdown first.' }
            $folder.DeleteTask($taskName,0)
            $task = Get-Task
            if ($null -ne $task) { throw 'Task removal was not confirmed.' }
        }
    }
}
$script:FrpPhase = 'snapshot'
Snapshot $task $created | ConvertTo-Json -Compress
