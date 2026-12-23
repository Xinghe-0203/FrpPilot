# Disposable native Windows CI only. This does not qualify the product or change UAC.
# The scheduled action is inert OS-protected PowerShell; token inspection happens
# in this existing administrator coordinator with query-only process/token access.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows'){throw 'Disposable GitHub-hosted Windows probe only.'}
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
$principal=[Security.Principal.WindowsPrincipal]::new($identity)
if(-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){throw 'Probe coordinator requires runner administrator.'}
$lua=Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name EnableLUA
Write-Output "TOKEN_PROBE_ENABLE_LUA=$lua"
if($lua -ne 1){throw 'Existing UAC must be enabled; no policy change made.'}
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
public static class FrpProbeToken {
 [DllImport("kernel32.dll",SetLastError=true)] static extern IntPtr OpenProcess(uint access,bool inherit,uint pid);
 [DllImport("kernel32.dll",SetLastError=true)] static extern bool CloseHandle(IntPtr h);
 [DllImport("kernel32.dll",SetLastError=true,CharSet=CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr h,uint flags,StringBuilder path,ref uint len);
 [DllImport("advapi32.dll",SetLastError=true)] static extern bool OpenProcessToken(IntPtr p,uint access,out IntPtr token);
 [DllImport("advapi32.dll",SetLastError=true)] static extern bool GetTokenInformation(IntPtr t,int c,IntPtr buf,int len,out int needed);
 [StructLayout(LayoutKind.Sequential)] struct SidAttr { public IntPtr Sid; public uint Attr; }
 [StructLayout(LayoutKind.Sequential)] struct GroupHeader { public uint Count; public SidAttr First; }
 public class Facts { public bool SidMatch; public int Session; public int Elevation; public int ElevationType; public int Integrity; public bool AdminEnabled; public bool AdminDenyOnly; }
 static IntPtr Read(IntPtr t,int c) {
  int n; GetTokenInformation(t,c,IntPtr.Zero,0,out n);
  if(n<=0 || n>1048576) throw new InvalidOperationException("Invalid token info length");
  IntPtr p=Marshal.AllocHGlobal(n);
  if(!GetTokenInformation(t,c,p,n,out n)){int e=Marshal.GetLastWin32Error();Marshal.FreeHGlobal(p);throw new Win32Exception(e);} return p;
 }
 static int Number(IntPtr t,int c){IntPtr p=Read(t,c);try{return Marshal.ReadInt32(p);}finally{Marshal.FreeHGlobal(p);}}
 static string Sid(IntPtr t,int c){IntPtr p=Read(t,c);try{return new SecurityIdentifier(Marshal.ReadIntPtr(p)).Value;}finally{Marshal.FreeHGlobal(p);}}
 public static Facts Inspect(uint pid,string expectedImage,string expectedSid){
  IntPtr proc=OpenProcess(0x1000,false,pid); if(proc==IntPtr.Zero)throw new Win32Exception(Marshal.GetLastWin32Error());
  IntPtr tok=IntPtr.Zero;
  try {
   uint len=32768;var image=new StringBuilder((int)len);
   if(!QueryFullProcessImageName(proc,0,image,ref len) || !String.Equals(image.ToString(),expectedImage,StringComparison.OrdinalIgnoreCase))throw new InvalidOperationException("Unexpected process image");
   if(!OpenProcessToken(proc,0x0008,out tok))throw new Win32Exception(Marshal.GetLastWin32Error());
   var f=new Facts(); f.SidMatch=String.Equals(Sid(tok,1),expectedSid,StringComparison.Ordinal);
   f.Session=Number(tok,12);f.Elevation=Number(tok,20);f.ElevationType=Number(tok,18);
   string il=Sid(tok,25);f.Integrity=Int32.Parse(il.Substring(il.LastIndexOf('-')+1));
   IntPtr groups=Read(tok,2);
   try {
    int count=Marshal.ReadInt32(groups);if(count<0 || count>4096)throw new InvalidOperationException("Invalid group count");
    int ofs=Marshal.OffsetOf(typeof(GroupHeader),"First").ToInt32();int size=Marshal.SizeOf(typeof(SidAttr));
    for(int i=0;i<count;i++){
     var sa=(SidAttr)Marshal.PtrToStructure(IntPtr.Add(groups,ofs+i*size),typeof(SidAttr));
     if(new SecurityIdentifier(sa.Sid).Value=="S-1-5-32-544"){f.AdminEnabled=(sa.Attr&4)!=0;f.AdminDenyOnly=(sa.Attr&16)!=0;}
    }
   }finally{Marshal.FreeHGlobal(groups);}
   if(f.Elevation<0 || f.Elevation>1 || f.ElevationType<1 || f.ElevationType>3)throw new InvalidOperationException("Invalid token facts");
   return f;
  }finally {if(tok!=IntPtr.Zero)CloseHandle(tok);CloseHandle(proc);}
 }
}
'@
$system=[Environment]::SystemDirectory
$exe=Join-Path $system 'WindowsPowerShell\v1.0\powershell.exe'
if(-not (Test-Path -LiteralPath $exe -PathType Leaf)){throw 'Protected system PowerShell missing.'}
if((Get-Item -LiteralPath $exe).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Unexpected system action reparse point.'}
$source='FrpPilot-ci-token-probe/v1'
$scheduler=New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder=$scheduler.GetFolder('\')
function Resolve-ProbeSid([string]$value){if($value -match '^S-1-'){return ([Security.Principal.SecurityIdentifier]::new($value)).Value};return ([Security.Principal.NTAccount]::new($value)).Translate([Security.Principal.SecurityIdentifier]).Value}
function Find-ProbeTask([string]$name){try{return $folder.GetTask($name)}catch{$e=$_.Exception;while($null -ne $e){if($e.HResult -in @(-2147024894,-2147024893,-2147216625)){return $null};$e=$e.InnerException};throw}}
function Assert-ProbeOwned($task,[string]$name,[string]$sid,[string]$expectedArgs,[int]$mode,[string]$kind){
  $d=$task.Definition
  if($task.Path -ine "\$name" -or $d.RegistrationInfo.Source -cne $source -or (Resolve-ProbeSid $d.Principal.UserId) -cne $sid -or $d.Principal.LogonType -ne $mode -or $d.Principal.RunLevel -ne 0 -or $d.Actions.Count -ne 1 -or $d.Triggers.Count -ne 1){throw 'Unexpected probe identity.'}
  $a=$d.Actions.Item(1);$t=$d.Triggers.Item(1)
  if($a.Type -ne 0 -or $a.Path -ine $exe -or $a.Arguments -cne $expectedArgs -or $a.WorkingDirectory -ine $system -or $t.Type -ne 8){throw 'Unexpected probe action.'}
  $sd=[Security.AccessControl.RawSecurityDescriptor]::new($task.GetSecurityDescriptor(4))
  if($null -eq $sd.DiscretionaryAcl){throw 'Missing probe task ACL.'}
  $allowed=@('S-1-5-18','S-1-5-32-544');if($kind -eq 'standard'){$allowed+=@($sid)}
  foreach($ace in $sd.DiscretionaryAcl){if($ace -isnot [Security.AccessControl.QualifiedAce] -or ($ace.AceQualifier -eq [Security.AccessControl.AceQualifier]::AccessAllowed -and $ace.SecurityIdentifier.Value -notin $allowed)){throw 'Unexpected probe task ACL.'}}
}
function Invoke-Probe($account,[Security.SecureString]$secret,[string]$kind,[int]$mode){
  $label=if($mode -eq 2){'S4U'}else{'PASSWORD'}
  $id=[Guid]::NewGuid().ToString('N');$name='FRPPilot-ci-token-'+$id
  $sid=$account.SID.Value
  # No user-provided argument, executable, file, profile, package, or secret.
  $scriptText="# $id`r`n[System.Threading.Thread]::Sleep(35000)`r`nexit 0"
  $encoded=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($scriptText))
  $taskArgs="-NoLogo -NoProfile -NonInteractive -EncodedCommand $encoded"
  $phase='prepare';$created=$false;$observed=$false;$cleaned=$false
  try {
    if($null -ne (Find-ProbeTask $name)){throw 'Unexpected probe name collision.'}
    $d=$scheduler.NewTask(0)
    $d.RegistrationInfo.Source=$source
    $d.RegistrationInfo.Description='Disposable read-only token probe'
    $d.Principal.UserId=$sid; $d.Principal.LogonType=$mode; $d.Principal.RunLevel=0
    $d.Settings.Enabled=$true;$d.Settings.AllowDemandStart=$true
    $d.Settings.DisallowStartIfOnBatteries=$false;$d.Settings.StopIfGoingOnBatteries=$false
    $d.Settings.RunOnlyIfNetworkAvailable=$false;$d.Settings.MultipleInstances=2
    $d.Settings.ExecutionTimeLimit='PT2M';$d.Settings.StartWhenAvailable=$false
    $trigger=$d.Triggers.Create(8);$trigger.Enabled=$true;$trigger.Delay='PT15S'
    $a=$d.Actions.Create(0);$a.Path=$exe;$a.Arguments=$taskArgs;$a.WorkingDirectory=$system
    # Different target account: Microsoft documents target password requirement.
    # S4U does not persist a password; PASSWORD stores OS-managed credentials
    # only until exact task deletion. Random fixture secret stays in memory.
    $phase='register';$bstr=[Runtime.InteropServices.Marshal]::SecureStringToBSTR($secret)
    try {
      $plain=[Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
      try {
        # Exact disposable standard account ACL matches the production task.
        # Admin comparator used coordinator-only DACL (already observed).
        $flags=if($kind -eq 'standard'){2}else{18}
        $sddl=if($kind -eq 'standard'){"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$sid)"}else{'D:P(A;;GA;;;SY)(A;;GA;;;BA)'}
        $task=$folder.RegisterTaskDefinition($name,$d,$flags,$sid,$plain,$mode,$sddl)
        $created=$true
      } finally {$plain=$null}
    } finally {[Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)}
    $phase='validate';Assert-ProbeOwned $task $name $sid $taskArgs $mode $kind
    $phase='run';$r=$task.Run($null);$r.Refresh();Write-Output ("TOKEN_PROBE_DEMAND account={0} logon={1} state={2}" -f $kind,$label,[int]$r.State)
    $phase='observe';$deadline=[DateTime]::UtcNow.AddSeconds(55);$matches=@();$previous=''
    do {
      $t=Find-ProbeTask $name;Assert-ProbeOwned $t $name $sid $taskArgs $mode $kind
      $snapshot=("{0}/{1}/{2}" -f $t.State,$t.GetInstances(0).Count,$t.LastTaskResult)
      if($snapshot -cne $previous){Write-Output ("TOKEN_PROBE_TASK account={0} logon={1} state={2} instances={3} result=0x{4:X8}" -f $kind,$label,[int]$t.State,[int]$t.GetInstances(0).Count,([long]$t.LastTaskResult -band 0xffffffffL));$previous=$snapshot}
      $matches=@(Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | Where-Object {$_.ExecutablePath -ieq $exe -and $null -ne $_.CommandLine -and $_.CommandLine.Contains($encoded)})
      if($matches.Count -gt 1){throw 'Ambiguous probe process.'}
      if($matches.Count -eq 1){break}
      Start-Sleep -Milliseconds 750
    } while([DateTime]::UtcNow -lt $deadline)
    if($matches.Count -ne 1){throw 'Probe process not observable.'}
    $f=[FrpProbeToken]::Inspect([uint32]$matches[0].ProcessId,$exe,$sid)
    Write-Output ("TOKEN_PROBE account={0} logon={1} sid_match={2} session={3} elevation={4} type={5} integrity={6} admin_enabled={7} admin_deny_only={8}" -f $kind,$label,$f.SidMatch,$f.Session,$f.Elevation,$f.ElevationType,$f.Integrity,$f.AdminEnabled,$f.AdminDenyOnly)
    if(-not $f.SidMatch -or $f.Session -ne 0){throw 'Probe did not prove expected noninteractive identity.'}
    $observed=$true
  } catch {
    $last=-1L;try{$t=Find-ProbeTask $name;if($null -ne $t){$last=[long]$t.LastTaskResult}}catch{}
    Write-Output ("TOKEN_PROBE_ERROR account={0} logon={1} phase={2} hresult={3} task_result={4}" -f $kind,$label,$phase,$_.Exception.HResult,$last)
  } finally {
    try {
      $t=Find-ProbeTask $name
      if($null -ne $t){
        if(-not $created){throw 'Probe creation was not confirmed; no unrelated task modification.'}
        Assert-ProbeOwned $t $name $sid $taskArgs $mode $kind
        $t.Enabled=$false
        $limit=[DateTime]::UtcNow.AddSeconds(65)
        do {$t=Find-ProbeTask $name;if($null -eq $t){break};if($t.GetInstances(0).Count -eq 0 -and $t.State -notin @(2,4)){break};Start-Sleep -Milliseconds 300}while([DateTime]::UtcNow -lt $limit)
        if($null -ne $t){
          Assert-ProbeOwned $t $name $sid $taskArgs $mode $kind
          if($t.GetInstances(0).Count -ne 0 -or $t.State -in @(2,4)){throw 'Probe still active; no unconditional deletion.'}
          $folder.DeleteTask($name,0)
        }
      }
      $cleaned=($null -eq (Find-ProbeTask $name))
    } catch {Write-Output ("TOKEN_PROBE_CLEANUP_ERROR account={0} logon={1} hresult={2}" -f $kind,$label,$_.Exception.HResult)}
  }
  Write-Output ("TOKEN_PROBE_CLEANUP account={0} logon={1} confirmed={2}" -f $kind,$label,$cleaned)
  return ($observed -and $cleaned)
}

function Invoke-ProbeAccount([string]$kind){
  $name='frpprobe'+[Guid]::NewGuid().ToString('N').Substring(0,10)
  $random=New-Object byte[] 32;$rng=[Security.Cryptography.RandomNumberGenerator]::Create()
  $rng.GetBytes($random);$rng.Dispose()
  $password=[Security.SecureString]::new()
  foreach($ch in ('Aa1!'+[Convert]::ToBase64String($random)).ToCharArray()){$password.AppendChar($ch)}
  $password.MakeReadOnly();[Array]::Clear($random,0,$random.Length)
  $u=$null;$ok=$true;$cleaned=$false
  try {
    if($null -ne (Get-LocalUser -Name $name -ErrorAction SilentlyContinue)){throw 'Fixture account collision.'}
    $u=New-LocalUser -Name $name -Password $password -Description 'Disposable FrpPilot CI token probe'
    if($u.SID.Value -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or $u.SID.Value.EndsWith('-500')){throw 'Unexpected fixture account identity.'}
    $admins=Get-LocalGroup -SID ([Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))
    if($kind -eq 'admin'){Add-LocalGroupMember -Group $admins -Member $u}
    $member=@(Get-LocalGroupMember -Group $admins | Where-Object {$_.SID.Value -ceq $u.SID.Value}).Count -eq 1
    if($member -ne ($kind -eq 'admin')){throw 'Fixture administrator membership not as requested.'}
    if($kind -eq 'standard'){
      $users=Get-LocalGroup -SID ([Security.Principal.SecurityIdentifier]::new('S-1-5-32-545'))
      if(@(Get-LocalGroupMember -Group $users|Where-Object {$null -ne $_.SID -and $_.SID.Value -ceq $u.SID.Value}).Count -eq 0){Add-LocalGroupMember -Group $users -Member $u}
      if(@(Get-LocalGroupMember -Group $users|Where-Object {$null -ne $_.SID -and $_.SID.Value -ceq $u.SID.Value}).Count -ne 1){throw 'Fixture Users membership not confirmed.'}
      # Real profile load in protected inert process; no parent secret env.
      $psi=[Diagnostics.ProcessStartInfo]::new()
      $psi.FileName=$exe;$psi.UseShellExecute=$false;$psi.CreateNoWindow=$true
      $psi.UserName=$name;$psi.Domain=$env:COMPUTERNAME;$psi.Password=$password;$psi.LoadUserProfile=$true
      $psi.WorkingDirectory=$system
      $init64=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('[System.Threading.Thread]::Sleep(8000);exit 0'))
      $psi.Arguments="-NoLogo -NoProfile -NonInteractive -EncodedCommand $init64"
      $psi.EnvironmentVariables.Clear()
      foreach($key in @('SystemRoot','WINDIR','SystemDrive','COMPUTERNAME','COMSPEC','ProgramData')){$value=[Environment]::GetEnvironmentVariable($key);if($null -ne $value){$psi.EnvironmentVariables[$key]=$value}}
      $proc=[Diagnostics.Process]::Start($psi)
      try{
        $f=[FrpProbeToken]::Inspect([uint32]$proc.Id,$exe,$u.SID.Value)
        Write-Output ("TOKEN_PROFILE standard sid_match={0} elevation={1} integrity={2} admin_enabled={3}" -f $f.SidMatch,$f.Elevation,$f.Integrity,$f.AdminEnabled)
        if(-not $f.SidMatch -or $f.Elevation -ne 0 -or $f.Integrity -ne 8192 -or $f.AdminEnabled){throw 'Standard profile worker not medium/nonadmin.'}
        if(-not $proc.WaitForExit(20000) -or $proc.ExitCode -ne 0){throw 'Profile initialization failed.'}
      } finally {$proc.Dispose()}
    }
    foreach($mode in @(2,1)){
      $out=@(Invoke-Probe $u $password $kind $mode)
      if($out.Count -eq 0){$ok=$false;continue}
      if($out.Count -gt 1){foreach($line in $out[0..($out.Count-2)]){if($line -is [string]){Write-Output $line}}}
      if($out[-1] -ne $true){$ok=$false}
    }
  } catch {$ok=$false;Write-Output ("TOKEN_PROBE_ACCOUNT_ERROR account={0} hresult={1}" -f $kind,$_.Exception.HResult)}
  finally {
    $password.Dispose()
    if($null -ne $u){try{Remove-LocalUser -SID $u.SID -ErrorAction Stop;$cleaned=($null -eq (Get-LocalUser -Name $name -ErrorAction SilentlyContinue))}catch{Write-Output ("TOKEN_PROBE_ACCOUNT_CLEANUP_ERROR account={0} hresult={1}" -f $kind,$_.Exception.HResult)}}
    else{$cleaned=($null -eq (Get-LocalUser -Name $name -ErrorAction SilentlyContinue))}
  }
  Write-Output ("TOKEN_PROBE_ACCOUNT_CLEANUP account={0} confirmed={1}" -f $kind,$cleaned)
  return ($ok -and $cleaned)
}

$all=$true
foreach($kind in @('standard')){
  $out=@(Invoke-ProbeAccount $kind)
  if($out.Count -gt 1){foreach($line in $out[0..($out.Count-2)]){if($line -is [string]){Write-Output $line}}}
  if($out.Count -eq 0 -or $out[-1] -ne $true){$all=$false}
}
if(-not $all){throw 'One or more isolated token probes/cleanup checks did not complete.'}
Write-Output 'TOKEN_PROBE_MATRIX_COMPLETE: diagnostic only, NOT production qualification.'
