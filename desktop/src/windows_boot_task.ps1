param(
    [Parameter(Mandatory=$true)][ValidateSet('Status','Register','Start','Disable','Enable','Remove')][string]$Operation,
    [Parameter(Mandatory=$true)][string]$ExecutablePath,
    [Parameter(Mandatory=$true)][string]$DataDir,
    [Parameter(Mandatory=$true)][string]$ExpectedSid,
    [string]$TestId = ''
)
# Compiled into the desktop. Task Scheduler registration alone may need UAC;
# executable always runs under the original current-user SID, S4U and LUA.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$script:FrpPhase = 'preflight'
trap { Write-Output ('FRP_TASK_ERROR '+$script:FrpPhase+' '+[string]$_.Exception.HResult); exit 1 }
$script:FrpPhase = 'identity'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
$sidMatch = $sid -ceq $ExpectedSid
$ordinarySid = $sid -match '^S-1-5-21-(\d+-){3}\d+$'
$builtinAdmin = $sid.EndsWith('-500')
if (-not $sidMatch -or -not $ordinarySid -or $builtinAdmin) {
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
$source = 'io.frppilot.desktop.boot.v1'
$description = "FRP Pilot same-user pre-login manager ($sid)"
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
    $sd = [Security.AccessControl.RawSecurityDescriptor]::new($Task.GetSecurityDescriptor(5))
    if ($null -eq $sd.Owner -or $sd.Owner.Value -notin @('S-1-5-18','S-1-5-32-544',$sid) -or $null -eq $sd.DiscretionaryAcl) { throw 'Task owner or DACL is untrusted.' }
    foreach ($ace in $sd.DiscretionaryAcl) {
        if ($ace -isnot [Security.AccessControl.CommonAce] -or
            ($ace.AceQualifier -eq [Security.AccessControl.AceQualifier]::AccessAllowed -and
             $ace.SecurityIdentifier.Value -notin @('S-1-5-18','S-1-5-32-544',$sid))) { throw 'Unexpected task DACL; no modification made.' }
    }
    if ($Task.Path -ine "\$taskName" -or $d.RegistrationInfo.Source -cne $source -or $d.RegistrationInfo.Description -cne $description -or
        (Resolve-Sid $d.Principal.UserId) -cne $sid -or $d.Principal.LogonType -ne 2 -or $d.Principal.RunLevel -ne 0 -or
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
    'Register' {
        if ($null -ne $task) { throw 'An owned or conflicting task already exists; use status/enable.' }
        if ($null -eq $task) {
            $definition = $scheduler.NewTask(0)
            $definition.RegistrationInfo.Source = $source
            $definition.RegistrationInfo.Description = $description
            $definition.RegistrationInfo.Author = 'FRP Pilot'
            $definition.Principal.UserId = $sid
            $definition.Principal.LogonType = 2 # TASK_LOGON_S4U
            $definition.Principal.RunLevel = 0 # TASK_RUNLEVEL_LUA
            $definition.Settings.Enabled = $true
            $definition.Settings.AllowDemandStart = $true
            $definition.Settings.StartWhenAvailable = $true
            $definition.Settings.DisallowStartIfOnBatteries = $false
            $definition.Settings.StopIfGoingOnBatteries = $false
            $definition.Settings.MultipleInstances = 2 # IgnoreNew
            $definition.Settings.ExecutionTimeLimit = 'PT0S'
            $definition.Settings.RestartInterval = 'PT1M'
            $definition.Settings.RestartCount = 3
            $definition.Settings.RunOnlyIfNetworkAvailable = $false
            $trigger = $definition.Triggers.Create(8) # TASK_TRIGGER_BOOT
            $trigger.Enabled = $true
            $trigger.Delay = 'PT15S'
            $action = $definition.Actions.Create(0) # TASK_ACTION_EXEC
            $action.Path = $ExecutablePath
            $action.Arguments = $argsString
            $action.WorkingDirectory = $workingDir
            # TASK_CREATE only, never overwrite a racing/foreign task. DACL
            # allows owner, SYSTEM and administrators, no unrelated users.
            $sddl = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;$sid)"
            $task = $folder.RegisterTaskDefinition($taskName, $definition, 2, $sid, $null, 2, $sddl)
            $created = $true
            try { Assert-Owned $task }
            catch {
                # Newly created task has not been started. Remove only our
                # returned registration if still the same, otherwise fail closed.
                if ($task.Path -ieq "\$taskName" -and $task.Definition.RegistrationInfo.Source -ceq $source -and
                    (Resolve-Sid $task.Definition.Principal.UserId) -ceq $sid -and $task.State -notin @(2,4)) {
                    $folder.DeleteTask($taskName,0)
                }
                throw
            }
        }
    }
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
