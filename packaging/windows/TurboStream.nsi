!include "MUI2.nsh"

Name "TurboStream"
OutFile "..\..\dist\TurboStream-Setup.exe"
InstallDir "$PROGRAMFILES64\TurboStream"
RequestExecutionLevel admin

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "TurboStream"
    SetOutPath "$INSTDIR"
    File /oname=ts-host.exe "..\..\target\release\ts-host.exe"
    File /oname=ts-client.exe "..\..\target\release\ts-client.exe"
    File /oname=Install_TurboStream.bat "..\..\Install_TurboStream.bat"

    ExecWait '"$SYSDIR\cmd.exe" /C ""$INSTDIR\Install_TurboStream.bat""' $0
    DetailPrint "TurboStream installer exit code: $0"
SectionEnd
