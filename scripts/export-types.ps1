$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo test -p ambis-shared --features ts export_types
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host 'Wrote web/src/lib/types.generated.ts'
} finally {
    Pop-Location
}
