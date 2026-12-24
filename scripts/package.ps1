# Buat file rilis Windows di folder rilis\: exe, zip portable, dan installer.
# Butuh Node, Rust, dan Inno Setup 6. Dipakai juga oleh .github/workflows/release.yml.
param([switch] $SkipDashboard)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$version = [regex]::Match((Get-Content -Raw (Join-Path $root 'Cargo.toml')), '(?m)^version = "([^"]+)"').Groups[1].Value
$out = Join-Path $root 'rilis'
$iscc = @(
    (Get-Command iscc -ErrorAction SilentlyContinue).Source
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 belum terpasang' }

function Invoke-Step([string] $name, [scriptblock] $step) {
    & $step
    if ($LASTEXITCODE -ne 0) { throw "$name gagal" }
}

if (-not $SkipDashboard) {
    Push-Location (Join-Path $root 'web')
    try {
        Invoke-Step 'npm ci' { npm ci }
        Invoke-Step 'npm run build' { npm run build }
    } finally { Pop-Location }
}

Push-Location $root
try {
    $env:AMBIS_RELEASE_TARGET = 'windows-x86_64'
    Invoke-Step 'cargo build' { cargo build --profile dist --features desktop --locked }
} finally {
    Remove-Item Env:AMBIS_RELEASE_TARGET
    Pop-Location
}
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }

New-Item -ItemType Directory -Force $out | Out-Null
$exe = Join-Path $out 'ambis-router-windows-x86_64.exe'
Copy-Item -LiteralPath (Join-Path $target 'dist\ambis-router.exe') $exe -Force

# Zip dengan satu folder di dalamnya, supaya hasil ekstraknya tidak berserakan.
$zip = Join-Path $out "AmbisRouter-$version-portable.zip"
$stage = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
$folder = Join-Path $stage 'AmbisRouter'
New-Item -ItemType Directory $folder | Out-Null
try {
    Copy-Item -LiteralPath $exe (Join-Path $folder 'ambis-router.exe')
    Copy-Item -LiteralPath (Join-Path $root 'installer\portable.txt') $folder
    Compress-Archive -Path $folder -DestinationPath $zip -Force
} finally { Remove-Item -LiteralPath $stage -Recurse -Force }

Invoke-Step 'Inno Setup' {
    & $iscc /Qp "/DVersion=$version" "/DExe=$exe" "/DOutput=$out" (Join-Path $root 'installer\ambis-router.iss')
}
Get-ChildItem $out -File | Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
