# 故障排查

> **版本提示**：本文基于 2.8.7（Rust 引擎 + Tauri 2 外壳）核对。
>
> 本文只保留**用户可执行**的排障步骤；开发期的根因、代码位置与回归测试见
> [PITFALLS.md](PITFALLS.md)。

## 0. 先拿到日志

| 内容 | 位置 |
|---|---|
| 引擎日志（Rust sidecar） | `%LOCALAPPDATA%\PadLend\service.log`（引擎 stderr，每次启动重建） |
| 外壳日志 | `%LOCALAPPDATA%\PadLend\shell.log`（外壳启动/退出/panic；超过 1 MiB 时下次启动轮转为 `shell.log.1`） |
| 配置 | `%APPDATA%\PadLend\config.yaml` |
| 设备记录 | `%APPDATA%\PadLend\devices.json` |
| 退出标记 | `%APPDATA%\PadLend\exit.clean` |

`%APPDATA%` 不可写时会回退到 `%LOCALAPPDATA%\PadLend` 或程序目录下的 `.padlend\`；设置了 `PADLEND_HOME` 时以它为准。
注意：`%APPDATA%\PadLend\logs\` 是 1.x（Python）与设计文档里的日志目录，2.x 引擎与外壳都不往里写；
`padlend.log`、`crash-*.log`、`faulthandler-*.log` 是 Python 版才有的文件。

获取方式：

- 托盘菜单 →「打开日志目录…」；
- 托盘菜单 →「复制诊断信息」：复制一份不跑 adb 的静态摘要（版本、系统、jar/配置状态）；设备/UHID 详情请用下一项的完整诊断；
- 顶栏右侧菜单（⋯）→「运行诊断…」→ 采集完成后点「导出 zip…」：诊断包只含 `diagnostics.txt`（adb 设备、dumpsys input、pointer_speed、UHID 状态的脱敏正文）和说明文件 `README.txt`；**不含日志**，需要日志时按上表另取。

**诊断包默认脱敏**：设备序列号、IP、MAC、Windows 用户名和用户目录会被替换为占位符（`<serial>` 等）。提交 issue 前仍建议打开 `diagnostics.txt` 扫一眼。

所有错误码以 `E1xx`/`E2xx`/`E3xx`/`E9xx` 开头，见下表与日志中的 `code=` 字段。

## 1. 安装与启动

### Windows SmartScreen 提示“未知发布者” / 无法运行

当前发布未做代码签名（除非发布者用证书构建），Windows 会拦未知发布者的 exe：

1. 点“更多信息”，再点“仍要运行”；
2. 确认下载完整：用 `Get-FileHash .\PadLend-<版本>-win64.zip -Algorithm SHA256` 与 Release 附带的 `SHA256SUMS.txt` 比对；
3. 若被杀软隔离，核对哈希后加白名单，或按 README 从源码构建；
4. 不要只把 `PadLend.exe` 从 zip 里单独拖出来——它依赖同目录的 `padlend-core.exe` 与 `vendor\`，缺了会启动即报错。

### 双击没反应 / 启动后立即退出

- 先看 `%LOCALAPPDATA%\PadLend\shell.log` 末尾；窗口版没有控制台，错误只进日志。
- 确认整个 `PadLend\` 目录完整：`PadLend.exe`、`padlend-core.exe` 与 `vendor\` 必须在同一目录。
- 引擎（`padlend-core.exe`）启动失败时程序会弹「PadLend 无法启动」错误框，写明缺失项与日志路径，然后正常退出（不再静默消失）；同一原因也会写进 `shell.log`。

### 提示找不到或校验失败 scrcpy-server jar

- 报错形如“服务端 jar 完整性校验失败：… 与 vendor/SHA256SUMS 不一致”；
- 程序在**推送 jar 到平板前**按 `vendor/SHA256SUMS` 校验，不匹配立即停止（E103），不会带病启动；
- 处理：重新解压发布包；源码运行则确认 `vendor/scrcpy-server-v5.0.1.jar` 存在且哈希匹配；
- 若手动替换过 jar，同步更新 `vendor/SHA256SUMS` 中的对应行；缺失条目只会告警并跳过校验。

### 托盘图标不显示

当前外壳注册托盘失败时只会在 `%LOCALAPPDATA%\PadLend\shell.log` 记一条 `托盘注册失败：…`，然后继续启动主窗口，不会退化成另一种最小化模式。

- 先确认程序仍在运行、任务栏/主窗口正常；Windows 11 可能把图标收进任务栏右下角「^」溢出区，拖出来即可常驻；
- 若 `shell.log` 里是拒绝访问（如 `os error 5` / `ERROR_ACCESS_DENIED`），检查安装目录是否被解压到受限位置或进程以低完整性运行，把整个程序目录重新解压到 `%LOCALAPPDATA%\Programs\` 等普通目录后再试；
- 即使没有托盘图标，主窗口仍可通过任务栏恢复，热键与诊断不受影响；退出可用窗口关闭或任务管理器。

## 2. 连接

### E100 `ADB_NOT_FOUND` — 找不到 adb

- 安装 [Android platform-tools](https://developer.android.com/tools/releases/platform-tools)，把目录加入 PATH；
- 或设置环境变量 `PADLEND_ADB=C:\path\to\adb.exe`；
- 或放到 `vendor\adb\platform-tools\adb.exe`（发布包已内置 37.0.1）；
- 验证：`adb version`。

### E101 `DEVICE_OFFLINE` — 设备未授权/离线

```bash
adb devices -l
adb kill-server && adb start-server
```

- 平板端点“允许 USB 调试”，勾选“始终允许这台计算机”；
- 确认 开发者选项 → 调试 → “USB 调试”已打开；
- 换数据线/换 USB 口（必须是数据线，不是充电线）；
- 无线 adb：确认与 PC 同一网段，见下节。

#### 日志一直重复「TCP 端口不可达」（E101）

1.5.0 起引擎会自己重找地址：未连接、`device.auto_connect` 为真、且当前地址是 `host:port` 时，
每 10 秒静默查一次局域网（mDNS + ARP，约 1.2 秒），找到新端口就写回 `devices.json` 并更新配置，
日志出现 `平板换了地址：旧 → 新（已自动更新）`，下一轮重连直接用新地址。

连续 3 次找不到只会记一条 `连不上平板：… 无响应，局域网里也没有它的 mDNS 广播…`。看到它就说明
平板此刻确实不在网上，按顺序排查：

```bash
adb devices -l        # USB：必须有一行 ... device
adb mdns services     # 无线：应能看到 _adb-tls-connect._tcp
```

- 平板是否被别处占着（另一台电脑连着，或平板开着「USB 网络共享」）；
- 无线调试是否还开着——Android 每次重开无线调试都会换端口，重启平板后尤其常见；
- 用虚拟局域网（EasyTier / ZeroTier / Tailscale）时，看虚拟网自己的节点表，例如
  `easytier-cli peer` 里要能看到平板的虚拟 IP；mDNS 组播不过虚拟网，定位找不到属于正常。
- 平板重启后如果要重新配对，先在平板上「使用配对码配对设备」，再在 PadLend 里填新的 `IP:端口`。

#### 一直显示「连接中」，整页按钮都没反应

1.6.0 起每个 RPC 请求独立线程执行，界面不会再被连接请求堵住；连接中「连接此设备」会变成
「取消连接」，随时可以中止。仍然卡住时按顺序看：

- 服务日志（`%LOCALAPPDATA%\PadLend\service.log`）里搜 `仍在连接`：每 8 秒一条，
  说明会话还在等设备出现或握手；看到 `连接已取消` 说明取消生效了。
- 搜 `启动阶段`：1.6.0 会记录「选设备 / 推 jar / 启服务端 / 握手 / UHID」每段耗时，
  卡在哪一段一目了然（例如握手段 8 秒说明音频通道起不来，已自动回退为仅控制通道）。
- 搜 `不支持音频回采`：Android 11（API 30）以下没有系统音频回采，开启「转发平板声音」
  会自动降级成只开控制通道，连不上与这个选项无关。
- 连接总超时 30 秒，超时提示会说明是「USB 调试未授权」还是「adb 看不到设备」。

#### 同一台平板在列表里出现两行（换了无线端口）

1.3.0 起按硬件序列号认设备，1.6.0 起还会自动合并：扫描到新端口时，同主机、已下线、
型号兼容的旧记录会被就地改成新地址（旧端口留作别名），历史遗留的重复条目在启动读
`devices.json` 时自动合并并提示一次。若仍看到两行：

1. 确认两行的型号串是否相同（`CGA W00` 与 `CGA-W00` 都是同一台，合并时会忽略空格/连字符）；
2. 点「刷新设备」让两条记录都拿到最新的在线状态；
3. 只剩旧记录时点「从列表移除」删掉记忆记录；如果这条记录此刻在线，PadLend 会先断开它的连接（无线设备还会断开 adb 链路），再删除记录，然后点「刷新设备」。

#### 无线调试已开，但 PadLend 设备列表为空

```bash
adb devices -l
adb mdns services
```

若出现形如 `adb-xxxx (2)._adb-tls-connect._tcp device ...` 的行，说明 Android 的 mDNS 服务重名，ADB 给 serial 加了 ` (2)` 后缀；0.2.4 起已能正确解析。

PadLend 1.3.0 起把设备记在 `devices.json`：一台平板一行，身份优先用硬件序列号，不用会变的 `IP:端口`。同一台平板换 IP、换端口或重启无线调试后，会先试记录里的历史端点（无线地址先做 0.6 秒 TCP 预检），再按 mDNS 广播里的硬件序列号、最后按保存的 MAC 和 ARP 找新地址。仍为空时按顺序试：

1. 平板“无线调试”关掉再打开，等 3–5 秒后点 PadLend 的“刷新设备”；
2. `adb kill-server && adb start-server`（PadLend 与命令行共用同一个 adb server）；
3. `adb mdns check` 若提示 `mdns daemon unavailable` 不影响 PadLend（它会自己做 mDNS 查询），但 Windows 防火墙仍需允许 UDP 5353，否则收不到平板广播；
4. 跨网、VPN 或 mDNS 被路由器屏蔽时，直接在“添加设备”里填平板地址：IP、主机名或 `[IPv6]:端口` 都可以，只要电脑能访问调试端口；mDNS 自动发现通常只在同一局域网有效；
5. 无线调试每次重启端口会变。mDNS 不通时 PadLend 无法自己知道新端口，可点“添加设备”填新地址，或用 USB 连上后执行 `adb tcpip 5555`；1.6.0 起同一主机上的新端口会合并进原记录，不会因此多出一台设备；
6. 不要手工编辑 `devices.json`；需要移除记忆记录时用设备页的“从列表移除”。

### E102 `UHID_UNAVAILABLE` — UHID 不可写

```bash
adb shell id | tr ',' '\n' | grep uhid
adb shell 'exec 3<>/dev/uhid && echo OPEN_OK'
```

- 输出 `OPEN_OK` 才可用；
- 权限不足时尝试 `adb root`（仅 userdebug 设备可用）；量产机通常不可行；
- UHID 是硬条件：不可写时 PadLend **无法创建虚拟鼠标/键盘**，平板不显示系统光标，键鼠输入不能接管；需要换支持 UHID 的机型/ROM，或在 userdebug 设备上 `adb root` 后再试；
- 部分厂商系统（MIUI/HyperOS 等）限制后台 UHID，需在开发者选项里放开“USB 调试（安全设置）”。

### E103 `SERVER_START_FAILED` — scrcpy server 启动失败

```bash
adb shell "CLASSPATH=/data/local/tmp/scrcpy-server-manual.jar app_process / com.genymobile.scrcpy.Server 5.0.1 tunnel_forward=true video=false audio=false control=true cleanup=true raw_stream=true send_dummy_byte=true max_size=4096"
```

- 先排除 jar 缺失/哈希不符（见第 1 节）；
- 会话固定使用 `device.server_port`（默认 1234），不会自动换端口；被占用时请手动改成 1024–65535 之间的空闲端口并重连；
- 看 `adb logcat -s scrcpy`。

### E104 `FORWARD_FAILED` — adb forward 失败

```bash
adb forward --remove tcp:1234
adb forward tcp:1234 localabstract:scrcpy
```

### E105 `HANDSHAKE_FAILED` — 握手失败

- 正常应读到 **1 字节** `00`（scrcpy 5.0.1 `DesktopConnection` 实测）；
- 手动执行 server 报 `Address already in use`，是旧 server 残留占用 `localabstract:scrcpy`（见第 4 节）；
- logcat 出现 `ClassNotFoundException: com.genymobile.scrcpy.Server`，说明 jar 的 `classes.dex` 被压缩，Android 17 的 app_process 加载失败；jar 需以 stored（不压缩）方式重打包，方法与理由见仓库根 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) 的重打包声明（原 `tools/repack_server_jar.py` 已随 1.7.0 移除）；
- `cleanup=true` 时 server 启动即由 CleanUp 删除 CLASSPATH 首项 jar，重连前会重新 push，属预期行为；
- 确认 scrcpy-server 版本与 `SCRCPY_VERSION` 一致（5.0.1）。

### E106 `SOCKET_BROKEN` — 控制通道断开

- 程序会自动按 1/2/4/8/16s 重连 5 次，期间状态为 FAULT、输入全部交还系统；
- 检查 USB 线/无线信号；无线 adb 可降低 `motion.report_hz`；
- 连续失败后重启平板 adb：`adb reconnect`。

### 勾选「转发平板声音」后没有声音

- 这个开关默认关闭；打开后必须**重新连接平板**，已经启动的 scrcpy 服务端不会热切换。
- 需要 Android 11 及以上。低版本或服务端启动音频失败时，PadLend 会自动退回只有键鼠的
  控制通道；日志里会出现「音频通道不可用，回退为仅控制通道」，此时不是 Windows 声卡问题。
- 音频只在 PadLend 运行、且当前这台平板连接成功时转发。检查 Windows 音量合成器里
  PadLend 没有被静音，系统默认输出设备不是已拔掉的 HDMI/蓝牙。
- 转发的是平板**全部系统声音**（通知、通话也会进来）；受 DRM 保护的视频可能只有画面没有声音。
- 保存设置后**断开再重连**就够，不需要重启 PadLend；如果重连还是无声，确认引擎版本——早于本修复的 Rust 引擎把配置当构造期快照，改了开关也必须重启进程。
- 仍无声时，把 `%LOCALAPPDATA%\PadLend\` 下的 `service.log`、`shell.log` 和 Windows 的输出设备型号一起提供；
  当前版本没有在无声卡环境做真机试听，需要按实际设备排查。

## 3. 鼠标/指针

### 平板没有出现系统指针

```bash
adb shell dumpsys input | grep -B1 -A3 "Classes: CURSOR"
```

- 应能看到 `PadLend Mouse`；看不到说明 UHID_CREATE 没成功（看 E102）；
- 平板设置里确认“显示触摸/指针位置”未被关闭；
- UHID 不可写时 PadLend 无法创建虚拟鼠标/键盘，平板不会出现系统指针、键鼠也无法接管；这是硬故障，不是降级模式，按 E102 检查 `/dev/uhid` 权限。

### 指针漂移/位置不准

- 用应用内「设置 → 指针校准」重新测定 px/count，结果按提示填进「指针比例」（`motion.px_per_count`）；
- 调小 `motion.gain`（每次 0.02）；
- 检查 `pointer_speed` 是否被系统重置：`adb shell settings get system pointer_speed`（接管期间应为 `0`）；
- 托盘菜单 →「重连」会请求重新同步指针（内部 `resync_pointer`），把估计器拉回中心附近。

### 每次进入位置都偏

- 在「布局」页确认平板位置后点「保存布局」；只拖动不保存不会改变实际摆位。
- 检查 `placement` 的边/offset 是否与实际吸附段一致；
- 混合 DPI 屏：确认进程为 Per-Monitor V2（程序已设置），否则几何会按逻辑像素计算。

### 平板旋转后布局没有切换

- 1.0.3 起，布局按“设备身份 + 横屏/竖屏”保存在 `layouts.devices`；只有保存过的
  方向才会自动切换。转到新方向后先调整摆位，再点「保存布局」。
- 日志应出现 `设备朝向变化`；如果旋转平板时没有这条日志，确认 adb 连接正常，
  并检查是否有 `朝向监听中断`。监听只读取 `dumpsys input` 的 Viewport，不会修改设备。
- 同一台设备的新方向没有保存过时，程序会保留当前摆位，避免摆位突然跳回默认值。

### 点击 Windows 输入框后无法再滑入

- 某些焦点/桌面切换会让 Raw Input 在最后一次鼠标事件后静默；旧版 `win/cursor_watch.py` 的兜底轮询已随 1.7.0 移除 Python 实现而消失，当前 Rust 引擎没有等价的兜底机制；
- 遇到时按 `Ctrl+Alt+Q` 急停交还输入，再退出并重启 PadLend；若复发，附上 `%LOCALAPPDATA%\PadLend\service.log` 对应时段的日志来反馈。

### 边缘手势抢鼠标

- 平板系统手势区（左右边缘返回、底部上滑）会先于 UHID 指针响应；
- 把 `motion.boundary_inset_px` 调到 8–16，或把平板吸附到不与手势区冲突的边；
- MagicOS：设置 → 系统导航 → 关闭“边缘返回”手势。

### 回不到 PC / 卡在平板上

- 把指针推到平板**与吸附边相对**的那条边并继续外推；必要时调小 `motion.exit_overflow_px`；
- 热键 `Ctrl+Alt+Q` 急停强制交还；
- 仍卡住时，托盘菜单 →「重连」，或退出并重启程序（启动时会自动清理残留）。

## 4. 幽灵设备 / 进程残留

`adb shell ps | grep scrcpy` 抓不到是正常的——服务进程名是 `app_process`。清理：

```bash
adb shell pkill -9 -f scrcpy-server-manual.jar
adb forward --remove tcp:1234
adb shell settings put system pointer_speed -3
adb shell dumpsys input | grep -c -e "PadLend Mouse" -e "PadLend Keyboard"    # 期望输出 0
```

启动时若发现上次没有写 `exit.clean`，程序会自动执行上述清理（设计 12.3）。

## 5. ClipCursor / 鼠标被锁在边缘

- 程序正常退出、异常退出、看门狗（5s）都会调用 `ClipCursor(NULL)`；
- 若系统仍被锁：按 `Ctrl+Alt+Q` 急停，或关闭 PadLend；仍不恢复时注销/重启；
- 托盘菜单没有独立的“释放鼠标捕获”项；急停（`Ctrl+Alt+Q`）就是手动释放入口。

## 6. 键盘

### 平板上收不到键盘

- 确认 `keyboard.forward: true` 且当前状态为 CAPTURED（顶栏红灯）；
- 引擎日志里应有「键盘钩子已安装（服务模式）」；没有这一行说明服务根本没装低级钩子（早于本修复的 Rust 引擎整条漏装），升级 PadLend 即可。
- `dumpsys input` 中应有 `PadLend Keyboard`；
- 某些输入法只接受 `INJECT_TEXT`；中文可先在 PadLend 里复制，再到平板输入框长按粘贴兜底（PadLend 只同步剪贴板内容，不注入文本输入）。

### PC 上某些键被吞/卡键

- `keyboard.passthrough_keys` 中加入不想转发的**其它**键；Win 键在接管期会被强制吞掉（1.2.0 起，避免开始菜单盖在遮罩下），不受此配置影响；
- 离开接管时程序会发送全零报告清键；若仍卡键，按一次对应键或重新接管再交还；
- UAC/管理员窗口收不到钩子，属 Windows 固有限制。

### 钩子失效（键盘突然不转发）

- 低级钩子可能被系统静默卸载；当前版本的 30s 看门狗只写诊断日志 `kbd.watchdog.idle_or_mouse_only` / `hook.failed`，不会自动重装钩子，需要退出并重启 PadLend；
- 非接管状态下的 `Ctrl+Alt+Q` 由 `RegisterHotKey` 响应；接管期间修饰键被钩子吞掉，`RegisterHotKey` 收不到，急停组合键由低级钩子内部匹配，因此钩子本身失效时请优先尝试把鼠标从平板边缘推回、使用托盘退出或重启程序。

## 7. 配置损坏 / 恢复

- YAML 语法错误、顶层不是映射、版本号非法或高于程序支持、字段越界时，程序不会崩溃；
- 原文件被另存为 `config.yaml.bad-<YYYYmmdd-HHMMSS>`（不会覆盖旧备份），随后加载默认配置；
- 日志里会有一条 `cfg.backup ... reason=...`；设置页底部也会显示原因横幅；
- 想恢复旧值：退出 PadLend，把 `.bad-` 文件改回 `config.yaml` 并修正报错字段，再启动。

## 8. 诊断与坐标系

- 托盘 →「复制诊断信息」；顶栏右侧菜单（⋯）→「运行诊断…」→「导出 zip…」；
- 手动命令见设计文档附录 C；
- 坐标系标定：

```bash
adb shell settings put system pointer_location 1
# 发送已知计数后截图读取叠加层 X/Y
adb shell settings put system pointer_location 0
```

## 9. 真机验收

1.4.0 之前的验收项与环境记录已清理（历史内容见 git 历史）。提交问题时请附：PadLend 版本（关于对话框）、Windows 版本、平板型号/Android 版本、诊断包，以及复现步骤。
