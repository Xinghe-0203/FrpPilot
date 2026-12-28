# Executed only from the hash-verified installer payload, never by resolving
# an installed executable or a user-provided command. Keep this file ASCII.
param(
    [ValidateSet('Digest','Install','Restore','Uninstall')][string]$Mode,
    [string]$Output
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($MyInvocation.InvocationName -ne '.') { $env:PSModulePath = [IO.Path]::Combine($PSHOME,'Modules') }

function Get-FrpDigest([byte[]]$Bytes) {
    $hash = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($hash.ComputeHash($Bytes)).Replace('-','') }
    finally { $hash.Dispose() }
}

function Assert-FrpProtected([string]$Path,[bool]$Directory) {
    $trusted = @('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.PSIsContainer -ne $Directory -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Install path is redirected.'
    }
    $acl = Get-Acl -LiteralPath $Path
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { throw 'Untrusted owner.' }
    foreach ($ace in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if ($ace.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) { continue }
        if ($ace.AccessControlType -eq 'Allow' -and $ace.IdentityReference.Value -notin $trusted -and
            ([long]$ace.FileSystemRights -band 0x500D0156)) { throw 'Untrusted writer.' }
    }
}

function Test-FrpInstallation {
    if ($install -ine $expectedInstall) { throw 'Untrusted installation location.' }
    Assert-FrpProtected ([Environment]::GetFolderPath('ProgramFiles')) $true
    Assert-FrpProtected $install $true
    $present = @(Get-ChildItem -LiteralPath $install -Force | Where-Object {
        $_.Name -in @('frp-pilot-desktop.exe','frp-pilot.exe')
    })
    foreach ($item in $present) { Assert-FrpProtected $item.FullName $false }
    return $present.Count -eq 2
}

