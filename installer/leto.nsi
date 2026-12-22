; Leto's installer for Windows: one file that puts Leto in
; C:\Program Files\Leto with what a PC needs to be streamed without Apollo,
; and brings an installed Leto to its version. Made by `cargo xtask installer`.
;
;   leto-setup.exe            asks what to install
;   leto-setup.exe /S         asks nothing: everything the first time, and
;                             what was chosen then after that
;   leto-setup.exe /S /OPEN   the same, then opens Leto for the person
;                             signed in, with their ordinary rights
;
; It ends with 0 when it is done, 1 when the person gave up and 2 when it
; failed. A driver that Windows refuses is no failure: Leto works without
; it, and install.log, beside leto.exe, says why. Leto started from
; C:\Program Files\Leto may run it, from the folder "update" there, which is
; left alone: Leto is ended like any other there, and this installer not.
;
; What takes more than copying files, Leto does itself: see
; apps/leto/src/modes.rs.

Unicode true
; This file is UTF-8. On Windows makensis reads it otherwise unless told
; (-INPUTCHARSET UTF8), and every accent of the French texts comes out wrong.
!if "É" S!= "${U+00C9}"
  !error "leto.nsi is not read as UTF-8: give makensis -INPUTCHARSET UTF8"
!endif
ManifestDPIAware true
ManifestSupportedOS all
RequestExecutionLevel admin
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "Sections.nsh"
!include "WinVer.nsh"
!include "x64.nsh"

Name "Leto"
OutFile "leto-setup.exe"
; Where the service runs its program from: not to be chosen.
InstallDir "$PROGRAMFILES64\Leto"
BrandingText "Leto ${VERSION}"
AllowSkipFiles off
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=0 "ProductName" "Leto"
VIAddVersionKey /LANG=0 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=0 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=0 "FileDescription" "Leto's installer"
VIAddVersionKey /LANG=0 "LegalCopyright" "GPL-3.0"

!define SETTINGS "Software\Leto"
!define LISTED "Software\Microsoft\Windows\CurrentVersion\Uninstall\Leto"
!define SERVICE "SYSTEM\CurrentControlSet\Services\Leto"

; What leto.exe ends with when Windows has to start again.
!define RESTART 3

!define MUI_ICON "leto.ico"
!define MUI_UNICON "leto.ico"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "$(OpenLeto)"
!define MUI_FINISHPAGE_RUN_FUNCTION Open

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "French"
!insertmacro MUI_RESERVEFILE_LANGDLL

!macro Said NAME ENGLISH FRENCH
  LangString ${NAME} ${LANG_ENGLISH} "${ENGLISH}"
  LangString ${NAME} ${LANG_FRENCH} "${FRENCH}"
!macroend

