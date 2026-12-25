; Désinstallation, pas mise à jour : les options de lancement Steam redeviennent celles d'origine. Si elles restent,
; le lanceur reste aussi, dans son propre dossier : les jeux démarrent sans SaveSync.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    Push $0
    savesync_options:
    ClearErrors
    StrCpy $0 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" launch-options --remove-all' $0
    ; Réinstallation à la main : le désinstalleur tourne sur place et l'app revient aussitôt, il n'y a rien à demander.
    ${If} $EXEDIR != $INSTDIR
      ${If} $0 = 2
      ${AndIf} $PassiveMode <> 1
        StrCpy $0 "Steam is open: SaveSync cannot restore your games' original launch options.$\r$\n$\r$\nQuit Steam (Steam menu, then Exit), then click Retry. If you click Ignore, SaveSync is uninstalled anyway and your games will still start normally."
        ${If} $LANGUAGE = 1036
          StrCpy $0 "Steam est ouvert : SaveSync ne peut pas remettre les options de lancement d'origine de vos jeux.$\r$\n$\r$\nQuittez Steam (menu Steam, puis Quitter), puis cliquez sur Réessayer. Si vous cliquez sur Ignorer, SaveSync est désinstallé quand même et vos jeux démarreront normalement."
        ${EndIf}
        MessageBox MB_ABORTRETRYIGNORE|MB_ICONINFORMATION|MB_DEFBUTTON2 "$0" /SD IDIGNORE IDRETRY savesync_options IDIGNORE savesync_anyway
        Abort
      ${ElseIf} $0 = 3
        ; Rien n'est encore supprimé : mieux vaut garder l'app que des jeux qui ne démarrent plus.
        ${If} $PassiveMode <> 1
          StrCpy $0 "Some of your games have a SaveSync launch option that you pasted yourself. Without SaveSync, they would no longer start.$\r$\n$\r$\nQuit Steam (Steam menu, then Exit), then click Retry: SaveSync will remove it. If you click Cancel, nothing is uninstalled."
          ${If} $LANGUAGE = 1036
            StrCpy $0 "Certains de vos jeux ont une option de lancement SaveSync que vous avez collée vous-même. Sans SaveSync, ils ne démarreraient plus.$\r$\n$\r$\nQuittez Steam (menu Steam, puis Quitter), puis cliquez sur Réessayer : SaveSync la retirera. Si vous cliquez sur Annuler, rien n'est désinstallé."
          ${EndIf}
          MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$0" /SD IDCANCEL IDRETRY savesync_options
        ${EndIf}
        Abort
      ${ElseIf} $0 = 4
        ${If} $PassiveMode <> 1
          StrCpy $0 "SaveSync could not remove the launch option you pasted into some of your games. Without SaveSync, these games will no longer start.$\r$\n$\r$\nClick No, remove this option in Steam (game Properties, Launch Options), then uninstall again.$\r$\n$\r$\nUninstall anyway?"
          ${If} $LANGUAGE = 1036
            StrCpy $0 "SaveSync n'a pas pu retirer l'option de lancement que vous avez collée dans certains de vos jeux. Sans SaveSync, ces jeux ne démarreront plus.$\r$\n$\r$\nCliquez sur Non, retirez cette option dans Steam (Propriétés du jeu, Options de lancement), puis relancez la désinstallation.$\r$\n$\r$\nDésinstaller quand même ?"
          ${EndIf}
          MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "$0" /SD IDNO IDYES savesync_anyway
        ${EndIf}
        Abort
      ${EndIf}
    ${EndIf}
    savesync_anyway:
    ClearErrors
    Pop $0
  ${EndIf}
!macroend