function Assert-FrpLogin {
    # Tauri removes this value by product name on uninstall. Block a
    # foreign registration before its generic cleanup can touch it.
    $run = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run')
    if ($run) {
        try {
            $value = $run.GetValue('FRP Pilot',$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if ($null -ne $value -and ($run.GetValueKind('FRP Pilot') -ne 'String' -or
                $value -cne ('"'+$desktop+'" --tray-only'))) { throw 'Conflicting login registration.' }
        } finally { $run.Dispose() }
    }
}

function Assert-FrpTask($Task) {
    $d = $Task.Definition
    $owner = $d.Principal.UserId
    if ($owner -notmatch '^S-1-') {
        $owner = [Security.Principal.NTAccount]::new($owner).Translate([Security.Principal.SecurityIdentifier]).Value
    }
    if ($sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or $sid -match '-(500|501|503|504)$' -or
        $owner -cne $sid -or $Task.Path -cne "\$name" -or
        $d.RegistrationInfo.Source -cne 'io.frppilot.desktop.boot.standard.v2' -or
        $d.RegistrationInfo.Description -cne "FRP Pilot same-user pre-login manager ($sid)" -or
        $d.Principal.LogonType -ne 1 -or $d.Principal.RunLevel -ne 0 -or
        $d.Actions.Count -ne 1 -or $d.Triggers.Count -ne 1) { throw 'Unknown registration.' }
    $a = $d.Actions.Item(1)
    $t = $d.Triggers.Item(1)
    $s = $d.Settings
    if ($a.Type -ne 0 -or $a.Path -ine $manager -or $a.WorkingDirectory -ine $install -or
        $a.Arguments -cne $arguments -or $t.Type -ne 8 -or -not $t.Enabled -or
        [Xml.XmlConvert]::ToTimeSpan($t.Delay).TotalSeconds -ne 15 -or
        $s.MultipleInstances -ne 2 -or [Xml.XmlConvert]::ToTimeSpan($s.ExecutionTimeLimit).TotalSeconds -ne 0 -or
        [Xml.XmlConvert]::ToTimeSpan($s.RestartInterval).TotalSeconds -ne 60 -or $s.RestartCount -ne 3 -or
        $s.DisallowStartIfOnBatteries -or $s.StopIfGoingOnBatteries -or -not $s.AllowDemandStart -or
        -not $s.StartWhenAvailable -or $s.RunOnlyIfNetworkAvailable) { throw 'Conflicting task settings.' }
    $acl = [Security.AccessControl.RawSecurityDescriptor]::new($Task.GetSecurityDescriptor(5))
    $allowed = @('S-1-5-18','S-1-5-32-544',$sid)
    if ($acl.Owner.Value -notin $allowed -or $acl.DiscretionaryAcl.Count -ne 3 -or
        -not ($acl.ControlFlags -band [Security.AccessControl.ControlFlags]::DiscretionaryAclProtected)) {
        throw 'Unexpected task owner.'
    }
    foreach ($ace in $acl.DiscretionaryAcl) {
        if ($ace.AceType -ne 'AccessAllowed' -or $ace.AceFlags -ne 0 -or
            $ace.SecurityIdentifier.Value -notin $allowed -or
            $ace.AccessMask -notin @(0x1f01ff,0x10000000,0x101f01ff)) { throw 'Unexpected task rights.' }
        $allowed = @($allowed | Where-Object { $_ -cne $ace.SecurityIdentifier.Value })
    }
}

function Read-FrpTask {
    # Include disabled and hidden tasks. A foreign account or an unknown
    # registration blocks machine-wide replacement before any mutation.
    $all = $folder.GetTasks(1)
    $match = $null
    for ($i = 1; $i -le $all.Count; $i++) {
        $entry = $all.Item($i)
        if ($entry.Name -notlike 'FRP-Pilot-Boot-*') { continue }
        if ($entry.Name -cne $name -or $null -ne $match) { throw 'Other registration.' }
        $match = $folder.GetTask($name)
        Assert-FrpTask $match
    }
    return $match
}

function Get-FrpFingerprint($Task) {
    return Get-FrpDigest ([Text.Encoding]::UTF8.GetBytes($Task.Xml + $Task.GetSecurityDescriptor(5)))
}

function Read-FrpDisabled([string]$Fingerprint) {
    $task = Read-FrpTask
    if ($null -eq $task -or $task.Enabled -or (Get-FrpFingerprint $task) -cne $Fingerprint) {
        throw 'Registration changed during maintenance.'
    }
    return $task
}

function Test-FrpActive($Task) {
    return $Task.State -notin @(1,3) -or $Task.GetInstances(0).Count -ne 0
}

function Get-FrpProcesses {
    $items = @(Get-CimInstance -ClassName Win32_Process -Filter "Name='frp-pilot.exe' OR Name='frp-pilot-desktop.exe' OR Name='frpc.exe'" -OperationTimeoutSec 8)
    $managers = @()
    $ui = @()
    foreach ($process in $items) {
        if ($process.Name -ieq 'frpc.exe') { continue }
        if (-not $process.ExecutablePath) { throw 'Cannot confirm executable path.' }
        if ($process.ExecutablePath -inotmatch '\\frp-pilot(-desktop)?\.exe$' -or
            $process.ExecutablePath -notin @($manager,$desktop)) { continue }
        $who = Invoke-CimMethod -InputObject $process -MethodName GetOwnerSid -OperationTimeoutSec 5
        if ($who.ReturnValue -ne 0 -or $who.Sid -cne $sid) { throw 'Another user is running the installation.' }
        if ($process.ExecutablePath -ieq $desktop) {
            if ($process.SessionId -ne $session) { throw 'Another desktop session is active.' }
            $ui += $process
        } else { $managers += $process }
    }
    if ($ui.Count -gt 1) { throw 'Ambiguous desktop process.' }
    $children = @($items | Where-Object {
        $_.Name -ieq 'frpc.exe' -and $managers.Count -gt 0 -and $_.ParentProcessId -in $managers.ProcessId
    })
    return @{Gui=$ui; Managers=$managers; Children=$children}
}

function Request-FrpQuit($Gui) {
    # Mirror the Tauri single-instance protocol. Verify the exact destination
    # window PID, then send only the fixed --quit action. Never start any
    # desktop process with the installer's elevated token.
    Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class FrpQuit {
 [StructLayout(LayoutKind.Sequential)]
 struct CopyData {public UIntPtr Type; public int Count; public IntPtr Bytes;}
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls,string title);
 [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w,out uint pid);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr w,uint m,UIntPtr from,ref CopyData data,uint flags,uint ms,out UIntPtr result);
 public static bool Send(uint expected) {
   var w=FindWindow("io.frppilot.desktop-sic","io.frppilot.desktop-siw");
   uint pid;
   if(w==IntPtr.Zero||GetWindowThreadProcessId(w,out pid)==0||pid!=expected) return false;
   byte[] b=Encoding.UTF8.GetBytes("|frp-pilot-desktop.exe|--quit\0");
   var h=GCHandle.Alloc(b,GCHandleType.Pinned);
   try {
     var data=new CopyData{Type=(UIntPtr)1542u,Count=b.Length,Bytes=h.AddrOfPinnedObject()};
     UIntPtr reply;
     return SendMessageTimeout(w,0x4A,UIntPtr.Zero,ref data,2,5000,out reply)!=IntPtr.Zero && reply!=UIntPtr.Zero;
   } finally {h.Free();}
 }
}
'@
    try { $target = [Diagnostics.Process]::GetProcessById($Gui.ProcessId) }
    catch [ArgumentException] {
        # The user may already have quit from the tray. Wait-FrpDrained
        # still checks all remaining processes and any new GUI instance.
        return
    }
    try {
        $null = $target.Handle
        # CIM reports microseconds. StartTime is in 100-nanosecond ticks.
        if ($target.MainModule.FileName -ine $desktop -or $target.SessionId -ne $session -or
            [Math]::Abs($target.StartTime.ToUniversalTime().Ticks - $Gui.CreationDate.ToUniversalTime().Ticks) -ge 10) {
            throw 'The desktop process changed.'
        }
        $waitMs = if ([FrpQuit]::Send($Gui.ProcessId)) { 97000 } else { 1500 }
        if (-not $target.WaitForExit($waitMs)) {
            throw 'Desktop did not acknowledge shutdown.'
        }
    } finally { $target.Dispose() }
}

