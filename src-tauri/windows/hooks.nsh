; Pgame Launcher: extra cleanup on uninstall (NSIS hooks for Tauri).
; Never deletes anything in a game library and never %LOCALAPPDATA%\PgameLauncher\tools (MTool).
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ; Autostart value of tauri-plugin-autostart (name = product name).
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Pgame Launcher"
    ${If} $DeleteAppDataCheckboxState = 1
      SetShellVarContext current
      ; Own settings folder and the portable data folder next to the exe.
      RMDir /r "$APPDATA\PgameLauncher"
      RMDir /r "$INSTDIR\data"
    ${EndIf}
  ${EndIf}
!macroend
