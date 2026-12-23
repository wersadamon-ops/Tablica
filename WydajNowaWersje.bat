@echo off
setlocal
cd /d "%~dp0"

set "NOTES="
set /p NOTES="Opis zmian (Enter = domyslny): "

if "%NOTES%"=="" (
    powershell -ExecutionPolicy Bypass -File "%~dp0scripts\publish-release.ps1"
) else (
    powershell -ExecutionPolicy Bypass -File "%~dp0scripts\publish-release.ps1" -Notes "%NOTES%"
)

echo.
pause
