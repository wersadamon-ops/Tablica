[CmdletBinding()]
param(
    [string]$OutExe = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if (-not $OutExe) {
    $OutExe = Join-Path $PSScriptRoot "AsystentUcznia.exe"
}

$cscCandidates = @(
    "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe",
    "C:\Windows\Microsoft.NET\Framework\v4.0.30319\csc.exe"
)
$csc = $cscCandidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $csc) {
    throw "Nie znaleziono systemowego kompilatora csc.exe (.NET Framework 4)."
}

$src = Join-Path $PSScriptRoot "AsystentUcznia.cs"
$outDir = Split-Path -Parent $OutExe
if ($outDir) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}

& $csc /nologo /target:winexe /optimize+ /utf8output "/out:$OutExe" `
    /r:System.dll /r:System.Drawing.dll /r:System.Windows.Forms.dll `
    $src
if ($LASTEXITCODE -ne 0) {
    throw "Kompilacja AsystentUcznia.exe nie powiodla sie (kod $LASTEXITCODE)."
}

$info = Get-Item -LiteralPath $OutExe
Write-Host "[AsystentUcznia] Zbudowano: $($info.FullName) ($($info.Length) B)"
