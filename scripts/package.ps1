# Builds the setup program target\dist\loopdeck-<version>-windows-x64-setup.exe with Inno Setup 6.
# GitHub Actions runs this (.github/workflows/build.yml); packages are not made on a desktop.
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
git archive --format=zip -o "$dist\files.zip" HEAD README.md config docs examples extensions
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

& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /Qp "/DVersion=$version" "/DStage=$out" "/DOutput=$dist" "$PSScriptRoot\installer.iss"
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup failed' }
