# PadLend

跨设备共享键鼠无缝操作平板。鼠标移到电脑屏幕边缘时会穿到平板上，平板出现系统指针，可以直接用鼠标和键盘操作；从平板边缘划回来，指针回到电脑上原来的位置。

一般不需要 root，不需要在平板上安装 App，也不用装驱动。PC 端通过 adb 启动 scrcpy-server，平板通过 UHID 接收虚拟鼠标和键盘输入。

当前源码版本 **2.8.7**，Apache-2.0。2.8.7 是审计修复版：修复发版脚本在 Windows PowerShell 5.1 下无法解析、README 与排障文档的多处过时说明、设备注册表合并/截断缺陷、路由器入口比例与热键锁存问题，以及一批前端交互、诊断脱敏与看门狗健壮性问题。2.8.6 起修复异常退出与无线刷新后的音频恢复；2.8.1–2.8.4 包含亮色默认主题、标点/小键盘转发补漏与穿屏限速手感修正。2.8.0 是审计修复版：修掉能永久卡死的故障（adb 读取线程无上限 join、连接期 panic 之后自动重连失效、外壳 8 秒强杀让退出清理没机会跑），会留下脏状态的故障（键盘下发失败后 PC 卡键、交还/急停后已排队的报文仍打到平板、adb server 归属误判导致退出时掐断别人的 server、孤儿遮罩误杀同机另一个实例），以及诊断包脱敏漏掉的短序列号 / IPv6 / 连字符 MAC / 大小写与正斜杠用户目录；设备页不再被「查找设备」的结果覆盖，PADLEND_SIMULATE=0 不再反而进演示模式。同时收敛重复实现（无线判定、配置校验、角落裁决、日志目录）并清掉死代码与死设置。2.7.x 修入口定位与设备列表：2.7.0 让入口沿边轴就地锚定、不再沿整条边扫动（S1）；2.7.1 修设备列表归属性：别处 adb server 留在 5037 设备表里的 offline transport 不再被当成 PadLend 的设备列出来（在线与未授权设备照旧显示）。
2.6.x 集中修「穿屏落点与平板真实指针对不上」：2.6.0 给入口加上落点闭环（读 `dumpsys input` 的光标真值，残差大时补小报文），同时修掉关掉 USB 调试后再也发现不了无线端口；2.6.1 按设备能力分流——HarmonyOS 这类没有指针真值通道的机型回到沿边重同步，不再先甩到左上角；2.6.2 让入口、出口都先对齐真值再算落点；2.6.3 把入口穿越比例按设备实测并落盘，重启后第一次穿屏不用再猜；2.6.4 删掉手工的「入口 warp 放大」旋钮；2.6.5 修正横屏下面板坐标到逻辑坐标的换算；2.6.6 修掉手速快时的入口卡顿/瞬移与回程提前交还——入口不再在 Raw Input 线程上同步跑 dumpsys、也不再对角扫角，出口交还前用真值门控确认真的贴到边；2.6.7 试过把入口 warp 改成 16 位轴三条大报文并在入口后压位移，真机实测比 2.6.6 更差，2.6.8 已整体回退到 2.6.6 的入口行为。2.5.x 是布局与入口精度：2.5.0 允许按 10%–400% 缩放平板，并删除从未生效的「对齐方式」；2.5.1/2.5.2 修复自动入口偶发上下颠倒与 Android 指针加速导致的过冲，2.5.2 还修掉退出后自带 adb server 驻留、升级安装时文件被占用；2.5.3 让「显示全部」把桌面收到画布一半；2.5.4 修转屏后的落点与卸载残留，并把首装默认改成「不自动连接、关窗收进托盘」；2.5.5 证伪「报文也要按转屏取反」，去掉多余的旋转；2.5.6 在压线前提前刷新朝向、首连失败不再卡死。2.4.0 起首次向导只接受 USB 添加设备，「从列表移除」会先断开在线设备；2.3.0 用物理键状态看门狗修复丢抬起造成的卡键与「点两下才算一下」。2.2.0 是一次性能与延迟修复版：输入热路径去掉每事件的锁内 Win32 调用与显示器克隆，空闲心跳降频，发送线程改条件变量等待、一帧一次写，接收缓冲改游标解析，adb 命令改阻塞等待；2.1.0 是审计修复版：补齐崩溃/强杀后的清理链、Raw Input 退出挂死与钩子 UAF、布局移除落盘、配置校验、日志目录与诊断脱敏；2.0.x 修掉一批真机问题：转屏识别时灵时不灵（adb 把 `sh -c` 拆开，查询每轮超时）、接管期间转屏界面不跟随、平板越用越卡（window dump 拖死 adbd）、无线调试换端口后只能重启应用、平板掉线后界面仍显示「已连接」、指针周期性卡顿；完整记录见 [CHANGELOG](docs/CHANGELOG.md)。1.7.0 起引擎（`padlend-core`）与 Tauri 2 外壳都是 Rust，Python 实现已整体移除；1.1.0 起界面为 **Tauri 2 + React 19 + TypeScript**，不再依赖 Qt/PySide6。引擎协议与 Win32 设计见 [docs/DESIGN.md](docs/DESIGN.md)（1.0.x 时期设计稿，协议与输入链路部分仍有参考价值），遇到问题先看 [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md)，开发期踩坑见 [docs/PITFALLS.md](docs/PITFALLS.md)。