!insertmacro Said OpenLeto "Open Leto" "Ouvrir Leto"
!insertmacro Said Both "Stream this PC, and watch others" "Diffuser ce PC, et en regarder d'autres"
!insertmacro Said Watch "Only watch other PCs" "Seulement regarder d'autres PC"
!insertmacro Said NameService "Stream this PC" "Diffuser ce PC"
!insertmacro Said NameScreens "Virtual screen (SudoVDA)" "Écran virtuel (SudoVDA)"
!insertmacro Said NameGamepads "Gamepads (ViGEmBus)" "Manettes (ViGEmBus)"
!insertmacro Said NameDesktop "Shortcut on the desktop" "Raccourci sur le bureau"
!insertmacro Said AboutLeto "The app, its command line and its web client." "L'application, sa ligne de commande et son client web."
!insertmacro Said AboutService "Leto's service: this PC can be reached as soon as Windows starts, before anyone signs in." "Le service Leto : ce PC est joignable dès que Windows démarre, avant toute ouverture de session."
!insertmacro Said AboutScreens "Makes a screen when this PC has none. Windows will trust the certificate this driver is signed with, which its author made." "Crée un écran quand ce PC n'en a pas. Windows fera confiance au certificat qui signe ce pilote, fait par son auteur."
!insertmacro Said AboutGamepads "Plugs the gamepads of your devices into this PC." "Branche les manettes de tes appareils sur ce PC."
!insertmacro Said AboutDesktop "Leto on the desktop of everyone on this PC." "Leto sur le bureau de tous les utilisateurs de ce PC."
!insertmacro Said NotThisPc "This installer is for Windows 10 or 11 on a 64-bit Intel or AMD PC. For Windows on Arm, take the arm64 archive on leto.re." "Cet installeur est fait pour Windows 10 ou 11 sur un PC Intel ou AMD 64 bits. Pour Windows sur Arm, prends l'archive arm64 sur leto.re."
!insertmacro Said OneAtATime "Leto's installer runs already." "L'installeur de Leto est déjà ouvert."
!insertmacro Said NotEnded "The Leto that runs could not be ended, so it was not replaced." "Le Leto en cours n'a pas pu être fermé : il n'a pas été remplacé."
!insertmacro Said NotCopied "Leto's files could not be written." "Les fichiers de Leto n'ont pas pu être écrits."
!insertmacro Said NoService "Leto is installed, but its service could not be set up. $INSTDIR\install.log says why." "Leto est installé, mais son service n'a pas pu être créé. La raison est dans $INSTDIR\install.log."
!insertmacro Said NoScreens "Leto is installed, but Windows did not take the driver of virtual screens. $INSTDIR\install.log says why." "Leto est installé, mais Windows a refusé le pilote d'écran virtuel. La raison est dans $INSTDIR\install.log."
!insertmacro Said NoGamepads "Leto is installed, but Windows did not take the driver of gamepads. $INSTDIR\install.log says why." "Leto est installé, mais Windows a refusé le pilote de manettes. La raison est dans $INSTDIR\install.log."
!insertmacro Said ServiceStays "Leto's service could not be taken away, so Leto stays. Start Windows again, then try once more." "Le service Leto n'a pas pu être retiré : Leto reste installé. Redémarre Windows, puis réessaie."
!insertmacro Said RemoveScreens "Take the virtual screen driver (SudoVDA) away too?$\n$\nAnswer No if Apollo is on this PC: it uses the same driver." "Retirer aussi le pilote d'écran virtuel (SudoVDA) ?$\n$\nRéponds Non si Apollo est sur ce PC : il utilise le même pilote."
!insertmacro Said RemoveKept "Delete the logs of Leto's service, and what it keeps of the devices paired with this PC?" "Supprimer les journaux du service Leto, et ce qu'il garde des appareils appairés avec ce PC ?"

InstType "$(Both)"
InstType "$(Watch)"

Var Log
Var Code
Var Words

; Writes a line in install.log and in the details.
!macro Note TEXT
  DetailPrint "${TEXT}"
  ${If} $Log != ""
    FileWriteUTF16LE $Log "${TEXT}$\r$\n"
  ${EndIf}
!macroend

; Has a program do something: $Code is what it ended with, and what it
; wrote is noted.
!macro Do WHAT COMMAND
  nsExec::ExecToStack '${COMMAND}'
  Pop $Code
  Pop $Words
  !insertmacro Note "${WHAT} ($Code) $Words"
!macroend

; Chooses SECTION, or not, as the value NAME of the settings says.
!macro AsBefore SECTION NAME
  ReadRegDWORD $0 HKLM "${SETTINGS}" "${NAME}"
  ${If} $0 = 1
    !insertmacro SelectSection ${SECTION}
  ${Else}
    !insertmacro UnselectSection ${SECTION}
  ${EndIf}
!macroend

; Keeps whether SECTION was chosen.
!macro Keep SECTION NAME
  ${If} ${SectionIsSelected} ${SECTION}
    WriteRegDWORD HKLM "${SETTINGS}" "${NAME}" 1
  ${Else}
    WriteRegDWORD HKLM "${SETTINGS}" "${NAME}" 0
  ${EndIf}
!macroend

