# Builds the plugin and installs or updates it in Loopdeck, also while Loopdeck is running.
param([string]$Config = (Join-Path $HOME 'Loopdeck\config'))
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if (-not (Test-Path "$Config\config.toml")) { throw "No config.toml in $Config. Use -Config <folder>." }

cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'build failed' }

$manifest = Get-Content plugin.toml -Raw -Encoding UTF8
$id = [regex]::Match($manifest, '(?m)^id = "([A-Za-z0-9-]+)"').Groups[1].Value
$exe = [regex]::Match($manifest, '(?m)^command = \["([^"]+\.exe)"').Groups[1].Value
if (-not $id -or -not $exe) { throw 'plugin.toml needs an id and a command that starts with the .exe' }

# The profile goes first, so that its buttons exist when the plugin starts. Yours is never replaced.
$profileFile = "$Config\profiles\$id.toml"
if (-not (Test-Path $profileFile)) { Copy-Item profile.toml $profileFile }

$target = "$Config\plugins\$id"
New-Item -ItemType Directory -Force $target | Out-Null
# Windows does not overwrite a running program, but it can be renamed.
Get-ChildItem $target -Filter "$exe.*.old" | Remove-Item -ErrorAction SilentlyContinue
$stamp = Get-Date -Format 'yyyyMMddHHmmss'
if (Test-Path "$target\$exe") { Rename-Item "$target\$exe" "$exe.$stamp.old" }
Copy-Item "target\release\$exe" $target
# The changed version makes a running Loopdeck restart the plugin.
$manifest = [regex]::Replace($manifest, '(?m)^version = "([^"]*)"', "version = `"`$1+$stamp`"")
[IO.File]::WriteAllText("$target\plugin.toml", $manifest)
Write-Host "Installed $id in $target"
Write-Host "To reach it, add a button with: action = { kind = `"internal.profile.switch`", profile = `"$id`" }"
