function Get-CluttrToolArchive($Name,$Url,$Hash,$RelativePath) {
    $cache = (New-Item -ItemType Directory -Force "$PSScriptRoot/../target/sign-tools").FullName
    $archive = "$cache/$Name.zip"
    if (!(Test-Path $archive)) { Invoke-WebRequest $Url -OutFile $archive }
    if ((Get-FileHash $archive).Hash -ne $Hash) { throw "Unexpected $Name archive hash." }
    Expand-Archive $archive "$cache/$Name" -Force
    return (Resolve-Path "$cache/$Name/$RelativePath").Path
}

function Find-CluttrSignTool {
    $tool = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($tool) { return $tool.Source }
    $package = 'https://api.nuget.org/v3-flatcontainer/microsoft.windows.sdk.buildtools/10.0.26100.9457/microsoft.windows.sdk.buildtools.10.0.26100.9457.nupkg'
    $hash = '4C2E0D85F3490E7F7C065C35B4C47FE913B1BC9627E9711AE349B2CDC7EDC791'
    return Get-CluttrToolArchive sdk $package $hash 'bin/10.0.26100.0/x64/signtool.exe'
}

function Find-CluttrVerifier {
    $package = 'https://github.com/mtrojnar/osslsigncode/releases/download/2.16/osslsigncode-2.16-windows-amd64.zip'
    $hash = '125903750deb7b633c57a81fe3c6ae945a271c30e382b9413a2af4e4d6248ee3'
    return Get-CluttrToolArchive verify $package $hash 'osslsigncode-2.16-windows-amd64/osslsigncode.exe'
}

function Invoke-CluttrSigning([string]$Path) {
    $options = @('sign','/fd','SHA256','/s','My','/sha1',$Thumbprint)
    if ($MachineStore) { $options += '/sm' }
    if (!$TestSign) { $options += @('/tr',$TimestampUrl,'/td','SHA256') }
    & $signTool @options $Path
    if ($LASTEXITCODE) { throw "Signing failed for $Path" }
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.SignerCertificate.Thumbprint -ne $Thumbprint) { throw "Incorrect signer for $Path" }
    if ($TestSign) {
        # Trust the one temporary signer for this process only.
        & $verifier verify -CAfile $publicKey -in $Path
        if ($LASTEXITCODE) { throw "Test signature verification failed for $Path" }
    } else {
        & $signTool verify /pa /all /tw /v $Path
        if ($LASTEXITCODE -or $signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate) {
            throw "Windows trust or timestamp verification failed for $Path"
        }
    }
}
