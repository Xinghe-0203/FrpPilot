# Disposable Windows GitHub-hosted runner only. Runs after legacy migration
# and leaves the qualified candidate installed for the remaining GUI checks.
param(
    [Parameter(Mandatory)][ValidateSet('x64','arm64')][string]$Arch,
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$InstallDir
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or -not [Environment]::Is64BitProcess) {
    throw 'This test requires a fresh disposable 64-bit Windows GitHub-hosted runner.'
}
$uninstallKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FRP Pilot'
$standard = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot'
$marker = Join-Path $env:LOCALAPPDATA 'io.frppilot.desktop\migration-probe-v010.txt'
$candidate = (Resolve-Path -LiteralPath $Installer).Path
$bundleDir = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../desktop/target/release/bundle/nsis')).Path
if ($InstallDir -ine $standard -or (Test-Path -LiteralPath $InstallDir) -or
    (Test-Path -LiteralPath $uninstallKey) -or (Split-Path -Parent $candidate) -ine $bundleDir -or
    (Get-Content -LiteralPath $marker -Raw).Trim() -cne 'legacy-profile-preserved') {
    throw 'Unexpected installation, artifact path or legacy fixture state.'
}
$version = (Get-Content -LiteralPath (Join-Path $PSScriptRoot '../desktop/tauri.conf.json') -Raw | ConvertFrom-Json).version
$manager = Join-Path $InstallDir 'frp-pilot.exe'
$launcher = Join-Path $InstallDir 'frp-pilot-desktop.exe'
$managerHash = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot '../target/release/frp-pilot.exe')).Hash
$asset = Join-Path $env:RUNNER_TEMP ("FRP-Pilot-v1.0.6-$Arch-" + [Guid]::NewGuid().ToString('N') + '.exe')
# v1.0.6 public release SHA256SUMS. Do not obtain checksums from the same
# HTTP response, use a locally supplied installation or forward a CI token.
$expected = if ($Arch -eq 'arm64') {
    'df7319f85a5b0e1eb8271e064bc81c7ae846e06481af4b1025ec908d7778ce3a'
} else {
    '0c4672237279f58010d72d637de4a7ce56f89ec1dabc7cc189ac769aa778f9ff'
}

function Invoke-FrpSetupProbe([string]$Path, [string]$Options = '', [switch]$Reject) {
    $params = @{ FilePath = $Path; PassThru = $true; WindowStyle = 'Hidden' }
    if ($Options) { $params.ArgumentList = $Options }
    $child = Start-Process @params
    try {
        if (-not $child.WaitForExit(180000)) { throw 'Installer stalled or requested interactive choices.' }
        if (($child.ExitCode -eq 0) -eq $Reject.IsPresent) {
            throw "Unexpected setup result $($child.ExitCode) for flags '$Options'."
        }
    } finally {
        $child.Dispose()
    }
}

function Assert-FrpCandidateInstalled {
    $entry = Get-ItemProperty -LiteralPath $uninstallKey
    if ($entry.DisplayVersion -cne $version -or $entry.InstallLocation.Trim('"') -ine $InstallDir -or
        -not (Test-Path -LiteralPath $launcher -PathType Leaf) -or
        (Get-FileHash -LiteralPath $manager).Hash -cne $managerHash -or
        (Get-Content -LiteralPath $marker -Raw).Trim() -cne 'legacy-profile-preserved') {
        throw 'Version, location, installed core or preserved user data mismatch.'
    }
}

try {
    $uri = "https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.6/FRP-Pilot-windows-$Arch.exe"
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $uri -OutFile $asset -TimeoutSec 120
            break
        } catch {
            if ($attempt -eq 3) { throw }
            Start-Sleep -Seconds (2 * $attempt)
        }
    }
    if ((Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant() -cne $expected) {
        throw 'Unexpected v1.0.6 installer digest.'
    }
    Invoke-FrpSetupProbe $asset "/S /D=$InstallDir"
    if ((Get-ItemPropertyValue -LiteralPath $uninstallKey -Name DisplayVersion) -cne '1.0.6' -or
        (Get-FileHash -LiteralPath $manager).Hash -ceq $managerHash) {
        throw 'Original v1.0.6 fixture was not installed correctly.'
    }
    # No flags or clicks. Unlike /S, this exercises MUI GUI initialization.
    Invoke-FrpSetupProbe $candidate
    Assert-FrpCandidateInstalled
    # Use the in-app command without /R to keep the GUI closed for later tests.
    Invoke-FrpSetupProbe $candidate '/UPDATE /P'
    Assert-FrpCandidateInstalled
    # Simulate a newer version only in the fresh runner's registration. The
    # exact installer must reject a downgrade before updating the registration.
    try {
        Set-ItemProperty -LiteralPath $uninstallKey -Name DisplayVersion -Value '9999.0.0'
        Invoke-FrpSetupProbe $candidate '/S /UPDATE' -Reject
        if ((Get-ItemPropertyValue -LiteralPath $uninstallKey -Name DisplayVersion) -cne '9999.0.0') {
            throw 'Silent downgrade changed the installation.'
        }
    } finally {
        Set-ItemProperty -LiteralPath $uninstallKey -Name DisplayVersion -Value $version
    }
    Assert-FrpCandidateInstalled
    Write-Output "PASS $Arch verified v1.0.6 direct upgrade, passive repair, downgrade guard and profile preservation"
} finally {
    if (Test-Path -LiteralPath $asset) { Remove-Item -LiteralPath $asset -Force }
}
