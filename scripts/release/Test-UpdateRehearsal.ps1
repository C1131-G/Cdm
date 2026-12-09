[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [string] $ToolsExe,
    [Parameter(Mandatory = $true)] [string] $OldMsiPath,
    [Parameter(Mandatory = $true)] [string] $NewMsiPath
)

$ErrorActionPreference = 'Stop'
$tools = (Resolve-Path -LiteralPath $ToolsExe).Path
$oldMsi = (Resolve-Path -LiteralPath $OldMsiPath).Path
$newMsi = (Resolve-Path -LiteralPath $NewMsiPath).Path
$work = Join-Path $env:TEMP "cdm-update-test-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $work | Out-Null
$privateKey = Join-Path $work 'test-private.pk8'
$publicKey = Join-Path $work 'test-public.b64'
$manifest = Join-Path $work 'update.json'
$tamperedMsi = Join-Path $work 'tampered.msi'
$url = 'https://updates.example.invalid/Cdm.msi'

function Invoke-Tool([string[]] $Arguments) {
    & $tools @Arguments
    if ($LASTEXITCODE -ne 0) { throw "release_tools failed with exit code ${LASTEXITCODE}: $($Arguments -join ' ')" }
}

function Assert-ToolFails([string[]] $Arguments) {
    & $tools @Arguments
    if ($LASTEXITCODE -eq 0) { throw "release_tools unexpectedly accepted: $($Arguments -join ' ')" }
}

function Ensure-MsiService {
    $service = Get-Service -Name msiserver -ErrorAction Stop
    if ($service.Status -eq [System.ServiceProcess.ServiceControllerStatus]::Running) { return }

    Write-Output 'Starting the Windows Installer service.'
    Start-Service -Name msiserver -ErrorAction Stop
    $service = Get-Service -Name msiserver -ErrorAction Stop
    $service.WaitForStatus(
        [System.ServiceProcess.ServiceControllerStatus]::Running,
        [TimeSpan]::FromSeconds(30)
    )
}

function Invoke-Msi([string[]] $Arguments, [int] $TimeoutSeconds = 300, [switch] $AllowNotInstalled) {
    Ensure-MsiService
    $log = Join-Path $work "msiexec-$([guid]::NewGuid().ToString('N')).log"
    $argumentsWithLog = $Arguments + @('/l*v', $log)
    Write-Output "Starting MSI operation: $($Arguments -join ' ')"
    Write-Output "MSI log path: $log"
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = "$env:SystemRoot\System32\msiexec.exe"
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    foreach ($argument in $argumentsWithLog) { [void]$startInfo.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::new()
    $process.StartInfo = $startInfo
    if (-not $process.Start()) { throw 'Could not start msiexec.' }
    if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
        $tail = if (Test-Path -LiteralPath $log) { (Get-Content -LiteralPath $log -Tail 40) -join "`n" } else { 'No MSI log was created.' }
        $service = Get-CimInstance Win32_Service -Filter "Name='msiserver'" -ErrorAction SilentlyContinue |
            Select-Object Name, State, StartMode, ProcessId | Format-List | Out-String
        $installerProcesses = Get-CimInstance Win32_Process -Filter "Name='msiexec.exe'" -ErrorAction SilentlyContinue |
            Select-Object ProcessId, ParentProcessId, CommandLine | Format-List | Out-String
        $installerEvents = Get-WinEvent -FilterHashtable @{
            LogName = 'Application'
            ProviderName = 'MsiInstaller'
            StartTime = (Get-Date).AddMinutes(-10)
        } -ErrorAction SilentlyContinue | Select-Object -Last 10 TimeCreated, Id, LevelDisplayName, Message |
            Format-List | Out-String
        $serviceEvents = Get-WinEvent -FilterHashtable @{
            LogName = 'System'
            ProviderName = 'Service Control Manager'
            StartTime = (Get-Date).AddMinutes(-10)
        } -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'Windows Installer|msiserver' } |
            Select-Object -Last 10 TimeCreated, Id, LevelDisplayName, Message | Format-List | Out-String
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        throw "msiexec timed out after $TimeoutSeconds seconds. PID: $($process.Id). Log: $log`n$tail`nWindows Installer service:`n$service`nmsiexec processes:`n$installerProcesses`nRecent MsiInstaller events:`n$installerEvents`nService Control Manager events:`n$serviceEvents"
    }
    if ($process.ExitCode -eq 1605 -and $AllowNotInstalled) {
        Write-Output 'MSI product was already removed by the major upgrade.'
        return
    }
    if ($process.ExitCode -ne 0) { throw "msiexec failed with exit code $($process.ExitCode)" }
    Write-Output "MSI operation finished with exit code 0. Log: $log"
}

try {
    Invoke-Tool @('keygen', $privateKey, $publicKey)
    Invoke-Tool @('sign-update', $manifest, $privateKey, '0.0.2', 'stable', $url, $newMsi)
    Invoke-Tool @('verify-update', $manifest, $publicKey, 'stable', '0.0.1', $newMsi)

    $signed = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
    $signed.url = 'https://updates.example.invalid/tampered.msi'
    $signed | ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding utf8
    Assert-ToolFails @('verify-update', $manifest, $publicKey, 'stable', '0.0.1')

    Invoke-Tool @('sign-update', $manifest, $privateKey, '0.0.1', 'stable', $url, $oldMsi)
    Assert-ToolFails @('verify-update', $manifest, $publicKey, 'stable', '0.0.1')

    Invoke-Tool @('sign-update', $manifest, $privateKey, '0.0.2', 'stable', $url, $newMsi)
    Copy-Item -LiteralPath $newMsi -Destination $tamperedMsi
    $stream = [System.IO.File]::Open($tamperedMsi, [System.IO.FileMode]::Append)
    try { $stream.WriteByte(0) } finally { $stream.Dispose() }
    Assert-ToolFails @('verify-update', $manifest, $publicKey, 'stable', '0.0.1', $tamperedMsi)

    Invoke-Msi @('/i', $oldMsi, '/qn', '/norestart')
    Invoke-Msi @('/i', $newMsi, '/qn', '/norestart')
    $installed = Get-ItemProperty 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' |
        Where-Object { $_.DisplayName -eq 'Cdm' }
    if (-not $installed -or $installed.DisplayVersion -ne '0.0.2') {
        throw "Major upgrade to 0.0.2 was not recorded in Add/Remove Programs."
    }
    if (-not (Test-Path -LiteralPath (Join-Path $env:ProgramFiles 'Cdm\app_desktop.exe'))) {
        throw 'Desktop application file is missing after upgrade.'
    }
    Write-Output 'Update rehearsal accepted N to N+1 and rejected tampered metadata, artifact, and downgrade.'
}
finally {
    try { Invoke-Msi -Arguments @('/x', $newMsi, '/qn', '/norestart') -TimeoutSeconds 30 } catch { Write-Warning $_ }
    try { Invoke-Msi -Arguments @('/x', $oldMsi, '/qn', '/norestart') -TimeoutSeconds 30 -AllowNotInstalled } catch { Write-Warning $_ }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}

# An accepted MSI exit code such as 1605 leaves LASTEXITCODE non-zero even
# though all rehearsal assertions and cleanup completed successfully.
exit 0
