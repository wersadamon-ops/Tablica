$ErrorActionPreference = 'Stop'

Write-Host '[1/8] TypeScript typecheck...'
Push-Location web
try {
    npx tsc --noEmit
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

Write-Host '[2/8] Biome lint & format check...'
Push-Location web
try {
    npm run lint
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

Write-Host '[3/8] Vitest unit tests...'
Push-Location web
try {
    npm test
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

Write-Host '[4/8] E2E UI smoke test...'
node tests/e2e_ui_smoke.mjs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host '[5/8] Rust fmt check...'
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host '[6/8] Rust clippy...'
cargo clippy --workspace --all-targets -- -D warnings
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host '[7/8] Rust workspace tests...'
cargo test --workspace
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host '[8/8] Web dist size budget check (< 2.5 MB)...'
$distBytes = (Get-ChildItem -Path 'web/dist' -Recurse -File | Measure-Object -Property Length -Sum).Sum
$distKb = [math]::Round($distBytes / 1KB, 1)
Write-Host "web/dist total size: $distKb KB"
if ($distBytes -gt 2621440) {
    Write-Error "web/dist przekroczyl budzet 2.5 MB ($distKb KB)"
    exit 1
}

Write-Host 'QA GATE: ALL PASS'
