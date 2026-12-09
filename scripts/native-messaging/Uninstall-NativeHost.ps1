[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$hostName = 'com.cdm.download_manager'
$registrations = @(
    "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$hostName",
    "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$hostName",
    "HKCU:\Software\Mozilla\NativeMessagingHosts\$hostName"
)

foreach ($registration in $registrations) {
    if (Test-Path -LiteralPath $registration) {
        Remove-Item -LiteralPath $registration -Force
    }
}

$nativeDirectory = Join-Path $env:LOCALAPPDATA 'Cdm\native-messaging'
if (Test-Path -LiteralPath $nativeDirectory) {
    Remove-Item -LiteralPath $nativeDirectory -Recurse -Force
}

Write-Output 'Removed the Cdm native messaging host registration for the current Windows user.'
