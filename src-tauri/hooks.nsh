!macro NSIS_HOOK_POSTINSTALL
  ; пересоздаём ярлык, только если он уже есть на рабочем столе
  ${If} ${FileExists} "$DESKTOP\Ember.lnk"
    CreateShortcut "$DESKTOP\Ember.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ${EndIf}
  ; просим Windows перечитать значки
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