## 功能

- 平板按显示器边缘摆位（只共享键鼠，不占用一块显示器），支持多显示器、负坐标和混合 DPI。
- 鼠标从屏幕边缘进入平板后 1:1 移动；从平板边缘继续外推，交还给 PC。
- 通过 UHID 创建虚拟鼠标/键盘，平板显示真实的系统指针，右键、滚轮、侧键都能用。
- 键盘转发，支持中文输入法；`Ctrl+Alt+S` 手动接管/交还，`Ctrl+Alt+Q` 急停。
- 剪贴板双向同步：PC 复制自动写入平板，平板复制也会写回 Windows；只写剪贴板，不敲键盘。
- 可选的平板声音转发：把平板媒体/系统声音接到 Windows 播放，平板静音；需要 Android 11+，默认关闭。
- 布局页可视化摆位：拖到合法边缘后点「保存布局」才生效；空白处拖动平移视野、滚轮缩放，右键可把平板缩放到 10%–400%（只改桌面足迹，不改设备分辨率）；角落按 `Shift` 切换优先边，点「显示全部」把整张桌面收到画布一半以内。
- 指针比例可实测校准：设置页「指针校准」里点「校准…」，把平板指针钉到左上角，再一路推到屏幕底部，算出 1 个 HID 计数走多少像素；入口穿越比例还会按设备自动学习并写盘，重启后第一次穿屏也不会先偏一下。
- 换 IP 或关掉 USB 调试也能找回设备：先试记录里的历史端点，再按 mDNS 里的硬件序列号、MAC/ARP 地址找回来；USB 掉线后会扫描已知 IP 的无线调试端口。
- 每台设备的横屏、竖屏布局分别保存；平板旋转时按真实朝向自动切换到对应布局。
- 日间/夜间主题、托盘菜单、日志查看、脱敏诊断包。
- 退出时恢复平板指针速度，并清理遮罩、ClipCursor 和 UHID 设备。

## 环境要求

| | |
|---|---|
| PC | Windows 10/11 x64，需 WebView2 Runtime（Win11 通常已内置） |
| 平板 | Android 8.0+，且 `/dev/uhid` 可写；音频转发需 Android 11+ |
| 连接 | USB 数据线（推荐）或无线 adb |
| 开发 | Node.js 22+、Rust 1.82+（MSVC 工具链 + Windows SDK）、WebView2 运行时、PowerShell 7（发布脚本） |

