!include "MUI2.nsh"
!include "LogicLib.nsh"

Name "TurboStream"
OutFile "..\..\dist\TurboStream-Setup.exe"
InstallDir "$PROGRAMFILES64\TurboStream"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
Unicode true

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_LANGUAGE "English"

Section "TurboStream"
    SetRegView 64
    SetShellVarContext all
    SetOutPath "$INSTDIR"
    File /oname=ts-host.exe "..\..\target\release\ts-host.exe"
    File /oname=ts-client.exe "..\..\target\release\ts-client.exe"

    DetailPrint "Installing TurboStream Host service..."
    ExecWait '"$INSTDIR\ts-host.exe" --install-autostart' $0
    ${If} $0 != 0
        MessageBox MB_OK|MB_ICONSTOP "TurboStream Host service installation failed (exit code: $0)."
        Abort "TurboStream Host service installation failed."
    ${EndIf}

    DetailPrint "Configuring Windows Firewall..."
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="TurboStream Host TCP"' $0
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="TurboStream Host TCP" dir=in action=allow protocol=TCP localport=9870' $0
    ${If} $0 != 0
        Abort "Failed to add the TurboStream Host TCP firewall rule."
    ${EndIf}

    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="TurboStream Host UDP"' $0
    ExecWait '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="TurboStream Host UDP" dir=in action=allow protocol=UDP localport=9871' $0
    ${If} $0 != 0
        Abort "Failed to add the TurboStream Host UDP firewall rule."
    ${EndIf}

    CreateDirectory "$SMPROGRAMS\TurboStream"
    CreateShortcut "$SMPROGRAMS\TurboStream\TurboStream Host.lnk" "$INSTDIR\ts-host.exe"
    CreateShortcut "$SMPROGRAMS\TurboStream\TurboStream Client.lnk" "$INSTDIR\ts-client.exe"
    CreateShortcut "$DESKTOP\TurboStream Host.lnk" "$INSTDIR\ts-host.exe"
    CreateShortcut "$DESKTOP\TurboStream Client.lnk" "$INSTDIR\ts-client.exe"

    WriteUninstaller "$INSTDIR\Uninstall.exe"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "DisplayName" "TurboStream"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "DisplayVersion" "0.3.0"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "Publisher" "VorwerkUa Studios"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "NoModify" 1
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\TurboStream" "NoRepair" 1
SectionEnd

Section "Uninstall"
    SetRegView 64
    SetShellVarContext all

    ExecWait '"$INSTDIR\ts-host.exe" --uninstall-autostart' $0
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
