!include MUI2.nsh
Name "loom-code"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\loom-code"
RequestExecutionLevel admin
Section
  SetOutPath "$INSTDIR"
  File "${BINARY}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
SectionEnd
Section "Uninstall"
  Delete "$INSTDIR\loom-code.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
