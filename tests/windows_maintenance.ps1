# Entirely isolated. No real processes, Task Scheduler connection, registry or
# filesystem changes. Each outside dependency is replaced before use.
. (Join-Path $PSScriptRoot '..\desktop\maintenance.ps1')
$sid = 'S-1-5-21-111-222-333-1001'
$name = "FRP-Pilot-Boot-$sid"
$session = 3
$expectedInstall = 'C:\Program Files\FRP Pilot'
$install = $expectedInstall
$manager = "$install\frp-pilot.exe"
$desktop = "$install\frp-pilot-desktop.exe"
$arguments = '--desktop-background --bind 127.0.0.1:0 --data-dir "C:\fixture"'

function New-FrpCollection($Entry) {
    $collection = [pscustomobject]@{ Count = [int]($null -ne $Entry); Entry = $Entry }
    $collection | Add-Member ScriptMethod Item { param($i)
        if ($i -ne 1) { throw 'Unexpected index.' }
        return $this.Entry
    }
    return $collection
}

function Reset-FrpFixture {
    $definition = @{
        RegistrationInfo = @{
            Source = 'io.frppilot.desktop.boot.standard.v2'
            Description = "FRP Pilot same-user pre-login manager ($sid)"
        }
        Principal = @{ UserId = $sid; LogonType = 1; RunLevel = 0 }
        Triggers = New-FrpCollection @{ Type = 8; Enabled = $true; Delay = 'PT15S' }
        Actions = New-FrpCollection @{ Type = 0; Path = $manager; Arguments = $arguments; WorkingDirectory = $install }
        Settings = @{
            MultipleInstances = 2; ExecutionTimeLimit = 'PT0S'; RestartInterval = 'PT1M'; RestartCount = 3
            DisallowStartIfOnBatteries = $false; StopIfGoingOnBatteries = $false
            AllowDemandStart = $true; StartWhenAvailable = $true; RunOnlyIfNetworkAvailable = $false
        }
    }
    $task = [pscustomobject]@{
        Name=$name; Definition=$definition; Path="\$name"; State=4; Enabled=$true; Instances=1; Xml='<expected/>'
        Acl="O:SYD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;$sid)"
    }
    $task | Add-Member ScriptMethod GetSecurityDescriptor { $this.Acl }
    $task | Add-Member ScriptMethod GetInstances { @{Count=$this.Instances} }
    $task | Add-Member ScriptMethod Stop { param($flags)
        if ($this.Enabled -or $flags -ne 0) { throw 'Task stopped without disabling first.' }
        $folder.Stops++
        $this.State = 1
        $this.Instances = 0
        $folder.Manager = $false
        $folder.Child = $false
    }
    $script:folder = [pscustomobject]@{
        Task=$task; Deletions=0; Stops=0; Quits=0; Intact=$true; Race=$false
        Gui=$true; Manager=$true; Child=$true; Owner=$sid; Session=$session; BlockQuit=$false; LoginConflict=$false
    }
    $folder | Add-Member ScriptMethod GetTasks { param($flags)
        if ($flags -ne 1) { throw 'Hidden tasks omitted.' }
        return New-FrpCollection $this.Task
    }
    $folder | Add-Member ScriptMethod GetTask { param($key)
        if ($key -cne $name) { throw 'Unexpected lookup.' }
        return $this.Task
    }
    $folder | Add-Member ScriptMethod DeleteTask { param($key,$flags)
        if ($key -cne $name -or $flags -ne 0 -or $this.Task.Enabled -or $this.Task.Instances -or
            $this.Gui -or $this.Manager -or $this.Child) { throw 'Unsafe deletion.' }
        $this.Deletions++
        $this.Task = $null
    }
}

function Test-FrpInstallation { return $folder.Intact }
function Assert-FrpLogin {
    if ($folder.LoginConflict) { throw 'Conflicting login registration.' }
}
function Invoke-CimMethod { return @{ ReturnValue=0; Sid=$folder.Owner } }
function Get-CimInstance {
    param($ClassName,$Filter,$OperationTimeoutSec)
    if ($Filter -like 'ProcessId=*') {
        if ($Filter -cne 'ProcessId=30') { throw 'Unrelated process checked.' }
        if ($folder.Child) { return @{ CreationDate=3 } }
        return
    }
    if ($folder.Gui) {
        [pscustomobject]@{Name='frp-pilot-desktop.exe'; ExecutablePath=$desktop; ProcessId=10; SessionId=$folder.Session}
    }
    if ($folder.Manager) {
        [pscustomobject]@{Name='frp-pilot.exe'; ExecutablePath=$manager; ProcessId=20; SessionId=0}
    }
    if ($folder.Child) {
        [pscustomobject]@{Name='frpc.exe'; ProcessId=30; ParentProcessId=20; CreationDate=3}
    }
    [pscustomobject]@{Name='frpc.exe'; ProcessId=40; ParentProcessId=90; CreationDate=3}
    [pscustomobject]@{Name='frp-pilot.exe'; ExecutablePath='C:\other\frp-pilot.exe'; ProcessId=90}
}
function Request-FrpQuit($Gui) {
    if ($Gui.ProcessId -ne 10) { throw 'Wrong desktop.' }
    if ($folder.BlockQuit) { throw 'Quit timeout.' }
    $folder.Quits++
    $folder.Gui = $false
    if ($null -eq $folder.Task) {
        $folder.Manager = $false
        $folder.Child = $false
    }
    if ($folder.Race) { $folder.Task.Xml = '<changed/>' }
}
function Assert-FrpRejected {
    try { $null = Invoke-FrpMaintenance 'Uninstall' }
    catch {
        if ($folder.Deletions -or $folder.Stops -or $folder.Quits -or -not $folder.Task.Enabled) {
            throw 'Unexpected change on refusal.'
        }
        return
    }
    throw 'Expected refusal.'
}
function Set-FrpIdle {
    $folder.Gui = $false
    $folder.Manager = $false
    $folder.Child = $false
    $folder.Task.State = 3
    $folder.Task.Instances = 0
}

