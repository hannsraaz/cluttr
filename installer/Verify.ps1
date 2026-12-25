# Validate the packaged setup action and payload without installing over a live copy.
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages.Where({$_.name -eq 'cluttr'})[0].version
    $msi = (Resolve-Path "../dist/Cluttr-$version-x64.msi").Path
    $scratch = (New-Item -ItemType Directory -Path "../target/check-msi-$([guid]::NewGuid())").FullName
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($msi,0)
    function Assert-InstallerRow([string]$query) {
        $view = $db.OpenView($query)
        $view.Execute()
        if (!$view.Fetch()) { throw "Missing MSI entry for $query" }
        $view.Close()
    }
    Assert-InstallerRow "SELECT * FROM ControlEvent WHERE Dialog_='Complete' AND Control_='Setup' AND Event='DoAction' AND Argument='SetupDownloads'"
    Assert-InstallerRow "SELECT * FROM CustomAction WHERE Action='SetupDownloads' AND Target='WixShellExec'"
    Assert-InstallerRow "SELECT * FROM Shortcut WHERE Shortcut='SetupLink' AND Target='[#CluttrExe]' AND Arguments='--setup-downloads'"
    Assert-InstallerRow "SELECT * FROM ControlEvent WHERE Dialog_='Complete' AND Control_='Setup' AND Argument='[INSTALLFOLDER]Set up Downloads.lnk'"
    Assert-InstallerRow "SELECT * FROM ControlEvent WHERE Dialog_='Complete' AND Control_='Finish' AND Event='EndDialog'"
    $process = Start-Process msiexec.exe -WindowStyle Hidden -Wait -PassThru -ArgumentList "/a `"$msi`" /qn /norestart TARGETDIR=`"$scratch`" /L*v `"$scratch/admin.log`""
    if ($process.ExitCode) {throw "Administrative extraction failed. See $scratch/admin.log"}
    $exe = @(Get-ChildItem -LiteralPath $scratch -Recurse -Filter Cluttr.exe)
    if ($exe.Count -ne 1 -or (Get-FileHash $exe[0].FullName).Hash -ne (Get-FileHash ../target/wix/Cluttr.exe).Hash) {
        throw 'The MSI payload does not match the staged executable.'
    }
    $guide = Join-Path $exe[0].DirectoryName 'Cluttr-User-Guide.pdf'
    if ((Get-FileHash $guide).Hash -ne (Get-FileHash ../Cluttr-User-Guide.pdf).Hash) {
        throw 'The packaged user guide differs from the source PDF.'
    }
    Write-Host "Verified setup buttons, setup command, PDF and installed payload: $($exe[0].FullName)"
} finally { Pop-Location }
