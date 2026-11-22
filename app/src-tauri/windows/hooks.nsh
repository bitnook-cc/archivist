; NSIS installer hooks (bundle.windows.nsis.installerHooks in tauri.conf.json).
;
; Search indexes (docs/indexing.md §4.6) are rebuildable and can be large, so a real
; uninstall always removes them: %LOCALAPPDATA%\Archivist\indexes and the per-computer
; switch file next to it, indexing.json. "Delete the application data" also removes the
; rest of Archivist's own folders (Tauri's template removes only the bundle id folders):
; %APPDATA%\Archivist (recent libraries, look-up approvals) and %LOCALAPPDATA%\Archivist
; (this installation's machine id). Libraries themselves are never touched.
;
; Nothing here runs during an update: the updater runs the old uninstaller with /UPDATE,
; which sets Tauri's $UpdateMode to 1.

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    SetShellVarContext current
    RmDir /r "$LOCALAPPDATA\Archivist\indexes"
    Delete "$LOCALAPPDATA\Archivist\indexing.json"
    ${If} $DeleteAppDataCheckboxState = 1
      RmDir /r "$APPDATA\Archivist"
      RmDir /r "$LOCALAPPDATA\Archivist"
    ${Else}
      ; Only when nothing else is left in it (the machine id normally is).
      RmDir "$LOCALAPPDATA\Archivist"
    ${EndIf}
  ${EndIf}
!macroend
