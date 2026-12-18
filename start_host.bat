@echo off
title TurboStream Host

cd /d "%~dp0"
set "TARGET_EXE=%~dp0ts-host.exe"
if not exist "%TARGET_EXE%" set "TARGET_EXE=%~dp0target\release\ts-host.exe"
if not exist "%TARGET_EXE%" set "TARGET_EXE=%~dp0turbostream-rs\ts-host.exe"

fltmc >nul 2>&1 || (
    powershell -NoProfile -Command "Start-Process '%~f0' -Verb RunAs"
    exit /b
)

sc query TurboStreamHost >nul 2>&1
if %ERRORLEVEL% equ 0 (
    echo Starting TurboStreamHost Windows Service...
    sc start TurboStreamHost
    pause
    exit /b
)

"%TARGET_EXE%" --port 9870 --bitrate 15 --fps 60
pause