Section "Leto" SecLeto
  SectionIn 1 2 RO
  ; The files are in use while Leto runs, and this copy ends whatever does.
  SetOutPath "$PLUGINSDIR\new"
  File "leto\leto.exe"
  !ifdef LIBRARIES
    File "leto\*.dll"
  !endif
  !insertmacro Do "Ending the Leto that runs" '"$PLUGINSDIR\new\leto.exe" --make-way'
  ${If} $Code != 0
    MessageBox MB_OK|MB_ICONSTOP "$(NotEnded)$\n$\n$Words" /SD IDOK
    Abort "$(NotEnded)"
  ${EndIf}

  ClearErrors
  RMDir /r "$INSTDIR\dist"
  ClearErrors
  SetOutPath "$INSTDIR"
  FileOpen $Log "$INSTDIR\install.log" w
  FileWriteWord $Log 0xFEFF
  !insertmacro Note "Leto ${VERSION}"
  ClearErrors
  File /r "leto\*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "$(NotCopied)" /SD IDOK
    Abort "$(NotCopied)"
  ${EndIf}

  SetShellVarContext all
  CreateShortCut "$SMPROGRAMS\Leto.lnk" "$INSTDIR\leto.exe"

  WriteRegStr HKLM "${LISTED}" "DisplayName" "Leto"
  WriteRegStr HKLM "${LISTED}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${LISTED}" "DisplayIcon" "$INSTDIR\leto.exe"
  WriteRegStr HKLM "${LISTED}" "Publisher" "Leto"
  WriteRegStr HKLM "${LISTED}" "URLInfoAbout" "https://leto.re"
  WriteRegStr HKLM "${LISTED}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${LISTED}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${LISTED}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${LISTED}" "NoModify" 1
  WriteRegDWORD HKLM "${LISTED}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKLM "${LISTED}" "EstimatedSize" $0
SectionEnd

Section "$(NameScreens)" SecScreens
  SectionIn 1
  SetOutPath "$PLUGINSDIR\sudovda"
  File "sudovda\*.*"
  !insertmacro Do "Virtual screen" '"$INSTDIR\leto.exe" --install-screen-driver "$PLUGINSDIR\sudovda"'
  ${If} $Code = ${RESTART}
    SetRebootFlag true
  ${ElseIf} $Code != 0
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(NoScreens)" /SD IDOK
  ${EndIf}
SectionEnd

Section "$(NameGamepads)" SecGamepads
  SectionIn 1
  ; 1.17 is the first that Leto and Apollo can talk to.
  ${DisableX64FSRedirection}
  ClearErrors
  GetDLLVersion "$SYSDIR\drivers\ViGEmBus.sys" $0 $1
  ${If} ${Errors}
    StrCpy $0 0
  ${EndIf}
  ${EnableX64FSRedirection}
  ${If} $0 U>= 0x00010011
    !insertmacro Note "Gamepads: the driver is on this PC already"
  ${Else}
    SetOutPath "$PLUGINSDIR"
    File "vigembus.exe"
    !insertmacro Do "Gamepads" '"$PLUGINSDIR\vigembus.exe" /exenoui /qn /norestart'
    ${If} $Code = 3010
    ${OrIf} $Code = 1641
      SetRebootFlag true
    ${ElseIf} $Code != 0
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(NoGamepads)" /SD IDOK
    ${EndIf}
  ${EndIf}
SectionEnd

; After the drivers, so that its host finds them.
Section "$(NameService)" SecService
  SectionIn 1
  ReadRegStr $0 HKLM "${SERVICE}" "ImagePath"
  ${If} $0 == ""
    !insertmacro Do "Service" '"$INSTDIR\leto.exe" --install-service --signed-in'
  ${Else}
    ; Whoever set it up keeps it.
    !insertmacro Do "Service" '"$INSTDIR\leto.exe" --install-service'
  ${EndIf}
  ${If} $Code != 0
    MessageBox MB_OK|MB_ICONSTOP "$(NoService)" /SD IDOK
    Abort "$(NoService)"
  ${EndIf}
SectionEnd

Section /o "$(NameDesktop)" SecDesktop
  SetShellVarContext all
  CreateShortCut "$DESKTOP\Leto.lnk" "$INSTDIR\leto.exe"
SectionEnd

; What is no longer wanted goes, and what is chosen is kept for the next
; version.
Section "-Last"
  ${IfNot} ${SectionIsSelected} ${SecService}
    ReadRegStr $0 HKLM "${SERVICE}" "ImagePath"
    ${If} $0 != ""
      !insertmacro Do "Service taken away" '"$INSTDIR\leto.exe" --uninstall-service --signed-in'
    ${EndIf}
  ${EndIf}
  ${IfNot} ${SectionIsSelected} ${SecDesktop}
    SetShellVarContext all
    Delete "$DESKTOP\Leto.lnk"
  ${EndIf}
  !insertmacro Keep ${SecScreens} "Screens"
  !insertmacro Keep ${SecGamepads} "Gamepads"
  !insertmacro Keep ${SecDesktop} "Desktop"

  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/OPEN" $1
  ${IfNot} ${Errors}
    Call Open
  ${EndIf}
  ClearErrors
  !insertmacro Note "Done"
  FileClose $Log
  StrCpy $Log ""
  SetErrorLevel 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecLeto} "$(AboutLeto)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecService} "$(AboutService)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecScreens} "$(AboutScreens)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecGamepads} "$(AboutGamepads)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(AboutDesktop)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; Opens the app as the person signed in, who has not the rights of this
