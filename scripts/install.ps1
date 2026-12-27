# Installs Loopdeck for everyday use, apart from this repository, and starts it at sign-in.
# For a checkout, after `cargo build --release --workspace`; downloads have a setup program.
# Run it again after a new build to update the programs; your config is never overwritten.
param(
    [string]$Dir = (Join-Path $HOME 'Loopdeck'),
    [switch]$NoAutostart,   # do not start at sign-in (also removes an existing entry)
    [switch]$Uninstall      # remove the sign-in entry and the programs, keep the config
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$bin = Join-Path $Dir 'bin'
$config = Join-Path $Dir 'config'
$link = Join-Path ([Environment]::GetFolderPath('Startup')) 'Loopdeck.lnk'
$programs = 'Loopdeck', 'loopdeck-core', 'loopdeck-settings', 'loopdeck-plugin-clock-date', 'loopdeck-plugin-task-switcher',
    'loopdeck-plugin-volume-mixer', 'loopdeck-plugin-chrome-vscode', 'loopdeck-plugin-clipboard-history' | ForEach-Object { "$_.exe" }
# Names before 0.2.0.
$oldPrograms = 'daemon', 'background', 'plugin-clock', 'plugin-tasks', 'plugin-mixer', 'plugin-appbridge',
    'plugin-clipboard' | ForEach-Object { "loopdeck-$_.exe" }

$source = "$root\target\release"

function Remove-Autostart {
    # Leave the entry of an installation in another folder alone.
    if ((Test-Path $link) -and (New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath -like "$bin\*") {
        Remove-Item $link
    }
}

$running = Get-Process loopdeck* -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$bin\*" }
if ($running) { throw 'Loopdeck is running. Right-click its tray icon, choose Exit Loopdeck, then try again.' }

if ($Uninstall) {
    Remove-Autostart
    foreach ($p in $programs + $oldPrograms) { Remove-Item (Join-Path $bin $p) -ErrorAction SilentlyContinue }
    Write-Host "Removed. Your config is still in $config"
    return
}

foreach ($p in $programs) {
    if (-not (Test-Path "$source\$p")) { throw "Missing $p. Run: cargo build --release --workspace" }
}
New-Item -ItemType Directory -Force $bin | Out-Null
foreach ($p in $oldPrograms) { Remove-Item (Join-Path $bin $p) -ErrorAction SilentlyContinue }
foreach ($p in $programs) { Copy-Item "$source\$p" $bin -Force }

if (Test-Path "$config\config.toml") {
    Write-Host "Kept the existing config in $config"
} else {
    New-Item -ItemType Directory -Force $config | Out-Null
    Copy-Item "$root\config\*" $config -Recurse
}
& "$bin\loopdeck-core.exe" validate --config "$config\config.toml"
if ($LASTEXITCODE -ne 0) { throw 'The config has an error, see above.' }

if ($NoAutostart) {
    Remove-Autostart
} else {
    $s = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    $s.TargetPath = "$bin\Loopdeck.exe"
    $s.Arguments = "run --config `"$config\config.toml`""
    $s.WorkingDirectory = $Dir
    $s.Description = 'Loopdeck'
    $s.Save()
    Write-Host "Starts at sign-in: $link"
}
Write-Host "Installed in $Dir"