function Wait-FrpDrained($Processes,[string]$Fingerprint) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        $busy = $false
        if ($Fingerprint) { $busy = Test-FrpActive (Read-FrpDisabled $Fingerprint) }
        $remaining = Get-FrpProcesses
        if ($remaining.Gui.Count -gt 0 -or $remaining.Managers.Count -gt 0) { $busy = $true }
        # The manager closes its frpc job on exit. Check the original child
        # instances only. Never terminate by name, PID, or broad path prefix.
        foreach ($child in $Processes.Children) {
            $current = Get-CimInstance -ClassName Win32_Process -Filter ("ProcessId="+[uint32]$child.ProcessId) -OperationTimeoutSec 5
            if ($null -ne $current -and $current.CreationDate -eq $child.CreationDate) { $busy = $true }
        }
        if (-not $busy) { return }
        Start-Sleep -Milliseconds 400
    } while ($watch.Elapsed.TotalSeconds -lt 15)
    throw 'Owned processes did not stop.'
}

function Invoke-FrpMaintenance([string]$Action) {
    $script:FailureCode = 2
    $task = Read-FrpTask
    $script:FailureCode = 3
    $processes = Get-FrpProcesses
    if ($Action -eq 'Restore') {
        $fingerprint = $env:FRP_RESTORE.Trim()
        $task = Read-FrpDisabled $fingerprint
        if ((Test-FrpActive $task) -or $processes.Gui.Count -or $processes.Managers.Count) { throw 'Concurrent activity.' }
        if (-not (Test-FrpInstallation)) { throw 'Incomplete installation.' }
        $task.Enabled = $true
        if (-not (Read-FrpTask).Enabled) { throw 'Restore not confirmed.' }
        return
    }
    $orphan = $false
    if ($null -ne $task -or $processes.Gui.Count -or $processes.Managers.Count) {
        $orphan = -not (Test-FrpInstallation)
        if ($orphan -and ($processes.Gui.Count -or $processes.Managers.Count -or (Test-FrpActive $task))) {
            throw 'Incomplete active installation.'
        }
    }
    if ($Action -eq 'Uninstall') { Assert-FrpLogin }
    $wasEnabled = $null -ne $task -and $task.Enabled
    $fingerprint = ''
    try {
        if ($null -ne $task) {
            if ($wasEnabled) { $task.Enabled = $false }
            $task = Read-FrpTask
            if ($null -eq $task -or $task.Enabled) { throw 'Disable not confirmed.' }
            $fingerprint = Get-FrpFingerprint $task
        }
        if ($processes.Gui.Count) { Request-FrpQuit $processes.Gui[0] }
        if ($fingerprint) {
            $task = Read-FrpDisabled $fingerprint
            if (Test-FrpActive $task) { $task.Stop(0) }
        }
        Wait-FrpDrained $processes $fingerprint
        if ($fingerprint) {
            $task = Read-FrpDisabled $fingerprint
            if (Test-FrpActive $task) { throw 'Task still active.' }
            if ($Action -eq 'Uninstall') {
                $folder.DeleteTask($name,0)
                if ($null -ne (Read-FrpTask)) { throw 'Task deletion not confirmed.' }
            } elseif ($orphan) {
                # Installing into an empty directory must not resurrect a
                # previously broken password-backed task without consent.
                return 'orphan'
            } elseif ($wasEnabled) {
                return $fingerprint
            }
        } elseif ($null -ne (Read-FrpTask)) { throw 'Unexpected new registration.' }
    } catch {
        if ($wasEnabled -and $fingerprint -and -not $orphan) {
            $same = Read-FrpDisabled $fingerprint
            $same.Enabled = $true
        }
        throw
    }
}

if ($MyInvocation.InvocationName -eq '.') { return }
if ($Mode -eq 'Digest') {
    [IO.File]::WriteAllText($Output,(Get-FrpDigest ([IO.File]::ReadAllBytes($PSCommandPath))),[Text.Encoding]::ASCII)
    return
}
$script:FailureCode = 3
try {
    if ($Mode -notin @('Install','Restore','Uninstall') -or -not [Environment]::Is64BitProcess) { throw 'Unsupported context.' }
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $name = "FRP-Pilot-Boot-$sid"
    $expectedInstall = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot'
    $install = [IO.Path]::GetFullPath($env:FRP_INSTALL).TrimEnd('\')
    $manager = Join-Path $install 'frp-pilot.exe'
    $desktop = Join-Path $install 'frp-pilot-desktop.exe'
    $data = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'io.frppilot.desktop\service'
    $arguments = '--desktop-background --bind 127.0.0.1:0 --data-dir "'+$data+'"'
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    $restore = Invoke-FrpMaintenance $Mode
    if ($restore -ceq 'orphan') { exit 11 }
    if ($restore) {
        [Console]::Write($restore)
        exit 10
    }
    exit 0
} catch { exit $script:FailureCode }
