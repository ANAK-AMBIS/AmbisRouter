$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$trunk = Join-Path $env:USERPROFILE '.cargo\bin\trunk.exe'

if (-not (Test-Path -LiteralPath (Join-Path $root 'crates\web\dist\index.html'))) {
    if (-not (Test-Path -LiteralPath $trunk)) {
        throw "trunk tidak ditemukan: $trunk"
    }
    Push-Location (Join-Path $root 'crates\web')
    try { & $trunk build --release } finally { Pop-Location }
}

Push-Location $root
try {
    cargo build --release
    & (Join-Path $root 'target\release\ambis-router.exe')
} finally {
    Pop-Location
}
