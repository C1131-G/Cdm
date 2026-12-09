[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string] $MsiPath
)

$ErrorActionPreference = 'Stop'
$resolvedMsi = (Resolve-Path -LiteralPath $MsiPath).Path
$installDirectory = Join-Path $env:ProgramFiles 'Cdm'
$nativeHostName = 'com.cdm.download_manager'
$nativeHostKeys = @(
    "HKLM:\Software\Google\Chrome\NativeMessagingHosts\$nativeHostName",
    "HKLM:\Software\Microsoft\Edge\NativeMessagingHosts\$nativeHostName",
    "HKLM:\Software\Mozilla\NativeMessagingHosts\$nativeHostName"
)
$log = Join-Path $env:TEMP "cdm-msi-$([guid]::NewGuid().ToString('N')).log"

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

function Invoke-Msi([string[]] $MsiArguments, [int] $TimeoutSeconds = 300, [switch] $AllowNotInstalled) {
    Ensure-MsiService
    Write-Output "Starting MSI operation: $($MsiArguments -join ' ')"
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = "$env:SystemRoot\System32\msiexec.exe"
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    foreach ($argument in $MsiArguments) { [void]$startInfo.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::new()
    $process.StartInfo = $startInfo
    if (-not $process.Start()) { throw 'Could not start msiexec.' }
    if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
        $tail = if (Test-Path -LiteralPath $log) { (Get-Content -LiteralPath $log -Tail 40) -join "`n" } else { 'No MSI log was created.' }
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        throw "msiexec timed out after $TimeoutSeconds seconds. Log: $log`n$tail"
    }
    if ($process.ExitCode -eq 1605 -and $AllowNotInstalled) {
        Write-Output 'MSI product was already uninstalled.'
        return
    }
    if ($process.ExitCode -ne 0) {
        throw "msiexec failed with exit code $($process.ExitCode)"
    }
    Write-Output "MSI operation finished with exit code 0. Log: $log"
}

try {
    Invoke-Msi @('/i', $resolvedMsi, '/qn', '/norestart', '/l*v', $log)

    foreach ($file in @('app_desktop.exe', 'host_native.exe', "$nativeHostName.json", "$nativeHostName.firefox.json")) {
        if (-not (Test-Path -LiteralPath (Join-Path $installDirectory $file))) {
            throw "Installed payload is missing: $file"
        }
    }
    foreach ($key in $nativeHostKeys) {
        if (-not (Test-Path -LiteralPath $key)) {
            throw "Native host registration is missing: $key"
        }
        $manifest = (Get-Item -LiteralPath $key).GetValue('')
        if (-not (Test-Path -LiteralPath $manifest)) {
            throw "Native host manifest is missing: $manifest"
        }
    }

    Invoke-Msi @('/x', $resolvedMsi, '/qn', '/norestart', '/l*v', $log)

    foreach ($file in @('app_desktop.exe', 'host_native.exe', "$nativeHostName.json", "$nativeHostName.firefox.json")) {
        if (Test-Path -LiteralPath (Join-Path $installDirectory $file)) {
            throw "Product file remains after uninstall: $file"
        }
    }
    foreach ($key in $nativeHostKeys) {
        if (Test-Path -LiteralPath $key) {
            throw "Native host registration remains after uninstall: $key"
        }
    }
    Write-Output 'MSI install and uninstall removed all product files and native host registrations.'
}
finally {
    try { Invoke-Msi -MsiArguments @('/x', $resolvedMsi, '/qn', '/norestart', '/l*v', $log) -TimeoutSeconds 30 -AllowNotInstalled } catch { Write-Warning $_ }
    if (Test-Path -LiteralPath $log) {
        Remove-Item -LiteralPath $log -Force
    }
}
