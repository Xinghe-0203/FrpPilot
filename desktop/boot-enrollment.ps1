# Candidate administrative enrollment. Run ONLY from the machine-installed
# Program Files copy, interactively as an administrator. No caller parameters.
# The scheduled principal is authenticated via Windows, never the admin caller.
# This script is not a qualification result and must not be used in production
# until native startup/rollback/installer acceptance has passed.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($args.Count -ne 0) { throw 'No command-line enrollment parameters are accepted.' }
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not [Security.Principal.WindowsPrincipal]::new($me).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the protected enrollment utility interactively as administrator.'
}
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
# Windows LocalAccounts cmdlets from the operating system, not caller modules.
$localModule = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\Modules\Microsoft.PowerShell.LocalAccounts\Microsoft.PowerShell.LocalAccounts.psd1'
Import-Module -Name $localModule -ErrorAction Stop
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FrpEnrollment {
 [DllImport("advapi32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
 public static extern bool LogonUser(string name,string domain,IntPtr password,int kind,int provider,out IntPtr token);
 [DllImport("advapi32.dll", SetLastError=true)]
 public static extern bool GetTokenInformation(IntPtr token,int infoClass,out int value,int size,out int returned);
 [DllImport("kernel32.dll",SetLastError=true)]
 public static extern bool CloseHandle(IntPtr handle);
}
'@
# Admin explicitly approves a local account with real Windows credentials.
# Password is never a CLI argument, file, environment variable or log.
$credential = Get-Credential -Message 'FRP Pilot: enter the credentials of a dedicated local STANDARD user, not an administrator. The Windows Task Scheduler stores the task password.'
if ($null -eq $credential) { throw 'Enrollment cancelled.' }
$name = $credential.UserName
if ($name.StartsWith('.\')) { $name = $name.Substring(2) }
elseif ($name.StartsWith($env:COMPUTERNAME+'\',[StringComparison]::OrdinalIgnoreCase)) { $name = $name.Substring($env:COMPUTERNAME.Length+1) }
if ($name -notmatch '^[A-Za-z0-9_.-]{1,20}$') { throw 'Only a dedicated local account with a simple account name is supported.' }
$account = Get-LocalUser -Name $name
if (-not $account.Enabled) { throw 'Selected account is disabled.' }
$ptr = [Runtime.InteropServices.Marshal]::SecureStringToGlobalAllocUnicode($credential.Password)
$token = [IntPtr]::Zero
try {
    # Interactive token is used solely to authenticate identity and group
    # membership. It does not create a desktop session or task process.
    if (-not [FrpEnrollment]::LogonUser($account.Name,'.',$ptr,2,0,[ref]$token)) { throw 'Windows could not authenticate this local account.' }
    $kind=0;$returned=0
    if (-not [FrpEnrollment]::GetTokenInformation($token,18,[ref]$kind,4,[ref]$returned) -or $returned -ne 4 -or $kind -ne 1) { throw 'Account has a split/elevated token; dedicated standard account required.' }
    $identity = [Security.Principal.WindowsIdentity]::new($token)
    try {
        $sid = $identity.User.Value
        if ($sid -cne $account.SID.Value -or $sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or
            $sid -match '-(500|501|503|504)
            @($identity.Groups | Where-Object { $_.Value -eq 'S-1-5-32-544' }).Count -ne 0) { throw 'Account is not an ordinary standard user.' }
    } finally { $identity.Dispose() }
    # Fail closed on policy denial. Never grant the right or edit policy.
    $batchToken=[IntPtr]::Zero
    if(-not [FrpEnrollment]::LogonUser($account.Name,'.',$ptr,4,0,[ref]$batchToken)){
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
    } finally {$null=[FrpEnrollment]::CloseHandle($batchToken)}
    $profileKey = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\'+$sid
    $profile = [Environment]::ExpandEnvironmentVariables((Get-ItemPropertyValue -LiteralPath $profileKey -Name ProfileImagePath))
    $profile = [IO.Path]::GetFullPath($profile)
    if ($profile -notmatch '^[A-Za-z]:\\' -or $profile -match '["\r\n]' -or -not (Test-Path -LiteralPath $profile -PathType Container)) { throw 'Initialize the dedicated account profile before enrollment.' }
    # The standard user's desktop must independently resolve this same
    # LocalAppData path. Redirected known folders are intentionally unsupported.
    $data = Join-Path $profile 'AppData\Local\io.frppilot.desktop\service'
    $taskName = 'FRP-Pilot-Boot-'+$sid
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
    $sddl="D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$sid)"
    # COM expects an immutable string; keep the unavoidable managed plaintext
    # lifetime as short as practical. The system owns credential storage.
    $plain=[Runtime.InteropServices.Marshal]::PtrToStringUni($ptr)
    try { $task=$folder.RegisterTaskDefinition($taskName,$d,2,$sid,$plain,1,$sddl) }
    finally { $plain=$null }
    try {
        if ($task.Enabled -or $task.State -in @(2,4) -or $task.Definition.Principal.LogonType -ne 1 -or
            $task.Definition.Principal.RunLevel -ne 0 -or $task.Definition.Actions.Count -ne 1 -or
            $task.Definition.Actions.Item(1).Path -ine $exe -or $task.Definition.Actions.Item(1).Arguments -cne $action.Arguments) {
            throw 'Enrollment verification failed.'
        }
    } catch {
        # Never delete a race/changed/active registration; only our returned
        # disabled task with exact identity/action.
        $actual=$folder.GetTask($taskName)
        if (-not $actual.Enabled -and $actual.State -notin @(2,4) -and
            $actual.Definition.Principal.UserId -ceq $task.Definition.Principal.UserId -and
            $actual.Definition.Principal.LogonType -eq 1 -and $actual.Definition.Principal.RunLevel -eq 0 -and
            $actual.Definition.RegistrationInfo.Source -ceq $d.RegistrationInfo.Source -and
            $actual.Definition.Actions.Count -eq 1 -and $actual.Definition.Actions.Item(1).Path -ieq $exe -and
            $actual.Definition.Actions.Item(1).Arguments -ceq $action.Arguments) {
            $folder.DeleteTask($taskName,0)
        }
        throw
    }
    Write-Output 'Enrollment created disabled. Sign into the dedicated standard user and verify/activate from FRP Pilot startup settings.'
} finally {
    if ($token -ne [IntPtr]::Zero) { $null=[FrpEnrollment]::CloseHandle($token) }
    [Runtime.InteropServices.Marshal]::ZeroFreeGlobalAllocUnicode($ptr)
    $credential.Password.Dispose()
}
 -or
            [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or
            @($identity.Groups | Where-Object { $_.Value -eq 'S-1-5-32-544' }).Count -ne 0) { throw 'Account is not an ordinary standard user.' }
    } finally { $identity.Dispose() }
    $profileKey = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\'+$sid
    $profile = [Environment]::ExpandEnvironmentVariables((Get-ItemPropertyValue -LiteralPath $profileKey -Name ProfileImagePath))
    $profile = [IO.Path]::GetFullPath($profile)
    if ($profile -notmatch '^[A-Za-z]:\\' -or $profile -match '["\r\n]' -or -not (Test-Path -LiteralPath $profile -PathType Container)) { throw 'Initialize the dedicated account profile before enrollment.' }
    # The standard user's desktop must independently resolve this same
    # LocalAppData path. Redirected known folders are intentionally unsupported.
    $data = Join-Path $profile 'AppData\Local\io.frppilot.desktop\service'
    $taskName = 'FRP-Pilot-Boot-'+$sid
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
    $sddl="D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$sid)"
    # COM expects an immutable string; keep the unavoidable managed plaintext
    # lifetime as short as practical. The system owns credential storage.
    $plain=[Runtime.InteropServices.Marshal]::PtrToStringUni($ptr)
    try { $task=$folder.RegisterTaskDefinition($taskName,$d,2,$sid,$plain,1,$sddl) }
    finally { $plain=$null }
    try {
        if ($task.Enabled -or $task.State -in @(2,4) -or $task.Definition.Principal.LogonType -ne 1 -or
            $task.Definition.Principal.RunLevel -ne 0 -or $task.Definition.Actions.Count -ne 1 -or
            $task.Definition.Actions.Item(1).Path -ine $exe -or $task.Definition.Actions.Item(1).Arguments -cne $action.Arguments) {
            throw 'Enrollment verification failed.'
        }
    } catch {
        # Never delete a race/changed/active registration; only our returned
        # disabled task with exact identity/action.
        $actual=$folder.GetTask($taskName)
        if (-not $actual.Enabled -and $actual.State -notin @(2,4) -and
            $actual.Definition.Principal.UserId -ceq $task.Definition.Principal.UserId -and
            $actual.Definition.Principal.LogonType -eq 1 -and $actual.Definition.Principal.RunLevel -eq 0 -and
            $actual.Definition.RegistrationInfo.Source -ceq $d.RegistrationInfo.Source -and
            $actual.Definition.Actions.Count -eq 1 -and $actual.Definition.Actions.Item(1).Path -ieq $exe -and
            $actual.Definition.Actions.Item(1).Arguments -ceq $action.Arguments) {
            $folder.DeleteTask($taskName,0)
        }
        throw
    }
    Write-Output 'Enrollment created disabled. Sign into the dedicated standard user and verify/activate from FRP Pilot startup settings.'
} finally {
    if ($token -ne [IntPtr]::Zero) { $null=[FrpEnrollment]::CloseHandle($token) }
    [Runtime.InteropServices.Marshal]::ZeroFreeGlobalAllocUnicode($ptr)
    $credential.Password.Dispose()
}
