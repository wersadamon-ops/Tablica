param(
    [string]$Version = "",
    [string]$Notes = "",
    [switch]$SkipQa,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

$cargoPath = Join-Path $repoRoot "Cargo.toml"
$cargoText = [System.IO.File]::ReadAllText($cargoPath, [System.Text.Encoding]::UTF8)

$match = [regex]::Match($cargoText, '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"\s*$')
if (-not $match.Success) {
    throw "Nie znaleziono pola version = 'X.Y.Z' w Cargo.toml"
}

$major = [int]$match.Groups[1].Value
$minor = [int]$match.Groups[2].Value
$patch = [int]$match.Groups[3].Value
$currentVersion = "$major.$minor.$patch"

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = "$major.$minor.$($patch + 1)"
}

if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Niepoprawny format wersji: $Version (oczekiwano X.Y.Z)"
}

if ([string]::IsNullOrWhiteSpace($Notes)) {
    $Notes = "Automatyczne wydanie Tablica v$Version"
}

Write-Host "DRY/PLAN: $currentVersion -> $Version"
if ($DryRun) {
    Write-Host "DRY RUN: $currentVersion -> $Version"
    exit 0
}

Write-Host "[1/6] Updating Cargo.toml version to $Version..."
$updatedCargo = [regex]::Replace(
    $cargoText,
    '(?m)^version\s*=\s*"\d+\.\d+\.\d+"\s*$',
    "version = `"$Version`"",
    1
)
[System.IO.File]::WriteAllText($cargoPath, $updatedCargo, (New-Object System.Text.UTF8Encoding($false)))

if (-not $SkipQa) {
    Write-Host "[2/6] Running QA gate..."
    powershell -ExecutionPolicy Bypass -File (Join-Path $repoRoot "scripts\qa-gate.ps1")
    if ($LASTEXITCODE -ne 0) {
        throw "QA gate failed with exit code $LASTEXITCODE"
    }
} else {
    Write-Host "[2/6] Skipping QA gate (-SkipQa)."
}

Write-Host "[3/6] Building release binaries..."
powershell -ExecutionPolicy Bypass -File (Join-Path $repoRoot "installer\build-release.ps1")
if ($LASTEXITCODE -ne 0) {
    throw "build-release.ps1 failed with exit code $LASTEXITCODE"
}

Write-Host "[4/6] Generating dist\SHA256SUMS.txt..."
$distDir = Join-Path $repoRoot "dist"
$hTeacher = (Get-FileHash (Join-Path $distDir "TablicaNauczyciel.exe") -Algorithm SHA256).Hash.ToLower()
$hStudent = (Get-FileHash (Join-Path $distDir "TablicaUczen.exe") -Algorithm SHA256).Hash.ToLower()
$sumsContent = "$hTeacher  TablicaNauczyciel.exe`n$hStudent  TablicaUczen.exe`n"
[System.IO.File]::WriteAllText((Join-Path $distDir "SHA256SUMS.txt"), $sumsContent, (New-Object System.Text.UTF8Encoding($false)))

Write-Host "[5/6] Committing and pushing to private repo (Tablica)..."
git add -A
git commit -m "Release v$Version"
if ($LASTEXITCODE -ne 0) {
    throw "git commit failed with exit code $LASTEXITCODE"
}
git push origin main
if ($LASTEXITCODE -ne 0) {
    throw "git push failed with exit code $LASTEXITCODE"
}

Write-Host "[6/6] Publishing v$Version to public Tablica-Releases..."
gh release create "v$Version" `
    (Join-Path $distDir "TablicaNauczyciel.exe") `
    (Join-Path $distDir "TablicaNauczyciel-Instalator.exe") `
    (Join-Path $distDir "TablicaUczen.exe") `
    (Join-Path $distDir "TablicaUczen-Instalator.exe") `
    (Join-Path $distDir "SHA256SUMS.txt") `
    --repo wersadamon-ops/Tablica-Releases `
    --title "Tablica v$Version" `
    --notes $Notes
if ($LASTEXITCODE -ne 0) {
    throw "gh release create failed with exit code $LASTEXITCODE"
}

Write-Host "DONE: https://github.com/wersadamon-ops/Tablica-Releases/releases/tag/v$Version"
