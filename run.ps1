$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$web = Join-Path $root 'web'

if (-not (Test-Path -LiteralPath (Join-Path $web 'dist\index.html'))) {
    Push-Location $web
    try {
        if (Test-Path -LiteralPath (Join-Path $web 'package-lock.json')) {
            npm ci
        } else {
            npm install
        }
        npm run build
    } finally { Pop-Location }
}

Push-Location $root
try {
    cargo build --release
    # Data lokal tersimpan di ./local-data (bukan default ~/.9router) supaya
    # konsisten dengan data yang sudah dimigrasi. Set env sebelum jalankan.
    if (-not $env:DATA_DIR) {
        $env:DATA_DIR = (Join-Path $root 'local-data')
    }
    & (Join-Path $root 'target\release\ambis-router.exe')
} finally {
    Pop-Location
}
