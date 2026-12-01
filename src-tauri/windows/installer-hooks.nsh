; PadLend 安装/升级前的清理钩子。
;
; 2.5.1 及更早版本退出时不会 kill 自己拉起的 adb server，adb.exe 会一直
; 驻留并占用安装目录下的 vendor\adb\platform-tools 文件；NSIS 复制新文件
; 时就会失败。这里只杀 $INSTDIR 下的 adb 进程，不动 Android SDK 的 adb。
;
; $$_ 是 NSIS 对 PowerShell 里 $_ 的转义，$' 是字符串里的单引号。
!macro NSIS_HOOK_PREINSTALL
  nsExec::ExecToLog 'powershell -NoProfile -NonInteractive -Command "Get-Process adb -ErrorAction SilentlyContinue | Where-Object { $$_.Path -like $'$INSTDIR*$' } | Stop-Process -Force"'
!macroend

; 卸载时同样先收掉安装目录里的 adb，否则 uninstall.exe 删不掉被占用的
; vendor\adb\platform-tools\adb.exe，$INSTDIR 会整块留下来。
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::ExecToLog 'powershell -NoProfile -NonInteractive -Command "Get-Process adb -ErrorAction SilentlyContinue | Where-Object { $$_.Path -like $'$INSTDIR*$' } | Stop-Process -Force"'
!macroend

; 2.5.4：勾选"删除应用数据"时必须真的清干净。
;
; Tauri 模板只删 ${BUNDLEID} 目录（com.padlend.desktop，WebView2 的缓存），
; 而 PadLend 自己的数据在别处，重装后会把这些原样读回来：
;   %APPDATA%\PadLend        config.yaml、devices.json、
;                             pointer_speed_state.json、logs\
;   %LOCALAPPDATA%\PadLend   安装目录（currentUser 模式的 $INSTDIR）
;                             + service.log / shell.log / *.bak-*
; $INSTDIR 被用户改到别的位置时也一并清掉（先排除盘符根目录，别误删 C:\）。
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RmDir /r /REBOOTOK "$APPDATA\PadLend"
    RmDir /r /REBOOTOK "$LOCALAPPDATA\PadLend"
    ${If} "$INSTDIR" != "$LOCALAPPDATA\PadLend"
      StrLen $0 "$INSTDIR"
      ${If} $0 >= 4
        RmDir /r /REBOOTOK "$INSTDIR"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend
