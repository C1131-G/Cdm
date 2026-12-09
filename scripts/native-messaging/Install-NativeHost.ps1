[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string] $HostExePath
)

$ErrorActionPreference = 'Stop'
$resolvedHost = (Resolve-Path -LiteralPath $HostExePath).Path
$nativeDirectory = Join-Path $env:LOCALAPPDATA 'Cdm\native-messaging'
New-Item -ItemType Directory -Path $nativeDirectory -Force | Out-Null

$chromiumId = 'hjbijinjkenhhainlhgbagjgdcejohhl'
$firefoxId = 'cdm@c1131-g.github.io'
$manifestPath = Join-Path $nativeDirectory 'com.cdm.download_manager.json'

$manifest = [ordered]@{
    name = 'com.cdm.download_manager'
    description = 'Cdm browser-to-desktop download bridge'
    path = $resolvedHost
    type = 'stdio'
    allowed_origins = @("chrome-extension://$chromiumId/")
}
$manifest | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $manifestPath -Encoding utf8

$firefoxManifest = [ordered]@{
    name = 'com.cdm.download_manager'
    description = 'Cdm browser-to-desktop download bridge'
    path = $resolvedHost
    type = 'stdio'
    allowed_extensions = @($firefoxId)
}
$firefoxManifestPath = Join-Path $nativeDirectory 'com.cdm.download_manager.firefox.json'
$firefoxManifest | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $firefoxManifestPath -Encoding utf8

$registrations = @(
    @{ Key = 'HKCU:\Software\Google\Chrome\NativeMessagingHosts\com.cdm.download_manager'; Manifest = $manifestPath },
    @{ Key = 'HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\com.cdm.download_manager'; Manifest = $manifestPath },
    @{ Key = 'HKCU:\Software\Mozilla\NativeMessagingHosts\com.cdm.download_manager'; Manifest = $firefoxManifestPath }
)
foreach ($registration in $registrations) {
    New-Item -Path $registration.Key -Force | Out-Null
    Set-Item -LiteralPath $registration.Key -Value $registration.Manifest
}

Write-Output "Registered the Cdm native messaging host for Chrome, Edge, and Firefox under the current Windows user."
