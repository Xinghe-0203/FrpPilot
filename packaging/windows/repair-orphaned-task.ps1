# Audit by default. Run as the original non-elevated desktop user.
# Removal is restricted to a missing, fixed Program Files install and one
# inactive task. An installed application's task must be managed from the app.
[CmdletBinding(SupportsShouldProcess)]
param([switch]$Remove, [switch]$Interactive)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Show-FrpDialog($Text, $Title, $Buttons, $Icon, $DefaultButton) {
    return [System.Windows.Forms.MessageBox]::Show($Text, $Title, $Buttons, $Icon, $DefaultButton)
}

function Write-FrpResult([string]$Text, [switch]$Warning) {
    if ($Interactive) {
        $icon = if ($Warning) { 'Warning' } else { 'Information' }
        $null = Show-FrpDialog $Text 'FRP Pilot · 安装前检查' 'OK' $icon 'Button1'
    } else {
        Write-Output $Text
    }
}

function Confirm-FrpRemoval {
    $prompt = "FRP Pilot 程序文件已丢失，当前账户仍保留未运行的登录前任务。`n`n$name`n`n是否移除此任务及其保存的任务凭据，以便重新安装？不会删除配置、日志或其他账户的任务。"
    if ($Interactive) {
        return (Show-FrpDialog $prompt 'FRP Pilot · 确认移除残留任务' 'YesNo' 'Question' 'Button2') -eq 'Yes'
    }
    return (Read-Host "$prompt`n输入 REMOVE 确认移除，直接回车取消") -ceq 'REMOVE'
}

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
    if ($null -eq $Task) { throw '任务已变动，请重新检查。' }
    if (Test-Path -LiteralPath $install) {
        $root = Get-Item -LiteralPath $install -Force
        if (-not $root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw '安装目录异常，已停止检查。'
        }
        if (Get-ChildItem -LiteralPath $install -Force | Where-Object { $_.Name -in @('frp-pilot.exe','frp-pilot-desktop.exe') }) {
            throw '安装目录中还有程序文件。请打开原版 FRP Pilot，在“设置 / 关于 → 常规 → 启动与后台运行”中先移除登录前任务，再退出程序并重试。'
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
        $definition.Actions.Count -ne 1) { throw '任务身份不符合 FRP Pilot 登记信息，已拒绝移除。' }
    $action = $definition.Actions.Item(1)
    $trigger = $definition.Triggers.Item(1)
    $settings = $definition.Settings
    if ($action.Type -ne 0 -or $action.Path -ine $manager -or $action.Arguments -cne $arguments -or
        $action.WorkingDirectory -ine $install -or -not $trigger.Enabled -or
        [Xml.XmlConvert]::ToTimeSpan($trigger.Delay).TotalSeconds -ne 15 -or
        $settings.MultipleInstances -ne 2 -or [Xml.XmlConvert]::ToTimeSpan($settings.ExecutionTimeLimit).TotalSeconds -ne 0 -or
        [Xml.XmlConvert]::ToTimeSpan($settings.RestartInterval).TotalSeconds -ne 60 -or $settings.RestartCount -ne 3 -or
        $settings.DisallowStartIfOnBatteries -or $settings.StopIfGoingOnBatteries -or
        -not $settings.AllowDemandStart -or -not $settings.StartWhenAvailable -or $settings.RunOnlyIfNetworkAvailable) {
        throw '任务配置与 FRP Pilot 登记信息不一致，已拒绝移除。'
    }
    $acl = [Security.AccessControl.RawSecurityDescriptor]::new($Task.GetSecurityDescriptor(5))
    $allowed = @($sid,'S-1-5-18','S-1-5-32-544')
    if ($acl.Owner.Value -notin $allowed -or $acl.DiscretionaryAcl.Count -ne 3 -or
        -not ($acl.ControlFlags -band [Security.AccessControl.ControlFlags]::DiscretionaryAclProtected)) {
        throw '任务所有者或安全描述符不符，已拒绝移除。'
    }
    foreach ($ace in $acl.DiscretionaryAcl) {
        if ($ace.AceType -ne 'AccessAllowed' -or $ace.IsInherited -or
            $ace.SecurityIdentifier.Value -notin $allowed -or
            $ace.AccessMask -notin @(0x1f01ff,0x10000000,0x101f01ff)) {
            throw '任务访问权限不符，已拒绝移除。'
        }
        $allowed = @($allowed | Where-Object { $_ -ne $ace.SecurityIdentifier.Value })
    }
    if ($Task.State -notin @(1,3) -or $Task.GetInstances(0).Count -ne 0) {
        throw '后台任务正在运行、排队或不可用。请先停止后台任务，再重新检查。'
    }
}

function Invoke-FrpOrphanCheck {
    [CmdletBinding(SupportsShouldProcess)]
    param([switch]$Remove, [switch]$Interactive)
    $task = Read-FrpRegistration
    if ($null -eq $task) {
        Write-FrpResult '当前账户没有 FRP Pilot 登录前任务。若安装仍被拦截，请检查其他登记过开机启动的账户。'
        return
    }
    Assert-FrpOrphan $task
    if (-not ($Remove -or $Interactive)) {
        Write-FrpResult '发现当前账户未运行的 FRP Pilot 残留任务，程序文件已丢失。本次只检查。双击 FRP-Pilot-Repair.exe 或加 -Remove 参数后确认移除。'
        return
    }
    if (-not $PSCmdlet.ShouldProcess($name, '移除 FRP Pilot 残留登录前任务')) { return }
    if (-not (Confirm-FrpRemoval)) {
        Write-FrpResult '已取消，未作更改。'
        return
    }
    # The task, its run state or the installation can change while the dialog is open.
    Assert-FrpOrphan (Read-FrpRegistration)
    $folder.DeleteTask($name,0)
    if ($null -ne (Read-FrpRegistration)) { throw '无法确认任务是否已移除，请重新检查。' }
    Write-FrpResult '已移除当前账户的残留任务。请重新运行安装包，安装后按需重新开启自启动。'
}

# Dot-sourcing defines functions for isolated tests without opening Task Scheduler.
if ($MyInvocation.InvocationName -eq '.') { return }
if ($Interactive) { Add-Type -AssemblyName System.Windows.Forms }
try {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $sid = $identity.User.Value
    if (-not [Environment]::Is64BitProcess -or
        [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or
        $sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or $sid -match '-(500|501|503|504)$') {
        throw '请登录原登记账户，普通双击修复工具，或使用未提权的 64 位 PowerShell。请勿以管理员身份运行。'
    }
    $install = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot'
    $manager = Join-Path $install 'frp-pilot.exe'
    $data = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'io.frppilot.desktop\service'
    $arguments = '--desktop-background --bind 127.0.0.1:0 --data-dir "' + $data + '"'
    $name = "FRP-Pilot-Boot-$sid"
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    Invoke-FrpOrphanCheck -Remove:$Remove -Interactive:$Interactive
} catch {
    if (-not $Interactive) { throw }
    Write-FrpResult -Warning "未完成修复。`n`n$($_.Exception.Message)"
    exit 2
}
