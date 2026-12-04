; Volt's hooks into Tauri's NSIS installer (bundle.windows.nsis.installerHooks).
;
; Upgrading from Volt 0.3 (Electron): 0.3 installed per user into its own folder (usually
; %LOCALAPPDATA%\Programs\Volt) under electron-builder's uninstall key for app.volt.downloadmanager.
; Before installing, remove that copy with its own uninstaller, silently. It keeps the user's data
; (%APPDATA%\Volt Download Manager), which this build reads as it is.
;
; 0.3's browser extension was loaded unpacked from <0.3 folder>\resources\app.asar.unpacked\extension,
; and Chrome remembers that path. So the extension stays there, refreshed from this build's own copy
; on every install and update, and legacy-extension.txt in the install folder names that 0.3 folder
; (Volt's "Open extension folder" opens it). Uninstalling Volt removes it.
;
; 0.3's updater starts the new installer with `--updated /S --force-run`: with --force-run, start
; Volt once it is installed, as 0.3's own installer did.

!define VOLT_LEGACY_KEY "Software\fd1e4d3d-5ac7-53a9-a163-cb45ccc60497"
!define VOLT_LEGACY_EXT "resources\app.asar.unpacked\extension"

Var VoltLegacyDir

!macro NSIS_HOOK_PREINSTALL
  StrCpy $VoltLegacyDir ""
  ReadRegStr $R0 HKCU "${VOLT_LEGACY_KEY}" "InstallLocation"
  ${If} $R0 != ""
  ${AndIf} $R0 != $INSTDIR
  ${AndIf} ${FileExists} "$R0\Uninstall Volt.exe"
    DetailPrint "Removing Volt 0.3 from $R0"
    ; _?= runs the uninstaller in place, so ExecWait waits for it
    ExecWait '"$R0\Uninstall Volt.exe" /currentuser /S _?=$R0' $R1
    Delete "$R0\Uninstall Volt.exe"
    StrCpy $VoltLegacyDir $R0
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $VoltLegacyDir == ""
    ; a later install or update: the 0.3 folder this copy keeps, if any
    ClearErrors
    FileOpen $R0 "$INSTDIR\legacy-extension.txt" r
    ${IfNot} ${Errors}
      FileRead $R0 $VoltLegacyDir
      FileClose $R0
    ${EndIf}
  ${EndIf}
  ${If} $VoltLegacyDir != ""
    CreateDirectory "$VoltLegacyDir\${VOLT_LEGACY_EXT}"
    CopyFiles /SILENT "$INSTDIR\extension\*.*" "$VoltLegacyDir\${VOLT_LEGACY_EXT}"
    FileOpen $R0 "$INSTDIR\legacy-extension.txt" w
    FileWrite $R0 $VoltLegacyDir
    FileClose $R0
  ${EndIf}

  ${If} ${Silent}
    ClearErrors
    ${GetOptions} $CMDLINE "--force-run" $R0
    ${IfNot} ${Errors}
      nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ClearErrors
    FileOpen $R0 "$INSTDIR\legacy-extension.txt" r
    ${IfNot} ${Errors}
      FileRead $R0 $R1
      FileClose $R0
      ${If} $R1 != ""
        RMDir /r "$R1\${VOLT_LEGACY_EXT}"
        ; and the folders above it, once empty
        RMDir "$R1\resources\app.asar.unpacked"
        RMDir "$R1\resources"
        RMDir "$R1"
      ${EndIf}
      Delete "$INSTDIR\legacy-extension.txt"
    ${EndIf}
  ${EndIf}
!macroend
