@echo off
title TurboStream - Windows Installer

fltmc >nul 2>&1 || (
    echo [TurboStream] Requesting Administrator privileges...
    powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
    exit /b
)

cd /d "%~dp0"
set "INSTALL_DIR=C:\Program Files\TurboStream"
if not exist "%INSTALL_DIR%" mkdir "%INSTALL_DIR%"

set "HOST_SRC="
if exist "%~dp0target\release\ts-host.exe" set "HOST_SRC=%~dp0target\release\ts-host.exe"
if not defined HOST_SRC if exist "%~dp0turbostream-rs\target\release\ts-host.exe" set "HOST_SRC=%~dp0turbostream-rs\target\release\ts-host.exe"
if not defined HOST_SRC if exist "%~dp0ts-host.exe" set "HOST_SRC=%~dp0ts-host.exe"

set "CLIENT_SRC="
if exist "%~dp0target\release\ts-client.exe" set "CLIENT_SRC=%~dp0target\release\ts-client.exe"
if not defined CLIENT_SRC if exist "%~dp0turbostream-rs\target\release\ts-client.exe" set "CLIENT_SRC=%~dp0turbostream-rs\target\release\ts-client.exe"
if not defined CLIENT_SRC if exist "%~dp0ts-client.exe" set "CLIENT_SRC=%~dp0ts-client.exe"

if not defined HOST_SRC if not defined CLIENT_SRC goto :no_binaries

echo ========================================================
echo   Installing TurboStream to "%INSTALL_DIR%"
echo ========================================================

if not defined HOST_SRC goto :after_host

echo [1/4] Stopping old host/service if running...
sc stop TurboStreamHost >nul 2>&1
taskkill /F /IM ts-host.exe >nul 2>&1
schtasks /Delete /TN TurboStreamHost /F >nul 2>&1
timeout /t 1 /nobreak >nul

echo [2/4] Copying ts-host.exe...
copy /Y "%HOST_SRC%" "%INSTALL_DIR%\ts-host.exe"
if errorlevel 1 goto :copy_err

echo [3/4] Registering TurboStreamHost SYSTEM service...
"%INSTALL_DIR%\ts-host.exe" --install-autostart

echo [4/4] Configuring Windows Firewall and shortcuts...
netsh advfirewall firewall delete rule name="TurboStream Host TCP" >nul 2>&1
netsh advfirewall firewall delete rule name="TurboStream Host UDP" >nul 2>&1
netsh advfirewall firewall add rule name="TurboStream Host TCP" dir=in action=allow protocol=TCP localport=9870 >nul
netsh advfirewall firewall add rule name="TurboStream Host UDP" dir=in action=allow protocol=UDP localport=9871 >nul
powershell -NoProfile -Command "$ws = New-Object -ComObject WScript.Shell; foreach ($b in @([Environment]::GetFolderPath('CommonPrograms'), [Environment]::GetFolderPath('Desktop'))) { $s = $ws.CreateShortcut(\"$b\TurboStream Host.lnk\"); $s.TargetPath = '%INSTALL_DIR%\ts-host.exe'; $s.Save() }"

:after_host
if not defined CLIENT_SRC goto :done

echo Copying ts-client.exe...
copy /Y "%CLIENT_SRC%" "%INSTALL_DIR%\ts-client.exe"
if errorlevel 1 goto :copy_err
powershell -NoProfile -Command "$ws = New-Object -ComObject WScript.Shell; foreach ($b in @([Environment]::GetFolderPath('CommonPrograms'), [Environment]::GetFolderPath('Desktop'))) { $s = $ws.CreateShortcut(\"$b\TurboStream Client.lnk\"); $s.TargetPath = '%INSTALL_DIR%\ts-client.exe'; $s.Save() }"

:done
echo.
echo ========================================================
echo   Installation complete!
echo   - Shortcuts added to Desktop and Start Menu
echo   - Open "TurboStream Host" to generate a 6-digit PIN
echo ========================================================
echo.
pause
exit /b 0

:no_binaries
echo [ERROR] No release binaries found. Run "cargo build --release --workspace" first.
pause
exit /b 1

:copy_err
echo [ERROR] Failed to copy files into "%INSTALL_DIR%". Make sure ts-host.exe is closed.
pause
exit /b 1
