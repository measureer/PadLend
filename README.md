# PadLend

**把平板变成电脑旁边的第二块触控屏：鼠标滑到屏幕边缘就能穿进平板，键盘、剪贴板和可选音频一起跟过去。**

PadLend 是一款面向 Windows 10/11 的跨设备键鼠共享工具。它通过 adb 启动 scrcpy-server，在 Android 平板上创建 UHID 虚拟鼠标和键盘——**不需要 root、不需要在平板上安装 App，也不用装驱动**。

[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?logo=windows&logoColor=white)](#系统要求)
[![Android](https://img.shields.io/badge/Android-8.0%2B%20%C2%B7%20UHID-3DDC84?logo=android&logoColor=white)](#系统要求)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Latest Release](https://img.shields.io/github/v/release/measureer/PadLend?label=latest%20release)](https://github.com/measureer/PadLend/releases)

> 适合想把平板当作副屏/手绘板/安卓应用操作面板，但不想再买一套键鼠切换器的用户。

---

## ✨ 功能特性

- **无缝边缘穿越**：鼠标移到显示器边缘并继续外推即可进入平板，从平板边缘推回即交还给 PC；支持多显示器、负坐标、混合 DPI 与角落优先边。
- **真实系统指针**：通过 UHID 在平板上创建虚拟鼠标与键盘，平板显示自己的系统光标；右键、中键、滚轮和侧键都能用。
- **键盘转发**：接管期间把按键转发到平板，支持中文输入法；可配置屏蔽本机按键与透传键，离开接管时自动补发全松报告防止卡键。
- **全局热键**：接管/交还、急停、平板返回/主页/最近任务/通知栏/电源/音量都可通过 `RegisterHotKey` 触发，也可录制为双击修饰键（如 `Ctrl+Ctrl`）。
- **剪贴板双向同步**：PC 复制自动写入平板，平板复制也会回写 Windows；只同步文本，不模拟键盘输入。
- **可选音频转发**：把平板的媒体与系统声音转发到 Windows 播放，平板自身静音；需要 Android 11+，默认关闭，失败时自动回退为仅键鼠通道。
- **可视化布局**：在布局页把平板拖到显示器边缘，支持 10%–400% 显示缩放与角落 `Shift` 切换优先边；按「设备 × 横竖屏」分别保存布局，旋转后自动切换。
- **指针校准与自适应**：内置指针校准向导实测 `px/计数`；入口穿越比例会按设备自动学习并落盘，重启后第一次穿屏也不用再猜。
- **设备找回与重连**：记住每台设备的历史端点，支持 USB / 无线 adb、mDNS 硬件序列号、MAC/ARP 与已知 IP 端口扫描；平板换 IP 或关闭 USB 调试后仍能找回。
- **省心的生命周期**：退出、休眠或异常断电时恢复平板指针速度、熄屏设置并清理 UHID；会话期间在平板侧运行心跳看门狗，电脑停摆时由平板自行收尾。
- **托盘、日志与诊断**：常驻托盘、日/夜间主题、应用内日志查看与脱敏诊断包导出。

---

## 🚀 快速开始

### 1. 下载安装

前往 [GitHub Releases](https://github.com/measureer/PadLend/releases) 下载最新版本：

| 产物 | 说明 |
|---|---|
| `PadLend-<版本>-setup.exe` | NSIS 安装器，当前用户安装，不需要管理员权限 |
| `PadLend-<版本>-win64.zip` | 免安装包，解压即用 |
| `SHA256SUMS.txt` | 安装包与 zip 的 SHA-256 校验值 |

安装器默认装到 `%LOCALAPPDATA%\PadLend`，配置保存在 `%APPDATA%\PadLend\`，升级不会丢失。当前构建没有代码签名，Windows 可能提示「未知发布者」——点「更多信息 → 仍要运行」，或先核对 SHA-256。

### 2. 准备平板

- 系统要求：**Android 8.0+**，且 `/dev/uhid` 可写（UHID 是硬条件，不可写时无法接管输入）。
- 在平板上打开 **开发者选项 → USB 调试**；首次连接时在平板上点「允许 USB 调试」。
- 可以先在电脑上执行下面的命令自检 UHID：

```bash
adb shell 'exec 3<>/dev/uhid && echo OPEN_OK'
```

返回 `OPEN_OK` 即表示可用；失败时可尝试 `adb root`（仅 userdebug 固件），或更换支持 UHID 的机型/ROM。

### 3. 连接平板

1. 启动 PadLend，首次启动会打开设置向导，检查 adb、USB 调试与 UHID。
2. 用数据线连接平板，在设备页选中设备并点击「连接此设备」。
3. 无线使用：在「添加设备」里填平板的 `IP:端口`、主机名或 `[IPv6]:端口`；首次配对时填写平板上显示的 6 位配对码。
4. 连接成功后 PadLend 会把设备记入 `devices.json`；以后换 IP、换端口或关闭 USB 调试时会尝试自动找回。

### 4. 摆放平板并开始使用

1. 切到「布局」页，把平板拖到某个显示器边缘的虚线区域；角落位置可按 `Shift` 切换优先边。
2. 拖动、缩放都只是预览，点击「保存布局」才会写入配置并立即生效；布局按设备与横/竖屏分别保存。
3. 把鼠标移到该边缘并继续外推即可进入平板；把平板指针推向对应边缘再继续外推，或按热键交还 PC。

### 默认热键

| 热键 | 作用 |
|---|---|
| `Ctrl+Alt+S` | 手动接管 / 交还 |
| `Ctrl+Alt+Q` | 急停，立即释放鼠标、键盘和光标锁定 |
| `Ctrl+Alt+B` | 平板：返回 |
| `Ctrl+Alt+H` | 平板：主页 |
| `Ctrl+Alt+R` | 平板：最近任务 |
| `Ctrl+Alt+N` | 平板：通知栏 |
| `Ctrl+Alt+P` | 平板：电源键（锁屏/亮屏） |
| `Ctrl+Alt+PageUp` / `Ctrl+Alt+PageDown` | 平板：音量 + / − |
| `Ctrl+,` | 打开设置页 |
| `Ctrl+0` | 布局画布复位视野 |

热键均可在设置页修改；也支持录制 `Ctrl+Ctrl` 这类双击修饰键（400 ms 时间窗，由键盘钩子识别）。

---

## 🧭 工作原理

```mermaid
flowchart LR
  subgraph PC[Windows 电脑]
    RAW[鼠标 Raw Input] --> ROUTER[Router 状态机]
    HOOK[低级键盘钩子] --> ROUTER
    UI[React + Tauri 2 界面] <-->|NDJSON RPC| ENGINE[Engine 服务层]
    ENGINE --> ROUTER
    ROUTER --> MASK[透明遮罩 + ClipCursor]
    ROUTER --> SESSION[Tablet Session]
  end

  subgraph TABLET[Android 平板]
    SERVER[scrcpy-server] --> UHID[UHID 虚拟鼠标 / 键盘]
  end

  SESSION -->|adb forward| SERVER
  SESSION -.->|可选音频转发| AUDIO[Windows 音频输出]
```

PadLend 由两个 Rust 组件构成：

- **`padlend-core`**：业务引擎，负责 Raw Input 采集、键盘钩子、跨越状态机、遮罩与光标锁定、adb/会话管理、UHID 协议、配置与设备注册表；通过 NDJSON RPC 与外壳通信。
- **`src-tauri`**：Tauri 2 桌面外壳，负责窗口、托盘、单实例、剪贴板、更新检查、音频播放与引擎进程生命周期；前端为 React 19 + TypeScript。

每个 RPC 请求独立线程执行，Router / 发送 / 监督 / Raw Input / 键盘钩子各自独立线程；发送队列满时丢弃最旧的输入并计入指标，保证输入热路径不被慢操作阻塞。

### 目录结构

```text
PadLend/
├─ src/                    # React 19 + TS 前端（页面、组件、状态、API 契约）
├─ src-tauri/              # Tauri 2 Rust 外壳（窗口、托盘、音频播放、引擎管理）
├─ padlend-core/           # Rust 业务引擎（唯一业务实现）
│  ├─ src/logic/           # 状态机、几何、指标、Router
│  ├─ src/win/             # DPI、桌面几何、Raw Input、遮罩、钩子、热键
│  ├─ src/tablet/          # adb、scrcpy 协议、UHID、会话、键位映射、mDNS
│  └─ src/service/         # RPC 方法、序列化、诊断、设备注册表
├─ tools/                  # PowerShell 构建与发布脚本
├─ vendor/                 # scrcpy-server jar、内置 adb 与校验清单
├─ docs/                   # 设计、故障排查、踩坑记录与变更日志
└─ dist/                   # 本地发布产物（构建生成）
```

---

## ⚙️ 配置

配置文件位于 `%APPDATA%\PadLend\config.yaml`；首次启动自动生成，日常推荐直接使用设置页。设置 `PADLEND_HOME` 可以更换根目录；`%APPDATA%` 不可写时会依次回退到 `%LOCALAPPDATA%\PadLend` 和程序目录下的 `.padlend\`。

常用字段：

```yaml
version: 1
device:
  serial: ""              # 空 = 自动选择第一台
  prefer_usb: true
  auto_connect: false     # 启动后自动连接上次使用的设备
  server_port: 1234       # 1024–65535
placement:
  monitor: ""             # 空 = 主屏
  edge: right             # left / right / top / bottom
  offset: 0.5             # 0–1，边段内的相对落点
  scale: 1.0              # 0.1–4.0，平板在桌面上的显示比例
  corner_priority: right  # 角落优先边
layouts:
  devices: {}             # 每台设备 × 横/竖屏的布局，保存时自动维护
motion:
  gain: 1.0               # 0.25–3.0
  report_hz: 125          # 125 / 250 / 500 / 1000
  exit_overflow_px: 120   # 交还所需的外推距离
  arm_px: 10              # 触发接管阈值
  boundary_inset_px: 0    # 平板拦截边缘手势时可调 8–16
  px_per_count: 2.0       # 1–10；0 = 未校准（按分辨率推理论值）
keyboard:
  forward: true
  suppress_pc: true
  passthrough_keys: [VK_LWIN, VK_RWIN]  # 接管期 Win 键始终被吞掉；其它普通键列入后只发 PC
misc:
  clipboard_sync: true
  keep_screen_on: false
  forward_audio: false    # 需重新连接后生效；失败自动回退仅控制通道
  restore_pointer_speed: -3
```

更多字段、默认热键与取值说明可在设置页查看，或直接阅读 `config.yaml` 中的注释。配置损坏、字段越界或版本过新时，原文件会备份为 `config.yaml.bad-<时间戳>` 并恢复默认值，设置页底部会显示原因。

同目录下还会自动维护这些状态文件，不需要手动编辑：

- `devices.json`：已记住的设备与端点
- `pointer_speed_state.json`：连接期间归零的平板指针速度原值
- `screen_timeout_state.json`：保持亮屏前的熄屏超时原值
- `warp_ratio_state.json`：每台设备实测的入口穿越比例

---

## 📋 系统要求与已知限制

| | |
|---|---|
| 电脑 | Windows 10/11 x64，需要 WebView2 Runtime（Win11 通常已内置） |
| 平板 | Android 8.0+，`/dev/uhid` 可写；音频转发需要 Android 11+ |
| 连接 | USB 数据线（推荐）或无线 adb |
| 开发 | Node.js 22+、Rust 1.82+（MSVC 工具链 + Windows SDK）、WebView2 Runtime、PowerShell 7（发布脚本） |

已在 Honor MagicPad 3（CGA-W00，Android 17）与荣耀 LIO-AN00（HarmonyOS）上验证；其他机型只要 UHID 可用即可，首次连接会读取真实分辨率、朝向与输入参数，不按型号写死。

**已知限制**

- 未签名：没有代码签名证书，SmartScreen 会提示「未知发布者」。
- 管理员权限窗口收不到低级键盘/鼠标钩子，这是 Windows 的限制。
- UHID 是硬条件：`/dev/uhid` 不可写时无法创建虚拟键鼠，不能接管输入。
- 没有指针真值通道的机型（如 HarmonyOS）入口只能按沿边重同步定位，也不会自动学习入口比例，精度略低于 Android 原生机型。
- 多显示器组合（负坐标、跨屏同侧、角落裁决）有单测覆盖，但仍建议双屏实机复验。
- 无线性能受 adbd 抖动影响；卡顿时可降低 `motion.report_hz` 或改用 USB，部分路由器开启 AP 隔离时无线调试不可用。
- 应用内「检查更新」只提示新版本并打开 Release 页，不会自动安装更新；覆盖安装即可保留配置。
- 当前界面仅提供中文。

---

## 🛠️ 从源码构建

```powershell
npm ci

# 浏览器预览（无需 Rust，使用内存演示设备）
npm run dev
# http://127.0.0.1:1420/?page=layout&theme=light

# 开发期桌面应用：先编译引擎，外壳会在自身目录里找 padlend-core.exe
pwsh -File tools\build-core.ps1
npm run tauri:dev
```

### 测试

```powershell
npx vitest run                                      # 前端单元与交互测试
npm run build                                       # TypeScript 类型检查 + Vite 构建
cargo test --manifest-path padlend-core\Cargo.toml  # 引擎单测 + fixture 回放
cargo test --manifest-path src-tauri\Cargo.toml     # 外壳单测
```

### 本地打包

一条命令完成前端构建、引擎编译、全部测试、Tauri 外壳、NSIS 安装包、免安装 zip 与 SHA-256：

```powershell
pwsh -File tools\release.ps1
```

产物位于 `dist/`：`PadLend-<版本>-setup.exe`、`PadLend-<版本>-win64.zip`、`SHA256SUMS.txt`。

### 排障与调试

- 日志：引擎 `%LOCALAPPDATA%\PadLend\service.log`，外壳 `%LOCALAPPDATA%\PadLend\shell.log`。
- 顶栏右侧 `⋯` →「运行诊断…」可采集 adb、`dumpsys input`、`pointer_speed` 与 UHID 状态，并导出脱敏 zip。
- 设置 `PADLEND_ROUTER_DEBUG=1` 可输出路由决策与 Raw Input 采样日志。
- 更多内容见 [故障排查](docs/TROUBLESHOOTING.md) 与 [开发者陷阱](docs/PITFALLS.md)。

---

## 📚 文档

| 文档 | 内容 |
|---|---|
| [故障排查](docs/TROUBLESHOOTING.md) | 安装、连接、输入、音频与配置恢复的排障步骤 |
| [设计文档](docs/DESIGN.md) | 协议、Win32 输入链路与状态机设计参考 |
| [布局缩放设计](docs/DESIGN_LAYOUT_SCALE.md) | 画布摆位、缩放与穿越几何 |
| [开发者陷阱](docs/PITFALLS.md) | 开发与真机调试中踩过的坑及回归要点 |
| [变更日志](docs/CHANGELOG.md) | 各版本的完整变更记录 |

---

## 🤝 参与贡献

欢迎提交 Issue 和 Pull Request。报告问题时请尽量附上：

- PadLend 版本（关于页面或 exe 属性）、Windows 版本、平板型号与 Android 版本；
- 连接方式（USB / 无线）与复现步骤；
- 应用内导出的脱敏诊断包，以及相关时段的 `service.log` / `shell.log`（上传前请自行脱敏）。

提交代码前请先运行上面的测试命令，并遵循 [AGENTS.md](AGENTS.md) 中的版本与本地构建约定。

---

## 💬 用户反馈

PadLend 用户反馈 QQ 群：**1139244085**

---

## 📄 许可与致谢

PadLend 以 [Apache License 2.0](LICENSE) 发布。

- 平板端协议与 scrcpy-server 来自 [scrcpy](https://github.com/Genymobile/scrcpy)（Apache-2.0），PadLend 侧的协议实现为独立编写。
- 内置 adb 来自 Android SDK Platform-Tools，许可证与版权声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)、`vendor/adb/platform-tools/NOTICE.txt` 与 `LICENSES/`。
- 界面基于 [Tauri 2](https://tauri.app/)、[React](https://react.dev/) 与 [Zustand](https://github.com/pmndrs/zustand) 构建。

第三方组件的许可证与归属详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
