# Isolated: no Task Scheduler COM connection, filesystem changes or GUI prompts.
. (Join-Path $PSScriptRoot '..\packaging\windows\repair-orphaned-task.ps1')

$sid = 'S-1-5-21-111-222-333-1001'
$name = "FRP-Pilot-Boot-$sid"
$install = 'C:\fixture\FRP Pilot'
$manager = "$install\frp-pilot.exe"
$arguments = 'fixture-arguments'

function New-Collection($Entry) {
    $collection = [pscustomobject]@{ Entry = $Entry; Count = 1 }
    $collection | Add-Member ScriptMethod Item { param($index)
        if ($index -ne 1) { throw 'Unexpected index' }
        return $this.Entry
    }
    return $collection
}

function Reset-Fixture {
    $definition = [pscustomobject]@{
        RegistrationInfo = @{
            Source = 'io.frppilot.desktop.boot.standard.v2'
            Description = "FRP Pilot same-user pre-login manager ($sid)"
        }
        Principal = @{ UserId = $sid; LogonType = 1; RunLevel = 0 }
        Triggers = New-Collection @{ Type = 8; Enabled = $true; Delay = 'PT15S' }
        Actions = New-Collection @{ Type = 0; Path = $manager; Arguments = $arguments; WorkingDirectory = $install }
        Settings = @{
            MultipleInstances = 2; ExecutionTimeLimit = 'PT0S'; RestartInterval = 'PT1M'; RestartCount = 3
            DisallowStartIfOnBatteries = $false; StopIfGoingOnBatteries = $false
            AllowDemandStart = $true; StartWhenAvailable = $true; RunOnlyIfNetworkAvailable = $false
        }
    }
    $task = [pscustomobject]@{
        Definition = $definition; Path = "\$name"; State = 3; Instances = 0
        Acl = "O:SYD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;$sid)"
    }
    $task | Add-Member ScriptMethod GetSecurityDescriptor { $this.Acl }
    $task | Add-Member ScriptMethod GetInstances { @{ Count = $this.Instances } }
    $script:folder = [pscustomobject]@{
        Task = $task; Prompts = 0; Deletions = 0; Reply = ''; Reinstalled = $false; Race = $false
    }
    $folder | Add-Member ScriptMethod GetTask { param($id)
        if ($id -cne $name) { throw 'Unexpected task lookup' }
        return $this.Task
    }
    $folder | Add-Member ScriptMethod DeleteTask { param($id, $flags)
        if ($id -cne $name -or $flags -ne 0) { throw 'Unexpected task deletion' }
        $this.Deletions++
        $this.Task = $null
    }
}

function Test-Path { $folder.Reinstalled }
function Get-Item { @{ PSIsContainer = $true; Attributes = [IO.FileAttributes]::Directory } }
function Get-ChildItem { @{ Name = 'frp-pilot-desktop.exe' } }
function Read-Host {
    $folder.Prompts++
    if ($folder.Race) { $folder.Task.State = 4 }
    return $folder.Reply
}
function Show-FrpDialog($Text, $Title, $Buttons, $Icon, $DefaultButton) {
    if ($Buttons -eq 'OK') { return 'OK' }
    if ($Buttons -ne 'YesNo' -or $DefaultButton -ne 'Button2' -or $Text -notlike "*$name*") {
        throw 'Unexpected confirmation dialog'
    }
    $folder.Prompts++
    return 'No'
}
function Assert-Counts($Prompts, $Deletions) {
    if ($folder.Prompts -ne $Prompts -or $folder.Deletions -ne $Deletions) {
        throw "Expected $Prompts prompts and $Deletions simulated removals, got $($folder.Prompts) and $($folder.Deletions)"
    }
}
function Assert-Refused($Reason, $Prompts = 0) {
    $folder.Reply = 'REMOVE'
    try { $null = Invoke-FrpOrphanCheck -Remove }
    catch {
        if ($_.Exception.Message -notlike "*$Reason*") { throw }
        Assert-Counts $Prompts 0
        return
    }
    throw "Expected refusal for $Reason"
}

Reset-Fixture
$null = Invoke-FrpOrphanCheck
$null = Invoke-FrpOrphanCheck -Remove -WhatIf
Assert-Counts 0 0
$null = Invoke-FrpOrphanCheck -Remove -Confirm:$false
Assert-Counts 1 0
$folder.Reply = 'yes'
$null = Invoke-FrpOrphanCheck -Remove
Assert-Counts 2 0
$folder.Task = $null
$null = Invoke-FrpOrphanCheck -Remove
Assert-Counts 2 0

Reset-Fixture
Invoke-FrpOrphanCheck -Interactive -WhatIf
Assert-Counts 0 0
Invoke-FrpOrphanCheck -Interactive
Assert-Counts 1 0

Reset-Fixture
$folder.Reinstalled = $true
Assert-Refused '还有程序文件'
Reset-Fixture
$folder.Task.Definition.Principal.UserId = 'S-1-5-21-111-222-333-1002'
Assert-Refused '任务身份'
Reset-Fixture
$folder.Task.Definition.Actions.Entry.Path = "$install\other.exe"
Assert-Refused '任务配置'
Reset-Fixture
$folder.Task.Definition.Triggers.Entry.Delay = 'PT30S'
Assert-Refused '任务配置'
Reset-Fixture
$folder.Task.Acl = "O:SYD:P(A;;FA;;;SY)(A;;FA;;;WD)(A;;FA;;;$sid)"
Assert-Refused '访问权限'
Reset-Fixture
$folder.Task.Instances = 1
Assert-Refused '正在运行'
Reset-Fixture
$folder.Race = $true
Assert-Refused '正在运行' 1

Reset-Fixture
$folder.Task.State = 1
$folder.Reply = 'REMOVE'
$null = Invoke-FrpOrphanCheck -Remove
Assert-Counts 1 1
Write-Output 'Isolated repair tests passed: audit, cancellation, refusal, state change and confirmed mock removal.'
