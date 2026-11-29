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
