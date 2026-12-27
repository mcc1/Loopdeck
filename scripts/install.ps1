# Installs Loopdeck for everyday use, apart from this repository, and starts it at sign-in.
# Works in a release download and in a checkout after `cargo build --release --workspace`.
# Run it again with a newer version to update the programs; your config is never overwritten.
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
$programs = 'loopdeck-daemon', 'loopdeck-background', 'loopdeck-plugin-clock', 'loopdeck-plugin-tasks',
    'loopdeck-plugin-mixer', 'loopdeck-plugin-appbridge', 'loopdeck-plugin-clipboard' | ForEach-Object { "$_.exe" }

# A release download has the programs in bin, a checkout in target\release.
$source = "$root\bin", "$root\target\release" | Where-Object { Test-Path "$_\loopdeck-daemon.exe" } | Select-Object -First 1

function Remove-Autostart {
    # Leave the entry of an installation in another folder alone.
    if ((Test-Path $link) -and (New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath -like "$bin\*") {
        Remove-Item $link
    }
}

$running = Get-Process loopdeck-* -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$bin\*" }
if ($running) { throw 'Loopdeck is running. Right-click its tray icon, choose Exit Loopdeck, then try again.' }

if ($Uninstall) {
    Remove-Autostart
    foreach ($p in $programs) { Remove-Item (Join-Path $bin $p) -ErrorAction SilentlyContinue }
    Write-Host "Removed. Your config is still in $config"
    return
}

foreach ($p in $programs) {
    if (-not $source -or -not (Test-Path "$source\$p")) { throw "Missing $p. Run: cargo build --release --workspace" }
}
New-Item -ItemType Directory -Force $bin | Out-Null
foreach ($p in $programs) { Copy-Item "$source\$p" $bin -Force }

if (Test-Path "$config\config.toml") {
    Write-Host "Kept the existing config in $config"
} else {
    New-Item -ItemType Directory -Force $config | Out-Null
    Copy-Item "$root\config\*" $config -Recurse
}
& "$bin\loopdeck-daemon.exe" validate --config "$config\config.toml"
if ($LASTEXITCODE -ne 0) { throw 'The config has an error, see above.' }

if ($NoAutostart) {
    Remove-Autostart
} else {
    $s = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    $s.TargetPath = "$bin\loopdeck-background.exe"
    $s.Arguments = "run --config `"$config\config.toml`""
    $s.WorkingDirectory = $Dir
    $s.Description = 'Loopdeck'
    $s.Save()
    Write-Host "Starts at sign-in: $link"
}
Write-Host "Installed in $Dir"
