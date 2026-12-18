!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

Name "TurboStream"
OutFile "..\..\dist\TurboStream-Setup.exe"
InstallDir "$PROGRAMFILES64\TurboStream"
InstallDirRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "InstallLocation"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
Unicode true

!define APP_VERSION "0.4.0"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Visual C++ Runtime (x64)" SEC_VCREDIST
    SetRegView 64
    ${DisableX64FSRedirection}
    IfFileExists "$WINDIR\System32\vcruntime140.dll" vc_ok vc_install
vc_install:
    DetailPrint "Installing Microsoft Visual C++ 2015-2022 Redistributable (x64)..."
    InitPluginsDir
    File "/oname=$PLUGINSDIR\vc_redist.x64.exe" "..\..\dist\deps\vc_redist.x64.exe"
    ExecWait '"$PLUGINSDIR\vc_redist.x64.exe" /install /quiet /norestart' $0
    ${If} $0 != 0
    ${AndIf} $0 != 1638
    ${AndIf} $0 != 3010
        MessageBox MB_OK|MB_ICONEXCLAMATION "Visual C++ Redistributable returned exit code $0. TurboStream may fail to start if VCRUNTIME140.dll is missing."
    ${EndIf}
    Goto vc_done
vc_ok:
    DetailPrint "Visual C++ Runtime (vcruntime140.dll) already present."
vc_done:
    ${EnableX64FSRedirection}
SectionEnd

Section "TurboStream Host (Service + Firewall)" SEC_HOST
    SetRegView 64
    SetShellVarContext all

    DetailPrint "Stopping existing TurboStream Host service/processes (if running)..."
    ExecWait '"$SYSDIR\sc.exe" stop TurboStreamHost' $0
    ExecWait '"$SYSDIR\taskkill.exe" /F /IM ts-host.exe' $0
    Sleep 1000

    SetOutPath "$INSTDIR"
    File /oname=ts-host.exe "..\..\target\release\ts-host.exe"

    DetailPrint "Installing TurboStream Host SYSTEM service at $INSTDIR..."
    ExecWait '"$INSTDIR\ts-host.exe" --install-autostart --in-place' $0
    ${If} $0 != 0
        MessageBox MB_OK|MB_ICONSTOP "TurboStream Host service installation failed (exit code: $0)."
        Abort "TurboStream Host service installation failed."
    ${EndIf}

    DetailPrint "Configuring Windows Firewall rules..."
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="TurboStream Host TCP"' $0
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="TurboStream Host TCP" dir=in action=allow protocol=TCP localport=9870 program="$INSTDIR\ts-host.exe"' $0
    ${If} $0 != 0
        Abort "Failed to add the TurboStream Host TCP firewall rule."
    ${EndIf}

    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="TurboStream Host UDP"' $0
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="TurboStream Host UDP" dir=in action=allow protocol=UDP localport=9871 program="$INSTDIR\ts-host.exe"' $0
    ${If} $0 != 0
        Abort "Failed to add the TurboStream Host UDP firewall rule."
    ${EndIf}

    CreateDirectory "$SMPROGRAMS\TurboStream"
    CreateShortcut "$SMPROGRAMS\TurboStream\TurboStream Host.lnk" "$INSTDIR\ts-host.exe"
    CreateShortcut "$DESKTOP\TurboStream Host.lnk" "$INSTDIR\ts-host.exe"
SectionEnd

Section "TurboStream Client" SEC_CLIENT
    SetRegView 64
    SetShellVarContext all

    ExecWait '"$SYSDIR\taskkill.exe" /F /IM ts-client.exe' $0
    Sleep 300

    SetOutPath "$INSTDIR"
    File /oname=ts-client.exe "..\..\target\release\ts-client.exe"

    CreateDirectory "$SMPROGRAMS\TurboStream"
    CreateShortcut "$SMPROGRAMS\TurboStream\TurboStream Client.lnk" "$INSTDIR\ts-client.exe"
    CreateShortcut "$DESKTOP\TurboStream Client.lnk" "$INSTDIR\ts-client.exe"
SectionEnd

Section "-Uninstaller"
    SetRegView 64
    SetShellVarContext all
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "DisplayName" "TurboStream"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "DisplayVersion" "${APP_VERSION}"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "Publisher" "VorwerkUa Studios"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "InstallLocation" "$INSTDIR"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "NoModify" 1
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "NoRepair" 1
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_VCREDIST} "Installs Microsoft Visual C++ 2015-2022 Redistributable (x64) if vcruntime140.dll is missing."
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_HOST} "Installs TurboStream Host as a SYSTEM service (supports UAC, Lock Screen, NVENC with MFT fallback, and optional SudoVDA virtual monitor)."
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_CLIENT} "Installs TurboStream Client GUI & low-latency streaming viewer."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
    SetRegView 64
    SetShellVarContext all

    ExecWait '"$SYSDIR\sc.exe" stop TurboStreamHost' $0
    ExecWait '"$SYSDIR\taskkill.exe" /F /IM ts-host.exe' $0
    ExecWait '"$SYSDIR\taskkill.exe" /F /IM ts-client.exe' $0
    IfFileExists "$INSTDIR\ts-host.exe" 0 skip_svc_uninst
        ExecWait '"$INSTDIR\ts-host.exe" --uninstall-autostart' $0
skip_svc_uninst:
    ExecWait '"$SYSDIR\sc.exe" delete TurboStreamHost' $0
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="TurboStream Host TCP"' $0
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="TurboStream Host UDP"' $0

    Delete "$DESKTOP\TurboStream Host.lnk"
    Delete "$DESKTOP\TurboStream Client.lnk"
    Delete "$SMPROGRAMS\TurboStream\TurboStream Host.lnk"
    Delete "$SMPROGRAMS\TurboStream\TurboStream Client.lnk"
    RMDir "$SMPROGRAMS\TurboStream"

    Delete "$INSTDIR\ts-host.exe"
    Delete "$INSTDIR\ts-client.exe"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"

    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream"
SectionEnd
