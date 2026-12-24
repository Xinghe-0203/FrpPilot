# Candidate administrative enrollment. Run ONLY from the machine-installed
# Program Files copy, interactively as an administrator. No caller parameters.
# The scheduled principal is authenticated via Windows, never the admin caller.
# This script is not a qualification result and must not be used in production
# until native startup/rollback/installer acceptance has passed.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$script:EnrollmentPhase='argument-check'
trap {
    $e=$_.Exception
    while($null -ne $e.InnerException){$e=$e.InnerException}
    Write-Output ('FRP_ENROLLMENT_ERROR '+$script:EnrollmentPhase+' '+$e.GetType().Name+' '+[string]$e.HResult)
    throw
}
if ($args.Count -ne 0) { throw 'No command-line enrollment parameters are accepted.' }
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not [Security.Principal.WindowsPrincipal]::new($me).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the protected enrollment utility interactively as administrator.'
}
$script:EnrollmentPhase='protected-path'
$pf = [Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)
$install = Join-Path $pf 'FRP Pilot'
$exe = Join-Path $install 'frp-pilot.exe'
$expectedScript = Join-Path $install 'boot-enrollment.ps1'
if ($PSCommandPath -ine $expectedScript) { throw 'Enrollment utility is not the fixed machine-install copy.' }
$trusted = @('S-1-5-18','S-1-5-32-544',([Security.Principal.NTAccount]::new('NT SERVICE\TrustedInstaller')).Translate([Security.Principal.SecurityIdentifier]).Value)
function Assert-Protected([string]$Path,[bool]$Directory) {
    $item = Get-Item -LiteralPath $Path
    if ($item.PSIsContainer -ne $Directory -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected machine-install file type.' }
    $acl = Get-Acl -LiteralPath $Path
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { throw 'Machine-install owner is untrusted.' }
    foreach($ace in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if (($ace.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -ne 0) { continue }
        if ($ace.AccessControlType -eq [Security.AccessControl.AccessControlType]::Allow -and
            $ace.IdentityReference.Value -notin $trusted -and
            ([long]$ace.FileSystemRights -band 0x500D0156) -ne 0) { throw 'Untrusted machine-install writer.' }
    }
}
Assert-Protected $pf $true
Assert-Protected $install $true
Assert-Protected $exe $false
Assert-Protected $expectedScript $false
$script:EnrollmentPhase='native-api'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FrpEnrollment {
 [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
 public static extern bool LogonUser(string name,string domain,IntPtr password,int kind,int provider,out IntPtr token);
 [DllImport("advapi32.dll", SetLastError=true)]
 public static extern bool GetTokenInformation(IntPtr token,int infoClass,out int value,int size,out int returned);
 [DllImport("advapi32.dll", EntryPoint="GetTokenInformation", SetLastError=true)]
 static extern bool ReadTokenInformation(IntPtr token,int infoClass,IntPtr value,int size,out int returned);
 [StructLayout(LayoutKind.Sequential)] struct SidAttr { public IntPtr Sid; public uint Attr; }
 [StructLayout(LayoutKind.Sequential)] struct GroupHeader { public uint Count; public SidAttr First; }
 static IntPtr Read(IntPtr token,int kind) {
   int n; ReadTokenInformation(token,kind,IntPtr.Zero,0,out n);
   if(n<=0 || n>1048576)throw new InvalidOperationException("Invalid token information");
   IntPtr p=Marshal.AllocHGlobal(n);
   if(!ReadTokenInformation(token,kind,p,n,out n)){Marshal.FreeHGlobal(p);throw new InvalidOperationException("Token query failed");}
   return p;
 }
 public static bool HasStandardGroupsAndIntegrity(IntPtr token) {
   IntPtr integrity=Read(token,25);
   try {
     string sid=new System.Security.Principal.SecurityIdentifier(Marshal.ReadIntPtr(integrity)).Value;
     if(sid!="S-1-16-8192")return false;
   } finally {Marshal.FreeHGlobal(integrity);}
   IntPtr groups=Read(token,2);
   try {
     int count=Marshal.ReadInt32(groups); if(count<0 || count>4096)return false;
     int offset=Marshal.OffsetOf(typeof(GroupHeader),"First").ToInt32(); int size=Marshal.SizeOf(typeof(SidAttr));
     for(int j=0;j<count;j++){
       var entry=(SidAttr)Marshal.PtrToStructure(IntPtr.Add(groups,offset+j*size),typeof(SidAttr));
       if(new System.Security.Principal.SecurityIdentifier(entry.Sid).Value=="S-1-5-32-544")return false;
     }
     return true;
   } finally {Marshal.FreeHGlobal(groups);}
 }
 [DllImport("kernel32.dll",SetLastError=true)]
 public static extern bool CloseHandle(IntPtr handle);
}
'@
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
$script:EnrollmentPhase='credential-prompt'
# Admin explicitly approves a local account with real Windows credentials.
# Password is never a CLI argument, file, environment variable or log.
$credential = Get-Credential -Message 'FRP Pilot: enter the credentials of a dedicated local STANDARD user, not an administrator. The Windows Task Scheduler stores the task password.'
if ($null -eq $credential) { throw 'Enrollment cancelled.' }
$name = $credential.UserName
$machine=[Environment]::MachineName
if ($name.StartsWith('.\')) { $name = $name.Substring(2) }
elseif ($name.StartsWith($machine+'\',[StringComparison]::OrdinalIgnoreCase)) { $name = $name.Substring($machine.Length+1) }
if ($name -notmatch '^[A-Za-z0-9_.-]{1,20}$') { throw 'Only a dedicated local account with a simple account name is supported.' }
$script:EnrollmentPhase='local-account'
# Resolve an explicit machine-qualified local principal without importing a
# script module from the caller's environment. LogonUser below verifies its
# actual token and rejects disabled accounts or invalid credentials.
$expectedSid=[Security.Principal.NTAccount]::new($machine,$name).Translate([Security.Principal.SecurityIdentifier]).Value
$ptr = [Runtime.InteropServices.Marshal]::SecureStringToGlobalAllocUnicode($credential.Password)
$token = [IntPtr]::Zero
try {
    $script:EnrollmentPhase='interactive-token'
    # Interactive token is used solely to authenticate identity and group
    # membership. It does not create a desktop session or task process.
    if (-not [FrpEnrollment]::LogonUser($name,'.',$ptr,2,0,[ref]$token)) { throw 'Windows could not authenticate this local account.' }
    $kind=0;$returned=0
    if (-not [FrpEnrollment]::GetTokenInformation($token,18,[ref]$kind,4,[ref]$returned) -or $returned -ne 4 -or $kind -ne 1) { throw 'Account has a split/elevated token; dedicated standard account required.' }
    if(-not [FrpEnrollment]::HasStandardGroupsAndIntegrity($token)){throw 'Account token includes an administrator group or is not medium integrity.'}
    $identity = [Security.Principal.WindowsIdentity]::new($token)
    try {
        $sid = $identity.User.Value
        if ($sid -cne $expectedSid -or $sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or
            $sid -match '-(500|501|503|504)$' -or
            [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or
            @($identity.Groups | Where-Object { $_.Value -eq 'S-1-5-32-544' }).Count -ne 0) { throw 'Account is not an ordinary standard user.' }
    } finally { $identity.Dispose() }
    $script:EnrollmentPhase='batch-token'
    # Fail closed on policy denial. Never grant the right or edit policy.
    $batchToken=[IntPtr]::Zero
    if(-not [FrpEnrollment]::LogonUser($name,'.',$ptr,4,0,[ref]$batchToken)){
        $code=[Runtime.InteropServices.Marshal]::GetLastWin32Error()
        if($code -eq 1385){throw 'The selected account does not have effective Log on as a batch job permission. Ask the administrator to configure that exact account and verify no applicable deny.'}
        throw "Windows batch logon preflight failed (Win32 $code)."
    }
    try {
        $batchIdentity=[Security.Principal.WindowsIdentity]::new($batchToken)
        try { if($batchIdentity.User.Value -cne $sid){throw 'Batch token identity mismatch.'} }
        finally {$batchIdentity.Dispose()}
        $batchKind=0;$batchReturned=0
        if(-not [FrpEnrollment]::GetTokenInformation($batchToken,18,[ref]$batchKind,4,[ref]$batchReturned) -or $batchReturned -ne 4 -or $batchKind -ne 1){throw 'Batch token not standard.'}
        if(-not [FrpEnrollment]::HasStandardGroupsAndIntegrity($batchToken)){throw 'Batch token includes an administrator group or is not medium integrity.'}
    } finally {$null=[FrpEnrollment]::CloseHandle($batchToken)}
    $script:EnrollmentPhase='profile'
    $profileKey = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\'+$sid
    $profile = [Environment]::ExpandEnvironmentVariables((Get-ItemPropertyValue -LiteralPath $profileKey -Name ProfileImagePath))
    $profile = [IO.Path]::GetFullPath($profile)
    if ($profile -notmatch '^[A-Za-z]:\\' -or $profile -match '["\r\n]' -or -not (Test-Path -LiteralPath $profile -PathType Container)) { throw 'Initialize the dedicated account profile before enrollment.' }
    # The standard user's desktop must independently resolve this same
    # LocalAppData path. Redirected known folders are intentionally unsupported.
    $data = Join-Path $profile 'AppData\Local\io.frppilot.desktop\service'
    $taskName = 'FRP-Pilot-Boot-'+$sid
    $script:EnrollmentPhase='scheduler'
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    $existing = @($folder.GetTasks(1) | Where-Object { $_.Name -ieq $taskName })
    if ($existing.Count -ne 0) { throw 'Task already exists; do not overwrite. Remove it safely from its owning standard-user desktop.' }
    $d = $scheduler.NewTask(0)
    $d.RegistrationInfo.Source = 'io.frppilot.desktop.boot.standard.v2'
    $d.RegistrationInfo.Description = "FRP Pilot same-user pre-login manager ($sid)"
    $d.RegistrationInfo.Author = 'FRP Pilot'
    $d.Principal.UserId = $sid
    $d.Principal.LogonType = 1
    $d.Principal.RunLevel = 0
    # First create disabled; only the standard user's GUI may hand off from
    # its interactive manager and activate/start the task.
    $d.Settings.Enabled = $false
    $d.Settings.AllowDemandStart = $true
    $d.Settings.StartWhenAvailable = $true
    $d.Settings.DisallowStartIfOnBatteries = $false
    $d.Settings.StopIfGoingOnBatteries = $false
    $d.Settings.MultipleInstances = 2
    $d.Settings.ExecutionTimeLimit = 'PT0S'
    $d.Settings.RestartInterval = 'PT1M'
    $d.Settings.RestartCount = 3
    $d.Settings.RunOnlyIfNetworkAvailable = $false
    $trigger=$d.Triggers.Create(8);$trigger.Enabled=$true;$trigger.Delay='PT15S'
    $action=$d.Actions.Create(0);$action.Path=$exe;$action.WorkingDirectory=$install
    $action.Arguments='--desktop-background --bind 127.0.0.1:0 --data-dir "'+$data+'"'
    $sddl="O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$sid)"
    # COM expects an immutable string; keep the unavoidable managed plaintext
    # lifetime as short as practical. The system owns credential storage.
    $script:EnrollmentPhase='registration'
    $plain=[Runtime.InteropServices.Marshal]::PtrToStringUni($ptr)
    try { $task=$folder.RegisterTaskDefinition($taskName,$d,2,$sid,$plain,1,$sddl) }
    finally { $plain=$null }
    function Resolve-EnrollmentSid([string]$User) {
        if($User -match '^S-1-'){return ([Security.Principal.SecurityIdentifier]::new($User)).Value}
        return ([Security.Principal.NTAccount]::new($User)).Translate([Security.Principal.SecurityIdentifier]).Value
    }
    function Assert-DefinitionInactive($Task) {
        $actualDef=$Task.Definition
        $script:EnrollmentPhase='verify-definition'
        if($Task.Path -ine "\$taskName" -or $actualDef.RegistrationInfo.Source -cne $d.RegistrationInfo.Source -or
            $actualDef.RegistrationInfo.Description -cne $d.RegistrationInfo.Description -or
            (Resolve-EnrollmentSid $actualDef.Principal.UserId) -cne $sid -or
            $actualDef.Principal.LogonType -ne 1 -or $actualDef.Principal.RunLevel -ne 0 -or
            $actualDef.Actions.Count -ne 1 -or $actualDef.Triggers.Count -ne 1){throw 'Task identity invalid.'}
        $a=$actualDef.Actions.Item(1);$t=$actualDef.Triggers.Item(1);$s=$actualDef.Settings
        if($a.Type -ne 0 -or $a.Path -ine $exe -or $a.WorkingDirectory -ine $install -or
            $a.Arguments -cne $action.Arguments -or $t.Type -ne 8 -or -not $t.Enabled -or
            [Xml.XmlConvert]::ToTimeSpan($t.Delay).TotalSeconds -ne 15 -or $s.MultipleInstances -ne 2 -or
            [Xml.XmlConvert]::ToTimeSpan($s.ExecutionTimeLimit).TotalSeconds -ne 0 -or
            [Xml.XmlConvert]::ToTimeSpan($s.RestartInterval).TotalSeconds -ne 60 -or $s.RestartCount -ne 3 -or
            $s.DisallowStartIfOnBatteries -or $s.StopIfGoingOnBatteries -or -not $s.AllowDemandStart -or
            -not $s.StartWhenAvailable -or $s.RunOnlyIfNetworkAvailable){throw 'Task configuration invalid.'}
        if($Task.Enabled -or $Task.State -ne 1 -or $Task.GetInstances(0).Count -ne 0){throw 'New task is not disabled and inactive.'}
    }
    function Assert-TaskFileAcl {
        # Read-only corroboration. Never edit Task Scheduler's backing file.
        $taskFile=Join-Path ([Environment]::SystemDirectory) ('Tasks\'+$taskName)
        $item=Get-Item -LiteralPath $taskFile
        if($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){throw 'Unexpected task-file kind.'}
        $fileAcl=Get-Acl -LiteralPath $taskFile
        $sections=[Security.AccessControl.AccessControlSections]::Owner -bor [Security.AccessControl.AccessControlSections]::Access
        $raw=$fileAcl.GetSecurityDescriptorSddlForm($sections)
        $facts=[FrpTaskAcl]::Inspect($raw,$sid)
        if(-not $facts.Valid){throw 'Task-file effective ACL is not exact and protected.'}
    }
    function Assert-Enrolled($Task) {
        Assert-DefinitionInactive $Task
        $script:EnrollmentPhase='verify-descriptor'
        $raw=[string]($Task.GetSecurityDescriptor(5))
        $facts=[FrpTaskAcl]::Inspect($raw,$sid)
        if(-not $facts.Valid){throw 'Task DACL owner, inheritance, rights or identity invalid.'}
        Assert-TaskFileAcl
    }
    $script:EnrollmentPhase='verify-initial-registration'
    try {
        Assert-DefinitionInactive $task
        $initialAcl=[FrpTaskAcl]::Inspect([string]($task.GetSecurityDescriptor(5)),$sid)
        if(-not $initialAcl.ExactAcl){throw 'Unexpected initial registered-task ACL.'}
        # On native Windows, registration preserved the actual task-file D:P
        # but Scheduler initially omitted it in the COM descriptor. Confirm
        # actual protection first, then use the documented task API to persist
        # the complete descriptor on this exact newly created disabled task.
        Assert-TaskFileAcl
        if(-not $initialAcl.Protected){
            $script:EnrollmentPhase='canonicalize-task-descriptor'
            $task.SetSecurityDescriptor($sddl,16) # TASK_DONT_ADD_PRINCIPAL_ACE
            $task=$folder.GetTask($taskName)
        }
        Assert-Enrolled $task
    } catch {
        $originalPhase=$script:EnrollmentPhase
        $originalException=$_.Exception
        while($null -ne $originalException.InnerException){$originalException=$originalException.InnerException}
        Write-Output ("FRP_ENROLLMENT_ORIGINAL {0} {1} {2}" -f $originalPhase,$originalException.GetType().Name,$originalException.HResult)
        # Rollback only this exact newly created and still disabled inactive
        # task; no wildcard, no unknown ACL, no force-stop. A missing P flag
        # in COM is tolerated solely here when effective file protection and
        # exact explicit ACL are both independently confirmed.
        try {
            $actual=$folder.GetTask($taskName)
            Assert-DefinitionInactive $actual
            $rollbackAcl=[FrpTaskAcl]::Inspect([string]($actual.GetSecurityDescriptor(5)),$sid)
            if(-not $rollbackAcl.ExactAcl){throw 'Rollback ACL uncertain.'}
            Assert-TaskFileAcl
            $folder.DeleteTask($taskName,0)
            if(@($folder.GetTasks(1)|Where-Object {$_.Name -ieq $taskName}).Count -ne 0){throw 'Rollback removal not confirmed.'}
        } catch { throw 'Enrollment verification failed; registration preserved for administrator review, never blindly removed.' }
        throw 'Enrollment verification failed; exact disabled registration rolled back.'
    }
    Write-Output 'Enrollment created disabled. Sign into the dedicated standard user and verify/activate from FRP Pilot startup settings.'
} finally {
    if ($token -ne [IntPtr]::Zero) { $null=[FrpEnrollment]::CloseHandle($token) }
    [Runtime.InteropServices.Marshal]::ZeroFreeGlobalAllocUnicode($ptr)
    $credential.Password.Dispose()
}
