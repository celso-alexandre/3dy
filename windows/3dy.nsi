; The Windows installer of 3dy: for one person, without administrator.
; makensis -DVERSION=1.2.3 -DFILES=folder -DOUT=file.exe windows/3dy.nsi   (FILES holds 3dy.exe, 3dy-printer.exe, LICENSE.txt, NOTICES.txt)
!ifdef TARGET
  Target ${TARGET}
!endif
Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
ManifestDPIAware true
Name "3dy"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\3dy"
BrandingText " "
ShowInstDetails nevershow
ShowUninstDetails nevershow
!define ID "io.github.celso_alexandre.threedy"
!define GONE "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ID}"
!define KIND "3dy.3mf"
VIProductVersion "${VERSION}.0"
VIFileVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "3dy"
VIAddVersionKey "FileDescription" "3dy"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "AGPL-3.0"

!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include WinVer.nsh
!define MUI_ICON "3dy.ico"
!define MUI_UNICON "3dy.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_FINISHPAGE_RUN "$INSTDIR\3dy.exe"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!include "languages.nsh"

!macro Close3dy
  again:
  ClearErrors
  ${If} ${FileExists} "$INSTDIR\3dy.exe"
    FileOpen $0 "$INSTDIR\3dy.exe" a
    ${If} ${Errors}
      MessageBox MB_RETRYCANCEL|MB_ICONINFORMATION "$(CloseFirst)" /SD IDCANCEL IDRETRY again
      SetErrorLevel 2
      Quit
    ${EndIf}
    FileClose $0
  ${EndIf}
!macroend

Function .onInit
  ${IfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "$(OldWindows)" /SD IDOK
    SetErrorLevel 3
    Quit
  ${EndIf}
FunctionEnd

Section
  !insertmacro Close3dy
  SetOutPath "$INSTDIR"
  File "${FILES}\3dy.exe"
  File "${FILES}\3dy-printer.exe"
  File "${FILES}\LICENSE.txt"
  File "${FILES}\NOTICES.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\3dy.lnk" "$INSTDIR\3dy.exe"

  WriteRegStr HKCU "Software\Classes\${KIND}" "" "3MF"
  WriteRegStr HKCU "Software\Classes\${KIND}\DefaultIcon" "" "$INSTDIR\3dy.exe,0"
  WriteRegStr HKCU "Software\Classes\${KIND}\shell\open\command" "" '"$INSTDIR\3dy.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\.3mf\OpenWithProgids" "${KIND}" ""

  WriteRegStr HKCU "${GONE}" "DisplayName" "3dy"
  WriteRegStr HKCU "${GONE}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${GONE}" "Publisher" "Celso Alexandre"
  WriteRegStr HKCU "${GONE}" "DisplayIcon" "$INSTDIR\3dy.exe,0"
  WriteRegStr HKCU "${GONE}" "URLInfoAbout" "https://github.com/celso-alexandre/3dy"
  WriteRegStr HKCU "${GONE}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${GONE}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${GONE}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${GONE}" "NoModify" 1
  WriteRegDWORD HKCU "${GONE}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${GONE}" "EstimatedSize" $0
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd

Section "Uninstall"
  !insertmacro Close3dy
  ExecWait '"$INSTDIR\3dy.exe" forget'
  Delete "$INSTDIR\3dy.exe"
  Delete "$INSTDIR\3dy-printer.exe"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\NOTICES.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\3dy.lnk"

  DeleteRegValue HKCU "Software\Classes\.3mf\OpenWithProgids" "${KIND}"
  DeleteRegKey HKCU "Software\Classes\${KIND}\shell\open\command"
  DeleteRegKey /ifempty HKCU "Software\Classes\${KIND}\shell\open"
  DeleteRegKey /ifempty HKCU "Software\Classes\${KIND}\shell"
  DeleteRegKey HKCU "Software\Classes\${KIND}\DefaultIcon"
  DeleteRegValue HKCU "Software\Classes\${KIND}" ""
  DeleteRegKey /ifempty HKCU "Software\Classes\${KIND}"
  DeleteRegKey HKCU "${GONE}"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd
