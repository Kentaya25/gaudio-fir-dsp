# Construit l'installateur de Gaudio FIR DSP : dist\Installer-Gaudio-FIR-DSP-<version>.exe
# Usage : powershell -File packaging\construire.ps1   (depuis le dossier du projet)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

# Chemins de compilation neutres dans les exe (pas de dossier personnel).
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=$root=."
cargo build --release   # membres par défaut : tout sauf l'installateur
if ($LASTEXITCODE) { throw "échec de la compilation" }

$env:FIRDSP_PAYLOAD = Join-Path $root "target\release"
cargo build --release -p firdsp-setup
if ($LASTEXITCODE) { throw "échec de la compilation de l'installateur" }

$version = (Select-String Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force dist | Out-Null
$out = "dist\Installer-Gaudio-FIR-DSP-$version.exe"
Copy-Item target\release\Installer-Gaudio-FIR-DSP.exe $out -Force
$hash = (Get-FileHash $out -Algorithm SHA256).Hash.ToLower()
"$hash  $(Split-Path $out -Leaf)" | Out-File "$out.sha256" -Encoding ascii
"$out  ($([math]::Round((Get-Item $out).Length / 1MB, 1)) Mo)"
"SHA-256 : $hash"
