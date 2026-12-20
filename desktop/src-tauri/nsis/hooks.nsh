; AirLoom NSIS installer/uninstaller hooks.
; This file is included by Tauri's installer.nsi before the product defines,
; so the product and binary names are written out literally here.

; Install: make sure AirLoom works immediately without a Windows Firewall
; prompt. Delete first so repairs and upgrades do not accumulate duplicate
; rules with the same name.
!macro NSIS_HOOK_POSTINSTALL
  nsExec::ExecToLog 'netsh.exe advfirewall firewall delete rule name="AirLoom"'
  Pop $0
  nsExec::ExecToLog 'netsh.exe advfirewall firewall add rule name="AirLoom" dir=in action=allow program="$INSTDIR\AirLoom.exe" profile=private,public enable=yes'
  Pop $0

  ; Tauri names shortcuts from productName (kept as AirLoom for install and
  ; update compatibility). Present the shortcut under the display name.
  ${If} ${FileExists} "$SMPROGRAMS\AirLoom.lnk"
    Delete "$SMPROGRAMS\轻络.lnk"
    Rename "$SMPROGRAMS\AirLoom.lnk" "$SMPROGRAMS\轻络.lnk"
  ${EndIf}
  ${If} ${FileExists} "$DESKTOP\AirLoom.lnk"
    Delete "$DESKTOP\轻络.lnk"
    Rename "$DESKTOP\AirLoom.lnk" "$DESKTOP\轻络.lnk"
  ${EndIf}
!macroend

; The finish-page checkbox writes its shortcut after POSTINSTALL for interactive
; installs, so route it through a wrapper that renames the freshly-made link.
Function CreateOrUpdateBrandedDesktopShortcut
  Call CreateOrUpdateDesktopShortcut
  ${If} ${FileExists} "$DESKTOP\AirLoom.lnk"
    Delete "$DESKTOP\轻络.lnk"
    Rename "$DESKTOP\AirLoom.lnk" "$DESKTOP\轻络.lnk"
  ${EndIf}
FunctionEnd

!macro NSIS_HOOK_PREFINISHPAGE
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateOrUpdateBrandedDesktopShortcut
!macroend

; Uninstall phase 1: stop AirLoom and the legacy binary before the template
; tries to delete their files.
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::ExecToLog 'taskkill.exe /F /IM AirLoom.exe'
  Pop $0
  nsExec::ExecToLog 'taskkill.exe /F /IM airloom-desktop.exe'
  Pop $0
  Sleep 500
!macroend

; Uninstall phase 2: remove firewall rules, per-user data/cache, legacy
; per-user install files and all registry integrations. A Tauri update
; (/UPDATE) reuses the uninstaller and must keep the user's data.
!macro NSIS_HOOK_POSTUNINSTALL
  nsExec::ExecToLog 'taskkill.exe /F /IM AirLoom.exe'
  Pop $0
  nsExec::ExecToLog 'taskkill.exe /F /IM airloom-desktop.exe'
  Pop $0

  ${If} $UpdateMode <> 1
    ; Remove the outward-facing shortcuts created under the display name.
    Delete "$DESKTOP\轻络.lnk"
    Delete "$SMPROGRAMS\轻络.lnk"

    ; Windows Firewall rule created by firewall.rs (rule name is exactly AirLoom).
    nsExec::ExecToLog 'netsh.exe advfirewall firewall delete rule name="AirLoom"'
    Pop $0

    ; Per-user config/pairing data, feeds/history, WebView2 cache and the old
    ; per-user install directory: only removed when the user explicitly checked
    ; the "Delete app data" box (or passed /DELETEAPPDATA).
    ${If} $DeleteAppDataCheckboxState = 1
      SetShellVarContext current
      RMDir /r "$APPDATA\AirLoom"
      RMDir /r "$APPDATA\app.airloom.desktop"
      RMDir /r "$LOCALAPPDATA\app.airloom.desktop"
      RMDir /r "$LOCALAPPDATA\AirLoom"
    ${EndIf}

    ; Startup entries (the template removes AirLoom; remove legacy aliases too).
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "AirLoom"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "airloom-desktop"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "app.airloom.desktop"

    ; Explorer context-menu entries registered by context_menu.rs.
    DeleteRegKey HKCU "Software\Classes\*\shell\AirLoomSend"
    DeleteRegKey HKCU "Software\Classes\SystemFileAssociations\image\shell\AirLoomCopyImage"

    ; Tauri installer/uninstaller bookkeeping and the legacy per-user uninstall
    ; entry. The per-machine entry for this installation is handled by Tauri.
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AirLoom"
    DeleteRegKey HKCU "Software\AirLoom\AirLoom"
    DeleteRegKey /ifempty HKCU "Software\AirLoom"
  ${EndIf}
!macroend
