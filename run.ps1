$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$web = Join-Path $root 'web'

# Dashboard ditanam ke exe, jadi build ulang kalau sumbernya lebih baru dari hasilnya.
$built = Get-Item -LiteralPath (Join-Path $web 'dist\index.html') -ErrorAction SilentlyContinue
$newest = Get-ChildItem -Recurse -File (Join-Path $web 'src'), (Join-Path $web 'static') |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $built -or $newest.LastWriteTime -gt $built.LastWriteTime) {
    Push-Location $web
    try {
        if (Test-Path -LiteralPath (Join-Path $web 'package-lock.json')) {
            npm ci
        } else {
            npm install
        }
        if ($LASTEXITCODE -ne 0) { throw 'npm install gagal' }
        npm run build
        if ($LASTEXITCODE -ne 0) { throw 'npm run build gagal' }
    } finally { Pop-Location }
}

Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build gagal' }
    # Data lokal tersimpan di ./local-data (bukan default %APPDATA%\AmbisRouter) supaya
    # konsisten dengan data yang sudah dimigrasi. Set env sebelum jalankan.
    if (-not $env:DATA_DIR) {
        $env:DATA_DIR = (Join-Path $root 'local-data')
    }
    & (Join-Path $root 'target\release\ambis-router.exe') @args
} finally {
    Pop-Location
}
