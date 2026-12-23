[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$mingwBin = Join-Path $env:USERPROFILE ".winlibs\mingw64\bin"
$nodeDir = Join-Path $env:ProgramFiles "nodejs"

foreach ($extraDir in @($mingwBin, $cargoBin, $nodeDir)) {
    if ((Test-Path -LiteralPath $extraDir) -and (-not ($env:PATH -split ';' | Where-Object { $_ -ieq $extraDir }))) {
        $env:PATH = "$extraDir;$env:PATH"
    }
}

$cargoCmd = Get-Command cargo.exe -ErrorAction SilentlyContinue
if ($null -eq $cargoCmd) {
    throw "cargo.exe not found in PATH or $cargoBin."
}

$npmCmd = Get-Command npm.cmd -ErrorAction SilentlyContinue
if ($null -eq $npmCmd) {
    throw "npm.cmd not found in PATH or $nodeDir."
}

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
$WebDir = Join-Path $RepoRoot "web"
$WebDistDir = Join-Path $WebDir "dist"
$DistDir = Join-Path $RepoRoot "dist"
$ReleaseDir = Join-Path $RepoRoot "target\release"
$StudentExeSrc = Join-Path $ReleaseDir "TablicaUczen.exe"
$TeacherExeSrc = Join-Path $ReleaseDir "TablicaNauczyciel.exe"
$AssistantBuildScript = Join-Path $RepoRoot "tools\asystent-ucznia\build.ps1"
$AssistantExeSrc = Join-Path $RepoRoot "tools\asystent-ucznia\AsystentUcznia.exe"

Push-Location $RepoRoot
try {
    Write-Host "[build-release] Step 1/3: Building Web UI v4.0 (web/ -> web/dist)..."
    if (-not (Test-Path -LiteralPath (Join-Path $WebDir "package.json"))) {
        throw "Web UI directory not found: $WebDir"
    }
    Push-Location $WebDir
    try {
        if (-not (Test-Path -LiteralPath (Join-Path $WebDir "node_modules"))) {
            Write-Host "[build-release] Installing npm dependencies (npm ci)..."
            & npm.cmd ci
            if ($LASTEXITCODE -ne 0) {
                throw "npm ci failed with exit code $LASTEXITCODE"
            }
        }
        & npx.cmd tsc --noEmit
        if ($LASTEXITCODE -ne 0) {
            throw "npx tsc --noEmit failed with exit code $LASTEXITCODE"
        }
        & npm.cmd run build
        if ($LASTEXITCODE -ne 0) {
            throw "npm run build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }

    foreach ($reqAsset in @("index.html", "moderator.html", "uczen.html", "icon.svg")) {
        $assetPath = Join-Path $WebDistDir $reqAsset
        if (-not (Test-Path -LiteralPath $assetPath)) {
            throw "Expected Web UI build artifact not found: $assetPath"
        }
    }

    Write-Host "[build-release] Building Wizualne Pogotowie assistant (AsystentUcznia.exe)..."
    & powershell -NoProfile -ExecutionPolicy Bypass -File $AssistantBuildScript -OutExe $AssistantExeSrc
    if ($LASTEXITCODE -ne 0) {
        throw "AsystentUcznia.exe build failed with exit code $LASTEXITCODE"
    }

    Write-Host "[build-release] Step 2/3: Building unified student agent (tablica-agent -> TablicaUczen.exe)..."
    & cargo build -p tablica-agent --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p tablica-agent --release failed with exit code $LASTEXITCODE"
    }
    if (-not (Test-Path -LiteralPath $StudentExeSrc)) {
        throw "Expected release binary not found: $StudentExeSrc"
    }

    Write-Host "[build-release] Step 3/3: Building teacher server with embedded agent & web/dist (tablica-server -> TablicaNauczyciel.exe)..."
    $env:TABLICA_EMBED_AGENT_EXE = $StudentExeSrc
    $env:TABLICA_EMBED_ASSISTANT_EXE = $AssistantExeSrc
    & cargo build -p tablica-server --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p tablica-server --release failed with exit code $LASTEXITCODE"
    }
    if (-not (Test-Path -LiteralPath $TeacherExeSrc)) {
        throw "Expected release binary not found: $TeacherExeSrc"
    }

    New-Item -ItemType Directory -Path $DistDir -Force | Out-Null

    # Stop running TablicaNauczyciel.exe before replacing binaries in dist/
    $running = @(Get-Process -Name 'TablicaNauczyciel' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        Write-Host "[build-release] Stopping running TablicaNauczyciel.exe before replacing dist files..."
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 800
    }

    # Remove only top-level files in dist/ so dist/data/server.toml is preserved
    $oldFiles = @(Get-ChildItem -LiteralPath $DistDir -File -ErrorAction SilentlyContinue)
    foreach ($f in $oldFiles) {
        Remove-Item -LiteralPath $f.FullName -Force
    }

    Copy-Item -LiteralPath $TeacherExeSrc -Destination (Join-Path $DistDir "TablicaNauczyciel.exe") -Force
    Copy-Item -LiteralPath $StudentExeSrc -Destination (Join-Path $DistDir "TablicaUczen.exe") -Force
    Copy-Item -LiteralPath $AssistantExeSrc -Destination (Join-Path $DistDir "AsystentUcznia.exe") -Force

    $TeacherInstPath = Join-Path $DistDir "TablicaNauczyciel-Instalator.exe"
    $StudentInstPath = Join-Path $DistDir "TablicaUczen-Instalator.exe"
    Copy-Item -LiteralPath $TeacherExeSrc -Destination $TeacherInstPath -Force

    $ServerToml = Join-Path $DistDir "data\server.toml"
    if (Test-Path -LiteralPath $ServerToml) {
        Write-Host "[build-release] Pairing TablicaUczen-Instalator.exe with active config in dist\data\server.toml..."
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
    Write-Host "[build-release] Release v4.0.0 binaries & standalone installers in $DistDir :"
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
