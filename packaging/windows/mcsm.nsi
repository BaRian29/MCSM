; Installeur Windows de MCSM (NSIS 3, Unicode).
;
; Installation par utilisateur, sans droits administrateur, dans %LOCALAPPDATA%\Programs\MCSM :
; MCSM fait tourner les serveurs sous le compte de l'utilisateur, ses données vivent dans son
; profil (%APPDATA%\mcsm, %LOCALAPPDATA%\mcsm) et ne sont jamais supprimées par la désinstallation.
;
; Construction : packaging/windows/build.sh (ou makensis -DVERSION=x.y.z -DBINDIR=… mcsm.nsi).

; Installeur 64 bits (MCSM est un programme x64 uniquement).
Target amd64-unicode
SetCompressor /SOLID lzma
ManifestDPIAware true
RequestExecutionLevel user

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "StrFunc.nsh"
!include "WinMessages.nsh"
${StrStr}
${UnStrRep}

!ifndef VERSION
  !error "définir VERSION (ex. -DVERSION=0.9.9)"
!endif
!ifndef BINDIR
  !define BINDIR "../../target/x86_64-pc-windows-gnu/release"
!endif
!ifndef OUTFILE
  !define OUTFILE "MCSM-${VERSION}-setup.exe"
!endif

!define APP "MCSM"
!define REG_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\MCSM"
!define REG_RUN "Software\Microsoft\Windows\CurrentVersion\Run"
; Au-delà, NSIS (chaînes de 1024 caractères) tronquerait le PATH : on n'y touche pas.
!define PATH_LIMIT 1000

Name "${APP} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\MCSM"
InstallDirRegKey HKCU "Software\MCSM" "InstallDir"
BrandingText "${APP} ${VERSION} — Minecraft & Hytale Server Manager"

!define MUI_ICON "../../crates/mcsm/windows/mcsm.ico"
!define MUI_UNICON "../../crates/mcsm/windows/mcsm.ico"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC
!define MUI_FINISHPAGE_RUN "$INSTDIR\mcsm-gui.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Lancer MCSM"
!define MUI_FINISHPAGE_SHOWREADME "$INSTDIR\LISEZMOI.txt"
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Afficher le guide de démarrage (Java, pare-feu, Claude)"
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "../../LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "French"

VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=${LANG_FRENCH} "ProductName" "${APP}"
VIAddVersionKey /LANG=${LANG_FRENCH} "FileDescription" "Installeur de MCSM"
VIAddVersionKey /LANG=${LANG_FRENCH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_FRENCH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_FRENCH} "LegalCopyright" "Licence MIT"

; ------------------------------------------------------------------ MCSM déjà ouvert ?

; Un exécutable en cours d'utilisation ne s'ouvre pas en écriture : on demande de quitter
; MCSM (icône de notification → Quitter), qui arrête proprement les serveurs.
!macro WAIT_UNTIL_CLOSED FILE
  ${If} ${FileExists} "${FILE}"
    ${Do}
      ClearErrors
      FileOpen $0 "${FILE}" a
      ${IfNot} ${Errors}
        FileClose $0
        ${Break}
      ${EndIf}
      ; « Réessayer » saute l'abandon et refait le test.
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
        "MCSM est en cours d'exécution.$\r$\n$\r$\nQuitte-le (icône de la zone de notification → Quitter, \
        ce qui arrête proprement les serveurs), puis clique sur Réessayer." \
        /SD IDCANCEL IDRETRY +2
      Abort
    ${Loop}
  ${EndIf}
!macroend

; ------------------------------------------------------------------ sections

