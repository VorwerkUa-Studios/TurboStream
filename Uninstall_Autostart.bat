@echo off
title TurboStream Host - Uninstall Service

fltmc >nul 2>&1 || (
    powershell -NoProfile -Command "Start-Process '%~f0' -Verb RunAs"
    exit /b
)

cd /d "%~dp0"
sc stop TurboStreamHost >nul 2>&1
sc delete TurboStreamHost >nul 2>&1
schtasks /Delete /TN "TurboStreamHost" /F >nul 2>&1

echo.
echo ========================================================
echo  TurboStreamHost service and autostart removed.
echo ========================================================
echo.
pause
