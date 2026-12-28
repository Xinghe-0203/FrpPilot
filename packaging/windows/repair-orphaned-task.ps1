# Audit by default. Run as the original non-elevated desktop user.
# Removal is restricted to a missing, fixed Program Files install and one
# inactive task. An installed application's task must be managed from the app.
[CmdletBinding(SupportsShouldProcess)]
param([switch]$Remove)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$sid = $identity.User.Value
if (-not [Environment]::Is64BitProcess -or
    [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or
    $sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or $sid -match '-(500|501|503|504)$') {
    throw 'Use 64-bit PowerShell without elevation as the user who registered FRP Pilot.'
}
$install = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot'
$manager = Join-Path $install 'frp-pilot.exe'
$data = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'io.frppilot.desktop\service'
$arguments = '--desktop-background --bind 127.0.0.1:0 --data-dir "' + $data + '"'
$name = "FRP-Pilot-Boot-$sid"
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')

function Read-FrpRegistration {
    try { return $folder.GetTask($name) }
    catch {
        $errorObject = $_.Exception
        while ($null -ne $errorObject) {
            if ($errorObject.HResult -in @(-2147024894, -2147216625)) { return $null }
            $errorObject = $errorObject.InnerException
        }
        throw
    }
}

function Assert-FrpOrphan($Task) {
    if ($null -eq $Task) { throw 'Registration changed. Run the check again.' }
    if (Test-Path -LiteralPath $install) {
        $root = Get-Item -LiteralPath $install -Force
        if (-not $root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Unexpected installation directory. No changes made.'
        }
        if (Get-ChildItem -LiteralPath $install -Force | Where-Object { $_.Name -in @('frp-pilot.exe','frp-pilot-desktop.exe') }) {
            throw 'An installed executable still exists. Use Startup Settings in FRP Pilot.'
        }
    }
    $definition = $Task.Definition
    $user = $definition.Principal.UserId
    if ($user -notmatch '^S-1-') {
        $user = [Security.Principal.NTAccount]::new($user).Translate([Security.Principal.SecurityIdentifier]).Value
    }
    if ($Task.Path -ine "\$name" -or $user -cne $sid -or
        $definition.RegistrationInfo.Source -cne 'io.frppilot.desktop.boot.standard.v2' -or
        $definition.RegistrationInfo.Description -cne "FRP Pilot same-user pre-login manager ($sid)" -or
        $definition.Principal.LogonType -ne 1 -or $definition.Principal.RunLevel -ne 0 -or
        $definition.Triggers.Count -ne 1 -or $definition.Triggers.Item(1).Type -ne 8 -or
        $definition.Actions.Count -ne 1) { throw 'Unexpected task identity. No changes made.' }
    $action = $definition.Actions.Item(1)
    if ($action.Type -ne 0 -or $action.Path -ine $manager -or $action.Arguments -cne $arguments -or
        $action.WorkingDirectory -ine $install) { throw 'Unexpected task action. No changes made.' }
    $acl = [Security.AccessControl.RawSecurityDescriptor]::new($Task.GetSecurityDescriptor(5))
    $allowed = @($sid,'S-1-5-18','S-1-5-32-544')
    if ($acl.Owner.Value -notin $allowed -or $acl.DiscretionaryAcl.Count -ne 3 -or
        -not ($acl.ControlFlags -band [Security.AccessControl.ControlFlags]::DiscretionaryAclProtected)) {
        throw 'Unexpected task security descriptor. No changes made.'
    }
    foreach ($ace in $acl.DiscretionaryAcl) {
        if ($ace.AceType -ne 'AccessAllowed' -or $ace.IsInherited -or
            $ace.SecurityIdentifier.Value -notin $allowed -or
            $ace.AccessMask -notin @(0x1f01ff,0x10000000,0x101f01ff)) {
            throw 'Unexpected task permission. No changes made.'
        }
        $allowed = @($allowed | Where-Object { $_ -ne $ace.SecurityIdentifier.Value })
    }
    if ($Task.State -notin @(1,3) -or $Task.GetInstances(0).Count -ne 0) {
        throw 'Task active or unavailable. No changes made.'
    }
}

$task = Read-FrpRegistration
if ($null -eq $task) { Write-Output 'No current-user FRP Pilot pre-login task found.'; return }
Assert-FrpOrphan $task
Write-Output 'Confirmed inactive FRP Pilot task for this user with missing installed executables.'
if ($Remove -and $PSCmdlet.ShouldProcess($name, 'Remove orphaned FRP Pilot pre-login registration')) {
    Assert-FrpOrphan (Read-FrpRegistration)
    $folder.DeleteTask($name,0)
    if ($null -ne (Read-FrpRegistration)) { throw 'Unable to confirm removal.' }
    Write-Output 'Removed the orphaned task. No files or other tasks were changed.'
}