Section "MCSM (requis)" SecCore
  SectionIn RO
  !insertmacro WAIT_UNTIL_CLOSED "$INSTDIR\mcsm.exe"
  !insertmacro WAIT_UNTIL_CLOSED "$INSTDIR\mcsm-gui.exe"
  SetOutPath "$INSTDIR"
  File "${BINDIR}/mcsm.exe"
  File "${BINDIR}/mcsm-gui.exe"
  File "/oname=LICENCE.txt" "../../LICENSE"
  File "LISEZMOI.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\MCSM.lnk" "$INSTDIR\mcsm-gui.exe" "" "$INSTDIR\mcsm-gui.exe" 0 \
    SW_SHOWNORMAL "" "Minecraft & Hytale Server Manager"

  WriteRegStr HKCU "Software\MCSM" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayName" "MCSM — Minecraft & Hytale Server Manager"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${REG_UNINSTALL}" "Publisher" "MCSM"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayIcon" "$INSTDIR\mcsm-gui.exe"
  WriteRegStr HKCU "${REG_UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${REG_UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${REG_UNINSTALL}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "EstimatedSize" $0
SectionEnd

Section "Raccourci sur le bureau" SecDesktop
  CreateShortcut "$DESKTOP\MCSM.lnk" "$INSTDIR\mcsm-gui.exe" "" "$INSTDIR\mcsm-gui.exe" 0
SectionEnd

Section /o "Démarrer avec Windows (dans la zone de notification)" SecAutostart
  WriteRegStr HKCU "${REG_RUN}" "MCSM" '"$INSTDIR\mcsm-gui.exe" --tray'
SectionEnd

Section /o "Commande « mcsm » dans le terminal (PATH)" SecPath
  ReadRegStr $0 HKCU "Environment" "Path"
  StrLen $1 $0
  ${If} $1 > ${PATH_LIMIT}
    DetailPrint "PATH trop long : non modifié (ajoute $INSTDIR à la main si besoin)."
  ${Else}
    ${StrStr} $2 "$0;" "$INSTDIR;"
    ${If} $2 == ""
      ${If} $0 == ""
        StrCpy $0 "$INSTDIR"
      ${Else}
        StrCpy $0 "$0;$INSTDIR"
      ${EndIf}
      WriteRegExpandStr HKCU "Environment" "Path" "$0"
      WriteRegDWORD HKCU "Software\MCSM" "AddedToPath" 1
      SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=2000
    ${EndIf}
  ${EndIf}
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} \
    "MCSM (interface, ligne de commande, serveur MCP pour Claude Code) et le menu Démarrer."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Icône MCSM sur le bureau."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} \
    "MCSM démarre à l'ouverture de la session, réduit dans la zone de notification : l'accès \
    distant et Claude restent disponibles."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecPath} \
    "Permet de taper « mcsm list », « mcsm register-claude --safe »… dans un terminal."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ------------------------------------------------------------------ désinstallation

Section "Uninstall"
  !insertmacro WAIT_UNTIL_CLOSED "$INSTDIR\mcsm.exe"
  Delete "$INSTDIR\mcsm.exe"
  Delete "$INSTDIR\mcsm-gui.exe"
  Delete "$INSTDIR\LICENCE.txt"
  Delete "$INSTDIR\LISEZMOI.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\MCSM.lnk"
  Delete "$DESKTOP\MCSM.lnk"
  DeleteRegValue HKCU "${REG_RUN}" "MCSM"

  ReadRegDWORD $0 HKCU "Software\MCSM" "AddedToPath"
  ${If} $0 == 1
    ReadRegStr $1 HKCU "Environment" "Path"
    StrLen $2 $1
    ${If} $2 <= ${PATH_LIMIT}
      ${UnStrRep} $1 "$1" ";$INSTDIR" ""
      ${UnStrRep} $1 "$1" "$INSTDIR;" ""
      ${If} $1 == "$INSTDIR"
        StrCpy $1 ""
      ${EndIf}
      WriteRegExpandStr HKCU "Environment" "Path" "$1"
      SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=2000
    ${EndIf}
  ${EndIf}

  DeleteRegKey HKCU "${REG_UNINSTALL}"
  DeleteRegKey HKCU "Software\MCSM"

  MessageBox MB_OK|MB_ICONINFORMATION \
    "MCSM est désinstallé.$\r$\n$\r$\nTes serveurs, mondes, sauvegardes et réglages sont conservés :$\r$\n\
    $LOCALAPPDATA\mcsm$\r$\n$APPDATA\mcsm$\r$\n$\r$\nSupprime ces dossiers toi-même si tu n'en as plus besoin." \
    /SD IDOK
SectionEnd
