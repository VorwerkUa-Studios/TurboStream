@echo off
title TurboStream Host - Install SYSTEM Service

fltmc >nul 2>&1 || (
    echo [TurboStream] Requesting Administrator privileges...
    powershell -NoProfile -Command "Start-Process '%~f0' -Verb RunAs"
    exit /b
)

cd /d "%~dp0"
set "TARGET_EXE=%~dp0ts-host.exe"
if not exist "%TARGET_EXE%" set "TARGET_EXE=%~dp0target\release\ts-host.exe"
if not exist "%TARGET_EXE%" set "TARGET_EXE=%~dp0turbostream-rs\ts-host.exe"

if not exist "%TARGET_EXE%" (
    echo [ERROR] ts-host.exe not found in %~dp0
    pause
    exit /b 1
)

echo Installing TurboStreamHost Windows Service (NT AUTHORITY\SYSTEM)...
"%TARGET_EXE%" --install-autostart --port 9870 --bitrate 15 --fps 60
echo.
pause
