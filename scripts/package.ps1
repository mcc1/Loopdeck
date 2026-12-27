# Builds the release download: target\dist\loopdeck-<version>-windows-x64.zip and its SHA-256.
# Only committed files are packed. The programs need no Visual C++ runtime and contain no
# paths of the build computer.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
Set-Location $root
if (git status --porcelain) { throw 'Commit your changes first.' }
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(.+)"').Groups[1].Value
$name = "loopdeck-$version-windows-x64"
$dist = Join-Path $root 'target\dist'
$out = Join-Path $dist $name

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$old = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = @(
    '-Ctarget-feature=+crt-static', '-Cstrip=symbols', '-Clink-arg=/PDBALTPATH:%_PDB%',
    "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=loopdeck"
) -join [char]0x1f
try { cargo build --release --workspace --locked --target-dir "$dist\build" } finally { $env:CARGO_ENCODED_RUSTFLAGS = $old }
if ($LASTEXITCODE -ne 0) { throw 'build failed' }

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Force "$out\bin" | Out-Null
git archive --format=zip -o "$dist\files.zip" HEAD README.md config docs examples extensions scripts/install.ps1
Expand-Archive "$dist\files.zip" $out -Force
Get-ChildItem "$dist\build\release\loopdeck-*.exe" | Where-Object Name -ne 'loopdeck-probe.exe' | Copy-Item -Destination "$out\bin"

# License texts of the Rust crates inside the programs.
$meta = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$text = foreach ($p in $meta.packages | Where-Object source | Sort-Object name, version) {
    "==== $($p.name) $($p.version) ($($p.license)) $($p.repository)"
    Get-ChildItem (Split-Path $p.manifest_path) -File | Where-Object Name -match '^(LICEN[SC]E|COPYING|NOTICE|UNLICENSE)' |
        ForEach-Object { "-- $($_.Name)"; [IO.File]::ReadAllText($_.FullName) }
}
[IO.File]::WriteAllText("$out\THIRD-PARTY-LICENSES.txt", ($text -join "`n"))

$zip = "$dist\$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive $out $zip
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n")
Write-Host "$zip`n$hash"