Reset-FrpFixture
$digest = Invoke-FrpMaintenance 'Install'
if ($digest -cnotmatch '^[A-F0-9]{64}$' -or $folder.Deletions -or $folder.Task.Enabled -or
    $folder.Stops -ne 1 -or $folder.Quits -ne 1) { throw 'Upgrade did not drain and preserve registration.' }
$saved = $env:FRP_RESTORE
try {
    $env:FRP_RESTORE = $digest
    $folder.Task.Xml = '<changed/>'
    $refused = $false
    try { Invoke-FrpMaintenance 'Restore' } catch { $refused = $true }
    if (-not $refused -or $folder.Task.Enabled) { throw 'Changed registration was re-enabled.' }
    $folder.Task.Xml = '<expected/>'
    Invoke-FrpMaintenance 'Restore'
    if (-not $folder.Task.Enabled) { throw 'Prior startup setting was lost.' }
} finally { $env:FRP_RESTORE = $saved }
Reset-FrpFixture
$null = Invoke-FrpMaintenance 'Uninstall'
if ($folder.Deletions -ne 1 -or $folder.Stops -ne 1 -or $folder.Quits -ne 1) { throw 'Uninstall incomplete.' }
Reset-FrpFixture
$folder.Task = $null
if ($null -ne (Invoke-FrpMaintenance 'Install') -or $folder.Quits -ne 1 -or $folder.Manager -or $folder.Child) {
    throw 'An ordinary desktop-only upgrade did not drain.'
}
Reset-FrpFixture
$folder.Gui = $false
$null = Invoke-FrpMaintenance 'Uninstall'
if ($folder.Deletions -ne 1 -or $folder.Stops -ne 1 -or $folder.Quits -or $folder.Manager -or $folder.Child) {
    throw 'A background-only uninstall did not drain.'
}
Reset-FrpFixture
$folder.LoginConflict = $true
Assert-FrpRejected
Reset-FrpFixture
$folder.Intact = $false
Assert-FrpRejected
Reset-FrpFixture
Set-FrpIdle
$folder.Task.Enabled = $false
if ($null -ne (Invoke-FrpMaintenance 'Install') -or $folder.Task.Enabled) { throw 'Disabled setting changed.' }
$folder.Task = $null
if ($null -ne (Invoke-FrpMaintenance 'Install')) { throw 'Clean install requested a resume.' }
Reset-FrpFixture
Set-FrpIdle
$folder.Intact = $false
if ((Invoke-FrpMaintenance 'Install') -cne 'orphan' -or $folder.Task.Enabled) { throw 'Orphan revived.' }
Reset-FrpFixture
$folder.Owner = 'S-1-5-21-111-222-333-1002'
Assert-FrpRejected
Reset-FrpFixture
$folder.Session = 5
Assert-FrpRejected
Reset-FrpFixture
$folder.Task.Name = "FRP-Pilot-Boot-$sid-test-foreign"
Assert-FrpRejected
Reset-FrpFixture
$folder.Task.Definition.Actions.Entry.Arguments = '--unknown'
Assert-FrpRejected
Reset-FrpFixture
$folder.Task.Definition.Principal.UserId = 'S-1-5-21-111-222-333-1002'
Assert-FrpRejected
Reset-FrpFixture
$folder.Task.Acl = "O:SYD:P(A;;FA;;;SY)(A;;FA;;;WD)(A;;FA;;;$sid)"
Assert-FrpRejected
Reset-FrpFixture
$folder.BlockQuit = $true
Assert-FrpRejected
Reset-FrpFixture
$folder.Race = $true
$refused = $false
try { Invoke-FrpMaintenance 'Uninstall' } catch { $refused = $true }
if (-not $refused -or $folder.Stops -or $folder.Deletions -or $folder.Task.Enabled) {
    throw 'Changed task was modified after desktop quit.'
}
Write-Output 'PASS isolated upgrade, uninstall, orphan recovery, refusal, rollback and replacement race'
