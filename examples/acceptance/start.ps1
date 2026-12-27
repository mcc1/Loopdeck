# Builds a disposable config in target\acceptance and runs the daemon on it.
# config\ is only read. See README.md in this folder.
param(
    [string]$Port,          # e.g. COM5; default is auto-discovery
    [switch]$NoTray,
    [switch]$PrepareOnly    # build and validate the config, do not start the daemon
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$out = Join-Path $root 'target\acceptance'
$exe = Join-Path $root 'target\release\loopdeck-daemon.exe'
$utf8 = [System.Text.UTF8Encoding]::new($false)

if (-not (Test-Path $exe)) { throw "Missing $exe. Run: cargo build --release --workspace" }
if (-not $PrepareOnly) {
    $busy = Get-Process LogiPluginService, loopdeck-daemon -ErrorAction SilentlyContinue
    if ($busy) { throw "Close these first, they hold the serial port: $($busy.Name -join ', ')" }
}

New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item "$root\config\*" $out -Recurse -Force

# Python example plugin; its Git tile shows this repository.
$sys = Join-Path $out 'plugins\sys-info'
New-Item -ItemType Directory -Force $sys | Out-Null
Copy-Item "$root\examples\plugin-template\loopdeck.py", "$root\examples\sys-info\main.py", "$root\examples\sys-info\plugin.toml" $sys -Force
$t = [IO.File]::ReadAllText("$root\examples\sys-info\profile.toml").Replace('C:/path/to/repo', $root.Replace('\', '/'))
[IO.File]::WriteAllText("$out\profiles\plugin-sys-info.toml", $t, $utf8)
Copy-Item "$PSScriptRoot\profiles\*.toml" "$out\profiles" -Force

$cfg = Join-Path $out 'config.toml'
$text = [IO.File]::ReadAllText($cfg)
$text = $text -replace '(?m)^default_profile = .*$', 'default_profile = "acceptance"'
$text = $text -replace '(?m)^follow_active_app = .*$', 'follow_active_app = false'
[IO.File]::WriteAllText($cfg, $text, $utf8)

# Example profiles return to "default"; here they must return to "acceptance".
foreach ($f in Get-ChildItem "$out\profiles" -Filter *.toml | Where-Object Name -match '^(plugin-|windows-)') {
    $t = [IO.File]::ReadAllText($f.FullName).Replace('profile = "default"', 'profile = "acceptance"')
    if ($f.Name -eq 'windows-shortcuts.toml') {
        # UWP foreground check: Calculator selects this profile while app following is on.
        $t = $t -replace '(?m)^process_names = .*$', 'process_names = ["CalculatorApp.exe"]'
    }
    # The left round button always returns to the acceptance pages.
    $t = $t.Replace('action = { kind = "internal.folder.back" }', 'action = { kind = "internal.profile.switch", profile = "acceptance" }')
    [IO.File]::WriteAllText($f.FullName, $t, $utf8)
}

& $exe validate --config $cfg
if ($LASTEXITCODE -ne 0) { throw 'validate failed' }
if ($PrepareOnly) { return }

$runArgs = @('run', '--config', $cfg)
if ($Port) { $runArgs += '--port', $Port }
if ($NoTray) { $runArgs += '--no-tray' }
& $exe @runArgs 2>&1 | Tee-Object -FilePath (Join-Path $out 'daemon.log')
