# Changes the screensaver of the running acceptance config; the daemon hot-reloads it.
param(
    [ValidateSet('blank', 'starfield', 'life', 'led_rainbow')][string]$Mode = 'blank',
    [int]$IdleSeconds = 15,
    [int]$IntervalMs = 1000
)
$ErrorActionPreference = 'Stop'
$cfg = (Resolve-Path "$PSScriptRoot\..\..\target\acceptance\config.toml").Path
$t = [IO.File]::ReadAllText($cfg)
$t = $t -replace '(?m)^screensaver_timeout_sec = .*$', "screensaver_timeout_sec = $IdleSeconds"
$t = $t -replace '(?m)^(# )?screensaver_mode = .*$', "screensaver_mode = `"$Mode`""
$t = $t -replace '(?m)^(# )?screensaver_interval_ms = .*$', "screensaver_interval_ms = $IntervalMs"
[IO.File]::WriteAllText($cfg, $t, [System.Text.UTF8Encoding]::new($false))
"screensaver: $Mode after $IdleSeconds s, interval $IntervalMs ms"