已在 Honor MagicPad 3（CGA-W00，Android 17，3200×2136）和荣耀 LIO-AN00（HarmonyOS）上验证。其他机型只要 UHID 可用，首次连接会读取真实分辨率、朝向和输入参数，不按型号写死；没有指针真值通道的机型会少一层落点校正，见[已知限制](#已知限制)。

UHID 是硬条件。`/dev/uhid` 不可写时无法创建虚拟鼠标/键盘，平板不会出现系统光标，键鼠输入也无法接管。可以先在电脑上执行：

```bash
adb shell 'exec 3<>/dev/uhid && echo OPEN_OK'
```

返回 `OPEN_OK` 才说明可用。失败时需要换支持 UHID 的机型/ROM，或在 userdebug 固件上 `adb root` 后再试。详见[故障排查](docs/TROUBLESHOOTING.md)。

## 下载与安装

到 [GitHub Releases](https://github.com/measureer/PadLend/releases) 下载最新发布：

- `PadLend-<版本>-setup.exe`：NSIS 安装器，装到当前用户目录，不需要管理员权限。
- `PadLend-<版本>-win64.zip`：免安装包，解压即用。
- `SHA256SUMS.txt`：下载后建议核对。

以 2.6.5 为例：

```powershell
Get-FileHash .\PadLend-2.6.5-win64.zip -Algorithm SHA256
```

安装器默认装到 `%LOCALAPPDATA%\PadLend`（currentUser 模式）。配置写在 `%APPDATA%\PadLend\`（`config.yaml`、`devices.json` 与几个自动维护的状态文件），升级覆盖程序目录不会丢配置；日志写在 `%LOCALAPPDATA%\PadLend\`（见「日志与诊断」）。卸载时勾选「删除应用数据」会连同这两处一起清掉（2.5.4 起），不勾选则保留，重装后仍能读到原来的配置和设备记录。免安装包请保持 `PadLend.exe`、`padlend-core.exe` 与 `vendor\` 在同一目录。

> 当前构建没有代码签名，Windows 可能提示「未知发布者」；点「更多信息 → 仍要运行」，或按 SHA-256 核对。

## 快速开始

1. 运行 PadLend。第一次启动会打开向导，检查平板连接/USB 调试和 UHID，最后可以设置是否自动连接、关闭窗口时是否收进托盘。adb 和 scrcpy-server 已随安装包内置，不需要另外安装。
2. 在平板上打开「开发者选项 → USB 调试」，用数据线连接电脑。没有设备时，在「设备」页点「添加设备」，填无线调试的 IP、主机名或 `[IPv6]:端口`；首次配对还要填 6 位配对码。连接成功后 PadLend 会把设备记进 `devices.json`；以后同一台平板换 IP/端口，会先试记录里的历史端点，再按 mDNS 里的硬件序列号、最后按 MAC/ARP 找回来。USB 调试关掉后，也会扫描已知 IP 的无线调试端口。跨网或 VPN 只要电脑能访问平板的调试端口也能用；mDNS 自动发现通常只在同一局域网有效。
3. 选中平板，点「连接此设备」。
4. 切到「布局」页，把平板拖到某个屏幕边缘的红色虚线区域，点「保存布局」。拖动和松手只是预览，不点保存不会改变实际摆位；按在空白处拖动平移视野、滚轮缩放，「显示全部」把整张桌面收到画布一半以内。右键平板可调显示比例（10%–400%），同样要点保存才写盘。角落位置按 `Shift` 切换优先边。布局按「设备 + 横屏/竖屏」分别保存，旋转平板后会自动切到该方向保存过的布局。
5. 把鼠标移到该边缘并继续往外推，进入接管：PC 光标隐藏，平板出现指针。把指针推到平板对应边缘再往外推，交还给 PC。

### 热键

| 热键 | 作用 |
|---|---|
| `Ctrl+Alt+S` | 手动接管 / 交还 |
| `Ctrl+Alt+Q` | 急停，立即释放鼠标、键盘和 ClipCursor |
| `Ctrl+,` | 打开设置页 |
| `Ctrl+0` | 布局画布复位视野 |

热键可以在设置里改，对应 `hotkeys` 下的 9 个组合键：`toggle`、`panic` 与平板的后退 / 主页 / 最近任务 / 通知栏 / 电源 / 音量（`back` / `home` / `recents` / `notifications` / `power` / `volume_up` / `volume_down`），默认组合见下方配置示例。组合键也可以设成双击修饰键（如 `Ctrl+Ctrl`），引擎用键盘钩子按 400 ms 时间窗识别，不占用系统全局热键。

### 状态颜色

| 颜色 | 状态 | 含义 |
|---|---|---|
| 灰 | 未连接 | 设备未连接，输入归 PC |
| 绿 | IDLE | 已连接，未接管 |
| 黄 | ARMING / RETURNING | 正在判断是否进入，或正在交还 |
| 红 | CAPTURED | 接管中 |
| 红（错误色） | FAULT | 连接或钩子异常，输入已交还系统 |

## 配置

配置文件在 `%APPDATA%\PadLend\config.yaml`；同目录还有自动维护、不需要手改的文件：`devices.json`（设备记录）、`pointer_speed_state.json`（连接期间归零、退出时还原的平板指针速度）、`screen_timeout_state.json`（保持亮屏的还原值）、`warp_ratio_state.json`（每台设备实测的入口穿越比例）。日志在 `%LOCALAPPDATA%\PadLend\`（见[日志与诊断](#日志与诊断)）。设置 `PADLEND_HOME` 可以换一个根目录；`%APPDATA%` 不可写时会依次回退到 `%LOCALAPPDATA%\PadLend` 和程序目录下的 `.padlend\`。

首次启动会自动生成配置。常用字段：

```yaml
version: 1
device:
  serial: ""              # 空 = 自动选择第一台
  prefer_usb: true
  auto_connect: false     # 2.5.4 起默认关闭；true = 启动后自动连接上次的设备
  server_port: 1234       # 1024–65535
  known: []               # 已停用：仅作迁移源；devices.json 为空时首次启动并入一次
  macs: {}                # 已停用：仅作迁移源；同上，只并入一次
placement:
  monitor: ""             # 空 = 主屏
  edge: right             # left / right / top / bottom
  span_start: 0
  span_end: 1600
  offset: 0.5             # 0–1，该边段内的相对落点
  scale: 1.0              # 0.1–4.0，平板在桌面上的显示比例（2.5.0 起取代 align）
  corner_priority: right  # 角落争夺时优先的边
layouts:
  devices: {}             # 每台设备 × 横/竖屏的布局，保存布局时自动维护（含 scale）
motion:
  gain: 1.0               # 0.25–3.0
  report_hz: 125          # 125 / 250 / 500 / 1000
  hid_clamp: 127          # 1–127，单次 HID 位移上限
  entry_margin_px: 2
  exit_overflow_px: 120   # 交还所需的外推距离
  debounce_ms: 250
  arm_px: 10
  arm_window_ms: 80
  edge_band_px: 1
  boundary_inset_px: 0    # 平板拦截边缘手势时可调 8–16
  px_per_count: 2.0       # 1–10，0 = 未校准（按分辨率推理论值）；设置页可实测校准
keyboard:
  forward: true
  suppress_pc: true
  layout: us
  passthrough_keys: [VK_LWIN, VK_RWIN]  # 历史默认值；接管期 Win 键始终被强制吞掉、不受此项影响（见 PITFALLS 2.1），其它普通键列入后才只发 PC
hotkeys:
  toggle: "Ctrl+Alt+S"
  panic: "Ctrl+Alt+Q"
  back: "Ctrl+Alt+B"                # 平板：后退
  home: "Ctrl+Alt+H"                # 平板：主页
  recents: "Ctrl+Alt+R"             # 平板：最近任务
  notifications: "Ctrl+Alt+N"       # 平板：展开通知栏
  power: "Ctrl+Alt+P"               # 平板：电源键（开关屏）
  volume_up: "Ctrl+Alt+PageUp"      # 平板：音量 +
  volume_down: "Ctrl+Alt+PageDown"  # 平板：音量 -
ui:
  language: zh_CN         # 预留字段，目前仅中文界面
  theme: light            # dark / light（2.8.1 起默认亮色）
  tray_notifications: true
  close_to_tray: true     # 2.5.4 起默认开启；关闭主窗时收进托盘继续运行
misc:
  clipboard_sync: true
  keep_screen_on: false
  forward_audio: false    # 1.4.0：需重新连接后生效；失败会自动退回仅控制通道
  restore_pointer_speed: -3
```

设置页能改手感、键盘、快捷键和杂项；改动先留在草稿里，点「保存设置」才写入并校验。`px_per_count` 不必自己猜：设置页「指针校准」一行点「校准…」，引擎会把平板指针钉到左上角，让你一路推到屏幕底部，直接测出 1 个 HID 计数对应多少像素。`keep_screen_on` 会在连接期间临时把平板的系统熄屏时间调到 5 小时（原本更长则保持不变），断开或退出后还原，异常退出时下次启动补还原；设置页会明确提示这一点，不需要时可直接关闭。它不会改开发者选项里的「保持唤醒状态」。`forward_audio` 默认关闭；开启后平板的声音由 scrcpy 的 `audio_source=output` 接管并送到 Windows，平板自身不再外放，所有系统声音（含通知）都会转发，受 DRM 保护的内容可能静音。Android 11 以下或音频通道启动失败时，PadLend 会自动按 `audio=false` 重连，键鼠不受影响；该开关需要重新连接平板才生效。平板摆位在「桌面布局」页调整：拖动只预览，点「保存布局」才会写入配置并立即用于边缘穿越。

YAML 损坏、字段越界或版本过新时，程序会把原文件备份成 `config.yaml.bad-<时间戳>`，恢复默认值，并在设置页底部显示原因。

## 日志与诊断

- 引擎日志：`%LOCALAPPDATA%\PadLend\service.log`（Rust 引擎的 stderr，每次启动重建）。
- 外壳日志：`%LOCALAPPDATA%\PadLend\shell.log`（Tauri 外壳的启动/退出/panic 记录；单文件超过 1 MiB 时下次启动轮转为 `shell.log.1`）。
- 托盘菜单的「打开日志目录…」直接打开 `%LOCALAPPDATA%\PadLend`。
- 顶栏 `⋯` →「运行诊断…」会采集 adb 设备、dumpsys input、pointer_speed 和 UHID 状态，并可导出 zip。zip 里只有两个文件：`diagnostics.txt`（脱敏正文）与 `README.txt`（说明）；不含日志，需要日志时按上面的路径另取。序列号、IP、MAC、用户名和用户目录默认打码。
- 托盘菜单的「复制诊断信息」只复制版本、系统、jar 状态等静态摘要，不会跑 adb。

## 常见问题

| 现象 | 先看 |
|---|---|
| SmartScreen 提示「未知发布者」 | 点「更多信息 → 仍要运行」，或核对 SHA-256 |
| 提示缺少 WebView2 | 安装 [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) |
| 找不到 scrcpy-server jar，或校验失败 | 重新解压发布包；`vendor/scrcpy-server-v5.0.1.jar` 缺失或与 `vendor/SHA256SUMS` 不符 |
| 平板不显示光标，键鼠没反应 | UHID 不可写，先按上面的命令自检 |
| 设备页显示 unauthorized | 在平板上点「允许 USB 调试」，勾选「始终允许」，再刷新 |
| 无线 adb 连不上 | 确认电脑能访问平板的调试端口；跨网/VPN 直接填 IP、主机名或 `[IPv6]:端口`，mDNS 自动发现通常只同一局域网；重新配对 |
| 边缘手势被平板抢走 | 调大 `motion.boundary_inset_px`（8–16） |
| 交还太灵敏或太迟钝 | 调 `motion.exit_overflow_px`（默认 120）或 `debounce_ms` |
| 穿屏后指针位置和画布对不上 | 升到 2.6.6；入口和出口会先对齐光标真值（无真值通道的机型除外），交还前还会用真值确认已经贴边；仍偏差时用 `PADLEND_ROUTER_DEBUG=1` 看 `cap.fix` / `cap.exit gate` 行 |
| 手速一快就卡顿/瞬移，或还没贴边就回到电脑 | 升到 2.6.2 起应已明显缓解，2.6.6 起入口不再同步查 adb、出口交还前用真值确认，（2.6.7 的入口报文压缩因真机手感变差已在 2.6.8 回退）；仍复现时用 `PADLEND_ROUTER_DEBUG=1` 看 `cap.entry` 与 `cap.exit gate` 行 |
| 关掉 USB 调试后找不到无线设备 | 2.6.0 起会自动扫描已知 IP 的无线调试端口；确认电脑能访问平板调试端口，必要时重新配对 |

更完整的排障步骤见 [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md)；开发期踩坑与失效安全记录见 [docs/PITFALLS.md](docs/PITFALLS.md)。

## 架构

```text
PadLend/
├─ src/                    # React 19 + TS 前端（设计系统、页面、对话框、状态）
│  ├─ api/                 # 传输契约 + 浏览器演示后端
│  ├─ store/               # 单一状态源与事件订阅
│  ├─ lib/                 # 纯逻辑、动作编排、几何与配置 schema
│  ├─ components/          # 统一组件库与图标
│  └─ features/            # 设备 / 布局 / 设置 / 日志 / 向导 / 诊断
├─ src-tauri/              # Tauri 2 Rust 外壳（窗口、托盘、单实例、剪贴板、音频转发、引擎生命周期）
├─ padlend-core/           # Rust 业务引擎（NDJSON over stdin/stdout，唯一实现）
│  ├─ src/logic/           # 状态机、几何、指标、路由
│  ├─ src/win/             # DPI、桌面几何、Raw Input、遮罩、钩子、热键
│  ├─ src/tablet/          # adb、协议、UHID、server、session、键盘映射
│  └─ src/service/         # RPC 方法、序列化、诊断、设备注册表
├─ tools/                  # PowerShell 构建、发版与调试脚本
├─ vendor/                 # scrcpy-server jar、内置 adb、SHA256SUMS
├─ frontend-dist/          # 前端构建输出（与 dist/ 分离）
└─ dist/                   # 发布产物
```

线程模型：Tauri WebView 只负责渲染；Rust 外壳转发 RPC；引擎每个 RPC 请求独立线程（慢请求不再堵住后面的请求），Router / 发送 / 监督 / Raw Input / 键盘钩子各占独立线程。发送队列满时丢最老的输入，并计入 `drop_pct`。

1.7.0 起 Python 实现（`core/`、`win/`、`tablet/`、`service/`、`padlend-service.exe`）已整体移除，仓库里只剩 Rust 引擎与 Tauri 外壳两套代码。

> `docs/DESIGN.md` 是 1.0.x 时期的设计稿：协议与 Win32 输入链路章节仍有参考价值，Python/PySide6 模块布局与 Qt 章节已被 1.7.0 的 Rust 实现和 Tauri 2 外壳取代。当前布局比例的设计说明见 [docs/DESIGN_LAYOUT_SCALE.md](docs/DESIGN_LAYOUT_SCALE.md)。

## 从源码构建

依赖：Node 22+、Rust 1.82+（引擎与外壳的 `rust-version` 均为 1.82）、MSVC 工具链 + Windows SDK、WebView2 运行时、PowerShell 7（发布脚本必须用 `pwsh` 执行）。

```powershell
npm ci

# 浏览器预览（无需 Rust，使用内存演示设备）
npm run dev
# http://127.0.0.1:1420/?page=layout&theme=light

# 开发期桌面应用：先编译引擎，外壳会在自身目录里找 padlend-core.exe
pwsh -File tools\build-core.ps1
npm run tauri:dev
```

一条命令出发布产物（编译引擎 → 前端 → Tauri 外壳 → NSIS 安装包 → 免安装 zip → SHA256）：

```powershell
pwsh -File tools\release.ps1
```

产物落在 `src-tauri/target/release/bundle/nsis/PadLend_<版本>_x64-setup.exe` 与 `dist/`。

正式发布由 CI 完成：推送 `v*` tag 会触发 `.github/workflows/release.yml`，先校验 `package.json`、`package-lock.json`、`tauri.conf.json` 与两个 `Cargo.toml` 里的版本号同 tag 一致，再用 `tools\release.ps1` 跑完前端/引擎/外壳测试并出包、创建 GitHub Release。

`vendor/scrcpy-server-v5.0.1.jar` 和 `vendor/adb/platform-tools/` 随仓库提供，校验和见 `vendor/SHA256SUMS`。adb 的查找顺序是：`PADLEND_ADB` → 内置 `vendor/adb/platform-tools/` → PATH → 常见 SDK 目录。

排障时可设 `PADLEND_ROUTER_DEBUG=1`（非 0 值即开启）：引擎会输出路由决策与 Raw Input 采样诊断日志，详见 [docs/PITFALLS.md](docs/PITFALLS.md)。

平板侧的指针行为（方向、丢帧、抖动）仍然可以直接读内核事件：`adb shell getevent -lt /dev/input/eventN`（PadLend Mouse 的节点在重连后可能换号，可以先 `adb shell getevent -pl` 找）。录到的是内核收到的相对 HID 报文，不含 Android 指针加速，累计值不等于屏幕真实位移；要看真实落点请打开开发者选项的「指针位置」。

## 开发与验收

```powershell
cargo test --manifest-path padlend-core\Cargo.toml   # 引擎单测 + fixture 回放（728 例，10 ignored）
cargo test --manifest-path src-tauri\Cargo.toml      # 外壳单测（12 例，2 ignored）
npx vitest run                                      # 前端单元与交互测试（144 例 / 27 文件）
npm run build                                       # tsc --noEmit + vite build
```

`padlend-core/tests/fixtures/` 里的 router 场景、UHID 报文、Raw Input 解码向量都是 B2 迁移期固化下来的对拍基线：Rust 实现必须逐字节复现，改动引擎行为时先跑 `cargo test`。

## 已知限制

- 未签名：没有代码签名证书，SmartScreen 会提示「未知发布者」。
- 管理员窗口收不到输入：以管理员权限运行的窗口收不到低级键盘/鼠标钩子，这是 Windows 的限制。
- UHID 是硬条件：`/dev/uhid` 不可写时无法创建虚拟鼠标/键盘，不能接管输入。
- 没有指针真值通道的机型（如 HarmonyOS）入口只能按沿边重同步定位，也不会自动学习入口比例，精度略低于 Android 原生机型。
- 多显示器组合（负坐标、跨屏同侧、角落裁决）有 fixture 单测覆盖，但仍需要双屏实机复验。
- 无线性能：adbd 抖动时降低 `report_hz` 或改用 USB；部分路由器开了 AP 隔离时无线调试不可用。
- 不自动安装更新：应用内「检查更新」只提示新版本并打开 Release 页；升级仍需下载安装包覆盖安装，配置会保留。
- 当前只有中文界面。

## 许可

Apache-2.0。Tauri、React、scrcpy、Android platform-tools 等第三方组件的许可证和归属见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)，发布包的 `LICENSES/` 目录里有许可证原文。程序内「关于 PadLend…」可以查看版本、许可摘要并打开该文件。

平板端的 scrcpy server jar 和协议来自 [scrcpy](https://github.com/Genymobile/scrcpy)（Apache-2.0），PadLend 侧的协议实现是独立编写的。
