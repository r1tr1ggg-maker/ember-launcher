!macro NSIS_HOOK_POSTINSTALL
  ; старый ярлык Ember заменяется на Mira
  ${If} ${FileExists} "$DESKTOP\Ember.lnk"
    Delete "$DESKTOP\Ember.lnk"
    CreateShortcut "$DESKTOP\Mira.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ${ElseIf} ${FileExists} "$DESKTOP\Mira.lnk"
    CreateShortcut "$DESKTOP\Mira.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ${EndIf}
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
