# Run with PowerShell 7 on Windows with .NET 6 and the Rust Windows toolchain.
[CmdletBinding(DefaultParameterSetName='Unsigned')]
param(
    [Parameter(Mandatory,ParameterSetName='Release')]
    [ValidatePattern('^[a-fA-F0-9]{40}$')]
    [string]$Thumbprint,
    [Parameter(ParameterSetName='Release')]
    [switch]$MachineStore,
    [Parameter(ParameterSetName='Release')]
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [Parameter(Mandatory,ParameterSetName='Test')]
    [switch]$TestSign
)
$ErrorActionPreference = 'Stop'
$testCert = $null
$signing = $PSCmdlet.ParameterSetName -ne 'Unsigned'
. "$PSScriptRoot/Signing.ps1"
Push-Location $PSScriptRoot
try {
    $version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages.Where({$_.name -eq 'cluttr'})[0].version
    cargo build --release --locked -p cluttr
    if ($LASTEXITCODE) {throw 'Release build failed.'}
    $tools = (New-Item -ItemType Directory -Force ../target/wix).FullName
    $dist = (New-Item -ItemType Directory -Force ../dist).FullName
    if ($signing) {
        $subdir = if ($TestSign) { 'test-signed' } else { 'signed' }
        $dist = (New-Item -ItemType Directory -Force "$dist/$subdir").FullName
        $signTool = Find-CluttrSignTool
        if ($TestSign) {
            $verifier = Find-CluttrVerifier
            $testCert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Cluttr local test only' -CertStoreLocation Cert:\CurrentUser\My -KeyExportPolicy NonExportable -KeyLength 3072 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddDays(30)
            $Thumbprint = $testCert.Thumbprint
            $publicKey = "$tools/test-signer.pem"
            [IO.File]::WriteAllText($publicKey,$testCert.ExportCertificatePem())
        }
    }
    $zip = "$tools/wix.zip"
    if (!(Test-Path $zip)) {
        Invoke-WebRequest 'https://api.nuget.org/v3-flatcontainer/wix/4.0.6/wix.4.0.6.nupkg' -OutFile $zip
    }
    if ((Get-FileHash $zip).Hash -ne 'A94DD42AE1FB56B32DA180E2173CEDA4F0D10B4C8871C5EE59ECB502131A1EB6') {throw 'Unexpected WiX archive hash.'}
    Expand-Archive $zip "$tools/wix" -Force
    $util = "$tools/util.zip"
    if (!(Test-Path $util)) {
        Invoke-WebRequest 'https://api.nuget.org/v3-flatcontainer/wixtoolset.util.wixext/4.0.6/wixtoolset.util.wixext.4.0.6.nupkg' -OutFile $util
    }
    if ((Get-FileHash $util).Hash -ne '541168D58C299DD8D62E92EA1877489756CFA73A27FD6EC855CD6341C8447562') {throw 'Unexpected WiX Util archive hash.'}
    Expand-Archive $util "$tools/util" -Force
    $app = "$tools/Cluttr.exe"
    Copy-Item ../target/release/cluttr.exe $app -Force
    . "$PSScriptRoot/Icon.ps1"
    if ($signing) { Invoke-CluttrSigning $app }
    $msi = "$tools/Cluttr-$version-x64.msi"
    dotnet "$tools/wix/tools/net6.0/any/wix.dll" build Cluttr.wxs -ext "$tools/util/wixext4/WixToolset.Util.wixext.dll" -arch x64 -d "App=$app" -d "Version=$version" -pdbtype none -intermediateFolder "$tools/obj" -o "$msi"
    if ($LASTEXITCODE) {throw 'MSI build failed.'}
    if ($signing) {
        Invoke-CluttrSigning $msi
        if ($TestSign) { Copy-Item $publicKey $dist -Force }
        Copy-Item $app $dist -Force
    }
    Copy-Item $msi $dist -Force
    Write-Host "Artifacts written to $dist"
} finally {
    Pop-Location
    if ($testCert) {
        Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($testCert.Thumbprint)" -DeleteKey -Force
    }
}
