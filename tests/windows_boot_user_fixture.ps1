param(
    [switch]$Worker,
    [switch]$DiagnosticOnly,
    [string]$Pilot,
    [string]$Desktop,
    [string]$Archive,
    [string]$Python,
    [string]$TestId,
    [string]$MigrationBackup,
    [string]$Installer
)
# Disposable GitHub-hosted Windows qualification ONLY. Production has no
# identity override. Never alter UAC, token integrity, desktop ACL or broad policy. Only a temporary dedicated account is provisioned.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') { throw 'Ordinary-user boot fixture restricted to disposable hosted Windows CI.' }
function Get-IdentityFacts {
    $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    $admin=$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $groups=@(& "$env:SystemRoot\System32\whoami.exe" /groups /fo csv /nh)
    if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect actual Windows token.' }
    $medium=@($groups | Where-Object { $_ -match 'S-1-16-8192(?:,|")' }).Count -gt 0
    $high=@($groups | Where-Object { $_ -match 'S-1-16-(12288|16384)(?:,|")' }).Count -gt 0
    return @{sid=$sid; adminGroup=(@($groups | Where-Object { $_ -match 'S-1-5-32-544(?:,|")' }).Count -gt 0); ordinary=($sid -match '^S-1-5-21-(\d+-){3}\d+$' -and -not $sid.EndsWith('-500')); rid500=$sid.EndsWith('-500'); admin=$admin; medium=$medium; high=$high}
}
function Safe-Facts($facts,[string]$label) {
    Write-Output ("{0}: ordinary={1} rid500={2} admin_token={3} medium={4} high={5}" -f $label,$facts.ordinary,$facts.rid500,$facts.admin,$facts.medium,$facts.high)
}
function Get-Lua {
    return Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name EnableLUA
}
if ($Worker) {
    # Never inherit the metadata token into the preliminary identity/UAC
    # subprocesses. Restore only immediately before Python's seed harness.
    $metadata=$env:FRP_PILOT_CI_METADATA_TOKEN
    Remove-Item Env:FRP_PILOT_CI_METADATA_TOKEN -ErrorAction SilentlyContinue
    $facts=Get-IdentityFacts
    Safe-Facts $facts 'BOOT_WORKER_IDENTITY'
    $sameSid=$facts.sid -ceq $env:FRP_BOOT_EXPECTED_SID
    Write-Output "BOOT_WORKER_SAME_SID=$sameSid"
    if (-not $sameSid -or -not $facts.ordinary -or $facts.admin -or $facts.adminGroup -or -not $facts.medium -or $facts.high -or (Get-Lua) -ne 1) {
        throw 'Worker must be dedicated standard-user medium, with existing UAC enabled.'
    }
    # Alternate credential processes can inherit parent environment. Resolve
    # the loaded account's real profile through known-folder APIs instead.
    $local=[Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
    $profile=[Environment]::GetFolderPath([Environment+SpecialFolder]::UserProfile)
    if ([string]::IsNullOrWhiteSpace($local) -or [string]::IsNullOrWhiteSpace($profile)) { throw 'Worker profile was not loaded.' }
    $profileMatches=$local.StartsWith($profile+'\',[StringComparison]::OrdinalIgnoreCase)
    Write-Output "BOOT_WORKER_PROFILE_MATCH=$profileMatches"
    if (-not $profileMatches) { throw 'Worker known-folder profile mismatch.' }
    $env:LOCALAPPDATA=$local; $env:USERPROFILE=$profile
    $env:TEMP=Join-Path $local 'Temp'; $env:TMP=$env:TEMP
    $null=New-Item -ItemType Directory -Path $env:TEMP -Force
    Write-Output 'PASS dedicated standard account medium token and profile'
    if ($DiagnosticOnly) { return }
    if ($TestId -cnotmatch '^[a-f0-9]{32}$') { throw 'Invalid worker test ID.' }
    $env:FRP_BOOT_TEST_ID=$TestId
    $env:FRP_BOOT_FIXTURE_WORKER='1'
    $env:PYTHONDONTWRITEBYTECODE='1'
    # Python imports scrub scoped metadata token from child environment;
    # only the actual seed manager receives the credential.
    try {
        if($metadata){$env:FRP_PILOT_CI_METADATA_TOKEN=$metadata}
        & $Python (Join-Path $PSScriptRoot 'boot_daemon_e2e.py') --pilot $Pilot --archive $Archive --scheduler-script (Join-Path $PSScriptRoot 'windows_boot_task.ps1') --desktop $Desktop --migration-backup $MigrationBackup
        if($LASTEXITCODE -ne 0){throw "Ordinary-user boot fixture failed (exit=$LASTEXITCODE)."}
    } finally {
        Remove-Item Env:FRP_PILOT_CI_METADATA_TOKEN -ErrorAction SilentlyContinue
        $metadata=$null
    }
    return
}

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using System.Collections.Generic;
public static class FrpProbeToken {
 [DllImport("kernel32.dll",SetLastError=true)] static extern IntPtr OpenProcess(uint access,bool inherit,uint pid);
 [DllImport("kernel32.dll",SetLastError=true)] static extern bool CloseHandle(IntPtr h);
 [DllImport("kernel32.dll",SetLastError=true,CharSet=CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr h,uint flags,StringBuilder path,ref uint len);
 [DllImport("advapi32.dll",SetLastError=true)] static extern bool OpenProcessToken(IntPtr p,uint access,out IntPtr token);
 [DllImport("advapi32.dll",SetLastError=true)] static extern bool GetTokenInformation(IntPtr t,int c,IntPtr buf,int len,out int needed);
 [StructLayout(LayoutKind.Sequential)] struct SidAttr { public IntPtr Sid; public uint Attr; }
 [StructLayout(LayoutKind.Sequential)] struct GroupHeader { public uint Count; public SidAttr First; }
 public class Facts { public bool SidMatch; public int Session; public int Elevation; public int ElevationType; public int Integrity; public bool AdminEnabled; public bool AdminDenyOnly; public string[] GroupSids; }
 [DllImport("advapi32.dll",SetLastError=true,CharSet=CharSet.Unicode)] static extern bool LogonUserW(string user,string domain,IntPtr password,int logonType,int provider,out IntPtr token);
 public static int BatchLogon(string user,string domain,IntPtr password){
  IntPtr token=IntPtr.Zero;
  try {if(!LogonUserW(user,domain,password,4,0,out token))return Marshal.GetLastWin32Error();return 0;}
  finally {if(token!=IntPtr.Zero)CloseHandle(token);}
 }
 [StructLayout(LayoutKind.Sequential)] struct LsaString {public ushort Length,MaximumLength;public IntPtr Buffer;}
 [StructLayout(LayoutKind.Sequential)] struct LsaObjectAttributes {public uint Length;public IntPtr RootDirectory,ObjectName;public uint Attributes;public IntPtr SecurityDescriptor,SecurityQualityOfService;}
 [DllImport("advapi32.dll")] static extern uint LsaOpenPolicy(IntPtr system, ref LsaObjectAttributes attrs, uint rights, out IntPtr policy);
 [DllImport("advapi32.dll")] static extern uint LsaClose(IntPtr policy);
 [DllImport("advapi32.dll")] static extern uint LsaFreeMemory(IntPtr memory);
 [DllImport("advapi32.dll")] static extern uint LsaNtStatusToWinError(uint status);
 [DllImport("advapi32.dll")] static extern uint LsaEnumerateAccountsWithUserRight(IntPtr policy,ref LsaString right,out IntPtr buffer,out uint count);
 [DllImport("advapi32.dll")] static extern uint LsaAddAccountRights(IntPtr policy,byte[] sid,ref LsaString right,uint count);
 [DllImport("advapi32.dll")] static extern uint LsaRemoveAccountRights(IntPtr policy,byte[] sid,[MarshalAs(UnmanagedType.U1)] bool all,ref LsaString right,uint count);
 static LsaString Name(string s){return new LsaString{Length=(ushort)(s.Length*2),MaximumLength=(ushort)(s.Length*2+2),Buffer=Marshal.StringToHGlobalUni(s)};}
 static void Check(uint status){if(status!=0)throw new Win32Exception((int)LsaNtStatusToWinError(status));}
 static IntPtr Policy(uint access){var a=new LsaObjectAttributes();a.Length=(uint)Marshal.SizeOf(a);IntPtr p;Check(LsaOpenPolicy(IntPtr.Zero,ref a,access,out p));return p;}
 public static string[] AccountsWithRight(string right){
   if(right!="SeBatchLogonRight" && right!="SeDenyBatchLogonRight")throw new ArgumentException("Unexpected right");
   IntPtr p=Policy(0x0800|0x0001),b=IntPtr.Zero;var s=Name(right);uint count;
   try{uint status=LsaEnumerateAccountsWithUserRight(p,ref s,out b,out count);if(status==0x8000001A || status==0xC0000034)return new string[0];Check(status);
     if(count>65536)throw new InvalidOperationException("Too many accounts");var result=new List<string>();
     for(uint i=0;i<count;i++)result.Add(new SecurityIdentifier(Marshal.ReadIntPtr(b,(int)(i*IntPtr.Size))).Value);return result.ToArray();
   }finally{if(b!=IntPtr.Zero)LsaFreeMemory(b);Marshal.FreeHGlobal(s.Buffer);LsaClose(p);}
 }
 public static void SetBatchRight(string identity,bool add){
   var sid=new SecurityIdentifier(identity);if(!identity.StartsWith("S-1-5-21-")||identity.EndsWith("-500")||identity.EndsWith("-501"))throw new ArgumentException("Not isolated local-account SID");
   var b=new byte[sid.BinaryLength];sid.GetBinaryForm(b,0);
   IntPtr p=Policy(0x0800|0x0010);var s=Name("SeBatchLogonRight");
   try{Check(add?LsaAddAccountRights(p,b,ref s,1):LsaRemoveAccountRights(p,b,false,ref s,1));}
   finally{Marshal.FreeHGlobal(s.Buffer);LsaClose(p);}
 }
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
    var sids=new List<string>();
    for(int i=0;i<count;i++){
     var sa=(SidAttr)Marshal.PtrToStructure(IntPtr.Add(groups,ofs+i*size),typeof(SidAttr));
     sids.Add(new SecurityIdentifier(sa.Sid).Value);
     if(new SecurityIdentifier(sa.Sid).Value=="S-1-5-32-544"){f.AdminEnabled=(sa.Attr&4)!=0;f.AdminDenyOnly=(sa.Attr&16)!=0;}
    }
    f.GroupSids=sids.ToArray();
   }finally{Marshal.FreeHGlobal(groups);}
   if(f.Elevation<0 || f.Elevation>1 || f.ElevationType<1 || f.ElevationType>3)throw new InvalidOperationException("Invalid token facts");
   return f;
  }finally {if(tok!=IntPtr.Zero)CloseHandle(tok);CloseHandle(proc);}
 }
}
'@
if(-not $DiagnosticOnly){. (Join-Path $PSScriptRoot 'windows_nsis_test_helpers.ps1')}
$runner=Get-IdentityFacts
Safe-Facts $runner 'BOOT_RUNNER_IDENTITY'
$lua=Get-Lua
Write-Output "BOOT_RUNNER_ENABLE_LUA=$lua"
if($lua -ne 1){
    throw 'Existing hosted Windows runner has UAC disabled. Production split-token pre-login qualification cannot be proven; no UAC changes made.'
}
if(-not $runner.admin){throw 'CI account provisioning requires runner administrator privileges.'}
$id=[Guid]::NewGuid().ToString('N')
$name="frpbt"+$id.Substring(0,12)
$random=New-Object byte[] 32
$rng=[Security.Cryptography.RandomNumberGenerator]::Create()
$rng.GetBytes($random); $rng.Dispose()
$password=[SecureString]::new()
foreach($char in ("Aa1!"+[Convert]::ToBase64String($random)).ToCharArray()){ $password.AppendChar($char) }
$password.MakeReadOnly(); [Array]::Clear($random,0,$random.Length)
$stage=Join-Path ([Environment]::GetFolderPath([Environment+SpecialFolder]::CommonApplicationData)) ("frp-pilot-ci-"+$id)
$user=$null; $userSid=''; $created=$false; $addedBatchRight=$false; $guardGateFailed=$false; $process=$null; $canCleanup=$true; $phase='account'
function Check-NativeExit([string]$phase) { if($LASTEXITCODE -ne 0){throw "$phase failed (exit=$LASTEXITCODE)"} }
function Write-TaskAdminEvents([string]$taskName) {
    try {
        $channel=Get-WinEvent -ListLog 'Microsoft-Windows-TaskScheduler/Operational' -ErrorAction Stop
        if(-not $channel.IsEnabled){Write-Output 'BOOT_TASK_ADMIN_EVENTS disabled';return}
        $events=@(Get-WinEvent -FilterHashtable @{LogName='Microsoft-Windows-TaskScheduler/Operational';StartTime=(Get-Date).AddMinutes(-5);Id=@(100,101,102,103,107,110,111,129,140,141,200,201,202,203,204,205,311,322)} -MaxEvents 256 -ErrorAction Stop)
        $count=0
        foreach($event in $events){
            $xml=[xml]$event.ToXml()
            $node=$xml.SelectSingleNode("//*[local-name()='Data' and @Name='TaskName']")
            if($null -eq $node -or $node.InnerText -ine ("\"+$taskName)){continue}
            $count++
            if($count -gt 16){break}
            $code='none'
            foreach($field in @('ResultCode','ErrorValue','ErrorCode','ExitCode','Result')){
                $fieldNode=$xml.SelectSingleNode("//*[local-name()='Data' and @Name='$field']")
                if($null -ne $fieldNode -and $fieldNode.InnerText -match '^(0x[0-9a-fA-F]{1,8}|-?[0-9]{1,10})$'){$code=$fieldNode.InnerText;break}
            }
            Write-Output ("BOOT_TASK_ADMIN_EVENT id={0} result={1}" -f $event.Id,$code)
        }
        if($count -eq 0){Write-Output 'BOOT_TASK_ADMIN_EVENTS none'}
    } catch { Write-Output 'BOOT_TASK_ADMIN_EVENTS unavailable' }
}
function Copy-Verified([string]$src,[string]$dest) {
    Copy-Item -LiteralPath $src -Destination $dest
    if((Get-FileHash -LiteralPath $src -Algorithm SHA256).Hash -cne (Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash){throw 'Staged file hash mismatch.'}
}
try {
    if(Get-LocalUser -Name $name -ErrorAction SilentlyContinue){throw 'Unexpected test account collision.'}
    $user=New-LocalUser -Name $name -Password $password -Description 'Disposable FRP Pilot hosted CI user'
    $created=$true
    $userSid=$user.SID.Value
    if($userSid.EndsWith('-500') -or $userSid -notmatch '^S-1-5-21-(\d+-){3}\d+$'){throw 'Not an ordinary created account.'}
    $phase='membership'
    $users=Get-LocalGroup -SID ([Security.Principal.SecurityIdentifier]::new('S-1-5-32-545'))
    if (@(Get-LocalGroupMember -Group $users | Where-Object {$_.SID.Value -eq $userSid}).Count -eq 0) { Add-LocalGroupMember -Group $users -Member $user }
    $phase='stage'
    $null=New-Item -ItemType Directory -Path $stage
    # Dedicated stage: private ACL grants only this test account read/execute,
    # runner administrators and SYSTEM full control. No user profile ACL changes.
    & "$env:SystemRoot\System32\icacls.exe" $stage /inheritance:r /grant:r "*${userSid}:(OI)(CI)RX" '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
    Check-NativeExit 'Private staged fixture ACL'
    Copy-Verified $PSCommandPath (Join-Path $stage 'windows_boot_user_fixture.ps1')
    if(-not $DiagnosticOnly){
        Copy-Verified $Archive (Join-Path $stage 'frp-archive')
        if(-not (Test-Path -LiteralPath $MigrationBackup -PathType Leaf)){throw 'Cross-account synthetic backup missing.'}
        Copy-Verified $MigrationBackup (Join-Path $stage 'migration-backup.json')
        Copy-Verified (Join-Path $PSScriptRoot 'boot_daemon_e2e.py') (Join-Path $stage 'boot_daemon_e2e.py')
        Copy-Verified (Join-Path $PSScriptRoot 'desktop_reconnect_e2e.py') (Join-Path $stage 'desktop_reconnect_e2e.py')
        Copy-Verified (Join-Path $PSScriptRoot 'loopback_e2e.py') (Join-Path $stage 'loopback_e2e.py')
        Copy-Verified (Join-Path $PSScriptRoot 'windows_gui_activation.ps1') (Join-Path $stage 'windows_gui_activation.ps1')
        Copy-Verified (Join-Path $PSScriptRoot '../desktop/src/windows_boot_task.ps1') (Join-Path $stage 'windows_boot_task.ps1')
    }
    $psi=[Diagnostics.ProcessStartInfo]::new()
    $psi.FileName="$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
    $psi.UseShellExecute=$false
    $psi.CreateNoWindow=$true
    $psi.RedirectStandardOutput=$true; $psi.RedirectStandardError=$true
    $psi.UserName=$name; $psi.Domain=$env:COMPUTERNAME; $psi.Password=$password; $psi.LoadUserProfile=$true
    $psi.WorkingDirectory=$stage
    $workerScript=Join-Path $stage 'windows_boot_user_fixture.ps1'
    $psi.Arguments="-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$workerScript`" -Worker"
    if($DiagnosticOnly){$psi.Arguments+=" -DiagnosticOnly"}
    else{
        $pythonPath=(Get-Command python.exe -ErrorAction Stop).Source
        $p=$Pilot; $d=$Desktop; $a=Join-Path $stage 'frp-archive'
        $backup=Join-Path $stage 'migration-backup.json'
        $psi.Arguments+=" -Pilot `"$p`" -Desktop `"$d`" -Archive `"$a`" -Python `"$pythonPath`" -TestId $id -MigrationBackup `"$backup`""
    }
    # No ambient secrets. Only the already narrowly scoped metadata token,
    # in environment (never command line, staged file, account password or log).
    $psi.EnvironmentVariables.Clear()
    foreach($key in @('SystemRoot','WINDIR','PATH','COMSPEC','PATHEXT','ProgramData','COMPUTERNAME','SystemDrive','PROCESSOR_ARCHITECTURE','PROCESSOR_ARCHITEW6432','NUMBER_OF_PROCESSORS','ProgramFiles','ProgramFiles(x86)','CommonProgramFiles')){
        $value=[Environment]::GetEnvironmentVariable($key)
        if($null -ne $value){$psi.EnvironmentVariables[$key]=$value}
    }
    $psi.EnvironmentVariables['GITHUB_ACTIONS']='true'
    $psi.EnvironmentVariables['RUNNER_ENVIRONMENT']='github-hosted'
    $psi.EnvironmentVariables['RUNNER_OS']='Windows'
    $psi.EnvironmentVariables['FRP_BOOT_EXPECTED_SID']=$userSid
    if(-not $DiagnosticOnly -and $env:FRP_PILOT_CI_METADATA_TOKEN){
        $psi.EnvironmentVariables['FRP_PILOT_CI_METADATA_TOKEN']=$env:FRP_PILOT_CI_METADATA_TOKEN
    }
    if(-not $DiagnosticOnly){
        # First launch the new account with its real loaded profile, before
        # administrative enrollment. No user password is sent to a child CLI.
        $mainArguments=$psi.Arguments
        $init64=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('[System.Threading.Thread]::Sleep(8000);exit 0'))
        $psi.Arguments="-NoLogo -NoProfile -NonInteractive -EncodedCommand $init64"
        $init=[Diagnostics.Process]::Start($psi)
        try {
            $tokenFacts=[FrpProbeToken]::Inspect([uint32]$init.Id,$psi.FileName,$userSid)
            if(-not $tokenFacts.SidMatch -or $tokenFacts.Elevation -ne 0 -or $tokenFacts.ElevationType -ne 1 -or $tokenFacts.Integrity -ne 8192 -or $tokenFacts.AdminEnabled -or $tokenFacts.AdminDenyOnly){throw 'Dedicated standard-user profile token check failed.'}
            if(-not $init.WaitForExit(20000) -or $init.ExitCode -ne 0){throw 'Dedicated standard-user profile initialization failed.'}
        } finally {$init.Dispose()}
        $psi.Arguments=$mainArguments
        # The right is granted only for this newly created account on the
        # disposable hosted runner. Never remove a deny or broad group rule.
        $effective=@($userSid)+@($tokenFacts.GroupSids)+@('S-1-5-3','S-1-2-0','S-1-5-11','S-1-1-0','S-1-5-113','S-1-5-15','S-1-5-64-10','S-1-5-64-14','S-1-5-64-21','S-1-18-1','S-1-18-2')
        $denies=@([FrpProbeToken]::AccountsWithRight('SeDenyBatchLogonRight'))
        if(@($denies|Where-Object{$_ -in $effective}).Count -ne 0){throw 'Dedicated fixture has an effective deny; no policy override.'}
        if($userSid -notin @([FrpProbeToken]::AccountsWithRight('SeBatchLogonRight'))){
            [FrpProbeToken]::SetBatchRight($userSid,$true)
            $addedBatchRight=$true
        }
        if($userSid -notin @([FrpProbeToken]::AccountsWithRight('SeBatchLogonRight'))){throw 'Targeted batch right not confirmed.'}
        $ptr=[Runtime.InteropServices.Marshal]::SecureStringToGlobalAllocUnicode($password)
        try { $batchResult=[FrpProbeToken]::BatchLogon($name,'.',$ptr) }
        finally { [Runtime.InteropServices.Marshal]::ZeroFreeGlobalAllocUnicode($ptr) }
        if($batchResult -ne 0){throw "Dedicated standard batch logon failed (Win32 $batchResult)."}
        Write-Output 'PASS dedicated standard account actual batch logon'
        $phase='enrollment-resource'
        $installedBroker=Join-Path (Split-Path -Parent $Pilot) 'boot-enrollment.ps1'
        if(-not(Test-Path -LiteralPath $installedBroker -PathType Leaf)){throw 'Actual installed enrollment resource missing.'}
        Write-Output 'PASS installed enrollment resource found beside native sidecar'
        $phase='enrollment-prompt-fixture'
        # Test-owned secure credential passed in-process to the same installed
        # script entry point, by substituting the interactive prompt only.
        # Production utility has no CLI password/test flag.
        $credentialObject=[PSCredential]::new(".\$name",$password.Copy())
        $promptAccount=[Environment]::MachineName+'\'+$name
        Set-Item -Path Function:\Get-Credential -Value ({
            param([string]$Message,[string]$UserName)
            if($UserName -ine $promptAccount){throw 'Enrollment did not select the explicit task owner.'}
            return $credentialObject
        }.GetNewClosure())
        $phase='enrollment-entry'
        try { & $installedBroker -OwnerSid $userSid }
        finally { Remove-Item Function:\Get-Credential; $credentialObject=$null }
        # Installed broker compiled the exact production typed ACL helper.
        # Validate strict positive and negative classes without changing ACLs.
        $good="O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$userSid)"
        $cases=@(
          @{expected=$true; sddl=$good},
          @{expected=$false; sddl="O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$userSid)(A;;GA;;;WD)"},
          @{expected=$false; sddl="O:BAG:BAD:P(D;;GA;;;WD)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$userSid)"},
          @{expected=$false; sddl="O:BAG:BAD:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$userSid)"},
          @{expected=$false; sddl="O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)"},
          @{expected=$false; sddl="O:BAG:BAD:P(A;ID;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$userSid)"},
          @{expected=$false; sddl="O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;$userSid)"}
        )
        foreach($case in $cases){$facts=[FrpTaskAcl]::Inspect($case.sddl,$userSid);if($facts.Valid -ne $case.expected){throw 'Production typed ACL fixture case failed.'}}
        Write-Output 'PASS production typed ACL exact/foreign/deny/unprotected/missing/inherited/partial-right cases'
        $phase='dedicated-guard'
        if(-not (Test-Path -LiteralPath $Installer -PathType Leaf)){throw 'Native candidate installer missing for guard test.'}
        $machineDir=Split-Path -Parent $Pilot
        $uninstaller=Join-Path $machineDir 'uninstall.exe'
        $guarded=@($Pilot,$Desktop,$installedBroker,$uninstaller)
        $before=@{}
        foreach($path in $guarded){$before[$path]=(Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash}
        $guardSvc=New-Object -ComObject Schedule.Service;$guardSvc.Connect()
        $guardFolder=$guardSvc.GetFolder('\')
        $guardName="FRP-Pilot-Boot-$userSid"
        $guardTask=$guardFolder.GetTask($guardName)
        if($guardTask.Enabled -or $guardTask.State -ne 1 -or $guardTask.GetInstances(0).Count -ne 0 -or
            $guardTask.Definition.RegistrationInfo.Source -cne 'io.frppilot.desktop.boot.standard.v2'){throw 'Dedicated guard requires exact disabled enrollment.'}
        $guardXml=$guardTask.Xml;$guardAcl=$guardTask.GetSecurityDescriptor(5)
        function Assert-GuardInvariants {
            foreach($path in $guarded){
                if(-not(Test-Path -LiteralPath $path -PathType Leaf) -or (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -cne $before[$path]){throw 'Machine guard changed installed files.'}
            }
            $checked=$guardFolder.GetTask($guardName)
            if($checked.Enabled -or $checked.State -ne 1 -or $checked.GetInstances(0).Count -ne 0 -or
                $checked.Xml -cne $guardXml -or $checked.GetSecurityDescriptor(5) -cne $guardAcl){throw 'Machine guard changed dedicated account task.'}
        }
        $phase='dedicated-guard-query'
        try{
            $queryExit=Get-FrpTestGuardExit (Join-Path $PSScriptRoot '../desktop/installer-hooks.nsh')
            Write-Output "DEDICATED_GUARD_QUERY_EXIT=$queryExit"
            if($queryExit -ne 2){$guardGateFailed=$true;Write-Output 'DEDICATED_GUARD_FAILED query'}
        }catch{$guardGateFailed=$true;Write-Output 'DEDICATED_GUARD_FAILED query-exception'}
        Assert-GuardInvariants
        if(-not $guardGateFailed){
            $phase='dedicated-guard-reinstall'
            try{
                $reinstall=Start-Process $Installer -ArgumentList @('/S',"/D=$machineDir") -Wait -PassThru
                Write-Output "DEDICATED_GUARD_REINSTALL_EXIT=$($reinstall.ExitCode)"
                if($reinstall.ExitCode -eq 0){$guardGateFailed=$true;Write-Output 'DEDICATED_GUARD_FAILED reinstall-exit'}
            }catch{$guardGateFailed=$true;Write-Output 'DEDICATED_GUARD_FAILED reinstall-exception'}
            # Even an unexpected success code permits further evidence only
            # if the actual package and exact disabled enrollment are intact.
            $phase='dedicated-guard-reinstall-integrity'
            Assert-GuardInvariants
            $phase='dedicated-guard-uninstall'
            try{
                $uninstallExit=Invoke-FrpTestUninstaller $uninstaller $machineDir
                Write-Output "DEDICATED_GUARD_UNINSTALL_EXIT=$uninstallExit"
                if($uninstallExit -eq 0){$guardGateFailed=$true;Write-Output 'DEDICATED_GUARD_FAILED uninstall-exit'}
            }catch{$guardGateFailed=$true;Write-Output 'DEDICATED_GUARD_FAILED uninstall-exception'}
            $phase='dedicated-guard-uninstall-integrity'
            Assert-GuardInvariants
        }
        if($guardGateFailed){
            Write-Output 'DEDICATED_GUARD_GATE_FAILED: exact package/task invariants unchanged; independent relay evidence follows, gate remains failed.'
        }else{
            Write-Output 'PASS actual machine installer and uninstaller rejected another account disabled enrollment preserving task and bytes'
        }
    }
    $phase='worker-launch'
    $process=[Diagnostics.Process]::Start($psi)
    $null=$psi.EnvironmentVariables.Remove('FRP_PILOT_CI_METADATA_TOKEN')
    $phase='worker-result'
    $out=$process.StandardOutput.ReadToEndAsync()
    $err=$process.StandardError.ReadToEndAsync()
    $timeout=if($DiagnosticOnly){180000}else{900000}
    if(-not $process.WaitForExit($timeout)){
        $canCleanup=$false
        $process.Kill()
        throw 'Ordinary-user qualification worker timed out.'
    }
    $lines=($out.GetAwaiter().GetResult()+"`n"+$err.GetAwaiter().GetResult()) -split '\r?\n'
    foreach($line in $lines | Select-Object -Last 80){
        if($line -match '^(PASS (dedicated standard account medium token and profile|actual medium-user seed private root owner|official FRP boot-owned TLS/encrypted/compressed TCP relay with no desktop attached|authenticated desktop attach and independently owned graceful shutdown|source account export imported disabled under dedicated account, reviewed and explicitly enabled|actual native startup preferences accessible|actual native accessible control invoked: (Enable|Start|Stop|Remove) \(independent task/relay check follows\)|native GUI consent/enable manual-to-task handoff, actual relay, stop/start/remove and manual shutdown|native embedded GUI registration-only enable without interruption, actual task attachment, confirmed removal and manual shutdown|registered PASSWORD BootTrigger on-demand in noninteractive Session 0, verified SID, actual native desktop attach, active-task overwrite/remove rejection, disable/stop/re-enable/start/remove \(not cold reboot\))|BOOT_WORKER_(IDENTITY: ordinary=(True|False) rid500=(True|False) admin_token=(True|False) medium=(True|False) high=(True|False)|SAME_SID=(True|False)|PROFILE_MATCH=(True|False)|UAC_PROBE_FAILED)|FRP_TASK_ERROR (preflight|identity|paths|scheduler|lookup|ownership|mutation|snapshot) -?[0-9]+|FRP_TASK_IDENTITY match=(true|false) ordinary=(true|false) rid500=(true|false)|FRP_FIXTURE_ERROR [a-z-]{1,40} [A-Za-z0-9_.]{1,80} -?[0-9]+|HOSTED_UIA_UNAVAILABLE (window-not-accessible|no-accessibility-descendants|isolated manual GUI activation remains required)|WARNING disposable (task|native GUI) cleanup requires runner teardown)$'){
            Write-Output $line
        } elseif($line -match '^(BOOT_TASK_STATUS (unavailable|phase=(register|start|waiting|failed) state=(missing|disabled|ready|queued|running) enabled=(true|false) instances=[0-9]{1,3} result=0x[0-9A-F]{8})|BOOT_STARTUP_STATUS (unavailable|stale|phase=[a-z-]{1,32} state=(starting|ready|failed|stopped) reason=[a-z][a-z0-9-]{0,47} os_code=-?[0-9]{1,11})|BOOT_DAEMON_PROCESS (unavailable|matches=[0-9]{1,5} session0=[0-9]{1,5} sid_match=[0-9]{1,5} sid_unknown=[0-9]{1,5})|BOOT_TASK_EVENT id=[0-9]{1,5} result=(none|0x[0-9a-fA-F]{1,8}|-?[0-9]{1,10})|BOOT_TASK_EVENTS (unavailable|none|disabled))$'){
            Write-Output $line
        } elseif($line -match '^BOOT_GUI_BRIDGE (diagnostics-unavailable|event=(launch|get-startup|set-login-startup|set-boot-startup|remove-boot-startup|boot-registration-received|boot-registration-lookup|boot-registration-status|boot-registration-login-read|boot-registration-login-disabled|boot-registration-enable) success=(true|false))$'){
            Write-Output $line
        } elseif($line -match '^UIA_(PHASE action=(Inspect|Enable|Remove) phase=(window|panel|ready|invoke|post-state)|STATE action=(Inspect|Enable|Remove) found=(true|false|unknown) enabled=(true|false|unknown) offscreen=(true|false|unknown) invoke=(true|false|unknown)|FAILURE action=(Inspect|Enable|Remove) phase=(preflight|identity|window|panel|ready|scroll|invoke|post-state) hresult=-?[0-9]+)$'){
            Write-Output $line
        } elseif($line -match '^(RuntimeError|AssertionError):'){
            # No arbitrary exception message (could contain URLs or paths).
            $kind=$Matches[1]
            if($line -match '(PowerShell fixture [a-z-]{1,40} failed \(exit=[0-9]+\)|Production scheduler (Status|Register|Start|Disable|Enable|Remove) failed \(exit=[0-9]+\)|Actual native GUI action failed: (Inspect|Enable|Remove) \(exit=[0-9]+\)|Condition not satisfied after [0-9]+s|Scheduled boot task exited before readiness \(result=0x[0-9A-F]{8}\)|Scheduled boot task did not publish endpoint within [0-9]+s|Native GUI boot attach qualification failed|Boot task is not running in noninteractive Session 0|Unexpected boot worker SID|Seed root owner differs from ordinary test account|Expected same-user medium worker|Worker known-folder mismatch|Original task daemon still running|Stale descriptor key reused|Unexpected status [0-9]+|Unexpected success for (Register|Remove) on active owned task)'){
                Write-Output "Boot worker $kind : $($Matches[1])"
            } else { Write-Output "Boot worker $kind (see fixture trace line)" }
        } elseif($line -match '^\s*File "[^"]+", line ([0-9]+), in ([A-Za-z0-9_<>]+)'){
            Write-Output "Boot fixture trace line $($Matches[1]) function $($Matches[2])"
        } elseif($line -match 'FullyQualifiedErrorId\s*:\s*([A-Za-z0-9_.-]{1,80})'){
            Write-Output "Boot worker error id=$($Matches[1])"
        }
    }
    if($process.ExitCode -ne 0){throw "Ordinary-user qualification failed (exit=$($process.ExitCode))."}
    if($guardGateFailed){throw 'Dedicated guard gate failed; independent native relay evidence does not override it.'}
} catch {
    $e=$_.Exception
    while($null -ne $e.InnerException){$e=$e.InnerException}
    Write-Output "BOOT_WRAPPER_ERROR phase=$phase type=$($e.GetType().Name) HRESULT=$($e.HResult)"
    if($created -and -not $DiagnosticOnly -and $phase -eq 'worker-result') {
        Write-TaskAdminEvents "FRP-Pilot-Boot-$userSid"
    }
    throw 'Ordinary-user Windows boot qualification failed; see sanitized phase diagnostic above.'
} finally {
    # Only remove our exact isolated task/account. Never force-stop a task;
    # uncertain active state stays for disposable runner teardown.
    if($created -and -not $DiagnosticOnly){
        try{
            $svc=New-Object -ComObject Schedule.Service; $svc.Connect(); $folder=$svc.GetFolder('\')
            $task=$null; $taskName="FRP-Pilot-Boot-$userSid"
            try{$task=$folder.GetTask($taskName)}catch{
                $e=$_.Exception;$missing=$false
                while($null -ne $e){if($e.HResult -in @(-2147024894,-2147024893,-2147216625)){$missing=$true;break};$e=$e.InnerException}
                if(-not $missing){throw}
            }
            if($null -ne $task){
                $d=$task.Definition
                $principalSid=$d.Principal.UserId
                if($principalSid -notmatch '^S-1-'){$principalSid=([Security.Principal.NTAccount]::new($principalSid)).Translate([Security.Principal.SecurityIdentifier]).Value}
                $profileKey='Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\'+$userSid
                $profile=[Environment]::ExpandEnvironmentVariables((Get-ItemPropertyValue -LiteralPath $profileKey -Name ProfileImagePath))
                $expectedData=Join-Path ([IO.Path]::GetFullPath($profile)) 'AppData\Local\io.frppilot.desktop\service'
                $expectedArgs='--desktop-background --bind 127.0.0.1:0 --data-dir "'+$expectedData+'"'
                if($task.Path -ine "\$taskName" -or $principalSid -cne $userSid -or $d.Principal.LogonType -ne 1 -or $d.Principal.RunLevel -ne 0 -or
                    $d.RegistrationInfo.Source -cne 'io.frppilot.desktop.boot.standard.v2' -or $d.Actions.Count -ne 1 -or
                    $d.Actions.Item(1).Path -ine $Pilot -or $d.Actions.Item(1).WorkingDirectory -ine (Split-Path -Parent $Pilot) -or
                    $d.Actions.Item(1).Arguments -cne $expectedArgs){throw 'Unexpected test-task ownership.'}
                $task.Enabled=$false
                if($task.State -in @(2,4) -or $task.GetInstances(0).Count -ne 0){throw 'Test task still active.'}
                $folder.DeleteTask($taskName,0)
                if(@($folder.GetTasks(1)|Where-Object {$_.Name -ieq $taskName}).Count -ne 0){throw 'Fixture removal not confirmed.'}
                Write-Output 'PASS exact inactive fixture registration removed'
            }
        } catch {
            $canCleanup=$false
            Write-Output 'WARNING disposable task cleanup requires runner teardown'
        }
    }
    if($addedBatchRight){
        try {
            [FrpProbeToken]::SetBatchRight($userSid,$false)
            if($userSid -in @([FrpProbeToken]::AccountsWithRight('SeBatchLogonRight'))){throw 'Fixture batch right remains.'}
            Write-Output 'PASS dedicated standard account batch right revoked'
        } catch { $canCleanup=$false; throw 'Fixture batch right cleanup not confirmed.' }
    }
    if($canCleanup){
        if($created){try{Remove-LocalUser -SID $user.SID}catch{Write-Output 'WARNING disposable account cleanup requires runner teardown'}}
        if(Test-Path -LiteralPath $stage){Remove-Item -LiteralPath $stage -Recurse -Force}
    }
    $password.Dispose()
    if($null -ne $process){$process.Dispose()}
}
