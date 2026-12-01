[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$mingwBin = Join-Path $env:USERPROFILE ".winlibs\mingw64\bin"

foreach ($extraDir in @($mingwBin, $cargoBin)) {
    if ((Test-Path -LiteralPath $extraDir) -and (-not ($env:PATH -split ';' | Where-Object { $_ -ieq $extraDir }))) {
        $env:PATH = "$extraDir;$env:PATH"
    }
}

$cargoCmd = Get-Command cargo.exe -ErrorAction SilentlyContinue
if ($null -eq $cargoCmd) {
    throw "cargo.exe not found in PATH or $cargoBin."
}

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
$DistDir = Join-Path $RepoRoot "dist"
$ReleaseDir = Join-Path $RepoRoot "target\release"
$StudentExeSrc = Join-Path $ReleaseDir "TablicaUczen.exe"
$TeacherExeSrc = Join-Path $ReleaseDir "TablicaNauczyciel.exe"

Push-Location $RepoRoot
try {
    Write-Host "[build-release] Step 1/2: Building standalone student agent (TablicaUczen.exe)..."
    & cargo build -p tablica-agent-service --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p tablica-agent-service --release failed with exit code $LASTEXITCODE"
    }
    if (-not (Test-Path -LiteralPath $StudentExeSrc)) {
        throw "Expected release binary not found: $StudentExeSrc"
    }

    Write-Host "[build-release] Step 2/2: Building standalone teacher server with embedded agent (TablicaNauczyciel.exe)..."
    $env:TABLICA_EMBED_AGENT_EXE = $StudentExeSrc
    & cargo build -p tablica-server --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p tablica-server --release failed with exit code $LASTEXITCODE"
    }
    if (-not (Test-Path -LiteralPath $TeacherExeSrc)) {
        throw "Expected release binary not found: $TeacherExeSrc"
    }

    New-Item -ItemType Directory -Path $DistDir -Force | Out-Null

    # Zamknij uruchomiony serwer nauczyciela, aby nie blokowal podmiany dist\TablicaNauczyciel.exe
    $running = @(Get-Process -Name 'TablicaNauczyciel' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        Write-Host "[build-release] Stopping running TablicaNauczyciel.exe before replacing dist files..."
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 800
    }

    $oldFiles = @(Get-ChildItem -LiteralPath $DistDir -File -ErrorAction SilentlyContinue)
    foreach ($f in $oldFiles) {
        Remove-Item -LiteralPath $f.FullName -Force
    }

    Copy-Item -LiteralPath $TeacherExeSrc -Destination (Join-Path $DistDir "TablicaNauczyciel.exe") -Force
    Copy-Item -LiteralPath $StudentExeSrc -Destination (Join-Path $DistDir "TablicaUczen.exe") -Force

    $TeacherInstPath = Join-Path $DistDir "TablicaNauczyciel-Instalator.exe"
    $StudentInstPath = Join-Path $DistDir "TablicaUczen-Instalator.exe"
    Copy-Item -LiteralPath $TeacherExeSrc -Destination $TeacherInstPath -Force

    $ServerToml = Join-Path $DistDir "data\server.toml"
    if (Test-Path -LiteralPath $ServerToml) {
        Write-Host "[build-release] Pairing TablicaUczen-Instalator.exe with active config in dist\data\..."
        $env:TABLICA_DATA_DIR = $DistDir
        try {
            $exportProc = Start-Process -FilePath (Join-Path $DistDir "TablicaNauczyciel.exe") `
                -ArgumentList @("--export-student-installer", "`"$StudentInstPath`"") `
                -Wait -PassThru -WindowStyle Hidden
            if ($exportProc.ExitCode -ne 0) {
                throw "Failed to export paired student installer (exit code $($exportProc.ExitCode))"
            }
        } finally {
            Remove-Item Env:TABLICA_DATA_DIR -ErrorAction SilentlyContinue
        }
    } else {
        Write-Host "[build-release] No dist\data\server.toml found; copying unpaired TablicaUczen-Instalator.exe (UI pairing button remains available)."
        Copy-Item -LiteralPath $StudentExeSrc -Destination $StudentInstPath -Force
    }

    Write-Host ""
    Write-Host "[build-release] Release binaries & standalone installers in $DistDir :"
    $summary = foreach ($exe in @("TablicaNauczyciel.exe", "TablicaUczen.exe", "TablicaNauczyciel-Instalator.exe", "TablicaUczen-Instalator.exe")) {
        $path = Join-Path $DistDir $exe
        $info = Get-Item -LiteralPath $path
        $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        [PSCustomObject]@{
            File   = $exe
            SizeMB = [Math]::Round($info.Length / 1MB, 2)
            Bytes  = $info.Length
            Sha256 = $hash
        }
    }
    $summary | Format-Table -AutoSize | Out-String | Write-Host
} finally {
    Remove-Item Env:TABLICA_EMBED_AGENT_EXE -ErrorAction SilentlyContinue
    Pop-Location
}
