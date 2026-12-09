[CmdletBinding()]
param([Parameter(Mandatory = $true)] [string[]] $MsiPaths)

$ErrorActionPreference = 'Stop'
$resolved = @($MsiPaths | ForEach-Object { (Resolve-Path -LiteralPath $_).Path })
$kitRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$signtool = Get-ChildItem -LiteralPath $kitRoot -Directory |
    Where-Object { $_.Name -match '^\d+(\.\d+){1,3}$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object {
        $candidate = Join-Path $_.FullName 'x64\signtool.exe'
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    } |
    Select-Object -First 1
if (-not $signtool) { throw 'Windows SDK signtool.exe is not installed on this runner.' }

$work = Join-Path $env:TEMP "cdm-sign-test-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $work | Out-Null
$certificate = $null
try {
    Write-Output 'Creating an ephemeral CI signing certificate.'
    $certificate = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=Cdm CI Test Signing" -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddDays(1)
    $cer = Join-Path $work 'test.cer'
    $pfx = Join-Path $work 'test.pfx'
    $passwordText = [guid]::NewGuid().ToString('N')
    $password = ConvertTo-SecureString -String $passwordText -AsPlainText -Force
    Write-Output 'Exporting the ephemeral certificate.'
    Export-Certificate -Cert $certificate -FilePath $cer | Out-Null
    Export-PfxCertificate -Cert $certificate -FilePath $pfx -Password $password | Out-Null
    Write-Output 'Trusting the ephemeral certificate for this CI job.'
    & certutil.exe -addstore -f -user Root $cer | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'certutil failed to trust the ephemeral test certificate.' }
    Write-Output 'Ephemeral certificate trusted.'

    foreach ($path in $resolved) {
        Write-Output "Signing test package: $path"
        & $signtool sign /v /fd SHA256 /f $pfx /p $passwordText $path
        if ($LASTEXITCODE -ne 0) { throw "signtool failed to sign $path" }
        Write-Output "Verifying test package signature: $path"
        & $signtool verify /pa /v $path
        if ($LASTEXITCODE -ne 0) { throw "signtool failed to verify $path" }
    }
    Write-Output "Signed $($resolved.Count) test MSI package(s) with an ephemeral CI-only certificate."
}
finally {
    if ($certificate) {
        Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($certificate.Thumbprint)" -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath "Cert:\CurrentUser\Root\$($certificate.Thumbprint)" -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
}