; installer.
Function Open
  !insertmacro Do "Opening Leto" '"$INSTDIR\leto.exe" --open'
FunctionEnd

Function .onInit
  ${IfNot} ${IsNativeAMD64}
  ${OrIfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "$(NotThisPc)" /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
  System::Call 'kernel32::CreateMutexW(p 0, i 1, w "Global\leto-setup") p .r0 ?e'
  Pop $1
  ${If} $1 = 183 ; ERROR_ALREADY_EXISTS
    MessageBox MB_OK|MB_ICONSTOP "$(OneAtATime)" /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}

  SetRegView 64
  StrCpy $Log ""
  ${If} ${FileExists} "$INSTDIR\uninstall.exe"
    !insertmacro AsBefore ${SecScreens} "Screens"
    !insertmacro AsBefore ${SecGamepads} "Gamepads"
    !insertmacro AsBefore ${SecDesktop} "Desktop"
    ; The app sets its service up and takes it away too.
    ReadRegStr $0 HKLM "${SERVICE}" "ImagePath"
    ${If} $0 == ""
      !insertmacro UnselectSection ${SecService}
    ${Else}
      !insertmacro SelectSection ${SecService}
    ${EndIf}
    SetCurInstType ${NSIS_MAX_INST_TYPES}
  ${EndIf}
FunctionEnd

; The service was stopped to replace its files: what is there runs again.
Function .onInstFailed
  ReadRegStr $0 HKLM "${SERVICE}" "ImagePath"
  ${If} $0 != ""
    !insertmacro Do "Starting the service again" '"$SYSDIR\sc.exe" start Leto'
  ${EndIf}
  ${If} $Log != ""
    FileClose $Log
  ${EndIf}
FunctionEnd

Function un.onInit
  SetRegView 64
  SetShellVarContext all
  StrCpy $Log ""
FunctionEnd

Section "Uninstall"
  !insertmacro Do "Ending the Leto that runs" '"$INSTDIR\leto.exe" --make-way'
  ReadRegStr $0 HKLM "${SERVICE}" "ImagePath"
  ${If} $0 != ""
    !insertmacro Do "Service taken away" '"$INSTDIR\leto.exe" --uninstall-service --signed-in'
    ReadRegStr $0 HKLM "${SERVICE}" "ImagePath"
    ${If} $0 != ""
    ${AndIf} $Code != 0
      MessageBox MB_OK|MB_ICONSTOP "$(ServiceStays)$\n$\n$Words" /SD IDOK
      SetErrorLevel 2
      Abort "$(ServiceStays)"
    ${EndIf}
  ${EndIf}

  ReadRegDWORD $0 HKLM "${SETTINGS}" "Screens"
  ${If} $0 = 1
  ${AndIf} ${Cmd} `MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$(RemoveScreens)" /SD IDNO IDYES`
    !insertmacro Do "Virtual screen taken away" '"$INSTDIR\leto.exe" --uninstall-screen-driver'
    ${If} $Code = ${RESTART}
      SetRebootFlag true
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$APPDATA\Leto\*.*"
  ${AndIf} ${Cmd} `MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$(RemoveKept)" /SD IDNO IDYES`
    RMDir /r "$APPDATA\Leto"
  ${EndIf}

  Delete "$SMPROGRAMS\Leto.lnk"
  Delete "$DESKTOP\Leto.lnk"
  Delete "$INSTDIR\leto.exe"
  Delete "$INSTDIR\leto-cli.exe"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\install.log"
  RMDir /r "$INSTDIR\dist"
  ; Where Leto keeps the installers it fetches to update itself.
  RMDir /r "$INSTDIR\update"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKLM "${LISTED}"
  DeleteRegKey HKLM "${SETTINGS}"
SectionEnd
