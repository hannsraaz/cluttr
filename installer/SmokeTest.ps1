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
if ((Test-Path $homeDir) -or (Test-Path $exe) -or (Test-Path $shortcut) -or (Get-ItemPropertyValue $run Cluttr -ErrorAction SilentlyContinue)) {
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
    for ($n=0; $n -lt 60; $n++) {
        if ((Test-Path $dest) -and !(Test-Path "$inbox\$name") -and [IO.File]::ReadAllText($dest) -eq $name) {return}
        Start-Sleep -Seconds 1
    }
    throw "Move failed for $name"
}
[IO.File]::WriteAllText("$inbox\existing.txt",'existing.txt')
Invoke-CluttrMsi /i
if (!(Test-Path $shortcut) -or !(Test-Path $exe)) {throw 'Missing installed files.'}
$app = Start-Process $exe -ArgumentList '--setup-downloads' -PassThru -WindowStyle Hidden
try {
    Assert-CluttrMove existing.txt Documents
    [IO.File]::WriteAllText("$inbox\new.jpg",'new.jpg')
    Assert-CluttrMove new.jpg Images
    $config = Get-Content "$homeDir\config.json" -Raw | ConvertFrom-Json
    if ($config.rules.Count -ne 7 -or !$config.general.close_to_tray -or !$config.general.resume_monitoring -or !$config.general.start_with_windows) {throw 'Unexpected settings.'}
    if ((Get-ItemPropertyValue $run Cluttr) -ne """$exe"" --startup") {throw 'Incorrect startup command.'}
    Write-Host 'Installed app sorted existing and new files and registered sign-in startup.'
} finally {
    if (!$app.HasExited) {Stop-Process -InputObject $app -Force; $app.WaitForExit()}
    Invoke-CluttrMsi /x
}
if ((Test-Path $exe) -or (Test-Path $shortcut) -or (Get-ItemPropertyValue $run Cluttr -ErrorAction SilentlyContinue)) {throw 'Uninstall left app files or startup entry.'}
