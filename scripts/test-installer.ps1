# Installs, updates and removes the setup program for real. Meant for a throwaway GitHub runner:
# it refuses to run where Loopdeck is already installed.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$app = Join-Path $HOME 'Loopdeck'
$config = "$app\config\config.toml"
$startup = Join-Path ([Environment]::GetFolderPath('Startup')) 'Loopdeck.lnk'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'Loopdeck.lnk'
if (Test-Path $app) { throw "$app exists" }

function Assert($what, $ok) { if ($ok) { "ok   $what" } else { throw "FAILED $what" } }
function Invoke-Setup($file, $more) {
    $p = Start-Process $file (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') + $more) -PassThru
    if (-not $p.WaitForExit(90000)) { $p.Kill(); throw "$file did not finish" }
    $p.ExitCode
}
function Get-Daemon { Get-Process loopdeck-daemon -ErrorAction SilentlyContinue }
function Wait-Daemon { for ($i = 0; $i -lt 40 -and -not (Get-Daemon); $i++) { Start-Sleep -Milliseconds 250 }; Start-Sleep 3 }

Assert 'install' ((Invoke-Setup $Setup) -eq 0)
Assert 'seven programs' ((Get-ChildItem "$app\bin\loopdeck-*.exe").Count -eq 7)
Assert 'Start menu and sign-in shortcuts' ((Test-Path $menu) -and (Test-Path $startup))
& "$app\bin\loopdeck-daemon.exe" validate --config $config
Assert 'config is valid' ($LASTEXITCODE -eq 0)
Wait-Daemon
$first = (Get-Daemon).Id
Assert 'started after setup' ($first)

Add-Content $config '# my change'
# No other profile refers to this one, so the config stays valid.
Remove-Item "$app\config\profiles\vscode.toml"
Assert 'update while running' ((Invoke-Setup $Setup '/TASKS=') -eq 0)
Assert 'own config kept' ((Get-Content $config -Tail 1) -eq '# my change')
Assert 'deleted profile stays deleted' (-not (Test-Path "$app\config\profiles\vscode.toml"))
Assert 'sign-in shortcut removed without the task' (-not (Test-Path $startup))
Wait-Daemon
Assert 'new copy running' ((Get-Daemon) -and (Get-Daemon).Id -ne $first)

Assert 'uninstall while running' ((Invoke-Setup "$app\unins000.exe") -eq 0)
for ($i = 0; $i -lt 40 -and (Test-Path "$app\bin"); $i++) { Start-Sleep -Milliseconds 250 }
Assert 'programs and shortcuts gone' (-not (Test-Path "$app\bin") -and -not (Test-Path $menu) -and -not (Get-Daemon))
Assert 'config still there' (Test-Path $config)
