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
function Get-Daemon { Get-Process loopdeck-core -ErrorAction SilentlyContinue }
function Wait-Daemon { for ($i = 0; $i -lt 40 -and -not (Get-Daemon); $i++) { Start-Sleep -Milliseconds 250 }; Start-Sleep 3 }

Assert 'install' ((Invoke-Setup $Setup) -eq 0)
Assert 'eight programs' ((Get-ChildItem "$app\bin\loopdeck*.exe").Count -eq 8)
Assert 'Start menu and sign-in shortcuts' ((Test-Path $menu) -and (Test-Path $startup))
& "$app\bin\loopdeck-core.exe" validate --config $config
Assert 'config is valid' ($LASTEXITCODE -eq 0)
$window = Start-Process "$app\bin\loopdeck-settings.exe" -PassThru
# The toolkit makes an untitled helper window first.
for ($i = 0; $i -lt 40 -and $window.MainWindowTitle -notlike 'Loopdeck*'; $i++) { Start-Sleep -Milliseconds 250; $window.Refresh() }
Assert 'the settings window opens' ($window.MainWindowTitle -like 'Loopdeck*' -and -not $window.HasExited)
$runtime = $window.Modules | Where-Object ModuleName -match '^(msvcp|vcruntime)140'
Assert 'with its own Visual C++ runtime' ($runtime -and -not ($runtime | Where-Object FileName -notlike "$app\bin\*"))
$null = $window.CloseMainWindow()
Assert 'and closes' ($window.WaitForExit(10000))
Wait-Daemon
$first = (Get-Daemon).Id
Assert 'started after setup' ($first)
Assert 'all programs have a description and version' (-not (Get-ChildItem "$app\bin\loopdeck*.exe" |
    Where-Object { -not $_.VersionInfo.FileDescription -or -not $_.VersionInfo.FileVersion }))

Add-Type -Namespace Win -Name Api -MemberDefinition '[DllImport("kernel32.dll")] public static extern bool TerminateProcess(IntPtr process, uint code);'
# 101 is the exit code of a crashed Rust program.
Assert 'crash simulated' ([Win.Api]::TerminateProcess((Get-Daemon).Handle, 101))
Start-Sleep 1
Wait-Daemon
Assert 'started again after a crash' ((Get-Daemon) -and (Get-Daemon).Id -ne $first)
$first = (Get-Daemon).Id
Assert 'and the log says so' (Select-String -Path "$env:LOCALAPPDATA\Loopdeck\logs\daemon.log" -Pattern 'the program crashed' -Quiet)

Add-Content $config '# my change'
# As left by 0.1.0: an old program and a plugin.toml with the old program name.
Set-Content "$app\bin\loopdeck-daemon.exe" 'old'
$clock = "$app\config\plugins\clock\plugin.toml"
(Get-Content $clock -Raw).Replace('loopdeck-plugin-clock-date.exe', 'loopdeck-plugin-clock.exe') | Set-Content $clock
# No other profile refers to this one, so the config stays valid.
Remove-Item "$app\config\profiles\vscode.toml"
Assert 'update while running' ((Invoke-Setup $Setup '/TASKS=') -eq 0)
Assert 'own config kept' ((Get-Content $config -Tail 1) -eq '# my change')
Assert 'deleted profile stays deleted' (-not (Test-Path "$app\config\profiles\vscode.toml"))
Assert 'sign-in shortcut removed without the task' (-not (Test-Path $startup))
Wait-Daemon
Assert 'new copy running' ((Get-Daemon) -and (Get-Daemon).Id -ne $first)
Assert 'old program removed' (-not (Test-Path "$app\bin\loopdeck-daemon.exe"))
Assert 'plugin with the old name in its config runs' (Get-Process loopdeck-plugin-clock-date -ErrorAction SilentlyContinue)

Assert 'uninstall while running' ((Invoke-Setup "$app\unins000.exe") -eq 0)
for ($i = 0; $i -lt 40 -and (Test-Path "$app\bin"); $i++) { Start-Sleep -Milliseconds 250 }
Assert 'programs and shortcuts gone' (-not (Test-Path "$app\bin") -and -not (Test-Path $menu) -and -not (Get-Daemon))
Assert 'config still there' (Test-Path $config)
