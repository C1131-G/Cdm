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

function Invoke-Msi([string[]] $MsiArguments) {
    $quotedArguments = $MsiArguments | ForEach-Object { '"' + $_.Replace('"', '""') + '"' }
    $process = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList $quotedArguments -Wait -PassThru -NoNewWindow
    if ($process.ExitCode -ne 0) {
        throw "msiexec failed with exit code $($process.ExitCode)"
    }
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
    try { Invoke-Msi @('/x', $resolvedMsi, '/qn', '/norestart', '/l*v', $log) } catch { }
    if (Test-Path -LiteralPath $log) {
        Remove-Item -LiteralPath $log -Force
    }
}
