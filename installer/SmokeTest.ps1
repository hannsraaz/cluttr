# CI only. Never run setup against an existing user's Downloads folder.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Requires a disposable GitHub-hosted Windows runner.'
}
$homeDir = Join-Path $env:LOCALAPPDATA 'Cluttr'
$exe = Join-Path $env:LOCALAPPDATA 'Programs\Cluttr\Cluttr.exe'
$inbox = Join-Path $env:USERPROFILE 'Downloads'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Cluttr.lnk'
$guideLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'Cluttr User Guide.lnk'
$guide = Join-Path (Split-Path $exe) 'Cluttr-User-Guide.pdf'
if ((Test-Path $homeDir) -or (Test-Path $exe) -or (Test-Path $shortcut) -or (Get-Item -LiteralPath $run -ErrorAction SilentlyContinue)?.GetValue("Cluttr")) {
    throw 'Cluttr already configured on this runner.'
}
New-Item -Type Directory -Force $inbox | Out-Null
if (Get-ChildItem -LiteralPath $inbox -Force | Where-Object Name -ne 'desktop.ini') {throw 'Downloads is not empty.'}
$package = @(Get-ChildItem "$PSScriptRoot/../dist" -Filter '*.msi' -File)
if ($package.Count -ne 1) {throw 'Expected one freshly built installer.'}
function Invoke-CluttrMsi($mode) {
    $p = Start-Process msiexec.exe -WindowStyle Hidden -ArgumentList "$mode ""$($package[0].FullName)"" /qn /norestart" -PassThru -Wait
    if ($p.ExitCode) {throw "MSI $mode failed with $($p.ExitCode)"}
}
function Assert-CluttrMove($name,$group) {
    $dest = Join-Path $inbox "$group\$name"
    for ($n=0; $n -lt 25; $n++) {
        if ((Test-Path $dest) -and !(Test-Path "$inbox\$name") -and [IO.File]::ReadAllText($dest) -eq $name) {return}
        Start-Sleep -Seconds 1
    }
    Get-Process Cluttr -ErrorAction SilentlyContinue | Format-List Path,MainWindowTitle | Out-Host
    Get-ChildItem $homeDir -ErrorAction SilentlyContinue | Select-Object Name | Out-Host
    throw "Move failed for $name"
}
[IO.File]::WriteAllText("$inbox\existing.txt",'existing.txt')
# Hosted servers lack a desktop OpenGL driver. Supply software rendering
# beside the app on this disposable runner only, before MSI launches it.
$archive = Join-Path $env:RUNNER_TEMP 'mesa.7z'
Invoke-WebRequest 'https://github.com/pal1000/mesa-dist-win/releases/download/26.3.2/mesa3d-26.3.2-release-msvc.7z' -OutFile $archive
if ((Get-FileHash $archive).Hash -ne 'c84f03ab5732298821e9d72c9d459f5301a1f1a98ce9a195f0e5fabfc8056d08') {throw 'Unexpected Mesa archive'}
$driverDir = Join-Path $env:RUNNER_TEMP 'mesa'
7z x $archive "-o$driverDir" -y | Out-Null
if ($LASTEXITCODE) {throw 'Could not unpack Mesa'}
$driver = Get-ChildItem $driverDir -Recurse -Filter opengl32.dll | Where-Object DirectoryName -Match 'x64' | Select-Object -First 1
if (!$driver) {throw 'No x64 software renderer found'}
$appDir = New-Item -ItemType Directory -Force (Split-Path $exe)
Copy-Item "$($driver.DirectoryName)\*.dll" $appDir.FullName
python "$PSScriptRoot/interactive_test.py"
if ($LASTEXITCODE) { throw 'Full UI installer test failed.' }
if (!(Test-Path $shortcut) -or !(Test-Path $exe)) {throw 'Missing installed files.'}
if (!(Test-Path $guide) -or !(Test-Path $guideLink)) {throw 'Missing guide or shortcut.'}
if ((New-Object -ComObject WScript.Shell).CreateShortcut($guideLink).TargetPath -ne $guide) {throw 'Incorrect PDF shortcut target.'}
function Get-TestApp {
    Get-Process Cluttr -ErrorAction SilentlyContinue | Where-Object Path -eq $exe
}
try {
    Assert-CluttrMove existing.txt Documents
    [IO.File]::WriteAllText("$inbox\new.jpg",'new.jpg')
    Assert-CluttrMove new.jpg Images
    $config = Get-Content "$homeDir\config.json" -Raw | ConvertFrom-Json
    if ($config.rules.Count -ne 7 -or !$config.general.close_to_tray -or !$config.general.resume_monitoring -or !$config.general.start_with_windows) {throw 'Unexpected settings.'}
    if ((Get-ItemPropertyValue $run Cluttr) -ne """$exe"" --startup") {throw 'Incorrect startup command.'}
    $app = Get-TestApp
    if (!$app) {throw 'The installer did not launch the installed executable.'}
    Write-Host 'Installed app sorted existing and new files and registered sign-in startup.'
} finally {
    foreach ($app in Get-TestApp) { Stop-Process -InputObject $app -Force; $app.WaitForExit() }
    Invoke-CluttrMsi /x
}
if ((Test-Path $guide) -or (Test-Path $guideLink)) {throw 'Uninstall left guide files.'}
if ((Test-Path $exe) -or (Test-Path $shortcut) -or (Get-Item -LiteralPath $run -ErrorAction SilentlyContinue)?.GetValue("Cluttr")) {throw 'Uninstall left app files or startup entry.'}
