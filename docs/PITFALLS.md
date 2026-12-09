# PadLend 开发者陷阱（Pitfalls）

> 面向维护者、贡献者和发版负责人：这里记录**已经踩过一次、且很容易再踩**的坑。
> 普通用户排障请看 [TROUBLESHOOTING.md](TROUBLESHOOTING.md)；架构与关键实施决策看 [DESIGN.md](DESIGN.md)（历史设计稿）；版本变更看 [CHANGELOG.md](CHANGELOG.md)。

**怎么读**

- 每条固定为：现象 → 触发条件 → 根因 → 修法 → 如何验证/回归 → 相关文件:行 → 版本，最后一句「再犯的代价」。
- 版本列写的是该行为**引入/定型**的版本。标注 1.2.0/1.2.1/1.3.0/1.4.0 的条目是这些版本的约定；若代码与本文不一致，以代码和 CHANGELOG 为准。
- 行号基于 1.4.0 开发工作区，重构后请顺手更新；找不到行号时按函数名/类名搜索。
- 代码与文档的 `文件:行` 默认相对**仓库根**；只有 Markdown 链接用同目录相对路径。
- 「遮罩」默认指 Rust 引擎 padlend-core.exe 创建的 `PadLendCursorMaskWindow`（实现在 padlend-core/src/win/mask.rs），不是 Tauri 窗口。这个心智模型错了，后面所有判断都会错。

**按症状速查**

| 症状 | 先看 |
| --- | --- |
| 透明遮罩不消失、光标不见、点不动 | [3.1](#31-交还后遮罩残留透明层盖住屏幕) [3.2](#32-1-1-2-建窗重入产生未跟踪的-topmost-窗口) |
| 按 Win 键像死机 | [2.1](#21-win-键穿透开始菜单--遮罩--假死) [4.1](#41-按-win-键崩溃未能复现现场证据不足) |
| 托盘退出后进程还在 | [6.1](#61-托盘退出只隐藏窗口进程还在) [6.2](#62-close_to_tray-把窗口生命周期和-sidecar-生命周期缠在一起) |
| 退出后下次启动报「上次未正常退出」 | [4.2](#42-python-关闭被守护线程截断) [4.3](#43-首次运行就报上次未正常退出) |
| 高 DPI / 多屏遮罩错位、落点偏 | [5.1](#51-dpi-感知晚于建窗遮罩只盖住一部分) [5.2](#52-物理坐标与逻辑坐标混用) [5.3](#53-接管中显示器拓扑变化) [5.4](#54-负坐标副屏) |
| 开「转发平板声音」后一直卡在「连接中」 | [2.8](#28-audio-模式下控制通道等-dummy回退重启又丢了-jar) |
| 转发中插/拔耳机，平板声音不切换或无声 | [32.1](#321-插耳机不切拔耳机无声输出流只开一次) |
| 平板声音延迟大、越播越不同步 | [33.1](#331-100-ms-预缓冲水位只涨不落) |
| 转屏后界面方向不对 / 转回去没反应 | [29.3](#293-根因) |
| 连上平板但输入乱/没反应 | [1.1](#11-幽灵-scrcpy-server-杀不掉) [2.2](#22-心跳把按住冲成松开) [2.4](#24-进入接管没有先补发全松) |
| 换 Wi-Fi 后设备多出一台 / 自动连接卡 40 秒 | [1.6](#16-把-adb-serial-当设备身份换网就多出一台) [1.7](#17-坏历史地址把首连拖-40-秒) |
| 安装版缺 jar/adb、sidecar 找不到 | [7.2](#72-sidecar-解析失败回退到开发期-python) [7.3](#73-资源清单双轨安装版与-zip-版不一致) |
| 开启「保持平板亮屏」后开发者选项被改 | [1.5](#15-保持平板亮屏改坏了开发者选项的保持唤醒状态) |
| 设置页开关没反应、疑似空开关 | [6.5](#65-只有开关没有实现的显示指针幽灵) |
| 转屏后穿屏落点镜像/上下颠倒，进入后指针突然跳 | [38](#38-255-更正转屏后穿屏落点镜像进入后指针跳变相对鼠标不需要按旋转取反) [35](#35-251-补录入口落点上下颠倒沿边轴从未重同步2026-11-29) |
| CI 红了但不知道是不是环境问题 | [8.1](#81-无设备环境测试必须-skip-而不是-fail) [8.2](#82-真实窗口测试藏在-padlend_ui_tests-后面) |

---

## 1. adb 与连接

### 1.1 幽灵 scrcpy server 杀不掉

- **现象**：上次会话异常结束后，`adb shell ps` 里仍有 scrcpy server；下一次连接时报端口/UHID 设备异常，或平板端输入完全没反应。
- **触发条件**：会话被强杀、USB 拔线、平板重启后重连；尤其是 Android 17 真机。
- **根因**：Android 17 上 `app_process` 的命令行只有 `com.genymobile.scrcpy.Server`，**不含 jar 路径**。旧清理逻辑按 `scrcpy-server-manual.jar` 做 `pkill -f`，匹配不到真正的进程。
- **修法**：`KILL_PATTERNS` 同时覆盖 Server/CleanUp 类名和 jar 名（兼容旧版）；启动顺序固定为 push → kill → spawn → forward，先清再起；停止后 `dumpsys input` 复检 scrcpy 计数，非 0 则重试。
- **如何验证 / 回归**：连接后执行 `adb shell ps -A | findstr scrcpy`，应为空；强杀 PadLend 再启动，仍应能正常接管；日志中能看到逐 pattern 的 kill 记录，且 `verify_clean` 返回 0。
- **相关文件**：`tablet/server.py:35-40`、`tablet/server.py:225-238`、`tablet/server.py:259-280`、`tablet/server.py:282-295`
- **版本**：1.1.0（真机偏差；清理机制自 0.1.0 存在）
- **再犯的代价**：残留 server 占着 1234-1244 的 forward 端口和旧 UHID 设备，表现为「设备明明连上了但输入乱/没反应」，用户只能拔线重连，问题单也很难复现。

### 1.2 `cleanup=true` 导致每次重连都重推 2.3MB jar

- **现象**：每次重连日志里都有 push jar，传输约 2.3MB；看起来像缓存没生效。
- **触发条件**：每次建立 scrcpy 会话。
- **根因**：server 参数带 `cleanup=true`，scrcpy server 启动即 `unlinkSelf` 删除远端 jar，避免在平板 `/data/local/tmp` 留垃圾。这是**预期行为**，不是 bug。
- **修法**：不要为了「省流量」改成 `cleanup=false`；`push_if_needed` 的 md5 跳过只在文件还存在时有效；要减少重推，应尽量保持同一次 adb 连接，而不是改清理策略。
- **如何验证 / 回归**：连接成功后 `adb shell ls /data/local/tmp/scrcpy-server-manual.jar` 应不存在；重连日志应出现一次 push；把「文件不存在」当正常分支，不要当错误。
- **相关文件**：`padlend-core/src/constants.rs`、`padlend-core/src/tablet/server.rs`（1.x 的 `constants.py:109`、`tablet/server.py:136-167` 已随 Python 实现删除，仅作历史对照）
- **版本**：1.1.0
- **再犯的代价**：关掉 cleanup 会换来看似省流量的假优化，实际在平板留下 jar 和旧进程；升级后新旧版本混淆，Android 17 上更难清理。

### 1.3 mDNS 重名 serial 带 ` (2)` 后缀，设备被丢弃

- **现象**：平板无线调试明明在线，设备列表里没有或出现重复项；日志里的 mDNS serial 形如 `adb-xxx (2)`。
- **触发条件**：Android 17 无线调试断开重连后，mDNS 实例名被系统加 ` (2)` 后缀。
- **根因**：把 mDNS 的 `info["serial"]` 直接当 adb serial 用；`adb devices` 里实际是 `adb-xxx`，两者对不上就被过滤掉。
- **修法**：从 `_adb-tls-connect._tcp` 记录的 state 位置回拼 serial；优先使用 `ip:port`；旧 serial 且当前只有一台在线设备时自动切换。
- **如何验证 / 回归**：无线调试反复断开/重连，UI 列表与 `adb devices -l` 始终一致；单元测试覆盖带后缀、带空格、旧格式三种 serial。
- **相关文件**：`tablet/mdns.py:23`、`tablet/mdns.py:188-209`、`docs/CHANGELOG.md:588-591`
- **版本**：0.2.4
- **再犯的代价**：用户只能手动输 IP，或者连到另一台设备；重连在真机上时好时坏，最后被归因成「无线调试不稳定」。

### 1.4 退出时 `kill-server` 误杀别人共享的 adb

- **现象**：关闭 PadLend 后，Android Studio / logcat 的 adb 连接也断了。
- **触发条件**：本机已有其他工具在 5037 端口跑着 adb server，PadLend 退出时执行 `kill-server`。
- **根因**：旧实现无条件停 server，没有区分「PadLend 拉起的」和「本来就在跑的」。
- **修法**：用 `_SERVER_OWNED_BY_PADLEND` 三态记录归属；只有执行过非 version/kill-server/start-server 且 5037 未监听时才记为 owned；`kill_server` 非 `True` 直接跳过并记 `adb.kill_server skipped reason=not_owned`。
- **如何验证 / 回归**：先手动 `adb start-server`，再启动/退出 PadLend，5037 应仍然活着；清空环境由 PadLend 拉起 server 时，退出应停掉。
- **相关文件**：`tablet/adb.py:59-64`、`tablet/adb.py:86-92`、`tablet/adb.py:570-587`
- **版本**：1.0.0
- **再犯的代价**：影响同机其他开发工具，是「抢占式」体验；用户会以为 PadLend 卸载不干净，或者干脆不敢同时开 Android Studio。

---

### 1.5 「保持平板亮屏」改坏了开发者选项的「保持唤醒状态」

- **现象**：打开 PadLend 的「保持平板亮屏」后，连接期间平板确实不熄屏；但断开后平板「开发者选项 → 保持唤醒状态」仍处于开启，而且拔掉充电线就恢复熄屏。用户会以为 PadLend 在偷偷改系统设置。
- **触发条件**：`misc.keep_screen_on=true`（默认关闭，需手动开启）时连接平板。旧实现每次连接都执行 `svc power stayon true`，并改写 `settings global stay_on_while_plugged_in`。
- **根因**：`svc power stayon` 的语义是「充电时保持唤醒」，不是「连接期间保持亮屏」；它改的是全局电源/开发者设置，覆盖范围远超 PadLend 会话。1.1.x/1.2.0 的 `_keep_screen_on` 走的正是这条路（旧行号 `tablet/session.py:603-626`）。
- **修法**：1.2.1 改为只动当前设备的 `settings system screen_off_timeout`：读取原值 → 先原子落盘 `screen_timeout_state.json` → `settings put` 成 5 小时（`18_000_000` ms；原值更长则不动，部分 ROM 可能夹到自己的上限）；`_teardown` 写回原值并删状态文件；进程崩溃时下次启动 `restore_pending_screen_timeout()` 恢复。**绝不碰** `stay_on_while_plugged_in` / `svc power stayon`。读取失败或原值不是数字时直接放弃修改，不猜默认值。设置页文案明确说明会临时修改熄屏时间，用户可关闭。
- **如何验证 / 回归**：连接后 `adb shell settings get system screen_off_timeout` 应为 `18000000`（或被 ROM 夹到自己的上限）；断开/退出后应回到连接前的值；`adb shell settings get global stay_on_while_plugged_in` 全程不变；强杀 sidecar 后重启 PadLend，状态文件应被消费、原值恢复。单测见 `tests/test_release_hardening.py` 的 `test_keep_screen_uses_timeout_not_developer_option`、`test_screen_timeout_recovers_after_crash`、`test_screen_timeout_kept_when_device_offline`。
- **相关文件**：`padlend-core/src/tablet/session.rs:2177-2245`（连接期设置/还原）、`padlend-core/src/tablet/session.rs:1533-1550`（启动恢复）、`padlend-core/src/tablet/session.rs:524`（状态文件名）、`src/lib/configSchema.ts`（设置页文案）
- **版本**：1.2.1（替换 1.1.x–1.2.0 的 `svc power stayon` 实现）；5 小时上限自 1.3.0
- **再犯的代价**：用户平板上的开发者选项被永久改掉，拔线即熄屏；这类「副作用外溢」比功能失效更难被发现，也最容易招来「PadLend 改我系统设置」的投诉。

### 1.6 把 adb serial 当设备身份，换网就多出一台

- **现象**：同一台平板换一个 Wi-Fi、路由器重新分配 IP，或无线调试重启换了端口后，设备页出现两台「不同」设备；旧的一直离线，新的一直被当成陌生设备。自动连接还可能拿着旧地址反复重试。
- **触发条件**：无线 adb 的 serial 是 `IP:端口`（如 `192.168.1.9:5555`），它随网络和调试端口变化；旧实现把它当设备主键。
- **根因**：`adb serial` 只是**当前端点**，不是设备身份。旧 `_publish_devices` 用 serial 去重，`_known_devices` 只存 serial 字符串；mDNS 解析虽然已经拿到 TXT 里的 hardware serial/model（`tablet/mdns.py:206`），但 `discovered_services` 只返回 `(ip, port)`，把身份信息丢了。换网后新 serial 自然被当成新设备。
- **修法**：1.3.0 引入 `devices.json` 注册表（`service/device_registry.py`）：设备记录 `id = hw:<hardware serial>`，没有硬件号时临时用 `ep:<端点>`；一台设备下挂多个端点，端点有 host/port/last_ok/fail_count。拿到 facts 后按读到的 `ro.serialno`（`tablet/session.py:219`，先清洗 unknown/null/0 等无效值）合并；读不到时该记录保持 `ep:` 临时身份，不会瞎猜硬件号；不同硬件序列号即使 MAC 相同也**绝不合并**。mDNS 查询保留 TXT serial/model（`tablet/locator.py:153`），定位时先按硬件序列号匹配新 IP；MAC/ARP 只做最后兜底。前端按稳定 `id` 去重和保持选中（`src/store/appStore.ts:153`），不再用会变的 serial 当 key。
- **如何验证 / 回归**：`tests/test_device_registry.py` 覆盖无线地址变化同设备、临时记录升级、不同硬件同 MAC 不合并、端点被另一设备复用；`tests/test_device_registry_service.py` 覆盖一台设备一行、迁移和布局搬迁；`tests/test_locator.py` 覆盖 mDNS 硬件序列号跨 IP 命中。手动：连上平板 → 换 Wi-Fi → 点「刷新设备」，应仍是一行，连接后 `devices.json` 里同一 `hw:` 记录新增端点。
- **相关文件**：`service/device_registry.py:69`、`service/device_registry.py:282`、`service/api.py:184`、`service/api.py:421`、`service/api.py:714`、`tablet/locator.py:153`、`tablet/locator.py:244`、`src/store/appStore.ts:153`
- **版本**：1.3.0
- **再犯的代价**：用户每换一次网络就多一条幽灵设备，最后只能删记录重配；自动连接拿着旧地址空转，看起来像「无线调试不稳定」，实际是身份模型错了。

### 1.7 坏历史地址把首连拖 40 秒

- **现象**：平板已经换了 IP，或者旧无线端点早已失效，PadLend 启动/重连仍卡很久（约 20–40 秒）才报连接失败；期间界面像没反应，也不会自动换到有效地址。
- **触发条件**：`device.serial` 指向一个已失效的无线端点，且启动时只有这一条候选。
- **根因**：旧 `_select_device` 对一个 serial 调 `adb.wait_for_device(INITIAL_RETRY_WINDOW_S)`，默认窗口 40 秒、每 2 秒重扫；`adb connect` 自身还可能等 20 秒。一个坏地址就把首连拖满整个窗口，且没有「先探活、失败立刻换下一个」的层次。
- **修法**：1.3.0 让 `TabletSession` 接收注册表候选（`tablet/session.py:594`）：当前端点优先，其余按 `last_ok/last_seen` 排序；无线候选先做 0.6 秒 `tcp_open` 预检（`tablet/session.py:71`），通了才 `adb connect`，超时 4 秒（`tablet/session.py:72`）；USB 候选直接查 `adb devices`。候选模式**只认指定 serial**，不再走「只有一台在线设备就换过去」的兜底；连上后校验硬件序列号，不符就 `mark_failure` 并换下一个。只有在没有注册表记录时，才保留旧的 40 秒首连路径。
- **如何验证 / 回归**：`tests/test_session_candidates.py` 覆盖候选去重、预检跳过死地址、错误硬件换下一个、USB 不误连另一台平板；`tests/test_device_registry_service.py` 覆盖候选顺序和 `fail_count`。手动：把 `devices.json` 里当前端点改成一个不存在的 IP，重启后应在约 1 秒内跳到下一个端点，而不是卡 40 秒。
- **相关文件**：`tablet/session.py:71-72`、`tablet/session.py:594`、`tablet/session.py:615`、`tablet/session.py:656`、`service/api.py:480`、`service/api.py:501`
- **版本**：1.3.0
- **再犯的代价**：用户会以为程序启动卡死，反复强杀；强杀又可能留下 UHID/遮罩副作用。更糟的是为了「快一点」去掉校验，直接连到另一台平板。

## 2. UHID 与输入注入
### 2.1 Win 键穿透开始菜单 + 遮罩 = 假死

- **现象**：接管期间按 Win，开始菜单弹出来但被透明置顶遮罩盖住；鼠标点不到、其他键又被吞掉，用户报「电脑死机/PadLend 崩溃」。松手后仍可能卡在这个状态。
- **触发条件**：CAPTURED 状态按左/右 Win。
- **根因**：`passthrough_keys` 默认包含 `VK_LWIN`/`VK_RWIN`，按下被转发给 Windows 打开开始菜单；与此同时遮罩是 topmost 且拦截点击，其他键由 PadLend 吞掉，于是整台机器看起来「冻住了」。这不是崩溃，但观感和崩溃一样。
- **修法**：1.2.0 在 Router 状态机里无条件吞掉 L/R Win 的 down/up：不查 passthrough、不进 keymap、不发送平板；`_swallowed_win` 锁存到 keyup，避免只吞 down 让系统以为 Win 仍按着；`_win_vk` 兼容 `ev.vk == 0` 时用 `scan & 0xFF` 反推。**不要**用删除默认 `passthrough_keys` 的方式修——IDLE 时 Win 键必须正常工作。
- **如何验证 / 回归**：`tests/test_router.py::test_win_key_swallowed_latched_and_passthrough_when_idle`；手动在接管中按 Win，开始菜单不应出现，松手后单击/拖拽正常；交还后 Win 键恢复。
- **相关文件**：`core/router.py:111`、`core/router.py:230`、`core/router.py:1874-1886`、`core/router.py:1924-1931`、`config.py:119-123`、`tablet/keymap.py:32-33`
- **版本**：1.2.0
- **再犯的代价**：这是最容易被当成「程序崩溃」的输入路径：没有栈、日志也正常，用户只会强杀进程；强杀之后又留下 3.1 的遮罩残留，一个坑变成两个。

### 2.2 心跳把按住冲成松开

- **现象**：拖拽/选中文本时突然松开；长按被中断；文件拖到一半掉下。
- **触发条件**：平板端周期性心跳/状态包在按住鼠标时发出。
- **根因**：心跳只发 `[0,0,0,0]`，Router 把 `buttons=0` 当成真实状态覆盖，于是一次心跳就「松开」了。
- **修法**：心跳必须携带当前按键位图；`_neutral_until_release` 在回中/换边期间保持按住；不要把「无位移」编码成「无按键」。
- **如何验证 / 回归**：按住左键拖 5 秒不松，在平板上持续移动，电脑端应保持拖拽；断线重连后以最新一条全量报告为准，不能残留旧按键。
- **相关文件**：`core/router.py:999`、`core/router.py:1320-1325`、`docs/CHANGELOG.md:546`
- **版本**：0.2.8
- **再犯的代价**：拖拽文件/选文本时莫名断开，用户可能丢数据；这类「偶发」最难复现，最后往往被当成平板触控问题。

### 2.3 滚轮 120 单位 vs HID 1 格

- **现象**：平板滚一格，电脑滚了 120 格；或者几乎不动、反向滚动会回跳。
- **触发条件**：把 Windows 原始滚轮单位直接发给 UHID。
- **根因**：Windows 是 120 单位/格，HID 是 1 detent/格；整数除法还会丢掉不足一格的余数。
- **修法**：`_take_wheel_locked` 累加 `_wheel_accum`，按 `WHEEL_UNITS_PER_DETENT` 取整，余数留到下次；进入/退出/急停时清零，避免跨会话串余数。
- **如何验证 / 回归**：慢速滚 1/3 格多次，总位移应等于累计格数；正向后再反向，余数不应反号；`tests/test_router.py` 的滚轮用例。
- **相关文件**：`core/router.py:192`、`core/router.py:1217-1223`、`tablet/uhid.py:5`、`docs/CHANGELOG.md:556`
- **版本**：0.2.7
- **再犯的代价**：滚动要么飞快要么不动，用户会以为平板坏了；余数处理错还会在反向时「回跳一格」，看起来像幽灵输入。

### 2.4 进入接管没有先补发全松

- **现象**：刚接管就误点/误拖；或者从平板交还后，电脑仍处于「按住」状态，下一次点击变成拖拽。
- **触发条件**：进入接管时电脑物理键正按着；或上次退出/断线时没补发 `buttons=0`。
- **根因**：只发移动、不发全量按键状态；进入时先 `warp` 再发状态，顺序反了。
- **修法**：进入前先 queue `buttons=0` 再 `warp` 到入口点；退出、急停、FAULT、stop 四条路径都补发全松；`emergency_stop` 额外释放遮罩、键盘清零、清 keymap。
- **如何验证 / 回归**：按住鼠标进入接管，电脑端不应出现拖拽；四条退出路径各测一次，日志里应能看到 `buttons=0`；异常断线后重新接管，第一次点击必须是单击。
- **相关文件**：`core/router.py:994-1008`、`core/router.py:416-440`、`core/router.py:463-485`、`docs/CHANGELOG.md:408`、`docs/CHANGELOG.md:424`
- **版本**：0.3.8（1.2.0 仍适用）
- **再犯的代价**：误拖窗口/误选文本；更糟的是交还后系统仍认为左键按着，用户点任何东西都变成拖拽，只能重启。

### 2.5 键盘发送在 Router 锁内阻塞鼠标

- **现象**：快速移动鼠标时卡顿，键盘连发时更明显；平板网络稍慢就整体拖影。
- **触发条件**：在 Router 锁内做平板 socket 写。
- **根因**：socket 写可能阻塞，Raw Input 线程等锁，鼠标事件在系统队列里堆积。
- **修法**：发送移到锁外（`_sender` 队列），锁内只改状态和入队；发送线程命名并加 try/except 兜底；绝不在锁内做 I/O。
- **如何验证 / 回归**：连续移动 + 键盘压测，帧间隔不应抖动；断开平板网络时，电脑本地鼠标仍应响应（接管中表现为延迟，而不是死锁）。
- **相关文件**：`core/router.py:1852-1857`、`docs/CHANGELOG.md:557`
- **版本**：0.2.7
- **再犯的代价**：一个慢 socket 拖垮整条输入链路；用户感知是「电脑卡了」，几乎不会归因到平板连接。

### 2.6 音频通道握手顺序写反，控制通道收不到事件

- **现象**：开启「转发平板声音」后连接失败，或连接成功但鼠标键盘完全没反应、日志里控制 socket 读到的是 PCM 字节。
- **触发条件**：`audio=true` 时仍按旧的单通道逻辑先连控制、或只连一个 socket。
- **根因**：scrcpy 5.0.1 的 `DesktopConnection` 在 `audio=true` 时按 **audio → control** 的顺序 accept；先连的那条被当成音频，控制流被当成裸 PCM，控制通道直接坏掉。注意 dummy 字节只发给**第一条** accept 的 socket（1.7.0 时按「两条都读」处理，正是 2.8 的第一个 bug）。
- **修法**：`TabletSession._connect_socket()` 固定先 `_handshake_socket("音频")`、再 `_handshake_socket("控制")`；只有 `audio=false` 才走单通道旧路径。音频 socket 交给 `AudioRelay` 前设 0.5s 轮询超时；控制 socket 保持发送超时。音频通道建立失败时丢弃服务端并按 `audio=false` 重连一次，不允许可选功能拖死键鼠。
- **如何验证 / 回归**：`tests/test_audio_relay.py::test_connect_socket_uses_audio_then_control_order`、`test_connect_socket_without_audio_keeps_single_channel`、`test_restart_without_audio_discards_server_and_clears_flag`；真机开音频后鼠标/键盘事件仍应正常，关闭音频后走单通道。
- **相关文件**：`tablet/session.py:846-931`（握手与顺序）、`tablet/audio.py:49-121`、`constants.py:113-129`、`src-tauri/src/audio.rs:104-166`
- **版本**：1.4.0
- **再犯的代价**：表现像「PadLend 连上了但键鼠全坏」，很容易误判成 UHID 或平板问题；音频和控制一起抓包时才会发现控制流里是 PCM。

---
### 2.7 auto_connect 与显式连接互相 cancel_start

- **现象**：真机（EasyTier 异地组网）上 `devices.connect` 稳定失败，50s 后报「连接超时」，
  日志是 `router.connect_failed attempt=1..6 code=E101 detail=连接后健康检查失败`；Python 与 Rust 实现表现一致。
- **根因**：`auto_connect=true` 时 supervisor 线程会自动发起首连（`_connect_once`），
  用户点「连接」又走 `router.connect_device()`，后者无条件 `stop_session_for_device()` →
  `cancel_start()` 掐掉**正在握手**的那次 start（E105「启动已取消」），teardown 随即杀掉刚起的
  scrcpy 服务端，显式连接拿到一条死通道。EasyTier 每次 adb 往返 300–700ms 把窗口放大到稳定复现；
  USB 本地太快，通常撞不上。
- **修法**：`connect_device` 里先判断"同一 serial 的连接是否正在进行"，是则**复用**（只刷新重试时间，
  不 stop 不 cancel）；目标 serial 不同才走停机切换。另外，会话尚未拿到 `DeviceFacts` 时的写失败
  不再计入 `CONSECUTIVE_WRITE_FAILURES`（否则启动 1 秒就被打成 E106 FAULT）。
- **补丁的补丁**：第一版只比 serial 相等，仍然失败——启动时的自动首连目标 serial 是**空串**
  （配置里还没写），与显式传入的 serial 不等，于是又被当成"切换设备"去取消。正确判据是
  **进行中目标为空（自动首连）或相等都算同一目标**。空串这一层是最容易漏的。
- **再犯的代价**：无线调试连不上、报错却指向"未授权/看不到设备"，排查方向完全被带偏。

### 2.8 audio 模式下控制通道等 dummy，回退重启又丢了 jar

- **现象**：1.7.0 开启「转发平板声音」后，连接一直停在「连接中」，约 30 秒后报连接超时。日志里音频握手正常（重试几次后「音频通道已建立」），控制握手连续「对端在 dummy 字节前关闭」，接着「音频通道不可用，回退为仅控制通道」，回退之后仍然是几十次同样的握手失败。
- **触发条件**：`forward_audio=true`（服务端起两条 socket），并且第一次握手失败触发了 audio=false 回退。
- **根因**：两个 bug 叠加。
  1. scrcpy 5.0.1 的 `send_dummy_byte` 只发给**第一个** accept 的 socket。audio=true 的顺序是音频→控制，而 `connect_socket()` 对两条通道都读 dummy，控制通道必然白等满 `handshake_retry_timeout`（8s）后被判「音频通道不可用」。
  2. `restart_without_audio()` 重启服务端前没有 `push_if_needed()`。服务端带 `cleanup=true`，被杀时会把 `/data/local/tmp/scrcpy-server-manual.jar` 删掉，新服务端 ClassNotFound 秒退，之后每次握手都被立即关闭，一路耗到 `CONNECT_TIMEOUT_S=30` 才失败。
  两个 bug 叠在一起，才表现为「可选功能失败 → 整次连接失败」。
- **修法**：`handshake_socket(label, expect_dummy)` / `try_handshake(..., expect_dummy)` 只在**该通道确实是第一条连接**时读 dummy——audio=true 时音频读、控制不读，audio=false 时单通道仍读；`restart_without_audio()` 在 `server.spawn()?` 前补 `server.push_if_needed()?`（`kill()` 后 `ScrcpyServer.pushed` 已失效，`push_if_needed` 会用 `adb md5` 判断远端还在不在）。
- **如何验证 / 回归**：`cargo test` 的 `audio_mode_does_not_wait_for_dummy_on_control_channel`（dummy 只在第一条也能连上）与 `audio_failure_falls_back_to_control_only`（断言 `pushes == 2`，回退必须重推 jar）；真机开音频应在 2 秒级连上，日志顺序为「音频通道已建立 → 控制通道已建立 → UHID 已创建」。
- **相关文件**：`padlend-core/src/tablet/session.rs`（`handshake_socket` / `try_handshake` / `connect_socket` / `restart_without_audio`）、`padlend-core/src/tablet/server.rs:224`（`push_if_needed`）、`padlend-core/src/tablet/protocol.rs:9`
- **版本**：1.7.1
- **再犯的代价**：开音频就等于连不上，而且现场证据全指向「对端关闭连接」，很容易去查网络、adb 授权或服务端 jar 版本，绕很远。

### 2.9 丢一次鼠标「抬起」，就再也穿不回电脑、平板上还点不动

- **现象**：平板摆在显示器下方（`edge: bottom`）。刚开始正常，跑一段时间后鼠标推进平板还能动，但**往上推到底也回不到电脑**，只能按 `Ctrl+Alt+S` 手动交还；同时在板上**点击完全没反应**（移动、悬停正常）。重启 PadLend 立刻恢复。
- **现场证据**（2.2.2 真机，连续跑了 1.5 小时后）：
  - 事件时间线里只有最开始两次交还是 `captured→returning(exit)`，之后每一次都是 `returning(manual)`（用户按热键）；
  - `adb shell dumpsys input` 里悬停指针的 y 能稳定降到 `0`——说明估算器已经贴到平板顶边，出口条件 `at_edge(Top)` 本身是成立的；
  - 同一时刻平板侧 `touchingPointers=[]`、悬停指针的按键位恒为 0——设备根本没收到点击；
  - 重启引擎（位图归零）后现象立刻消失，说明卡住的是**进程内状态**，不是设备、链路或几何配置。
- **同一事故的第二现场（2.3.0 修出口时冒出来）**：出口能穿了之后，用户报「平板上要双击才算单击」。同一份日志里有 46 次 `[engine] buttons.healed sticky=0x01 physical=0x00`，而平板侧只收到 9 次 `tablet.mouse.btn 0x01` 和 10 次 `0x00`（多出来的一次是会话首包），`cap.start` 全是 `buttons=0x00`。位图卡在 `0x01` 期间平板处于拖拽态；用户紧接着按下左键时位图从 `0x01` 到 `0x01`「没有变化」，路由按「按键未变」不补发按键帧——**这一次按下根本没送到平板**，于是第一次点击被吃掉。
- **根因**：按键状态是 Raw Input 的**粘性位图**——`RI_MOUSE_BUTTON_n_DOWN` 置位、`_UP` 清位（`win/rawinput.rs` → `service/engine.rs` 的 Raw Input 回调）。这条链路没有任何物理真值可核对：锁屏、休眠唤醒、设备重连会切走输入桌面，**此刻发生的抬起永远不会送达**，位图就永久停在按下。于是两个后果同时成立：
  1. `Router::handle_captured` 的出口判定是「`inner.buttons != 0` 或不在入口边就 `overflow = 0` 直接返回」——第一位为真就短路，出口永远不评估；
  2. `enter_captured` 看到 `buttons != 0` 会把 `neutral_until_release` 置真，平板侧按键被静默（`effective_buttons` 恒 0），点击全部丢掉。
  只有重启引擎（位图归零）能恢复，所以现场看起来像「跑一会儿就坏了」。
- **为什么不是 2.2.x 的回归**：出口门、`neutral_until_release`、粘性位图都是 Rust 移植（80cc63c / c5adae1）带过来的，2.2.0 / 2.2.1 / 2.2.2 的 diff 都没碰；2.2.x 只是把机器连续跑起来的时间拉长，更容易撞上这个潜伏缺陷。
- **修法**：新增 `padlend-core/src/win/buttons.rs`——用 `GetAsyncKeyState` 的高位（`0x8000` = 此刻真的按住）读 `VK_LBUTTON/RBUTTON/MBUTTON/XBUTTON1/XBUTTON2`，`reconcile_sticky(sticky, physical) = sticky & physical`，**只清位、绝不凭空造按下**。`engine.rs` 把位图封成 `StickyButtons`，真正清位时打 `[engine] buttons.healed sticky=0x.. physical=0x.. healed=0x..`。**2.3.0 又补了两处**：① 校正从「读位图时顺带做」升级成**独立的 20ms 看门狗**（`spawn_button_watchdog`）——位图非零就与物理状态比对，清掉的位立刻以 `RawDelta{dx:0,dy:0,buttons:healed}` 交给路由，不必等鼠标移动才触发；② **带按键变化的报文直接信任报文本身**（`current_with_physical(changed, …)`），不再拿 `GetAsyncKeyState` 复核，否则刚按下的那一键会被几毫秒的时序差剪掉。排障用 `PADLEND_RAW_DEBUG=1` 按设备名打印 `[engine] raw.btn dev=… abs=… flags=0x… mask=0x… phys=0x…`。
- **为什么取交集而不是照抄物理状态**：Raw Input 报文比 `GetAsyncKeyState` 早到几毫秒，「物理上按住了、位图还没置位」是正常时序，照抄会把用户真按住的那一路剪断。只清「物理上没按住、位图里却有」的位，既修掉卡死又不误伤。
- **回归测试**：`service/engine.rs` 的 `sticky_buttons_follow_down_and_up` / `sticky_buttons_stay_stuck_without_the_up_packet`（丢抬起 → 位图卡死，即本 bug 的现场）/ `heal_clears_only_physically_released_buttons` / `heal_keeps_a_real_hold_and_never_invents_presses`；`win/buttons.rs` 的位图拼装与 `reconcile_only_clears_bits`；2.3.0 再加 `packet_that_carries_a_button_change_is_trusted`、`plain_movement_packet_heals_a_lost_up`、`watchdog_heal_ignores_the_packet_throttle`；另补了 `logic/router.rs` 的 `top_edge_exit_works_when_tablet_hangs_below_the_monitor`——出口用例过去只有右边缘（垂直侧），上下边零覆盖。
- **相关文件**：`padlend-core/src/win/buttons.rs`（新）、`padlend-core/src/service/engine.rs`（`StickyButtons` / `spawn_button_watchdog`）、`padlend-core/src/win/rawinput.rs`（`device_name`）、`padlend-core/src/logic/router.rs`（出口判定里的按键短路）
- **版本**：2.3.0
- **第一版为什么没修干净**：校正挂在「读位图」上，而路由只在鼠标移动时才读位图；用户点击时鼠标恰好不动，卡住的位图正好把这一下吞掉。**状态类的修复要自带定时驱动（看门狗），不能依赖别的动作顺带触发**——否则修好的只是「有动作时的那条路」。
- **再犯的代价**：症状是「进得去、回不来、平板点不动」，但现场所有可见指标（RTT、背压、上报率、指针坐标）全部正常——很容易去查比例校准、显示器拓扑或遮罩，绕很远。这类「没有证据的输入异常」，先问一句：这份状态有没有物理真值可以比对？

## 3. Windows 遮罩与光标

### 3.1 交还后遮罩残留，透明层盖住屏幕

- **现象**：鼠标交还后，屏幕上仍有一层透明遮罩：光标不显示、点击无效、窗口无法聚焦；有时重启 PadLend 才恢复。
- **触发条件**：1.1.2 在 RPC 线程池线程里调用 `release/hide`；或 sidecar 进程卡死但没退出。
- **根因**：遮罩窗口属于 **Python sidecar 进程**（类名 `PadLendCursorMaskWindow`，标题 `PadLend Cursor Mask`），不是 Tauri 窗口。1.1.2 的窗口只在创建它的线程处理 `WM_CLOSE`，而 RPC 线程池线程没有消息泵 → `DestroyWindow` 永远不会执行，窗口留了下来。**进程边界要记牢**：sidecar 真正退出时 Windows 会销毁它的所有窗口（已用 `os._exit` + `FindWindowW` 返回 `None` 验证）。所以看到残留，只可能是二选一：sidecar 还活着但卡住；或窗口创建后没有被跟踪、销毁路径找不到它。
- **修法**：用专用线程 `padlend-mask-win`（daemon，自带 `PeekMessage` 消息泵）创建/销毁所有遮罩；销毁直接向窗口线程投递 `DestroyWindow`；投递失败时先 `ShowWindow(SW_HIDE)` 把屏幕抢回来，再 `PostMessageW(WM_CLOSE)` 兜底；`release()` 幂等，可重复调用。
- **如何验证 / 回归**：`tests/test_mask.py` 的跨线程释放用例；交还后用 Spy++ / `EnumWindows` 搜类名应为 0；强杀 sidecar 后窗口应立刻消失（反过来证明进程边界）；连续进出 20 次不应残留。
- **相关文件**：`win/mask.py:101-102`、`win/mask.py:578-601`、`win/mask.py:645-654`、`win/mask.py:968-993`、`docs/CHANGELOG.md:9-17`、`docs/CHANGELOG.md:21-25`
- **版本**：1.1.2
- **再犯的代价**：用户电脑「看得见但点不动」，只能强杀；强杀又可能留下 sidecar 子进程，问题从「一个窗口」升级成「一组进程」。

### 3.2 1.1.2 建窗重入产生未跟踪的 topmost 窗口

- **现象**：屏幕上叠了多层遮罩；交还后仍有残留；日志出现「遮罩线程 5.0s 未响应，退回调用线程执行」。
- **触发条件**：1.1.2 创建窗口时 DWM/开始菜单卡住，超过 `_MASK_THREAD_TIMEOUT_S`（5s）。
- **根因**：`create_mask_window` 把 `CreateWindowExW` + `SetLayeredWindowAttributes` + `ShowWindow` + `SetWindowPos(HWND_TOPMOST)` 全放在一个阻塞调用里，`hwnd` 要等函数返回才记录；`_run_on_mask_thread` 超时后在**调用线程**重跑创建，而原任务稍后也在遮罩线程跑完 → 第二个 topmost 窗口无人跟踪，释放时找不到它。
- **修法**：1.2.0 拆分创建与配置：`create_mask_window` 只建窗并返回 `hwnd`；`configure_mask_window` 再做 alpha/Show/SetWindowPos/回读 topmost。`_create_windows` 拿到 `hwnd` 后**先 append 到 `self._windows` 再 configure**，这样配置阶段卡住也能被释放路径找到；超时不再回调用线程重跑，直接抛 `TimeoutError`（任务已被取走时明确说「仍在执行」）。
- **如何验证 / 回归**：`test_create_timeout_does_not_build_a_second_window`、`test_configure_failure_tears_down_registered_window`；人为在 configure 前 sleep，`EnumWindows` 应只有 1 个类名窗口；超时后进程应仍能退出，不留窗口。
- **相关文件**：`win/mask.py:473-501`、`win/mask.py:503-532`、`win/mask.py:906-949`、`win/mask.py:1051-1087`、`tests/test_mask.py:586`、`tests/test_mask.py:605`
- **版本**：1.2.0
- **再犯的代价**：未跟踪的 topmost 窗口没有任何句柄可释放，只能杀进程；多层遮罩会让 DWM 合成变慢，表现为全屏闪烁/卡顿。

### 3.3 系统光标永久隐藏（ShowCursor 计数）

- **现象**：退出 PadLend 后 Windows 光标永久消失，重启才恢复。
- **触发条件**：多次进出接管；或在非创建线程调用 `ShowCursor`。
- **根因**：`ShowCursor` 是**进程级计数**，`ShowCursor(FALSE)` 必须等量 `TRUE` 才能恢复；加上跨线程 `DestroyWindow` 失败，计数永远回不来。
- **修法**：彻底移除 `ShowCursor`。遮罩窗口在 `WM_SETCURSOR` 里 `SetCursor(None)` 并 return 1；`set_cursor_hidden` 只调 `SetCursor`/`LoadCursorW`；`release()` 无条件 `ClipCursor(None)`（`ImportError` 静默，属于解释器关机）。
- **如何验证 / 回归**：`test_set_cursor_hidden_never_touches_show_cursor`；连续进出 20 次后光标仍在；退出后切到任务管理器/其他程序，光标应正常。
- **相关文件**：`win/mask.py:17`、`win/mask.py:628-638`、`win/mask.py:645-654`、`docs/CHANGELOG.md:479-482`
- **版本**：0.3.4（1.2.0 仍适用）
- **再犯的代价**：系统级光标消失是「P0 观感」故障，用户会直接卸载；而且重启才能恢复，口碑损失远大于功能缺陷本身。

### 3.4 topmost 假成功：任务栏压住遮罩、光标重新出现

- **现象**：接管期间任务栏/开始菜单盖住遮罩，光标重新出现；或点击穿透到桌面。
- **触发条件**：其他 topmost 窗口抢 Z 序；`SetWindowPos` 返回成功但实际没生效。
- **根因**：只调一次 `SetWindowPos` 并相信返回值；窗口样式里没有 `WS_EX_TOPMOST`。
- **修法**：创建样式自带 `WS_EX_TOPMOST`；`configure_mask_window` 回读 `window_topmost` 校验，失败重试一次；每次复用遮罩重新置顶；watchdog 每秒检查，`topmost=False` 时 `_reassert_topmost`，光标可见时 `_refresh_cursor`，日志限流为 `mask.repair topmost=... visible=... active=...`。
- **如何验证 / 回归**：打开任务栏/开始菜单再接管，遮罩应仍在最上层；日志不应持续刷 `mask.repair`；把遮罩手动 `SetWindowPos(HWND_NOTOPMOST)` 后，1 秒内应被 watchdog 拉回。
- **相关文件**：`win/mask.py:61`、`win/mask.py:503-532`、`win/mask.py:1218-1241`、`win/mask.py:1243-1253`、`docs/CHANGELOG.md:34-35`
- **版本**：1.1.1
- **再犯的代价**：遮罩失效等于「接管期电脑还能被误操作」，是数据安全问题；用户不会报「遮罩没置顶」，只会报「点了别的窗口」。

---

## 4. 崩溃与失效安全

### 4.1 「按 Win 键→崩溃」未能复现，现场证据不足

- **现象**：用户报告按 Win 键后 PadLend 崩溃/电脑死机；但日志目录没有 `crash-*.log`、没有 `faulthandler-*.log`，WER 和事件日志里也没有 PadLend 记录。
- **触发条件**：接管中按 Win（与 2.1 同一条路径）。
- **根因**：**没有拿到真实崩溃栈，未能复现**。当时的屏幕会话已锁定，无法回放；现有证据只能证明「输入路径会把机器带进假死外观」，不能证明进程真的崩了。把 2.1 的 Win 键修复当成「崩溃已修复」是过度归因。
- **修法**：1.2.0 从输入层消除该路径（CAPTURED 期间吞 Win，见 2.1），同时保留 `crash-*`/`faulthandler-*` 作为判定依据。文档和问题单要写「未能复现/证据不足」，并列出残余风险：锁屏/远程桌面下 Raw Input 与遮罩行为可能不同；低完整性进程的钩子/托盘可能被系统拒绝；真崩溃可能被 WER 吞掉而没有落盘。
- **如何验证 / 回归**：按 2.1 做手动回归；若再次收到报告，要求提供 `%APPDATA%\PadLend\logs\` 全目录（含 `padlend.log`、`crash-*`、`faulthandler-*`）、WER 报告/内存 dump、复现录屏，以及复现时是否锁屏/远程桌面、按的是左 Win 还是右 Win。这些证据才能把「假死」和「真崩溃」分开。
- **相关文件**：`core/router.py:1874-1886`、`core/crash.py:71-97`、`TROUBLESHOOTING.md`（日志位置）
- **版本**：1.2.0
- **再犯的代价**：把「未复现」写成「已修复」会关闭错误的问题单；下次真崩溃时没有基线证据，无法定位，也无法判断是不是同一个问题。

### 4.2 Python 关闭被守护线程截断

- **现象**：退出后 `exit.clean` 没更新，下次启动报「上次未正常退出」；或者 sidecar 已退出但 adb 没停、遮罩没释放。
- **触发条件**：退出时 Python 进程被较快终止，`_clean` 还在跑。
- **根因**：1.1.2 及更早，`service/api.py` 用 **daemon 线程** `service-shutdown` 执行 `_clean`，主线程不 join；解释器退出会直接截断 daemon 线程，收尾只做了一半。
- **修法**：1.2.0 teardown 同步化、幂等：`Runtime.stop` 加锁 + 标志，`service.shutdown` 串行化，调用方等待完成；重复调用直接返回。顺序固定为 keyboard_hook → router → cursor_watch → rawinput → session → mask → raw_debug → adb。
- **如何验证 / 回归**：连续启动/退出 20 次，`exit.clean` 每次更新、任务管理器无 `padlend-service.exe`、无 adb forward 残留；`app.shutdown` 后日志应有 `service.stopped`；重复调用 shutdown 不应报错。
- **相关文件**：`service/api.py:103`、`service/api.py:194-214`、`main.py:247-284`、`service/server.py:269-272`
- **版本**：1.2.0
- **再犯的代价**：「退出不干净」会累积成僵尸 sidecar/端口占用，下一次启动连不上；用户只能重启电脑，且问题看起来像「PadLend 坏了」。

### 4.3 首次运行就报「上次未正常退出」

- **现象**：全新安装第一次启动，日志就写「检测到上次未正常退出，执行强制清理」；或者每次启动都触发清理。
- **触发条件**：配置目录为空，首次启动。
- **根因**：1.1.2 及更早，`_stale_cleanup` 只看 `config.yaml` 是否存在来判断 `had_config`；而 `service/api.py` 在首次启动时会**先 save 默认配置**，等 cleanup 跑的时候 `had_config` 已是 True，于是「有配置 + 没有 exit.clean」被当成异常退出。
- **修法**：1.2.0 改为由调用方在写配置之前判定 `first_run` 并传入：`had_config = not first_run and C.config_path().exists()`；首次启动直接 touch marker 返回，不告警、不清理。
- **如何验证 / 回归**：删除 `%APPDATA%\PadLend` 后首次启动，日志不应出现该 warning；正常退出后重启也不应出现；只有强杀后重启才应出现。
- **相关文件**：`main.py:125-176`、`service/api.py:128-139`
- **版本**：1.2.0
- **再犯的代价**：首启就「强制清理」会污染日志、掩盖真正的异常退出；如果清理碰到用户文件，还会变成数据损失。

### 4.4 崩溃后没有证据链

- **现象**：程序「消失了」，没有弹窗、没有日志，用户只能描述「突然没了」。
- **触发条件**：原生崩溃、线程内未捕获异常、启动阶段失败。
- **根因**：没有统一钩子；frozen 模式下 stderr 不可见；异常只打到控制台。
- **修法**：1.0.0 起安装 `sys.excepthook` / `threading.excepthook` + `faulthandler`（`all_threads=True`），分别写 `crash-YYYYmmdd-HHMMSS-<pid>.log` 和 `faulthandler-*.log`；启动失败弹窗并落盘；日志目录 `%APPDATA%\PadLend\logs`，2MB 轮转保留 3 个。
- **如何验证 / 回归**：在主线程/子线程各抛一次未捕获异常，检查 `crash-*`；用本地测试触发原生崩溃，检查 `faulthandler-*` 是否含全线程栈；确认日志不会无限增长。
- **相关文件**：`core/crash.py:1-15`、`core/crash.py:71-97`、`core/crash.py:100-120`、`main.py:409-438`、`docs/TROUBLESHOOTING.md:7-28`
- **版本**：1.0.0
- **再犯的代价**：没有栈就只能猜；用户报「崩溃」时，无法区分 Python 异常、原生崩溃，还是 2.1 的假死。

---

## 5. DPI 与多显示器

### 5.1 DPI 感知晚于建窗，遮罩只盖住一部分

- **现象**：高 DPI 下遮罩只盖住屏幕一部分，或整体偏移；鼠标坐标和遮罩对不上。
- **触发条件**：进程未设置 Per-Monitor V2 就创建窗口/读坐标。
- **根因**：默认 DPI 虚拟化，`GetCursorPos`/窗口矩形返回逻辑坐标，`CreateWindowExW` 又按逻辑尺寸缩放；两者叠加就错位。
- **修法**：启动最早处调用 `set_dpi_awareness`：优先 `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`，失败回退 `SetProcessDPIAware`；遮罩线程再 `SetThreadDpiAwarenessContext(PMv2)`；所有几何统一用物理像素。
- **如何验证 / 回归**：125%/150%/200% 缩放各测一次，遮罩边缘应与显示器边缘重合；跨不同 DPI 显示器拖动，落点不偏；启动日志应能看到 DPI 模式。
- **相关文件**：`main.py:91-99`、`win/dpi.py:86-120`、`win/mask.py:523-539`
- **版本**：1.0.0
- **再犯的代价**：高 DPI 是默认配置，不测就等于大多数用户遮罩错位；修起来却只需一行初始化，属于「最贵的低级错误」。

### 5.2 物理坐标与逻辑坐标混用

- **现象**：多屏不同缩放时，鼠标落点偏一段；穿屏后坐标跳到另一块屏的错误位置。
- **触发条件**：混用 `GetCursorPos`、Qt/窗口逻辑坐标、`GetMonitorInfo` 物理矩形。
- **根因**：Windows 的窗口坐标受 DPI 虚拟化影响，只有 `rcMonitor` 和 Raw Input 是物理像素；一旦在某个环节用了逻辑坐标，后面全错。
- **修法**：统一走 `win/dpi.py` 的物理坐标 API；`win/desktop.py` 只用 `rcMonitor` 的并集；Router 内不做 DPI 换算；遮罩用物理矩形 `SetWindowPos`。
- **如何验证 / 回归**：双屏 100% + 150%，在每块屏边缘各穿一次；`tests/test_mask.py:458` 负原点用例；日志打印的坐标应为物理值，不能出现 1.25/1.5 的缩放痕迹。
- **相关文件**：`win/dpi.py:146-200`、`win/desktop.py:9-21`、`win/mask.py:453-471`、`win/mask.py:503-532`
- **版本**：1.0.0
- **再犯的代价**：偏几十像素就会点错按钮；跨屏场景下用户无法判断是平板延迟还是坐标错误，问题单会反复来回。

### 5.3 接管中显示器拓扑变化

- **现象**：接管中拔掉/接入显示器、改分辨率后，鼠标锁在旧屏幕，或落点全错。
- **触发条件**：显示器拓扑变化（插投影、切扩展/复制、改缩放）。
- **根因**：缓存的显示器列表/吸附段失效；`ClipCursor` 仍指向旧矩形。
- **修法**：`_check_desktop_locked` 比较显示器签名，变化时 `desktop.refresh()`；CAPTURED 状态走 `_begin_return_locked("display")` 主动交还，再校验 placement；不要静默继续用旧坐标。
- **如何验证 / 回归**：接管中切换投影模式/改分辨率，应自动交还且遮罩释放；重新接管落点正确；日志应有 `display` 原因的 return。
- **相关文件**：`core/router.py:1584-1604`、`core/router.py:2143-2157`、`win/desktop.py:314-323`
- **版本**：1.0.0（1.2.0 仍适用）
- **再犯的代价**：用户演示/开会时插投影必触发；锁在旧坐标会让鼠标「消失」，只能强杀。

### 5.4 负坐标副屏

- **现象**：副屏在主屏左侧/上方时，遮罩不显示或位置镜像错。
- **触发条件**：虚拟桌面原点为负。
- **根因**：代码假设 `(0,0)` 是左上角；RECT 归一化/宽高计算用错符号。
- **修法**：以虚拟桌面并集为坐标系，允许负 origin；宽高用 `right-left`/`bottom-top`；裁剪矩形按物理坐标；测试覆盖负原点。
- **如何验证 / 回归**：把副屏拖到主屏左侧，接管应正常；`test_clip_rect_handles_negative_origin_monitor`；遮罩边缘不应超出副屏。
- **相关文件**：`win/desktop.py:9-21`、`win/mask.py:453-471`、`tests/test_mask.py:458`
- **版本**：1.0.0
- **再犯的代价**：双屏用户里「副屏在左」很常见；遮罩缺失时点击会穿透，属于安全问题。

---

## 6. Tauri 与托盘

### 6.1 托盘退出只隐藏窗口，进程还在

- **现象**：点托盘「退出」后窗口消失，但进程还在；再启动提示已在运行、端口被占。
- **触发条件**：`ui.close_to_tray=true`（1.2.0 当时**非默认**，用户在设置/向导里显式开启）时点退出。当时默认是 `false`（`config.py:141`），所以这是「开了托盘模式」才会踩到的坑；**2.5.4 起默认已改为 `true`**（现 `config.rs` 的 `UiConfig::default`），行号也以 1.2.0 当时的位置为准。
- **根因**：1.1.2 及更早，托盘退出走前端 `window.close()`；`lib.rs` 的 `CloseRequested` 看到 `close_to_tray` 就 `prevent_close()` + `hide()`，根本没有退出。窗口关闭和进程退出被混成了同一个动作。
- **修法**：1.2.0 增加显式 `quit_app` 命令（`src-tauri/src/commands.rs:50-53`）：先 `bridge.shutdown()` 同步停 sidecar，再 `app.exit(0)`；托盘 `quit` 直接走同一路径（`src-tauri/src/tray.rs:68-72`），前端 `quitApp()` 也改为调它（`src/lib/actions.ts:309-315`），不再 `window.close()`。关窗（X）仍按 `close_to_tray` 分支：`false`（默认）停 sidecar 后退出，`true` 才隐藏。
- **如何验证 / 回归**：托盘退出后任务管理器无 `PadLend.exe`/`padlend-service.exe`，`exit.clean` 更新，下次启动正常；`close_to_tray=true` 时点 X 只应隐藏、托盘可唤回，默认 `false` 时点 X 应退出且 sidecar 同步停（`lib.rs:52-67` 的两个分支各测一次）。
- **相关文件**：`src/lib/actions.ts:309-315`、`src-tauri/src/tray.rs:33`、`src-tauri/src/tray.rs:68-72`、`src-tauri/src/commands.rs:50-53`、`src-tauri/src/lib.rs:52-67`、`config.py:141`
- **版本**：1.2.0
- **再犯的代价**：「退不掉的程序」会被用户强杀，sidecar 和遮罩一起失控；这也是 4.2 的常见诱因。

### 6.2 close_to_tray 把窗口生命周期和 sidecar 生命周期缠在一起

- **现象**：关窗后 sidecar 继续跑，遮罩/热键仍在；或者反过来，sidecar 被 8s 超时强杀，Python 没机会清理（遮罩释放最坏要等 5s）。
- **触发条件**：关窗 vs 退出的语义混用；`bridge.shutdown` 等 8s（80×100ms）后强杀。
- **根因**：窗口生命周期和 sidecar 生命周期绑在一起；`CloseRequested` 的 hide 分支只隐藏窗口，不通知 sidecar。
- **修法**：语义固定为：hide 不动 sidecar；quit 必须先 `service_shutdown` 再 `app.exit`；bridge 只在 quit 时发 `app.shutdown`，8s 内没退出才 `child.kill()`（随后 taskkill /T /F 清进程树）——这是最后手段，不能当正常路径。
- **如何验证 / 回归**：关窗后 sidecar 应仍在（托盘可用、热键正常）；托盘退出后 sidecar 应在 8s 内退出（正常通常远快于此），日志有 `service.stopped`；强杀 Tauri 窗口不应留下孤儿 sidecar（或明确记录这是兜底）。
- **相关文件**：`src-tauri/src/bridge.rs:151-167`（8s 上限）、`src-tauri/src/bridge.rs:151-188`、`src-tauri/src/lib.rs:52-67`、`service/server.py:244-247`、`service/server.py:269-272`
- **版本**：1.1.0（1.2.0 明确语义）
- **再犯的代价**：两个生命周期缠在一起，任何一边改动都会制造「幽灵 sidecar」或「退出被截断」，而且两边日志各说各话。

### 6.3 托盘图标「看起来在」，实际 Shell 没接受

- **现象**：托盘图标不显示，但代码认为注册成功；或退出后图标残留。
- **触发条件**：Explorer 重启、低完整性进程、`Shell_NotifyIconW` 失败。
- **根因**：0.3.x（Qt 托盘）的 `isVisible()` 只反映请求状态，不反映 Shell 是否真的接受，错误被吞掉。1.x 起托盘改由 Tauri Rust 侧创建（`src-tauri/src/tray.rs`），Python 的托盘代码已退役；`win/trayprobe.py` **当前没有任何 runtime 调用点**，只是保留的手工诊断模块。
- **修法**：需要验证 Shell 是否接受图标时，**手工**调用 `win.trayprobe.probe_icon()`：它用 message-only 窗口挂一个探针图标再摘掉，直接读 `Shell_NotifyIconW` 返回值与 `GetLastError`（`native_ok=False err=5` = 被 Explorer 拒绝，常见于低完整性）；顺带读注册表里的 `ExecutablePath`。探针结果只用于诊断，不要当用户可见状态，也不要以为应用启动时会自动跑它；若要重新接入运行时，必须先补调用点和测试。
- **如何验证 / 回归**：在诊断脚本/REPL 里手工调 `probe_icon()` 能看到 `native_ok` 与错误码；**正常运行时日志不应出现 `native_ok`**（没有调用点）；Tauri 托盘本身用 `tray.rs` 的菜单项验证（含「退出 PadLend」）；打包后 hidden import 仍应包含 `win.trayprobe`。
- **相关文件**：`win/trayprobe.py:1-14`（docstring 明说无 runtime 调用）、`src-tauri/src/tray.rs:1-33`、`tools/build_sidecar.py:57`、`docs/TROUBLESHOOTING.md:53`
- **版本**：0.3.18（历史 Qt 行为；1.x 起托盘在 Rust，本模块仅诊断）
- **再犯的代价**：托盘是唯一入口，图标没了用户只能杀进程；「假成功」会让日志一直显示正常，排查方向全错。

### 6.4 第二实例不唤回原窗口

- **现象**：双击图标没反应，或者开出第二个实例抢热键/端口。
- **触发条件**：已有实例在托盘/隐藏；Tauri 单实例插件与 Python 互斥量不一致。
- **根因**：只做进程级互斥，没做「唤回」；或者两套单实例机制各自为政。
- **修法**：Python 用 `Global\PadLend.SingleInstance` 互斥量 + `Global\PadLend.Activate` 命名事件；Tauri 侧用 single-instance 插件负责 show + set_focus + emit `app:present`；第二实例启动后立刻退出。
- **如何验证 / 回归**：隐藏窗口后再次启动，应恢复原窗口而不是新进程；任务管理器只有一个 `PadLend.exe`；托盘菜单仍可用。
- **相关文件**：`win/single_instance.py:1-8`、`win/single_instance.py:51-55`、`src-tauri/src/lib.rs:22-30`、`docs/CHANGELOG.md:150`
- **版本**：1.0.2
- **再犯的代价**：双实例会争抢 Raw Input 钩子和 adb forward，表现为输入重复/错乱，极难排查。

### 6.5 只有开关、没有实现的「显示指针幽灵」

- **现象**：设置页有「显示指针幽灵」开关，切换后屏幕边缘没有任何变化；用户以为功能坏了，维护者以为只是画得太淡。
- **触发条件**：打开设置 →「杂项」，切换该开关并保存。配置会写入 `ui.show_pointer_ghost`，mock 也返回成功，但运行时没有任何绘制代码。
- **根因**：功能只落地了配置字段、类型、设置页 schema、mock 和文档（`config.py`、`src/api/types.ts`、`src/lib/configSchema.ts`、`src/api/mock.ts`、README/DESIGN），缺少渲染器、状态和事件链路。属于「先暴露 UI、后写实现」的典型空开关。
- **修法**：1.2.1 直接删除该开关及其全部代码与文档承诺；`config.py` 解析旧配置时显式 `pop("show_pointer_ghost")`，旧 `config.yaml` 不会触发「未知配置项」告警。没有新增替代设置。
- **如何验证 / 回归**：`rg "show_pointer_ghost"` 只应命中 `config.py` 的兼容丢弃和对应测试；设置页「杂项」不再出现该开关；带该键的旧配置能正常加载、保存后键消失且无 warning。
- **相关文件**：`config.py:339-348`（旧键静默丢弃）、`tests/test_config.py:14-21`（旧配置兼容测试）、`src/lib/configSchema.ts`（开关已删）
- **版本**：1.2.1
- **再犯的代价**：空开关会让用户反复尝试并怀疑整个设置页；如果以后补实现，旧配置里的 `false`/`true` 还会被误读成用户意图，增加迁移成本。

---

## 7. 打包与发布
### 7.1 版本号三处手工同步，只校验了一处

- **现象**：安装包/关于页/exe 属性版本不一致；release 通过了，但 `tauri.conf.json` 还是旧版。
- **触发条件**：发版只改 `padlend/__init__.py`。
- **根因**：版本号有三个来源：`padlend/__init__.py`、`package.json`、`src-tauri/tauri.conf.json`；`release.yml` 只校验 tag 与 Python `__version__`。
- **修法**：发版清单三处一起改；`tools/release.py` 以 `padlend.__version__` 为唯一事实源；建议在 CI 增加三处一致性检查，避免只靠人记。
- **如何验证 / 回归**：`python -c "import padlend; print(padlend.__version__)"`、`package.json`、`tauri.conf.json` 三处一致；安装包属性/关于页/文件名一致；tag 与三处一致。
- **相关文件**：`padlend/__init__.py:11`、`package.json:4`、`src-tauri/tauri.conf.json:4`、`.github/workflows/release.yml:36-44`、`tools/release.py:34`
- **版本**：1.0.0（1.2.0 仍适用）
- **1.7.0 更新**：Python 已移除，版本号只剩 `package.json`、`src-tauri/tauri.conf.json`、
  `src-tauri/Cargo.toml`、`padlend-core/Cargo.toml` 四处；发版脚本与 `release.yml` 统一以
  `tauri.conf.json` 为事实源，其余三处靠人同步。
- **再犯的代价**：用户装了两个版本无法区分；自动更新/问题单对不上版本，排障先输一半。

### 7.2 sidecar 解析失败，回退到开发期 Python

- **现象**：安装后启动报「服务未找到」，或直接回退到 `python -m service.server` 然后失败。
- **触发条件**：打包漏了 sidecar，或 exe 改名/移动。
- **根因**：`resolve_service` 有一串候选路径，最后回退到开发期 Python；frozen 环境没有 Python，回退只会把「缺文件」变成「看不懂的 Python 错误」。
- **修法**：打包时 `externalBin` 带 target triple 后缀；`tauri.conf.json` 与 `build_sidecar.py` 的输出名必须一致；发版前在**干净机器**上跑安装包，而不是只跑 `tauri dev`。
- **如何验证 / 回归**：解压 zip 后直接运行 `PadLend.exe`，日志应显示 sidecar 路径；把 sidecar 改名应报明确错误而不是静默回退；安装版同样验证。
- **相关文件**：`src-tauri/src/bridge.rs` 的 `resolve_service()`、`src-tauri/tauri.conf.json` 的 `externalBin`、`tools/build-core.ps1`
- **版本**：1.1.0
- **1.7.0 更新**：Python 回退分支已删除，找不到引擎时直接 `spawn` 失败并把
  `无法启动业务服务 ...` 交给界面显示；`externalBin` 只剩 `binaries/padlend-core`。
- **再犯的代价**：开发机永远复现不了，用户一装就废；这类问题通常到发布后才发现。

### 7.3 资源清单双轨，安装版与 zip 版不一致

- **现象**：zip 版能用，NSIS 安装版缺 jar/adb；或反之。
- **触发条件**：只测一种分发形态。
- **根因**：`tauri.conf.json` 的 `resources` 与 `tools/release.py` 的 `collect_files` 是两份清单，容易漂移。
- **修法**：两份清单尽量从同一份 manifest 生成；至少发版前各装一次；jar 推送前按 `vendor/SHA256SUMS` 校验，缺失就报 E103，不要静默继续。
- **如何验证 / 回归**：安装版和 zip 版分别检查 `vendor/`、`platform-tools/`、`THIRD_PARTY_NOTICES`；启动后能连设备；校验失败路径有明确提示。
- **相关文件**：`src-tauri/tauri.conf.json:45-54`、`tools/release.py:101-134`、`tablet/server.py:84-99`
- **版本**：1.1.0
- **再犯的代价**：缺 jar 时用户看到的是 E103/连接失败，不会知道是打包问题；两种形态的 bug 报告还会互相矛盾。

### 7.4 Windows 上 npm 需要 shell，控制台需要 UTF-8

- **现象**：CI 在 Windows 上 `npm` 调不起来；或中文路径/日志乱码。
- **触发条件**：`subprocess` 直接执行 `npm.cmd`；控制台代码页不是 UTF-8。
- **根因**：Windows 的 `.cmd` 不是 PE，`CreateProcess` 不能直接执行；Python 默认用 locale 编码。
- **修法**：`shell=True` 执行 npm；`_force_utf8` 设置 UTF-8 环境；CI 的 `env` 里显式设 `PYTHONIOENCODING: utf-8`。
- **如何验证 / 回归**：在中文 Windows 上跑 `python tools/release.py --build`；CI 日志无 `UnicodeEncodeError`；路径含中文也能打包。
- **相关文件**：`tools/release.py:37-43`、`tools/release.py:55-62`、`.github/workflows/ci.yml:13-36`
- **版本**：1.1.0（1.2.0 仍适用）


## 12. 1.7.0 补录：移除 Python 侧踩到的坑（2026-11-15）

> 1.7.0 把 Python 实现与 Python 构建工具链整体删除，发版脚本第一次改用 PowerShell。

### 12.1 `git mv` 到已存在的目录，fixture 被套了两层

- **现象**：迁移后出现 `padlend-core/tests/fixtures/fixtures/router_scenarios.json` 这种双层路径，
  测试找不到向量文件。
- **根因**：目标目录 `padlend-core/tests/fixtures/` 已经存在（放着 `config_*.json`），
  `git mv tests/fixtures <target>` 会把源目录整体塞成子目录。
- **修法**：把内容摊平到 `padlend-core/tests/fixtures/`；`tablet_vectors.rs`、
  `rawinput_vectors.rs`、`logic/router.rs` 三处引用改用 `CARGO_MANIFEST_DIR` 拼
  `tests/fixtures/...`，不再依赖进程工作目录。
- **如何验证 / 回归**：`cargo test --manifest-path padlend-core/Cargo.toml` 通过，
  且在任意 CWD 下运行都通过。

### 12.2 Windows PowerShell 5.1 读无 BOM 的 UTF-8 脚本：中文注释吃掉语法

- **现象**：`powershell -File tools\release.ps1` 报 `Missing expression after ','`、
  `Unexpected token '}'`，报错位置都紧跟在中文注释之后；同一个文件在 `pwsh` 7 下正常。
- **根因**：Windows PowerShell 5.1 按系统 ANSI 代码页读没有 BOM 的 `.ps1`，UTF-8 中文被
  拆成乱码，行尾的括号/反引号被吞掉，于是整段语法失效。
- **修法**：`.ps1` 一律存成 UTF-8 **带 BOM**：
  `[IO.File]::WriteAllText($p, $c, (New-Object System.Text.UTF8Encoding($true)))`。
  注意用编辑器/工具改完文件会丢 BOM，改完要补回去。
- **如何验证 / 回归**：`$null = [ScriptBlock]::Create((Get-Content -Raw $p))` 能解析；
  `powershell -NoProfile -File` 与 `pwsh -File` 都能跑通。

### 12.3 `Join-Path [Environment]::GetFolderPath(...) "..."` 参数绑定失败

- **现象**：`A positional parameter cannot be found that accepts argument 'Microsoft Visual Studio\Installer\vswhere.exe'`。
- **根因**：`Join-Path` 的位置参数不能直接跟方法调用，方法调用没加括号时整串被当成第一个参数。
- **修法**：方法调用加括号：`Join-Path ([Environment]::GetFolderPath("ProgramFilesX86")) "..."`。

### 12.4 `bundle/nsis` 留着旧安装器，`*-setup.exe` 抓到上一个版本

- **现象**：1.7.0 的 `dist/PadLend-1.7.0-setup.exe` 是 20.17 MB——实际是 1.6.0 的包
  （新包 5.59 MB），sha256 自然也对不上。
- **根因**：`tauri build` 输出到 `src-tauri/target/release/bundle/nsis/`，旧版本安装器不会
  被清掉；脚本用 `-Filter "*-setup.exe"` 取 `[0]`，按名字排序 1.6.0 排在 1.7.0 前面。
- **修法**：按版本过滤 `("PadLend_" + $Version + "_*-setup.exe")` 并校验文件名含当前版本；
  `dist/` 里旧的 `PadLend-*` 在打包前清掉，避免被 `make_sha256` 一起算进
  `SHA256SUMS.txt`（1.1.x 遗留产物就是这么混进去的）。

## 13. 1.7.2 补录：音频链路与 adb 连接（2026-11-15）

### 13.1 Windows 上 accept() 出来的 socket 继承 listener 的非阻塞标志

- **现象**：开启「转发平板声音」后平板确实静音了（scrcpy 采音时会把设备调成静音），
  但电脑完全没声音。引擎日志只有一句
  `[tablet.audio] 音频播放器写入失败，后续音频将丢弃: 远程主机强迫关闭了一个现有的连接。 (os error 10054)`，
  每次会话「已转发」的字节数只有几百字节。
- **根因**：外壳的 `AudioServer` 为了能定时检查停止标志，把监听套接字设成了非阻塞
  （`listener.set_nonblocking(true)`）。Windows 上 `accept()` 返回的连接会**继承**这个
  非阻塞标志，于是播放线程里的 `tcp.read()` 立刻返回
  `WSAEWOULDBLOCK (os error 10035)`，`play_connection` 直接返回错误并丢掉连接；
  引擎下一次 `write_all` 就收到 `10054`。1.4.0 起音频一次都没播出去过，只是以前没人
  同时开着音频和控制通道验证。
- **修法**：连接一进来先 `tcp.set_nonblocking(false)`，再用读超时控制等待；
  读循环另外把 `WouldBlock` 当「等 2ms 再读」而不是致命错误。
- **如何验证 / 回归**：`shell.log` 里应看到「收到头部 → 输出设备 → 播放已开始」，
  且引擎的 `[tablet.audio]` 不再出现「播放器写入失败」；`cargo test` 不受影响。

### 13.2 `adb connect` 的链路不随会话 teardown 关闭

- **现象**：点「断开连接」甚至退出 PadLend 之后，`adb devices` 里平板还在，
  看起来「无线调试根本没断开」。
- **根因**：`adb connect host:port` 建立的连接属于 adb server，会话 teardown 只做了
  `pkill` 服务端与 `adb forward --remove`，从来没有 `adb disconnect`。
- **修法**：新增 `padlend-core/src/tablet/adb_links.rs`，`Adb::connect()` 成功时登记
  `host:port`（`already connected` 不登记，表示链路是别人建的），`Adb::disconnect()`
  时注销；`devices.disconnect` 与 `Engine::shutdown()` 调
  `Engine::release_adb_connections()` 逐条 `adb disconnect`（3 秒超时，失败只记日志）。
- **如何验证 / 回归**：断开/退出后 `adb devices` 不再列出该端点；用户手动
  `adb connect` 的端点不会被 PadLend 断开。

### 13.3 GUI 进程里的 eprintln 等于扔进虚空

- **现象**：排查上面两条时，引擎侧服务日志齐全，外壳侧一行都没有——播放器为什么退出、
  选的哪个输出设备、是不是没有音频设备，全都无从判断。
- **根因**：Tauri 外壳是 `windows_subsystem = "windows"` 的窗口进程，没有控制台，
  `eprintln!` 写进空句柄，谁也看不到。
- **修法**：新增 `src-tauri/src/shell_log.rs`，外壳日志写到
  `%LOCALAPPDATA%\PadLend\shell.log`（与引擎的 `service.log` 同目录，超过 1 MiB
  轮转成 `shell.log.1`），并在启动时安装 panic hook。以后外壳侧的问题先看这个文件。
- **如何验证 / 回归**：启动应用后 `shell.log` 至少有一行「===== PadLend x.y.z 外壳启动 =====」。

### 13.4 scrcpy 5.0.1 的音频默认是 opus，不是裸 PCM

- **现象**：13.1 修完，电脑确实出声了，但全是爆音/杂音（像麦克风炸麦）。
- **根因**：scrcpy 5.0.1 服务端音频默认 codec 是 **opus**；PadLend 的服务端命令行只传了
  `raw_stream=true`，那是视频侧的旧开关，5.0.1 已经不认它。于是音频 socket 上是一条
  Ogg Opus 流（旁路抓包首 16 字节为 `50 4C 41 55 80 BB 00 00 02 00 00 00 10 00 00 00`
  接 `4F 70 75 73 48 65 61 64` = `OpusHead`），被播放器当 48 kHz/2ch/16bit 裸 PCM 播。
  数据量也能看出来：12 秒只有 156 KB（约 104 kbps，正是 opus 码率），而裸 PCM 应是
  48000×2×2×12 ≈ 2.3 MB。
- **修法**：`constants::scrcpy_server_args()` 在 `audio=true` 时追加 `audio_codec=raw`，
  服务端改走 AudioRecord 裸流分支、不写 codec 头。修后同样 12 秒收到 1.9 MB，
  首字节直接是采样。
- **如何验证 / 回归**：`server.rs` 的 `command_uses_configured_port_version_and_audio`
  断言命令行含 `audio_codec=raw`；`constants.rs` 的 `scrcpy_server_args_matches_python`
  断言带音频时比不带音频多这一个参数。想复现字节级检查时，用
  `PADLEND_AUDIO_PORT=<端口>` 起引擎、脚本在那个端口收字节，看开头是不是 `OpusHead`。
- **顺带记一笔**：`raw_stream` 保留着没删——它对 5.0.1 无害（未知/视频选项被忽略），
  删掉也不会让音频变 raw；音频侧只认 `audio_codec`。

## 14. 1.7.3 补录：自动连接不经过 devices.connect（2026-11-15）

### 14.1 事实镜像开关只挂在 devices.connect 上，自动首连就成了「已连接但界面未连接」

- **现象**：`auto_connect=true` 打开应用，supervisor 几秒内就把平板连上了（能控制、平板有反应），
  但设备页、标题栏、托盘全显示「未连接」，设备详情一片空白；手动点一次「连接此设备」之后就正常了。
- **根因**：`Engine::facts_ready` 是一道闸门——`poll_facts_once()` 第一行就检查它，没开就直接返回。
  这道闸门只在 `devices.connect`（`service/api.rs` 的 `devices_connect`）里被 `enable_facts()` 打开。
  而 `auto_connect` 的首次连接由 `Router::start()` 里的 supervisor 线程完成，**完全不经过**这个 RPC，
  于是闸门一直关着：`app.bootstrap` 的 `facts` 恒为 `null`、`connected` 恒为 `false`，
  `facts` 事件也永远不推。界面只能显示未连接。
- **修法**：`Engine::open()` 启动 Router 之前，若配置里 `device.auto_connect` 为真就先 `enable_facts()`；
  `devices_connect` 里的那次保留（关掉自动连接后手动连仍要能用）。
- **如何验证 / 回归**：起一个独立引擎（`--config` 指向 auto_connect=true 的临时配置），
  不调任何 RPC，8 秒后发一条 `{"id":1,"method":"app.bootstrap","params":{}}`，
  应答里应是 `connected=true` 且 `facts.serial` 有值；事件流里也应看到 `"event":"facts"`。
- **教训**：凡是「只有某条 RPC 才会打开的开关」，都要确认自动路径（supervisor / 定时器 / 回调）
  是不是也走那条 RPC。这一次的表现是「功能正常、界面骗人」，比功能坏掉更难被发现。

## 15. 1.7.5 补录：托盘菜单的两个「点了没反应」（2026-11-15）

### 15.1 「打开配置…」「打开日志目录…」被 capability 的空 scope 全拒

- **现象**：托盘右键点「打开配置…」，什么都不打开，右下角提示「无法打开：undefined」。
- **根因**：前端用的是 `@tauri-apps/plugin-opener` 的 `openPath()`，最终 invoke
  `plugin:opener|open_path`。这个命令是 scope 敏感的：先按 capability 里该权限的 scope 过滤路径。
  `src-tauri/capabilities/default.json` 里只写了字符串形式的 `opener:allow-open-path`，Tauri 的 ACL
  清单对它的描述是 “Enables the open_path command without any pre-configured scope.” —— 空 scope
  等于什么都不允许，所以任何路径都被拒。
- **为什么提示是 undefined**：Rust 侧返回 `Err(String)`，Tauri 以**裸字符串** reject；前端
  `catch (error) { (error as Error).message }` 对这种值取不到 `message`，于是显示 undefined。
- **修法**：外壳自己加 `#[tauri::command] pub fn open_path(path: String)`（`src-tauri/src/commands.rs`），
  内部直接调 `tauri_plugin_opener::open_path()`，不走 ACL；`src/api/client.ts` 改用这个命令，
  并用 `normalizeError()` 把字符串包成 `Error`。capability 里那行无用的 `opener:allow-open-path` 一并删掉。
- **接着踩的第二个坑**：改完命令后「打开配置…」还是没反应——这台机器上 `.yaml` 根本没有文件关联
  （`cmd /c assoc .yaml` → File association not found）。更坑的是 ShellExecute 对这种情况
  **返回成功却什么都不启动**：`Start-Process config.yaml` 无异常、无窗口、无进程，所以
  「先试系统关联、失败再兜底」的写法永远不会触发兜底（第一版就是这么写的，日志里一条都没有）。
  修法：`open_path` 直接按扩展名判断，文本类（yaml/yml/json/log/txt/ini/md/conf/csv）交给
  `notepad.exe`，目录与其他文件才走系统关联。
  验证问题时一定要区分「命令没跑到」「scope 拒了」「系统静默忽略」三层，不然会一直怀疑代码。
- **教训**：Tauri 2 里凡是「scope 敏感」的插件命令（opener / fs / shell …），只写字符串权限名往往等于
  **空 scope = 全拒**；要么在权限里配 `{ "identifier": ..., "allow": [{ "path": ... }] }`，要么在自己的
  命令里调插件 Rust API。另外：`invoke` 的 reject 值不一定是 Error，统一 `normalizeError` 再取 message。

### 15.2 窗口收在托盘时，托盘里开对话框的菜单项看不见效果

- **现象**：点窗口 X 收进托盘后，右键托盘点「关于」「运行诊断…」「首次设置向导…」，屏幕没反应。
- **根因**：这三项都是把 `openDialog(...)` 交给前端渲染成应用内 Modal，托盘事件里只 emit、没有把窗口
  唤回前台；窗口隐藏时对话框照常渲染，但不可见。
- **修法**：`src-tauri/src/tray.rs` 的 `on_menu_event` 在 emit 前判断 action，属于这三项就先
  `window.show()` + `unminimize()` + `set_focus()`。
- **教训**：托盘菜单里凡是「结果落在主窗口里」的项，点击时都要先把窗口唤回来，否则用户只能判断为坏了。

## 16. 1.7.6 补录：旋转平板，布局页不跟着转（2026-11-15）

### 16.1 画布尺寸从来没跟设备事实同步过

- **现象**：平板转成竖屏后，标题栏/设备页显示「竖屏 · 2136×3200」，但「桌面布局」里的矩形还是横的。
- **根因**：`src/features/layout/DesktopCanvas.tsx` 把平板尺寸放在 `tabletSizeRef`，初值写死
  `DEFAULT_TABLET = { 3200, 2136 }`，**唯一会改它的地方是双击平板**（`onDoubleClick` 里交换一次宽高）。
  引擎通过 `facts` 事件报来的真实宽高只用于文字标签，画布几何一律按写死的那套算，所以旋转永远不生效。
  另外 `orientation` 事件只写了一条日志，没有更新 store 里的 facts，旋转瞬间界面会短暂维持旧方向。
- **修法**：加一个 `useEffect` 监听 `facts.width/height`，变化时写进 `tabletSizeRef` 并 `setSizeNonce`
  触发重算；尺寸变化后再跑一次 `fitRef.current()` 重算视野（否则竖屏平板会跑到画布外）。标签改成读画出来
  的尺寸（`size.width/height`），双击预览时也不会出现「写着竖屏却是横的」。`orientation` 事件同时写 facts。
- **教训**：凡是「引擎报状态、界面画几何」的地方，几何必须从状态推出来；用 ref + 常量默认值兜底时，
  一定要留一条从真实状态同步的路径，否则表现是「状态对了但画面不对」，很容易被误判成引擎没检测到。

### 16.2 GitHub「检查更新」别只靠 REST API

- **现象**：第一版检查更新（只请求 `api.github.com/repos/.../releases/latest`）在真机上总是报
  「GitHub 接口限流，请稍后再试」——403。
- **原因**：未认证的 REST API 每个出口 IP 每小时 60 次，共享网络/代理很容易耗尽；`Invoke-WebRequest`
  与 WebView2 都复现。
- **修法**：主路径改成跟随网页重定向 `https://github.com/<repo>/releases/latest`（200 后 `response.url`
  就是 `/releases/tag/v1.4.0`，不消耗 API 配额），拿到 tag 后用 REST API *尽量*补发布说明与资产列表；
  API 401/403/限流都只是「没有详情」，不影响版本判断。没有资产列表时按本仓库发布命名约定推算
  `releases/download/<tag>/PadLend-<版本>-setup.exe`。
- **教训**：给桌面应用做「查最新版本」时，网页重定向是最便宜可靠的信号源；REST API 只当详情增强。

## 17. 1.7.7 补录：快捷键「能改文本但不生效」（2026-11-15）

### 17.1 三段各自为政：JS 写死、引擎写死、前台双触发

- **现象**：设置页的快捷键输入框能改、能保存（config.yaml 里文本确实变了），但不管改成什么，
  实际生效的永远是 `Ctrl+Alt+S` / `Ctrl+Alt+Q`，并且窗口在前台时按一次等于没按。
- **根因**（三条叠加，只修任何一条都不够）：
  1. `src/hooks/index.ts` 的 `useHotkeys()` 把这两个组合键**写死在 JS** 里，只监听 window keydown，
     窗口收进托盘就完全不响应；
  2. `padlend-core/src/win/hotkeys.rs` 的 `register_all` 也**写死**了 `(0x1001, VK_S)`/`(0x1002, VK_Q)`，
     配置文本从来没有任何代码去 `parse`；
  3. 前台时 JS 与引擎 `RegisterHotKey` **同时**处理同一次按键，切换两次 = 净效果为零。
- **修法**：
  - 全局热键只交给引擎：新增 `HotkeyAction` 枚举（id / config 键 / 中文名 / 取值全挂在一起），
    `install_hotkeys` 遍历它逐个 `parse_combo` 后注册；`config.save` 走 `Engine::apply_live_config`
    → `install_hotkeys`（先 `*lock = None` 让旧 `HotkeyManager` Drop 时 UnregisterHotKey，再重装新的）。
  - 前端删掉 `Ctrl+Alt+S/Q` 分支，只保留 `Ctrl+,`；设置页从「文本框」换成录制控件，
    写出的文本与引擎 `parse_combo` 同一套规则（`src/lib/hotkeys.ts`），非法组合（只 Shift、
    小键盘乘号…）当场拒绝并提示。
  - 另外补了一条：注册被别的程序占用时（`RegisterHotKey` 返回 0x80070581），热键模块只在 stderr 打一行，
    界面上表现为「设置里填了但按不动」。现在 `install_hotkeys` 会把没注册上的动作汇总成一条 HOTKEY 日志，
    明确写「可能已被其他程序占用，换一个组合键再试」。
- **教训**：「配置能改」不等于「配置生效」——凡是配置驱动的行为，必须有一条从配置到运行期的路径，
  而且只能有一个执行者。两处同时处理同一次输入，表现往往不是重复，而是**互相抵消**。

### 17.2 Router 的 `cfg` 曾是不可更新的构造期快照

- **现象**：改鼠标倍率 / 上报频率 / 键盘拦截 / 剪贴板同步之后要重启 PadLend 才生效。
- **根因**：`Router::new` 里把 `Config` 整个存进 `cfg: Config`，运行期没有任何写入口；
  `config.save` 只调 `SessionPort::sync_config`（音频 / 熄屏 / 端口 / 指针速度这几项）。
- **修法**：`cfg: RwLock<Config>` + `pub fn update_config`，`config.save` 之后
  `Engine::apply_live_config()` 依次 `router.update_config`、`session.sync_config`、`install_hotkeys`。
  15 处 `self.cfg.*` 改成 `self.cfg().*`（读锁，中毒取回内层）。
- **教训**：Rust 没有 Python 那种「会话与配置共享同一个可变对象」的便利，**构造期快照就一定要留热更入口**，
  否则界面写着「保存后立即生效」而实际要重启。顺带把「哪些项重连才生效」按引擎真实读取时机标在设置项上。

### 17.3 「关于」从对话框搬成页面后，托盘事件要改切页

- **现象**：托盘「关于 PadLend…」点了没反应（旧实现是 `openDialog('about')`，而 `DialogId` 已删掉 'about'）。
- **修法**：`src/store/events.ts` 的 `handleTrayAction` 改成 `setPage('about')`；`tray.rs` 里本来就有的
  「先 show + unminimize + set_focus」保持不变。菜单项与托盘共用同一套 action，不需要改两处。
- **教训**：把对话框升级成页面时，除了 `PageId`/`App.tsx` 路由，还要把所有 `openDialog('x')` 调用点
  （托盘、菜单、快捷键、向导）一起搜一遍；Token 化的 id 集合是编译期能兜住的，字符串 action 不能。

## 18. 1.7.8 补录：为什么「双击 Ctrl」不能当普通热键（2026-11-15）

### 18.1 RegisterHotKey 不收裸修饰键

- **现象**：用户想把「接管 / 交还」设成连按两下左 Ctrl。设置页的录制控件、校验和引擎的
  `parse_combo` 都要求「修饰键 + 主键」，直接填 `Ctrl` 被拒。
- **根因**：Windows 的热键注册只有 `RegisterHotKey(hwnd, id, fsModifiers, vk)` 一种形态，
  `fsModifiers` 是修饰位、`vk` 必须是主键。按下 Ctrl 而后面没有主键时，系统认为用户正在组组合键，
  **不会**派发 `WM_HOTKEY`；把 `vk` 填成 `VK_CONTROL` 也不会得到「只按 Ctrl 就触发」的效果。
- **修法**：双击改由**键盘钩子的按键序列**识别，并且刻意和热键路径分开：
  - 配置照旧是字符串（`Ctrl+Ctrl`），`win::double_tap::parse_double_tap` 只认「两个相同修饰键」；
  - 判定放在 `win::double_tap::DoubleTapMatcher` 里：只统计按下、同族修饰键、间隔 ≤ 400ms；
  - 真正的动作 `std::thread::spawn` 出去执行，钩子回调里只做一次 `try_lock` + 比较。
- **教训**：给桌面应用做「组合键」功能时先想清楚底层 API 的能力边界；`RegisterHotKey` 表达不了
  「双击」「连按」这类序列，硬塞只会得到「注册成功但永远不触发」。这类需求属于输入观察，不属于热键注册。

### 18.2 双击识别必须被普通按键打断

- **坑**：最初只按时间窗判断，结果「先按 Ctrl、再按 C（复制）、400ms 内再按 Ctrl」被当成双击，
  接管状态在正常打字时乱跳。
- **修法**：`DoubleTapMatcher::feed` 对任何**非修饰键**的按下直接清空等待状态；换修饰键
  （Ctrl 之后按 Alt）也重新计数。左右 Ctrl 视为同一族（用户不会在意自己按的是哪一边）。
- **教训**：状态机式的手势识别，要显式定义「什么事件作废」。只定义「什么事件成立」的写法，
  在真实输入里几乎一定会误判。

### 18.3 钩子回调里不要做动作，只做判定

- **约束**：低级钩子回调超时（默认 300ms）会被 Windows **静默摘钩**，PITFALLS 2.5 早有记录。
- **做法**：双击命中后不直接切状态、不发 RPC，而是 `Weak<Engine>::upgrade()` + `thread::spawn`，
  把 `fire_hotkey` 丢到普通线程；回调里只有 `try_lock`（绝不阻塞等锁）和原子操作。
- **教训**：所有「在钩子里顺便做点事」的想法都要先问一句「这件事会不会阻塞」；按键序列识别可以放钩子里，
  执行动作不行。

## 19. 1.7.10 补录：指针还在屏幕中部就交还 PC

| 项 | 内容 |
| --- | --- |
| 版本 | 1.7.10 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`drain` / `sender_frame`）、`padlend-core/src/constants.rs`（`PACKETS_PER_FRAME`） |

### 19.1 现象与证据

- **现象**：接管平板后把指针往上推，平板光标明明还在屏幕中上部（约 30%–60% 高度），控制权就交还给了 PC。
  偶发，同一块平板有时正常、有时提前，所以用户描述成「有时候不知道为什么」。
- **插桩**：`PADLEND_ROUTER_DEBUG=1` 下在 `sender_frame` 里打印 `send.frame n=<本帧条数> burst=<其中 burst 条数> dx/dy`，
  在 `enter_captured` 里打印 `cap.burst queued=<队列长度> pin=<pin 条数>`。真实日志：
  `cap.burst queued=22 pin=13` → `send.frame n=22 burst=21 dx=-465 dy=-2443`，
  即**入口的对齐报文（warp + 顶边 pin）22 条全挤在同一帧里发出**。
- **根因**：Linux evdev 每个设备的环形缓冲只有 `EVDEV_BUF_PACKETS = 8` 个 packet，写满后内核**丢最旧的包**，
  并给读端一个 `SYN_DROPPED`。`router.drain()` 里 `burst` 报文走的是 `while burst { pop; push }`，
  **完全不受 `MAX_BATCH` 限制**；22 条一口气写完，平板指针实际只走了一小段。
  而估计器仍然按「已经发出」的条数累计位移，于是模型比真实指针超前几百像素 —— 向上推进时模型先到 `y=0`，
  触发交还，真实指针却还在中上部。丢多少包取决于时序，所以表现为「有时候」。
- **旁证**：修复前连续 4 轮「下移 500px → 交还 → 重新接管」，第 1/2 轮光标回到顶部，第 3/4 轮停在
  设备高度 1560 / 1892（约 73% / 88%）。单事件慢速移动（20 次 ×30px、3ms 间隔）时队列只有 1 条/帧，
  `getevent` 收到的 REL_Y 条数完全对得上，不丢包。

### 19.2 修法

- `constants::PACKETS_PER_FRAME = 4`：一帧最多 4 条报文，**burst 同样受限**；ring 是 8，留一半余量让
  InputReader 把队列排空。`drain()` 改成按帧取最多 4 条，剩下的留在队列里下一帧继续（非接管期的 burst 仍整批丢弃）。
- 入口 22 条报文现在分 6 帧发出：`n=4 burst=3` / `n=4` / `n=4` / `n=4` / `n=4` / `n=3`，总位移不变。
- 单测：`drain_sends_at_most_four_packets_per_frame`（10 条排队 → 4 / 4 / 2，队列空后发心跳）；
  测试台的 `flush()` 改成「连续出帧直到队列排空」，避免仍按「一帧发完」写断言。

### 19.3 教训

- **凡是「一口气发一批输入事件」的地方都要问一句对端能不能吃下**：HID 侧的缓冲远小于应用层队列，
  溢出时内核只丢包、不报错，发送端完全无感。
- **估计器（航位推算）的前提是「发出的每一条都生效」**。一旦链路可能丢包，模型就会漂移，
  而漂移在闭环里不可观测 —— 这类系统必须有一个「已知状态的重同步点」（这里的入口顶边 pin），
  并且要保证这个重同步动作本身不会被丢。
- 本机实测：估计器按 `xscale=1.312` px/count 计，而平板真实位移约 2.86 px/count（光标截图 + 点击标尺两路互证），
  比例本身就差 2 倍以上，所以**只能靠入口对齐把误差闭环掉**，不能指望模型长期准确。
- 调试手法沉淀：`send.frame` 插桩 + `find_cursor3.ps1`（整屏 1/4 下采样找橙色光标 bbox）+
  平板上的点击标尺页（`pl.html` 显示最后一次 click 的坐标），三者互证比盯着截图猜可靠得多。
- 陷阱：`/dev/input/eventN` 每次会话都会变，先 `adb shell dumpsys input | grep -A2 PadLend` 取当前 Path，
  别复用上次的编号（曾把键盘 event12 当鼠标盯了一轮）。

## 20. 2.0.0 补录：修饰键「按下了却抬不起来」

| 项 | 内容 |
| --- | --- |
| 症状 | 用 Ctrl+Alt+S 接管后，键盘很多按键「失灵」或「对不上」：字母键变成菜单快捷键，方向键乱跳 |
| 现场 | `GetAsyncKeyState(VK_LMENU)=0x8000`：左 Alt 处于**系统级按下未抬起**状态；粘滞键/筛选键都没开，键盘布局正常 |
| 根因 | 低级键盘钩子按「**当时的状态**」决定是否吞键 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`prepare_key` / `Inner::passed_keys`） |

### 20.1 为什么抬起会被吞

组合键 `Ctrl+Alt+S` 的时序跨了状态边界：

1. `Ctrl` 按下 —— 此时还是 IDLE，钩子放行，Windows 记录「Ctrl 已按下」；
2. `Alt` 按下 —— 同上，放行；
3. `S` 按下 —— 热键触发，状态切到 CAPTURED；
4. `Ctrl` / `Alt` **抬起** —— CAPTURED 期间钩子一律吞键（`keyboard.suppress_pc = true`），抬起事件被吃掉了。

于是 Windows 的世界里 Ctrl 和 Alt 永远按着。Alt 被系统当成菜单修饰键，之后敲字母都变成
「Alt+字母」的菜单访问键 —— 用户看到的就是键盘大面积失灵。这类「不对称吞键」还会制造
粘滞的 Shift（大写锁死）、粘滞的 Win（开始菜单反复弹出）等问题。

### 20.2 修法：抬起必须跟随按下的决定

- `Inner` 新增 `passed_keys: HashSet<i32>`：记下「**按下被放行给 Windows**」的 vk。
- `prepare_key` 拆成外壳 + `prepare_key_inner`：外壳先处理抬起 —— 只要这个 vk 在
  `passed_keys` 里，抬起就**无条件放行**并移除记录；按下则按判定结果写入/清除该集合。
  `track_safety`（Ctrl/Alt 左右侧集合）留在外壳里，保证提前返回时不会漏掉状态维护。
- Win 键同理：以前 `swallowed_win` 只记「被吞的按下」，若按下被放行、抬起时已在 CAPTURED，
  抬起仍会被吞，开始菜单会卡在按下状态。
- 单测 `key_release_follows_down_decision`：IDLE 放行 Ctrl 按下 → 接管 → 抬起必须放行；
  而被吞下的键，抬起仍然吞（保持原行为）。

### 20.3 教训

- **吞键必须成对**：任何「按下/抬起」两个事件各自判定的拦截逻辑，都要么按 vk 记住决定，
  要么在状态切换时把当前按下的键补发抬起。系统级的修饰键状态是全局的，弄脏了影响整台机器。
- 用户描述「键盘对不上」时，先量 `GetAsyncKeyState` 的 0x8000 位，比反复猜布局快得多；
  确认卡住后可以直接 `keybd_event` 补 keyup 救场。

## 21. 2.0.0 补录：xscale 不是真实的 px/计数（指针校准）

| 项 | 内容 |
| --- | --- |
| 症状 | 交还 PC 的位置与「感觉」对不上；换一台平板或改指针速度后估计器明显漂移 |
| 根因 | 估计器用 `xscale`（屏幕密度比，本机 1.312）换算，而 Android 指针速度在更上层、读不到 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`model_scale` / `calibrate_*`）、`padlend-core/src/config.rs`（`motion.px_per_count`） |

### 21.1 实测差多少

同一台平板、同一个 `pointer_speed = 0`：光标截图 + 平板上的点击标尺页两路互证，
真实位移约 **2.4–2.9 px/PC 像素**（≈2.9 px/计数），而 `xscale` 只有 1.312 px/计数。
而且这个比例随**速度**变化（Android 指针加速）：同一段距离快推测得 3.54，慢推 2.25。
所以航位推算做不到长期准确，只能「把误差闭环掉 + 用实测比例把模型拉近一点」。

### 21.2 校准流程（设置 → 鼠标 → 指针校准）

1. `pointer.calibrate_begin`：把平板指针**钉到左上角**（14 条 `(-127,-127)` 报文，PointerController
   到边会夹住，多余计数不累积），估计器同步归零到 `(0,0)`，清零计数；
2. 用户往下推，`handle_captured` 里把**真正发出的 HID 计数**累加到 `calib_dx/dy`（有符号，来回抵消）；
3. 用户按热键交还，`begin_return` 关掉计数窗口；前端每 400ms 轮询 `pointer.calibrate_state`；
4. `px/计数 = 平板高 ÷ 累计计数`，写进 `motion.px_per_count`；估计器**就地换比例**
   （`update_config` 里只改 `scale`，不重置位置 —— 重置会制造新的分叉）。

### 21.3 教训

- **能被测量的常识值不要写死**：`xscale` 只是「屏幕密度比」，不是「指针位移比」；
  凡是跨过一层别人的输入栈（Android PointerController）的换算，都要留一个实测入口。
- 校准时「起点必须已知」：钉到角落比「大概在中间」可靠得多，因为到边可以夹住，
  而中间位置无法验证。**闭环只需要一个可信的重同步点**。
- 校准得到的比例要能**运行期生效**，否则用户还得为了一次标定重连一次，体验上就没人愿意校准了。

## 22. 2.0.0 补录：接管之后全局快捷键全部失效（连「交还 / 急停」也是）

### 22.1 现象

2.0.0 装机走指针校准：点「开始校准」→ 指针被钉到左上角 → 推到平板最底部 → 按对话框第 3 步写的
`Ctrl+Alt+S` 交还 —— **毫无反应**。再按 `Ctrl+Alt+Q`（急停）同样没反应，最后只能把指针往上推出
上边界，让路由器自己交还。

日志里 `hotkeys.registered ids=["0x1001"…"0x1009"]` 说明注册是成功的，但事后 **一条 `cap.end`
都没有、`MANUAL`/`PANIC` 也没有**；用 `keybd_event` 注入真实的左 Ctrl + 左 Alt + S 同样无效。

### 22.2 根因：低级钩子吞掉了修饰键，`WM_HOTKEY` 永远不会来

- 接管时 `keyboard.suppress_pc=true`（默认），低级键盘钩子对**所有**转发键返回 1（吞掉），
  Ctrl / Alt 这些修饰键也不例外（`prepare_key_inner` 里只有「保命字母」S/Q 被放行）。
- `RegisterHotKey` 依赖系统自己的修饰键状态：Ctrl/Alt 的按下事件被钩子吞掉，Windows 认为它们
  **从没按下过**，于是无论后面按什么字母都不会派发 `WM_HOTKEY`。
- `is_safety_letter` 只放行了 **S / Q 两个字母**，修饰键仍在被吞 —— 「保命键」只保住了字母，
  没保住组合键。
- 结论：**接管期间所有全局快捷键都是死的**：交还、急停、平板后退/主页/最近任务/通知栏/电源/音量。
  这个问题 1.x 就在（不是 2.0.0 引入），只是以前交还都靠「把指针推出边界」，没人依赖热键退出。

### 22.3 修法：接管期间由钩子自己比对组合键，不再指望 Windows

- `Router` 新增 `pub struct CaptureHotkey { ctrl, alt, shift, win, vk, action }` 与
  `set_capture_hotkeys()`；`Engine::install_hotkeys` 把 `parse_combo` 解析出的
  `(modifiers, vk)` 同步一份进去（保存配置后重建，旧配置不会残留）。
- `Inner` 增加 `shift_sides`（Shift 左右侧，`track_safety` 一并维护）、
  `capture_hotkey_vk`（记下被吞的主键）、`pending_hotkey`（待执行动作）。
- `prepare_key_inner` 在 CAPTURED 分支里先做组合键匹配：命中就返回 `(true, None)` ——
  **既不发给平板，也不指望 Windows 再派发一次**；动作写进 `pending_hotkey`，
  由 `Router::on_key_action` 在锁外取走。
- 抬起跟按下同一个决定：`capture_hotkey_vk` 记住命中的主键，抬起时照样吞掉，不会漏到平板。
- 键盘钩子改用 `on_key_action`，命中后 `std::thread::spawn(move || engine.fire_hotkey(action))`
  —— 钩子线程里绝不能跑动作（PITFALLS 2.5）。
- 回归测试 `capture_hotkey_fires_while_captured`：CAPTURED 下 Ctrl+Alt+S 返回 `Some(Toggle)`、
  不向平板转发、抬起不再触发；松开修饰键后 S 恢复成普通按键。

### 22.4 教训

- **低级钩子吞键会打断系统级热键**：任何「吞掉修饰键 + 依赖 `RegisterHotKey` / `WM_HOTKEY`」的
  设计都是错的。要么放行修饰键，要么自己识别。
- 自己识别时**必须同时处理抬起**，否则会复刻 2.0.0 上半场的卡键问题（PITFALLS 20）。
- 界面文案里的操作路径要和实现一起验收：对话框写着「按 Ctrl+Alt+S 交还」，就必须真按一次。
- 顺带修：`CalibrationState::px_per_count()` 只认**正计数**。实测把指针推到底边以后继续往上推，
  计数会变成负数（本机 −84），旧公式会算出 `2136/84 = 25.43 px/计数` 这种离谱结果；
  现在返回 0，界面提示「这次没测到有效位移，请重新校准」。



## 23. 2.0.1 补录：校准值不是常数（指针加速），默认值该往哪边偏

### 23.1 现象

用户反馈两条：①「校准出来的值跟手速有关 —— 鼠标动得越快，测出来的 px/计数越小」；
②「px/计数填低一点表现反而更好，不会在屏幕中间就交回 PC」。

### 23.2 为什么

- 校准公式是「平板高 ÷ 累计计数」，而 Android 的指针加速（DESIGN F4：速度系数在更上层、读不到）
  让**同样的物理位移在不同手速下消耗不同数量的计数**：快推时每个计数走得远（测得偏小），慢推相反。
  本机不同次测得 2.4 / 2.55 / 2.77 / 2.86 / 3.54，跨度约 1.4 倍 —— 单点标定必然不准。
- 误差方向不对称，这决定了默认值该偏向哪边：
  - 模型比例**小于**真实比例 → 模型走得慢 → 「到顶」判晚 → 最坏只是交还迟钝；
  - 模型比例**大于**真实比例 → 模型走得快 → 真实指针还在屏幕中间，模型已经到顶 → 中途掉回 PC。
  用户踩的正是后者。

### 23.3 修法

- `motion.px_per_count` 默认值 0（未校准 → xscale 1.312）改为 **2.0**：实测中位约 2.8 偏下 20–30%，
  新装即「只会晚、不会早」。0 仍保留「按分辨率推理论值」的语义。
- 该项在设置页变成可输入数字框（0 或 1–10，保存即生效）；校准对话框只负责测值与填入。
- 校准结果文案改为「实测值当上限，建议再往下调 10–20%」。

### 23.4 教训

- **单点标定 + 非线性系统 = 必然漂移**。只能读到一半的系统，标定值要按「误差方向的不对称性」往安全侧偏，
  而不是追中位数。
- 又一个 `.input { width: 100% }` 覆盖类名宽度的坑：给控件类（`.field-number`）写 width 时，
  选择器必须比 `.input` 更具体（`.slider-input .input.field-number`），否则看起来「加了样式」，渲染上没生效。
- 设置页的字段行原本是「固定标签列 + 剩余宽度」，开关落在第二列开头就停在卡片中间 —— 卡片右半边全空。
  改成 `minmax(0,1fr) auto` 让标签吃掉剩余宽度、控件贴右，才符合「左右两列」的视觉预期。
## 24. 2.0.2 补录：鼠标一顿一顿（每秒一次的 dumpsys input）

### 24.1 现象

用户：「鼠标在平板上会感觉一顿一顿的……有时候好好的在移动，突然平板上的鼠标卡一下，一下子又跳到了
右边一点，移动不是很连续」。PC 侧操作是匀速的，平板上的指针却像丢了帧再追赶。

### 24.2 怎么量出来的（可复用）

- 平板侧直接读内核事件：先 `adb shell dumpsys input | Select-String "PadLend Mouse" -Context 0,2`
  取 `/dev/input/eventN`（**每次重连编号都会变**，而且鼠标/键盘常是相邻号，很容易抓成键盘），
  再 `adb shell "timeout 18 getevent -lt /dev/input/eventN"` 重定向到文件。
- PC 侧用 `mouse_event(MOUSEEVENTF_MOVE, ±2, ±1)` 以**精确 10ms** 间距注入 400 次（spin-wait：
  `while (Stopwatch.Elapsed.TotalMilliseconds -lt $next) {}`，不要用 Start-Sleep —— 分辨率只有 ~15ms），
  同时把每次注入的实际毫秒写 CSV。先按 Ctrl+Alt+S 接管，结束后再按一次交还。
- 分析：按 `SYN_REPORT` 把 getevent 归并成一个 report，只统计稳态段（|x|≤6 且 |y|≤6），输出到达间隔的
  p50/p90/p99/max 与 >25ms、>50ms 的个数。**注入侧 p99 必须一起测**（本轮 10.7–10.9ms），否则说不清
  抖动在 PC 侧还是链路。

### 24.3 结论

- 音频转发**不是**原因：关掉音频后同样出现 ~120ms 尖峰（第一轮 44ms 纯属运气）。
- 平板收到的报文数量基本 1:1（387–399/400），但**到达时间**抖动大：p90 15–17ms、p99 27–31ms、
  偶发 100–125ms 停顿，停顿后紧跟一串（catch-up burst）。这正是「卡一下再跳一步」的观感来源。
- `set_nodelay(true)` 早就在（padlend-core/src/tablet/session.rs:438 一带），传输层不是瓶颈。
- 真元凶：`orientation_loop` 每 1 秒调一次 `device.shell(&["dumpsys", "input"])` —— **完整**的 dumpsys input。
  它在平板上要拿 InputReader 的锁，并把整份 dump（几十 KB）经 adb 传回。实测平板侧的 gap 大致每秒一次
  （10ms 步长下 idx ≈ 99/198/259/298），量级 100ms，与 dumpsys 耗时吻合。注意常量 `ORIENTATION_SCRIPT`
  （带 `grep -m1` 的版本）从 1.7 起就没人用了，真正跑的是完整 dump。

### 24.4 修法

- 朝向轮询：`ORIENTATION_POLL_S` 1.0 → **2.0**；改成
  `dumpsys window displays | grep -m1 -o 'mDisplayRotation=ROTATION_[0-9]*'`（只读 WindowManager 状态，
  输出几十字节），解析 `ROTATION_N` → N/90（与 dumpsys input 的 Viewport orientation 同编号）。
  廉价查询连续失败 3 次才退回旧的 `dumpsys input`，老设备不会因此失去旋转检测。
- **接管期间彻底不查**：`SessionPort::set_capturing(bool)`（默认空实现）由 `Router::change_state`
  在状态迁移时调用，`TabletSession` 存成 `capturing: AtomicBool`，`orientation_loop` 见到就 `continue`。
  交还后下一轮（≤2s）自然补查。理由：dumpsys 真正的代价是**占用 system_server 主线程**
  （输入派发也在里面），换成 window 查询只是把 dump 从 69 KB 降到 26 KB —— 仍然每 2s 卡一次，
  只有在「不需要的时候不查」才能把抖动从接管路径上完全移除。
- 出帧限流：新增 `C::MOVEMENT_PER_FRAME = 2`。`drain()` 里 burst 仍受 `PACKETS_PER_FRAME`(4) 约束，
  普通移动报文稳态 1 条/帧、队列有积压最多 2 条/帧 —— 追赶从「一次 4 条」降到「一次 2 条」，
  指针加速不至于把追赶算成快甩。

### 24.5 教训

- **周期性 adb 命令要先想「它在设备上做了什么」**：`dumpsys input` 不只读一下状态，它会锁输入栈。
  任何 1Hz 的后台查询都值得问一句：能不能换成只读几十字节的那个接口。
- 测抖动必须**同时测注入侧**。少了这一步，就会把 PC 自己的 sleep 精度（~15ms）当成平板的卡顿。
- `/dev/input/eventN` 每次重连都会变，且鼠标/键盘常是相邻编号 —— 每次都要重新查 Path，别抄上一轮的值。

---

## 25. 2.0.3 补录：adb 掉了，界面却一直「已连接」

### 25.1 现象

平板上的键盘突然完全没反应（鼠标其实也一样），但 PadLend 窗口一直显示「已连接 / 已接管」，
电脑这边按 Ctrl+Alt+S 交还也没用 —— 因为**低级键盘钩子还在吞键**，按下的键既没到平板，
也没到 Windows。重启平板上的无线调试（端口从 35071 → 41675 → 44193 变过三次）之后必须手动改
config 才能再连上，自动重连一直撞旧端口。

### 25.2 触发条件

- 平板侧无线调试断过（重开无线调试、平板断网/重启、走开一会儿）→ adb 链路没了，控制通道是
  adb forward 出来的**本地** socket，对端是本机 adb server，本地这条 TCP 不发 FIN/RST。
- 此时 [tablet.session] pointer_speed 复查失败: adb 超时 5s 之类的日志每 10s 刷一条，但
  HealthReport::is_healthy() 只看 alive && socket_ok —— 两样都还是 true。

### 25.3 根因

- **健康判据选错了对象**：socket_ok 反映的是「本地 socket 没报错」，而 adb forward 的本质是
  「本地 socket ↔ adb server ↔ 平板」。中间那一跳断了，本地这一跳照样能写（写进 adb server 的
  缓冲区），所以 socket 层面的健康永远是 healthy。
- **重定位被 facts 挡住**：Engine::maybe_auto_relocate() 的早退条件是 lock(&self.facts).is_some()，
  掉线时 Router 的 inner.facts 不会被清，engine 镜像一直是 Some —— mDNS 重定位一次都不会跑，
  也就不可能发现「同一台平板换了端口」。

### 25.4 修法

- SessionPort::link_probe()（默认为空实现）：TabletSession 实现成跑一条最小 adb 命令
  adb shell echo link-probe，只看通不通。**不能拿 ensure_pointer_speed() 代劳** —— 它把
  「值不是 0」和「adb 超时」都折成 Ok(false)，拿它当心跳会把用户手动改过的 pointer_speed
  误判成断线。
- Router::poll_pointer_speed()（每 10s）先跑探针：失败累计到
  C::CONSECUTIVE_WRITE_FAILURES(3) 次 —— 约 30 秒 —— 就 fault(SocketBroken, "adb 链路连续 N 次无响应")。
  fault() 会 release_mask + 补发键盘全松 + 状态转 FAULT，键盘钩子随之停止吞键。
- Engine::maybe_auto_relocate() 的早退条件补上 && self.state() != "fault"：故障态即断线，
  重定位照跑，1–2 秒内把 config 里的地址换成 mDNS 查到的新端口，随后的 supervisor 重连直接命中。

### 25.5 如何验证 / 回归

- 单测 adb_link_death_faults_even_when_socket_looks_fine（router）：会话自检健康、只有探针失败时，
  前两次不降级、第三次 FAULT、链路恢复后自动重连回 IDLE。
- 真机：连着平板时执行 adb disconnect <ip:port> → 约 30 秒后 UI 转故障、键盘立刻能用 →
  数秒后自动重连回「已连接」。回归时重点看三点：① 故障转换时间（≤35s）② 键盘是否立刻可用
  ③ 恢复后 config.yaml 里的 serial 是否已换成新端口。

### 25.6 教训

- **凡是「代理出来的链路」，健康检查必须打穿到最远端**。本地 socket 的 ESTABLISHED、
  甚至一次成功的 write，都不能证明对端还在。
- 后台心跳要选**最便宜**的那条命令：echo 不碰 system_server；用 dumpsys 当心跳会重演第 24 节的卡顿。
- 自动恢复的每一步都要问一句「哪个条件会让它永远不触发」。facts.is_some() 看着无害，
  却把「断线重定位」整条路径锁死了。

---

## 26. 2.0.4 补录：平板上指针每十秒卡一下（路由线程上的 adb 调用）

### 26.1 现象

在平板上用鼠标，用着用着指针会突然卡住一两秒到好几秒，然后一下跳到新的位置；键盘敲字
也会跟着卡。界面上一直显示「已连接」。

### 26.2 触发条件

平板本身的 system_server 比较忙的时候（这台 HONOR CGA-W00 实测 load average 14+，
`settings get` 单次偶尔要 17.5 秒）。

### 26.3 根因

路由线程每 10 秒做一次 pointer_speed 复查，**同步**跑 `adb shell settings get system
pointer_speed`；失败时再补一条 `settings put` + 再读一次。每个 `adb shell` 的超时是 5 秒，
平板上这条命令一慢就整条卡满。日志里成对出现的就是两次 5 秒：

```
[tablet.session] pointer_speed 复查失败: adb 超时 5s: shell settings get system pointer_speed
[router] session.ensure_pointer_speed 失败 err=E101: pointer_speed 复查失败
```

这段时间路由线程既不 drain 发送队列也不处理新报文 —— 平板上看到的就「指针冻住」。
2.0.3 真机验证：注入 600 次 10ms 间隔的移动，平板 `/dev/input/event12` 收到 **0** 个事件，
而路由日志的 `raw.seen` 计数正常增长（说明钩子收到了，只是没发出去）。

### 26.4 修法

- `TabletSession` 新增后台线程 `padlend-adb-link`（`start_link_watch` / `link_loop`）：
  每 2 秒跑一条 `echo link-probe` 当心跳（不碰 system_server），每 10 秒做一次
  pointer_speed 复查；结果写进 `link_ok` / `pointer_ok` 两个原子量。
- `SessionPort::link_probe()` / `ensure_pointer_speed()` 对真实会话改成**只读缓存**，
  任何情况下都不在路由线程上做 adb IO。
- `Router::restore_pointer_speed()` 在会话报错时直接返回，不再补 `set_pointer_speed`
  的那条 fallback 写命令（它原来也在路由线程上、也会卡 5 秒）。

### 26.5 如何验证

- 引擎单测全绿（568 passed）。
- 真机：注入 400 次移动 → 平板 `/dev/input/event12` 收到 387 个报文（p99 23.9ms、最坏 84ms
  一次）；日志里不再出现
  成对的 5s 超时。
- 回归时重点看：任意 30 秒窗口内 `[router] session.ensure_pointer_speed 失败` 与
  `raw.seen` 的间隔 —— 只要两者在同一时间段交替出现，就说明 adb 调用又跑回路由线程了。

### 26.6 教训

- **输入路径上不能有任何可能阻塞的外部调用**，adb 这种「另一台机器 + 系统服务」的
  调用尤其不行：它的超时是秒级，而输入路径的预算是毫秒级。
- 周期性维护任务（复查、探活、还原）一律放后台线程，前台只读结果。
- 排查「卡一下」要先问「这一下有多长」：5 秒级的冻结不会是抖动，一定是阻塞在某个
  有超时的调用上。




## 27. 2.0.5 补录：朝向轮询问错了地方（window dump 不是廉价查询）

### 27.1 现象

- 用户反馈「从 2.0.2 开始平板会卡死」：先卡顿，然后 adbd 掉线（`ping` 仍通、`adb devices` 空），
  无线调试端口每次掉线都变，最严重时平板黑屏回桌面、只能重启。
- 掉线时引擎照旧 4s 一次重连、每轮推 2.3MB jar：某 17 分钟窗口里推了 21 次。

### 27.2 量出来的代价（HONOR CGA-W00 / Android 17 / 3200x2136，空载与忙时都测了）

| 查询 | 耗时 | 备注 |
| --- | --- | --- |
| `dumpsys window displays`（2.0.2 的「廉价」查询） | **851ms / 1140ms / 8664ms**，忙时 **4745 / 6770 / 7703 / 13416ms** | 只回几十字节，代价全在 dump 本身；全程持有 WindowManager 锁 |
| `dumpsys input`（Viewport 行） | **64 / 68 / 75 / 76 / 100 / 115 / 150ms** | 同样能拿到 `orientation=` |
| `settings get system pointer_speed` | 59 / 92ms | 正常很快，系统忙时会到 17.5s |
| `dumpsys input` 全文 | 65,684 B | 只传回一行就够了 |

### 27.3 根因

- `C::ADB_SHELL_TIMEOUT` 是 5 秒。dump 一旦超过 5 秒，**Rust 侧只杀掉本地 adb 客户端，
  平板上的 `dumpsys` 进程继续跑到底**（最长见过 13.4s）。
- 轮询周期 2 秒 —— 下一轮在上一轮 dump 还没结束时又发一条，几轮就叠成 3~6 份并发 dump，
  全部在 system_server 里抢 WindowManager 锁。平板负载本来就高（load ~15），越叠越慢，
  最终 adbd 被拖死（无线调试掉线、端口变化），极端情况触发厂商 watchdog 重启。
- 接通/接管期间轮询会跳过（2.0.2 加的 `set_capturing`），所以最惨的是「连着但没接管」的常驻状态。

### 27.4 修法（2.0.5）

- 廉价查询换成设备端 grep：`dumpsys input 2>/dev/null | grep -m1 'Viewport.*orientation='`
  （`ORIENTATION_VIEWPORT_SH`），输出一行、65–150ms，解析走原来的 `parse_orientation`。
  **注意**：这个 `sh -c` 写法本身是坏的（见 §30），2.0.6 已改成直接跑 `dumpsys input`。
- `ORIENTATION_POLL_S` 2.0 → **15.0**；失败时周期翻倍退避（15 → 30 → 60s 封顶），
  成功立刻复位。连续 3 次拿不到 Viewport 行才退回完整 `dumpsys input`。
- 删掉 `ORIENTATION_ROTATION_SH` 与 `parse_display_rotation`（连同两条 ROTATION_* 用例），
  换成 Viewport 行的解析用例。

### 27.5 教训

- **「输出很小」不等于「查询很便宜」**：dumpsys 的成本在 dump 本身，不在传输。评估一条设备端
  查询要量端到端耗时，而不是看返回几行。
- **超时 + 周期 = 并发度**：周期必须大于「命令最坏耗时 × 允许并发数」，否则超时杀掉的只是
  客户端，服务端的工作还在继续，两轮之间就叠起来了。
- 轮询一个「用户偶尔才改一次」的状态，周期就该是十几秒级，而不是秒级。


## 28. 2.0.5 补录：换了端口的会话钉死在旧 serial

### 28.1 现象

- 平板上无线调试的端口隔一段时间就换（adbd 重启一次换一次：35071 → 41917 → 41101 → 44387 …）。
- 引擎日志里能看到 `[tablet.mdns] mDNS 找到 1 个 adb 服务: <新端口>`、配置也写回了，
  但紧接着还是 `重连第 N 次失败: … device '<旧端口>' offline` —— 会话继续撞旧地址。
- 用户只能重启 PadLend 才能接上。

### 28.2 根因

- `maybe_auto_relocate` 只做了三件事：改注册表、改 `config.device.serial`、发日志。
- 而**会话是在 `devices.connect` 时按 serial 建好的**（候选地址来自 `engine.config`），
  重连路径 `restart_transport` 复用同一个 `TabletSession`，里面的 serial 是构造时钉死的，
  Router 的 `requested_serial` 也还是旧值 —— 所以新地址永远进不去。

### 28.3 修法

- 重定位成功（`moved` 非空）后，除了写配置，再 `set_requested_serial(new)` 并调用
  `Router::connect_device(Some(new))`：它会停掉旧会话、清 facts、把状态打到 Fault 触发 supervisor
  用新 serial 重建会话。

### 28.4 教训

- **配置改了不等于运行中的对象改了**：凡是「连接时快照」的参数（serial、端口、地址），
  自动迁移之后必须显式重建持有它的对象，否则日志显示「已更新」而实际仍在用旧值。


## 29. 2.0.6 补录：接管期间转屏，界面方向不跟着变

### 29.1 现象

- 平板从横屏转竖屏，界面识别到了；再从竖屏转回横屏，界面一直停在「竖屏 2136x3200」。
- `service.log` 里两条变化记录之间隔了很久，用户以为「没识别到」。

### 29.2 触发条件

- 鼠标还停在平板那边（Router 处于 Captured / 接管中）时转屏。

### 29.3 根因

- 2.0.2 为了不让 `dumpsys` 拖慢指针，在 `orientation_loop` 里写了
  `if self.capturing.load(...) { continue; }` —— **接管期间一次都不查朝向**。
  用户用鼠标操作平板的那几十秒里转屏，引擎全程盲区；
  等把鼠标滑回电脑（状态回到 Idle）之后，下一轮 15s 的查询才补上，
  如果用户这时已经在看界面，就会看到旧方向，感觉是「没识别」。
- 实测证据：连续 36 秒每秒 `ps -A | grep dumpsys` 全是 0（引擎根本没在查），
  而日志里那段时间只有 `cap.start` 和 `tablet.mouse.btn` —— 一直在接管。

### 29.4 修法

- 接管期间不再停摆，只是把周期放宽：`ORIENTATION_CAPTURE_POLL_S = 60.0`（Idle 时仍是 15s）。
  一次 Viewport 查询 65–150ms，一分钟一次不会影响手感。
- `set_capturing(false)`（交还控制权）时抬起 `orientation_wake: AtomicBool`；
  `sleep_interruptible` 每 50ms 分片检查一次，看到就立刻返回并补一次查询 —— 交还后 ≤1s 就能更新。
- 轮询周期统一由 `orientation_interval(capturing)` 计算，接管状态切换时重置周期。

### 29.5 如何验证

- `cargo test --manifest-path padlend-core/Cargo.toml`：新增 `orientation_interval_backs_off_while_capturing`。
- 真机：接管中把平板转 90°，60s 内界面方向与分辨率跟着变；把鼠标滑回电脑后 1s 内也会立刻纠正一次。

### 29.6 教训

- **「省一次查询」和「看不见变化」之间要选后者能接受的那个**：输入路径上确实不能高频 dump，
  但低频不等于零次。取消轮询前先想清楚「用户在这种状态下还会不会改这个东西」。
- 交还/接管这类状态切换是最好的补查时机，用唤醒标志比调小周期更划算（既不增加常态开销，又能立刻响应）。
- 排障时「我采了 36 秒一次都没有」比日志更能定性：日志没有记录 ≠ 没发生，进程采样才是硬证据。

## 30. 2.0.6 补录：`device.shell(&["sh", "-c", "... | grep ..."])` 只会执行第一个词

### 30.1 现象

- 平板转屏识别时灵时不灵：横屏 → 竖屏认到了，竖屏 → 横屏没认到。
- 引擎日志里没有「朝向变化」，偶尔有 `[tablet.session] 朝向监听中断: adb 超时 5s: shell dumpsys input`。

### 30.2 触发条件

- 2.0.5 起朝向查询写成 `device.shell(&["sh", "-c", "dumpsys input 2>/dev/null | grep -m1 'Viewport.*orientation='"])`。

### 30.3 根因

- adb 客户端在 Windows 上收到的是一串 argv，它把 `shell` 之后的参数**用空格拼成一个字符串**
  再发给设备端 shell。所以设备上看到的命令行是：

      sh -c dumpsys input 2>/dev/null | grep -m1 'Viewport.*orientation='

  设备 shell 把这一行解析成「`sh -c dumpsys input`（`$0=input`）管道给 `grep`」。
  真正执行的是**不带参数的 `dumpsys`** —— 它会把所有服务 dump 一遍（几秒到十几秒），
  输出里根本没有 Viewport 行，于是每轮 5s 超时。
- 之所以看起来「有时候能用」：失败 3 次后会退回 `device.shell(&["dumpsys", "input"])` 的兜底
  （单条命令，字符串拼接无所谓），那一次才是真正拿到朝向的查询。检测因此变得又慢又随机。

### 30.4 修法

- 直接 `device.shell(&["dumpsys", "input"], ORIENTATION_QUERY_TIMEOUT_S)`，不再经过 `sh -c`：
  单条命令没有引号/管道可拆，实测 65–150ms；输出在本地用 `parse_orientation` 挑 Viewport 行。
- 删掉 `ORIENTATION_VIEWPORT_SH` 与「三次失败后退回完整 dump」的兜底（主查询本身就是完整 dump）。
- 超时单独给 8s（`ORIENTATION_QUERY_TIMEOUT_S`）：平板忙时 dump 能拖到几秒，5s 会在设备上留下
  还在跑的 dump，几条以后互相抢锁。

### 30.5 如何验证

- `adb -s <serial> shell dumpsys input` 手工 71–132ms；引擎日志里不再出现「朝向查询失败」。
- 真机：竖屏转横屏 20s 内识别；接管中转屏 60s 内识别；转屏后立刻交还 4s 内识别。

### 30.6 教训

- **给 adb 的 `shell` 传参时，不要指望它保留引号**：需要管道/重定向/引号时，要么整条命令自己加好引号
  交给 `sh -c`，要么干脆避开 shell 语法用单条命令。
- 「带 grep 只回一行」这种优化看着划算，实际把命令拆坏了还很隐蔽：本地日志只报超时，
  看不出设备上跑的是另一个命令。怀疑某个 adb 查询慢时，先在设备端 `ps -A` 看真正跑的是什么。
- 兜底路径会掩盖主路径的故障：主查询一直失败、兜底偶尔成功，表现为「时灵时不灵」，
  很难从日志看出来。主路径失败要留下明确的日志（本次一并补了「朝向查询失败/没有 Viewport 行」）。

## 31. 2.0.6 之后：审计补录（未发布，2026-11-16）

> 这一轮不是「某个函数写错」，而是整条链没接线：文档、配置 schema、RPC 白名单承诺的能力，
> 实现侧只写了一半，测试又按同一份错误假设写，所以全绿。下面每条都对应一个已修的回归测试。

### 31.1 exit.clean 是空的：崩溃兜底链没人调用

- **现象**：强杀/崩溃后残留遮罩窗口继续锁光标，平板的 pointer_speed 与熄屏超时永不还原；
  下次启动也不清理。
- **根因**：cleanup_orphan_mask、unclip_on_exit、restore_pending_pointer_speed /
  restore_pending_screen_timeout、force_cleanup 全仓零调用；register_atexit_guard 只置一个
  没人读的 AtomicBool；exit.clean 也没有任何写入者。模块文档却写着「退出前必须调用」。
- **修法**：Engine::open 以配置同目录的 exit.clean 为标记：启动时缺失且非首次运行 →
  cleanup_orphan_mask + unclip_on_exit；会话建好后用后台线程 force_cleanup(None) 并恢复
  pointer_speed / 熄屏超时。shutdown 等会话 teardown 最多 5s，清干净才写 exit.clean，
  否则删掉标记，让下次启动强制清理。mask 内部的假 atexit 壳删除，unclip_on_exit 改由
  engine 的启动/退出路径显式调用。
- **如何验证 / 回归**：正常退出后 exit.clean 存在；kill 引擎再启动，日志出现
  「上次未正常退出，已清理残留遮罩」。

### 31.2 PostThreadMessage(WM_CLOSE) 唤不醒 GetMessageW

- **现象**：--debug-raw 退出时进程挂住，只能强杀。
- **根因**：rawinput 的 stop() 投 WM_CLOSE 唤醒消息循环，但循环只在 GetMessageW 返回 0/-1
  时退出；hwnd=NULL 的线程消息又被 DispatchMessageW 丢弃，join 永久阻塞，Drop 同路径。
- **修法**：改投 WM_QUIT，join 改 2s 有界等待；超时只 detach（线程自持 stats Arc）。
  顺带处理 RegisterClassExW 返回 1410 时复用进程级窗口类，循环结束补 DestroyWindow。
- **教训**：唤醒消息循环只能用 WM_QUIT；hotkeys.rs 与 keyboard_hook.rs 早就是这么写的。

### 31.3 join 超时后释放回调上下文 = UAF

- **现象**：键盘钩子卸载超时后，下一次按键偶尔崩溃。
- **根因**：HookContext 由 KeyboardHook::drop 释放，但 ACTIVE 指针与钩子线程仍活；
  停在线程里的「从当前线程 unhook」对 WH_KEYBOARD_LL 无效。
- **修法**：ctx 改为 Arc 并由钩子线程内的 ThreadCleanup 持有；超时只 detach，不取走钩子句柄
  （否则线程永远拿不到它 unhook）。回归测试 uninstall_timeout_keeps_ctx_alive_until_thread_exits。
- **教训**：跨线程回调的上下文生命周期必须由回调线程持有，不能把 join 成功当作释放前提。

### 31.4 一个 AtomicBool 两个睡眠者：交还唤醒被心跳吃掉

- **现象**：交还控制权后，朝向仍要等满 60s 才更新，2.0.6 承诺的「50ms 内补朝向」不成立。
- **根因**：orientation_wake 是单个 AtomicBool，adb 心跳的 sleep_interruptible 也用
  swap(false) 消费；谁先醒谁吃掉通知，朝向线程只能等下一轮 60s。
- **修法**：sleep_interruptible 增加 wake: Option<&AtomicBool>，只有朝向线程传 Some，
  心跳传 None。
- **教训**：一个通知标志只能有一个消费者；多睡眠者要用 Condvar 或每线程标志。

### 31.5 UI 的「移除布局」只清预览

- **现象**：右键移除后旧布局重启又回来，保存按钮还变灰。
- **根因**：前端只 setPlacement(null) 并把 layoutDirty 清成 false，引擎又拒绝空 placement，
  配置里的 layouts 存档从未删除。
- **修法**：layout.save 增加 remove:true 分支（layout_remove），按 identity/orientation 删档、
  config.save、清 layout_key、按当前事实回退到另一方向或全局摆位，返回
  {ok, removed, config, placement}；前端用返回值刷新预览并清 dirty。
- **教训**：任何「删除」都必须有后端持久化契约，不能用「清空当前值」冒充。

### 31.6 配置校验两份，repair 静默改值

- **现象**：serializers 少校验 px_per_count、entry_margin 与 9 个热键；
  entry_margin=-5 保存提示成功但值被悄悄改回；gain=NaN 的 issue 说「已夹紧」随后又报错。
- **修法**：config::validate_tree 成为唯一校验（serde_json::Value），Config::validate 与
  serializers 共用；NaN 恢复默认 1.0 并明确报「不是有效数值」。
- **教训**：同一份配置不要维护两套 validator；repair 改了值就必须让用户看见改了什么。

### 31.7 诊断包说「已脱敏」，概要行却带原始序列号

- **现象**：README 说 zip 有 6 个文件（实际 2 个），概要行仍输出原始 serial，
  而生成函数注释声称已打码。
- **修法**：to_text 入口统一 redact（含概要行），README.txt 如实写只含 diagnostics.txt
  与 README.txt、不含日志；测试断言概要行看不到原始序列号。
- **教训**：对外文件的安全承诺要在生成函数入口统一执行，不能依赖各段落自觉。

### 31.8 发版产物带 BOM 与写死的 release notes

- **现象**：2.0.6 的 SHA256SUMS.txt 首字节是 EF BB BF，sha256sum -c 首行失败；
  release-notes.md 硬编码 2.0.6，下一个 tag 会原样发旧文案；
  fail_on_unmatched_files:false 允许缺产物也发版。
- **修法**：release.ps1 用 [IO.File]::WriteAllText + UTF8Encoding(false)；CI 校验四处版本
  一致、检查 SHA256SUMS 无 BOM、从 CHANGELOG 对应版本小节生成 dist/release-notes.md、
  缺产物直接失败。
- **教训**：发版脚本的正确性要在 CI 里按字节验证，不能相信本地终端。

### 31.9 按字节切 UTF-8，以及「没匹配到失败文案就算成功」

- find_orientation 曾用 &after[1..] 跳过等号，orientation= 后首字符是多字节时直接 panic
  （byte index 1 is not a char boundary）；改为按 char::len_utf8 步进并继续找下一个键。
- adb connect 只看 4 条英文失败串，cannot resolve host 会被判成功并登记链路；
  改为输出必须含 connected to，失败提示分「解析不到 / 路由不可达 / 端口拒绝」三类。
- **教训**：解析外部文本永远按字符边界；判定成功要匹配成功标志，而不是列举已知失败。

### 31.11 性能项：热路径里的锁、克隆与轮询

- **raw.seen 每 500 事件无条件打印**：1000Hz 时 2 行/秒、8000Hz 时 16 行/秒，stderr 阻塞会
  直接卡住输入线程。改为首条必打，之后只在 `PADLEND_ROUTER_DEBUG` 下每 5000 条采样。
- **空闲也按 report_hz 发心跳**：1000Hz 配置下 IDLE 每秒写 1000 个空帧。发送线程现在只在
  `Captured` 发心跳，并用 `last_heartbeat` 把最小间隔压到 4ms（最高 250Hz）。
- **GetCursorPos 在 Inner 锁内**：输入线程持锁调用 Win32，桌面卡顿时会拖住整条输入路径。
  `on_raw` 先取 `cursor_pos()` 再进锁，`on_raw_locked`/`track_pc_cursor` 只消费结果；
  FakeDesktop 的 lock_probe 回归测试断言取指针时未持 Inner 锁。
- **每个事件克隆显示器列表**：`monitor_for_handle` 原来每次 `monitors().to_vec()`，含
  `device: String` 的列表在 IDLE/ARMING 每事件克隆 1–3 次。改为 `Arc<Vec<MonitorInfo>>`
  快照，只有 `check_desktop` 刷新桌面后才 `reload_monitors()`。
- **metrics 在锁内做进程采样和排序**：每 2 秒一次的 supervisor 在 `Inner` 锁内调
  `metrics.snapshot()`（Win32 进程采样 + 256 条延迟排序）。改为锁内只算 `metrics_due`，
  锁外 `emit_metrics`。
- **adb 每 5ms try_wait 忙等**：Windows 改 `WaitForSingleObject(child.as_raw_handle())`。
  测试超时时别用 `cmd /C ping`：kill 只杀直接子进程，ping 仍持有 stdout 管道，join 会等到
  ping 自己结束（实测 19s）；用单进程 `powershell Start-Sleep` 才能验证 <2s 返回。
- **发送线程 1ms 轮询**：改为 `Condvar` 等待，入队 notify_one、停止 notify_all；同一帧报文
  拼进复用缓冲一次 `write_all`。注意 `sent` 是 `AtomicI64`，`fetch_add` 要传 `count as i64`。
- **接收缓冲 drain O(n²)**：每条消息 `buffer.drain(..consumed)` 前移剩余字节；改为 offset
  游标，循环结束只 drain 一次。
- **教训**：锁内不做 Win32/IO/排序，热路径不克隆含堆分配的集合，空闲路径不要按最高频率
  写设备；性能修复同样要有可重复的单元测试（锁探测、写调用计数、分片流）再上真机。
### 31.10 `adb devices -l` 的分隔符随 platform-tools 版本变化

- **现象**：真机已连接，向导第 0 步仍报「未检测到设备」。旧解析用 `line.contains("\tdevice")`，
  而实测 platform-tools 36.x 的 `adb devices -l` 用三个空格分隔 serial 与 state。
- **修法**：按空白切分，取第二列判断是否等于 `device`；补空格 / 制表符 / `unauthorized`
  三种固定输出测试。
- **教训**：不要假设 adb 的列分隔符；测试 fixture 用手写 tab，会让错误实现永远绿灯。

### 31.12 对齐默认值散落在五处，改一处不够

- **现象**：设置页默认仍是「等比」，与「默认 1:1」的预期不符。
- **根因**：默认值不只在 `Align` 的 `#[default]`：`PlacementCfg::default()`、
  `repair_placement` 的非法值回退、`engine.rs` / `serializers.rs` 的反序列化回退、
  自动重锚定、前端 mock 各有一份；只改枚举默认值，新建配置仍可能拿到 proportional。
- **修法**：五处统一为 `one_to_one`；自动重锚定保留已有摆位的 `align`，避免用户选过
  `center` 后被显示器拓扑变化重置。已有配置里显式写的 `proportional` 不迁移。
- **教训**：改默认值先全仓搜字符串与枚举构造点，再补「缺省字段」和「非法值回退」两类测试；
  默认值本身也是契约，不能只测显式值。
- **后续（2.5.0）**：这个字段从头到尾没参与几何计算，已整体删除；`Placement.scale` 取代它，
  默认值仍是 1.0（见 DESIGN_LAYOUT_SCALE.md）。上面的教训同样适用于 scale：默认值散落在
  `PlacementCfg::default`、serde 默认、repair 回退、`placement_from_dict` 回退、mock 共五处。

## 32. 2.2.2 补录：音频转发绑死连接建立时的输出设备（2026-11-20）

### 32.1 插耳机不切、拔耳机无声：输出流只开一次

- **现象**：开启「转发平板声音」后，扬声器播放中插上耳机，其它应用的声音都切到耳机，
  平板的声音仍从扬声器出来；反过来耳机播放中拔掉耳机（Windows 把默认设备切回扬声器），
  平板的声音从此无声，直到断开重连。
- **触发条件**：转发进行中系统默认输出设备变化（插拔耳机 / 蓝牙连接断开 / 手动切换）。
- **根因**：`play_connection` 在连接建立时查一次 `default_output_device()`，把 cpal 流
  开在那个端点上直到连接结束。WASAPI 的流绑定创建它的端点：默认设备切换不会迁移它，
  端点消失后它只会静音——1.4.0 引音频转发起一直如此，只是没人插拔设备测过。
- **修法**：输出流交给每条连接独立的渲染线程持有（`renderer_loop`）：设备身份用
  MMDeviceEnumerator 的**端点 ID**（设备名会重复，端点 ID 不会）；注册
  `IMMNotificationClient`（默认切换 / 端点增删 / 状态变化）即时唤醒，500ms 轮询兜底；
  身份变化即先 drop 旧流再开新流（避免两个设备同播），`PcmBuffer` 与 TCP 读循环
  原样保留——换设备不断流，跨采样率只改插值步长 `set_step`（相位 pos 恒在 [0,1)）。
  打开设备失败改为周期重试（不再放弃整条转发），输出回调报错置 force 标志就地重建；
  COM 不可用降级为按设备名轮询。
- **踩坑点（Win32/COM，实现时逐一核实）**：
  - 渲染线程先 `CoInitializeEx(COINIT_MULTITHREADED)`：cpal 的 wasapi 宿主随后在同线程
    做 STA 初始化会拿到 `RPC_E_CHANGED_MODE`，而它把该返回值**当成功**
    （cpal host/wasapi/com.rs），所以「我们的 MTA + cpal 的流」同线程混用安全，
    但顺序必须我们先初始化。
  - windows 0.62 没导出 `CLSID_MMDeviceEnumerator`，要手工
    `GUID::from_u128(0xBCDE0395_E52F_467C_8E3D_C4579291692E)`。
  - `IMMDevice::GetId` 的字符串要 `CoTaskMemFree` 释放（该函数每 500ms 轮询一次，
    泄漏会持续累积）；`CoTaskMemFree` 被 windows 门在 `Win32_Security` feature 后面。
  - `use …::IMMNotificationClient` 不会带入伴随 trait `IMMNotificationClient_Impl`
    （同模块下的独立条目），要单独导入；`#[implement]` 生成的代码引用
    `::windows_core::` 绝对路径，src-tauri 必须把 `windows-core` 声明为直接依赖。
  - `CoCreateInstance` 的 `P1` 从裸 `None` 推不出来，要 turbofish
    `::<Option<&IUnknown>, IMMDeviceEnumerator>`。
  - cpal 错误回调闭包要 `move`（必须 'static），内部只置 `Arc<AtomicBool>` 唤醒重建。
- **如何验证 / 回归**：播放中插耳机 / 拔耳机 / 系统设置手动切换默认设备，平板声音
  都跟随，`shell.log` 出现「默认输出设备变化：A → B」；断开重连、开关转发无残留线程。
  单测：`should_rebuild` 判定表（含「瞬时查不到默认设备保旧流」分支）、
  `PcmBuffer::set_step` 跨采样率重定时。
- **相关文件**：`src-tauri/src/audio.rs`、`src-tauri/Cargo.toml`（windows features：
  Win32_Media_Audio / Win32_System_Com / Win32_Security；新增 windows-core 直接依赖）。
- **版本**：2.2.2
- **再犯的代价**：用户感知成「PadLend 的声音不切设备」而其它应用都正常；拔耳机场景是
  彻底无声——不到真机插拔根本测不出来，测试也没有设备可插拔，只能靠单测钉住判定逻辑。


## 33. 2.3.1 补录：音频转发的延迟被固定水位钉死（2026-11-21）

### 33.1 100 ms 预缓冲，水位只涨不落

- **现象**：用户反馈「平板声音传到电脑有一点延迟」；连续播放越久，音画不同步越明显。
- **触发条件**：所有音频转发。输出到蓝牙耳机时叠加 150–250 ms，感受最差。
- **根因**：`TARGET_FRAMES = 4_800`（100 ms）只是起播门限，之后消费速率恒为
  `step = 48000/device_rate`。平板 48 kHz 与声卡 48 kHz 是两个独立晶振，几十 ppm 的偏差
  在几分钟里就能把水位推到 `MAX_FRAMES = 48_000`（1 s）才丢样本；反方向则耗尽后永久贴边、
  每帧都判欠载（表现为持续爆音）。延迟既没有上界也没有下界。
- **修法**：水位改成自适应目标（`TARGET_FRAMES = 1_920`，即 40 ms）：欠载一次 +10 ms 并
  等回目标一半再恢复出声；连续 30 s 无欠载、每 1024 帧检查一次，降 5 ms（最低 20 ms）。
  时钟差用比例修正：误差 10 ms 内为 0，超出按 `误差 / 48 kHz / 10 s` 调步长，封顶 ±0.5%
  （约 8 音分）。水位超目标 60 ms 的突发直接丢最旧样本 + 3 ms 淡入。欠载 / 丢块计数每 10 s
  写进 `shell.log`。
- **踩坑点**：
  - 修正量按「误差 / 采样率 / 时间常数」算，别用固定 ppm：50 ms 的突发用 10 ppm 要几十分钟才收得回。
  - 硬丢与比例修正都要 `pos = 0` + 淡入，共用同一套逻辑，否则丢块瞬间爆音。
  - `maybe_decay` 判「水位够」要留死区（`fill + DEADZONE < target` 才跳过），生产端按块
    到达、水位天然在目标下方几毫秒抖动，严格比较会永远降不下来。
  - 日志每 10 s 一条就够；别每帧 lock，会跟输出回调抢锁（这正是把 i16→f32 移出锁的原因）。
- **如何验证 / 回归**：单测 `starts_at_the_new_40ms_watermark`、
  `excess_water_is_trimmed_by_resampling`（0.5% 修正 10 s 吃掉 50 ms 富余）、
  `trim_is_zero_inside_the_deadzone_and_clamped_outside`、
  `underrun_raises_target_and_waits_for_refill`、`burst_above_target_is_dropped_immediately`。
  真机连续播放 10 min 以上，`shell.log` 的「缓冲水位」应稳定在目标 ±10 ms，欠载与丢块不增长。
- **相关文件**：`src-tauri/src/audio.rs`、`docs/DESIGN.md` 6.1.5。
- **版本**：2.3.1
- **再犯的代价**：延迟是用户最先骂的一项，而水位漂移在短测里看不出来——只能靠比例修正的
  单测和真机日志钉住。


## 34. 2.3.2 补录：Windows 音量合成器把 PadLend 静音（2026-11-23）

### 34.1 链路全绿，就是不出声

- **现象**：平板声音转发开着，电脑完全没有声音。PadLend 界面显示已连接，`shell.log` 里
  水位正常、没有报错；用户不会想到去看「音量合成器」里 PadLend 那一个小喇叭。
- **触发条件**：用户在 Windows「音量合成器」里给 PadLend 点过一次静音。这个状态按
  「输出设备 + 可执行文件」持久化，之后每次启动都照旧静音；换输出设备只会新建一条同样
  静音的记录。重装、重连、重启 PadLend 都不会恢复。
- **排查过程**：
  - `shell.log`：18:07:31 连上接收器、收到头部 48000/2/16、输出设备「扬声器 (Realtek(R)
    Audio) / F32 / 2 ch / 48000 Hz」；水位 70–120 ms、欠载/丢块几乎不涨 → 播放线程在按实时
    速率消费 PCM，PCM 本身正常、没有降级；
  - `service.log`：AudioRelay 结束日志「已转发 7135232 字节」；scrcpy 参数
    `audio=true raw_stream=true audio_codec=raw` → 采集与转发都在；
  - WASAPI 探测（C# COM interop：`IAudioSessionManager2` → `GetSessionEnumerator` →
    `IAudioSessionControl2::GetProcessId` → `ISimpleAudioVolume` / `IAudioMeterInformation`）：
    默认端点 `{85deadce-…}` 音量 0.80、endpoint 未静音；**pid 43916 (padlend-desktop) 的会话
    `mute=True`，而同一会话峰值 0.27–0.41**。峰值有数 = 音频确实在渲染，静音只发生在会话的
    volume/mute 上。
- **根因**：per-app 静音（`ISimpleAudioVolume::SetMute`），与 3a1fb88 修的「平板侧静音 /
  scrcpy 采集断」、2.2.2 的「输出设备钉死」都不是同一层的问题——那两处链路侧的证据都正常，
  所以只会在「链路之外」找。
- **修法**：`unmute_own_session`——每次打开 / 重建输出流之后，用默认端点的
  `IAudioSessionManager2` 枚举会话，`GetProcessId == std::process::id()` 的那一路取
  `ISimpleAudioVolume`，`GetMute` 为真就 `SetMute(false)` 并写一行 `[audio]` 日志；音量
  0% 只提示、不擅自改（更像有意压低）。会话要等第一次渲染才出现，所以补查 3 轮
  （`MUTE_SCAN_ROUNDS`），查到即止。
- **踩坑点**：
  - 会话对象本身实现 `ISimpleAudioVolume`，`cast` 就行；GUID 版
    `IAudioSessionManager::GetSimpleAudioVolume` 还要先拿会话 GUID，多绕一步。
  - windows 0.62 的 `GetMute()` 返回 `windows_result::BOOL`（newtype），`!= 0` 编译不过，
    用 `as_bool()`；`SetMute` 的 `bmute` 已是 `bool`，event context 传 `std::ptr::null()`。
  - 打开流的那一刻会话常常还没建出来（要等第一次渲染回调），一次查不到就放弃会导致
    「修复在真机上永远不生效」——必须补查。
  - 只在开流后纠正：播放中途的静音是用户主动点的（合成器就在手边），每 10 s 去抢一次会
    跟用户打架。
- **如何验证 / 回归**：单测 `mute_scan_stops_when_the_session_shows_up`；真机用例
  `unmute_own_session_restores_a_muted_session`（`#[ignore]`，需要真实音频设备）：
  `cargo test unmute_own_session -- --ignored` 本机跑通（起流 → 自己静音 → 被测函数恢复 →
  `GetMute()` 为假）。现场修复后峰值 0.26–0.41、`mute=False`，用户确认出声。
- **相关文件**：`src-tauri/src/audio.rs`、`docs/DESIGN.md` 6.1.5。
- **版本**：2.3.2
- **再犯的代价**：代码侧完全察觉不到——日志全绿、引擎正常转发、峰值表有数，只有音量
  合成器里一个图标；用户会认定「PadLend 坏了」，而重装 / 重连都不会恢复。
\n

## 35. 2.5.1 补录：入口落点上下颠倒（沿边轴从未重同步）（2026-11-29）

| 项 | 内容 |
| --- | --- |
| 症状 | 从 Windows 屏幕上方一点穿过底边进入平板，平板光标有时出现在上方（正常），有时出现在下方；同一布局、同一平板都会偶发。用户怀疑「鼠标到平板时的初速度太快」。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`enter_captured` / `warp_to_entry` / `pin_to_edge_reports` / `CursorEstimator`） |
| 根因 | 入口只对**法线轴**做 pin（`entry_edge.outward_normal`），**沿边轴**完全依赖估计器的历史累计位置；估计器一旦漂移（旋转复位到中心、指针校准、evdev 丢包、真实 px/count 2.0 vs 2.86），warp 就会按错误起点发出过大/方向错误的沿边距离。 |
| 与「初速度」的关系 | PadLend 没有初速度补偿；穿越瞬间的 PC 相对增量不转发。用户感到的「初速度」是入口 warp 本身的 127 counts/包、4 包/帧 burst；burst 越快，Android 指针加速/比例偏差放得越大，但直接原因是沿边轴没有已知起点。 |

### 35.1 为什么只 pin 法线轴不够

入口的绝对位置是两个轴的问题：

- 法线轴：warp 后 `pin_to_edge_reports` 把整轴顶满，真实指针一定在边上，位置可信；
- 沿边轴：warp 的距离是 `(entry_along − model_along) / scale`。模型在 `ensure_estimator` / 旋转 / 校准时会被 reset 到**屏幕中心**，而真实指针可能停在任意位置；此时模型以为的「中心」和真实位置差几百像素，warp 发出后自然落在错误的一侧。从上方穿过去却出现在下方，就是沿边模型比真实指针偏了一个屏幕。

2.5.0 的缩放只改变「平板在桌面上占多大」和映射比 `s = footprint / device`，没有改这条路径；缩放后同样的平板像素误差在画布上占比更大，所以看起来更明显，但不是根因。

### 35.2 修法：入口先沿边重同步，再 warp

`enter_captured` 在 `warp_to_entry` 之前调用 `resync_along_reports`：

1. 取沿边轴的真实长度（竖边是平板高，横边是宽），目标入口点在中点哪一侧就选最近边（0 或 last）；
2. 发 `2 × 屏宽 / scale` counts 的 burst（每包 `HID_CLAMP=127`），把真实指针压到该边；到边会被 PointerController 夹住，多余计数不累积；
3. 把估计器 `reset` 到该边 + 入口法线坐标，再 `warp_to_entry` 走已知的短距离；
4. 法线轴仍由 warp 后的 pin 顶满。

手动接管（Ctrl+Ctrl / 托盘）不重同步：入口固定在边中点、估计器刚 reset 到中点，保持 2.5.0 的报文序列，避免每次手动接管都让平板指针扫一遍屏幕。夹具 `router_scenarios.json` 的 5 个场景都是 manual，因此逐条回放不受影响。

### 35.3 验证与教训

- 回归：`entry_resyncs_along_axis_to_nearest_edge`（cursor_y=500 → 第一段 dy<0，cursor_y=1000 → 第一段 dy>0，最终估计器落在入口）、`along_resync_recovers_a_bottom_stuck_pointer`（模型在顶、真实指针在底、真实比例 2.86；重同步后到顶，再 warp 到 500 落在 0–1500，旧逻辑留在 2559）。
- 全量：cargo test --lib 575 passed、10 ignored；fixture 5 场景通过。
- **教训**：绝对定位有两个轴，就必须两个轴都有已知锚点。只 pin 一个轴，另一个轴的误差会完整保留；「偶发」往往不是时序，而是模型与真实指针的相对偏差刚好落在不同侧。
- **没有初速度逻辑**：`CursorEstimator` 是纯相对航位推算，入口是一次性 warp；如果以后要做「初速度补偿」，必须先有真实指针位置反馈，否则只是给模型再加一层猜测。

### 35.4 附：最小化到任务栏不是代码层原因

2.5.0 实测：`ShowWindow(SW_MINIMIZE)` + `IsIconic=True` 后，在底边 y=1599 注入相对位移，router 仍收到 `raw.seen` / `arm.start`，连续推动后 `cap.start edge=bottom manual=false`，`mask visible=true clip=(0,1599,2560,1600) topmost=[true] active=true`。最小化本身不阻断 Raw Input、ARM、CAPTURED、遮罩。现场若「最小化后不能穿」，优先查：

- 平板会话是否在 E106 循环（控制通道 EOF）——本次现场每 ~7 s 一次，与窗口状态无关，另一台电脑/UU Remote 连接平板时更明显；
- 用户是否推得太轻：`arm_px=200`、`arm_window_ms=80`，快速推 12×8px 只有 96px，靠 `arm_slow`（≥40px）兜底；停在 `arm.fail timeout accum=0.0` 说明 80ms 内没有收到增量，不是状态机拒绝。

## 36. 2.5.2 补录：adb server 泄漏与设备标签不随缩放（2026-11-29）

| 项 | 内容 |
| --- | --- |
| 症状 | ① 退出 PadLend 后 `adb.exe` 仍驻留并监听 5037，升级安装时替换 `vendor/adb/platform-tools` 被占用；② 手机竖屏 50% 缩放下，画布设备框里的 `1176 × 2400` 与 `竖屏 · 50% · 拖动吸附` 伸出设备框。 |
| 相关文件 | `padlend-core/src/tablet/adb.rs`（`kill_server` / `note_server_ownership`）、`padlend-core/src/service/engine.rs`（`shutdown`）、`src/features/layout/DesktopCanvas.tsx`、`src/lib/geometry.ts`、`src-tauri/windows/installer-hooks.nsh`。 |
| 根因 ① | `Adb::kill_server` 只有单测在调用，`Engine::shutdown` 只 `release_adb_connections()` 就退出；而 `kill_server` 又只在 `server_ownership()==Some(true)` 时执行。正常退出时 server 永远不会被关。 |
| 根因 ② | SVG 标签字号是固定的 `140px` / `104px`，不随 `placement.scale` 变化；设备框缩到 50% 后文字仍按 100% 画。 |
| 修法 | ① `Engine::shutdown` 在释放连接后调用 `kill_server()`，超时 2s；`kill_server` 仍只杀自己拉起的 server。安装器加 `NSIS_HOOK_PREINSTALL`，用 PowerShell 只杀 `$INSTDIR` 路径下的 adb 进程，覆盖旧版本已泄漏的 server/adb shell。② 新增 `tabletUiScale()`，用 `footprint/device` 同时缩放字号、行距、圆点半径、圆角与描边。 |
| 教训 | 「有清理函数」不等于「清理会发生」：生产路径没有调用点，单测再绿也没用；升级场景还要考虑上一版留下的孤儿进程，安装器必须有兜底。UI 里所有以设备像素为量级的固定尺寸（字号、圆点、圆角、描边）都必须跟着 `scale` 走，否则缩放只改了框、没改内容。 |
| 验证 | `geometry.test.ts` 新增 50% 手机 / 100% 设备用例；构建后真机检查标签不越框、退出后 5037 无 PadLend adb。 |

## 37. 2.5.2 补录：入口 warp 被 Android 指针加速放大（2026-11-29）

| 项 | 内容 |
| --- | --- |
| 症状 | 自动穿屏后平板指针落点偏移，幅度随穿越位置/速度变化；从屏幕上方穿过去，平板指针有时出现在下方，偶尔又正常。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`CursorEstimator::warp_to`、`warp_to_calibrated`、`warp_to_entry`、`enter_captured`）。 |
| 根因 | 入口 warp 用相对 HID counts 模拟绝对定位；Android `PointerVelocityControl` 对连续小位移做加速。LIO-AN00（xscale=2，4 包/帧）实测 1 count/包只有 0.71 倍、2 count 约 1.12 倍、3 count 以上饱和到 1.5 倍。旧实现 127 counts/包，模型按 2px/count 累计，真实设备却按 3px/count 走，短距离入口会被放大数倍；沿边轴另受估计器历史漂移影响（2.5.1 已加重同步）。 |
| 修法 | 自动入口改用 `warp_to_calibrated`：固定 7 counts/包（饱和区），总 counts 按 `scale × 1.5` 折算，发完把估计器 x/y 直接设为目标；手动接管仍用旧 `warp_to`，避免改动 `router_scenarios.json` 的 manual 报文序列。 |
| 教训 | 「按 2px/count 建模」对普通相对移动成立，不代表对入口 warp 也成立；任何用相对报文模拟绝对定位的路径，都必须按设备真实加速曲线标定，且必须在目标设备上量落点，不能只看模型。 |
| 验证 | 手机 left/right edge 5 个入口点误差 ≤13px（最上点受夹紧影响约 30px）；普通输入 +100px 实际 +75px；手动 5 个 fixture 场景逐报文一致；`cargo test` 576 passed。 |

## 38. 2.5.5 更正：转屏后穿屏落点镜像、进入后指针跳变（相对鼠标不需要按旋转取反）

| 项 | 内容 |
| --- | --- |
| 现象 | 平板转 180° 后穿屏：从 Windows **左下**滑入，指针出现在平板**右上**；从**左上**滑入出现在**左下**附近。进入后鼠标和平板指针方向对不上（往右推、指针往左跑）。 |
| 触发条件 | 平板连上并转过 180°（CGA-W00 日志 `orientation=2`）之后的任意边缘穿越；竖屏（orientation=0）完全正常，所以很容易判断成「偶发」。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`send_mouse_message`、`apply_facts`、`enter_captured`） |
| 根因 ①（2.5.5 更正） | 2.5.4 把 **`dumpsys input` 的 `hoveringPointers` 当成了逻辑坐标**，看到 180° 上两轴取反就判定「发送端要乘 M」。但那是**面板坐标**：用户看到的光标是它的镜像 `(W-1-x, H-1-y)` —— `PointerController` 施加相对报文时乘 M、绘制光标时又乘 M⁻¹，两者相消。于是在出口再乘一次 M 等于把整块指针镜像了一次：入口 burst 打到相反的一侧（「左下进、右上出」正是点反射），实时移动时鼠标往右推、指针往左跑。 |
| 根因 ②（2.5.4 已修，保留） | 转屏重建 `CursorEstimator` 时用 `facts.xscale_or_one()` 而不是 `model_scale()`，把用户标定的 `motion.px_per_count`（实测 2.0）换回设备 xscale（1.312）。入口 resync / pin 的 counts 由 `trunc(轴长 / scale)` 算，scale 变小 burst 就变长：实机 resync 26→39、pin 9→13，落点被推过头。 |
| 修法 | ① 2.5.5 **删掉 `rotate_delta`**，`send_mouse_message` 原样发出 dx/dy（模型与几何仍全在逻辑坐标里，出口不做任何旋转）。② `apply_facts` 保留 `model_scale()`，与 `ensure_estimator` 一致。 |
| 如何验证 / 回归 | 单测：`captured_reports_ignore_display_rotation`（orientation=0 与 orientation=2 的两个 rig 必须发出**逐条相同**的报文）、`rotation_keeps_calibrated_px_per_count`。真机三步（CGA-W00 实测过）：① `adb shell "timeout 5 getevent -lt /dev/input/event12"` 抓实际计数，确认发的就是模型值；② 注入鼠标位移后读 `dumpsys input | grep hoveringPointers` 得**面板**坐标；③ 在该处左键单击并截图，看光点落在屏幕哪一端 —— 光点才是用户看到的位置。实测面板 (120,120) → 屏幕 (2016,3020)、面板 (443,2900) → 屏幕 (1692,280)，恒为镜像。 |
| 版本 | 2.5.4（错误修法）→ 2.5.5（更正） |
| 教训 | 判断指针方向必须看**用户看得见**的东西（点击落点 / 光标截图），不能只看 dumpsys 里带坐标的数字：`hoveringPointers` 是面板坐标，在 180°/90° 上会让人得出完全相反的结论。模型、几何、报文三者的坐标系契约要写清「谁在逻辑坐标、谁在面板坐标」。 |
| 再犯的代价 | 默认竖屏下永远复现不出来，只有转过 180° 的设备中招；用户描述只能是「鼠标乱飞」，很容易被当成加速曲线问题去调 `gain`，越调越偏。 |

## 39. 2.5.6 补录：转屏后立刻穿屏，入口落在错误的那条边（朝向事实是陈旧的）

| 项 | 内容 |
| --- | --- |
| 现象 | 平板转过方向后马上把鼠标推过贴边，平板指针出现在错误的那条边上：从 Windows 右侧滑入，指针却出现在平板屏幕的**上方**；再等一会儿重新穿屏又正常了。进入后指针跟手，只是起始位置错。 |
| 触发条件 | 平板方向改变后，在「下一次朝向轮询」之前就压线。间隙越长越容易中：2.5.5 的空闲轮询是 15s、接管中是 60s，失败一次还会 ×4 退避（60s / 240s）。 |
| 相关文件 | `padlend-core/src/tablet/session.rs`（`ORIENTATION_POLL_S`、`orientation_loop`、`request_orientation_refresh`、`fresh_facts`）、`padlend-core/src/logic/router.rs`（`prewarm_orientation`、`SessionPort::refresh_orientation`、`maybe_arm`、`enter_captured`）、`padlend-core/src/logic/geometry.rs`（`tablet_entry_point`） |
| 根因 | 入口几何（`tablet_entry_point` / `tablet_footprint`）全部按 `facts.width/height` 和摆位那条边算，而 `facts` 只由朝向轮询更新。轮询周期就是**事实的最大陈旧时间**：转屏后 15s（接管 60s）内的任何一次穿屏都按旧宽高取边。实测两次相隔 40s 的入口点 `(2135, 1698)` / `(2135, 2876)` 的 x 恒为竖屏宽 −1 —— 在 `ROT_270`、`logicalSize=3200x2136` 下这正是屏幕的上边缘；同一时间 `service.log` 里最后一条朝向事件还停在「2136x3200 orientation=2」。 |
| 修法 | ① `ORIENTATION_POLL_S` 15 → 5（`dumpsys input` 实测 65–150ms，每 5s 一次可以接受）；② 失败退避上限统一 `ORIENTATION_BACKOFF_MAX_S = 30`，不再按接管状态 ×4；③ 新增 `SessionPort::refresh_orientation()`：Router 在 `Idle` 且这次移动朝贴边外法线方向、光标已进入边线 320px（`ORIENTATION_PREWARM_PX`）时调它；会话侧按 `ORIENTATION_REFRESH_MIN_GAP_S = 2.5` 节流后抬 `orientation_wake`，朝向线程 50ms 内醒来补查。ARMING 需要累计 200px / 80ms 才真正进 CAPTURED，补查结果通常赶在 burst 前面回来。④ 预热只给 100–200ms，转屏后 1s 内就压线时它还没回来，所以 `enter_captured` 在 `ensure_estimator` 之前再调一次 `SessionPort::fresh_facts(ORIENTATION_ENTRY_MAX_AGE_S = 1.5, ORIENTATION_ENTRY_SYNC_S = 0.4)`：事实够新直接拿缓存，旧了同步跑一次 `dumpsys input`（超时 0.4s，失败/没 Viewport 行就按旧事实继续），新事实经 `apply_facts` 重建估计器。**这是一次性的有界阻塞，只发生在入口那一下**，不是 §26 那种在路由线程上常态跑 adb 的写法。补查应用朝向时**不回调**会话的 facts 回调（`apply_orientation_quiet`）：那条回调最终会 `on_session_facts` → `lock_inner()`，而此刻 Router 正持有 Inner 锁，同一线程重入 `std::sync::Mutex` 直接死锁；朝向事件改由 `enter_captured` 自己补发 `RouterEvent::Orientation`。 |
| 如何验证 / 回归 | 单测：`prewarm_orientation_fires_when_approaching_the_tablet_edge`（光标朝贴边推）、`prewarm_orientation_ignores_sideways_awayward_and_far_moves`（沿边滑动 / 离开边缘 / 屏幕中部不排 dumpsys）、`refresh_orientation_raises_the_wake_and_throttles`（抬旗标 + 节流 + 过期后重新排队）、`entering_capture_refreshes_stale_facts_before_the_burst`（入口补查 + 新宽高立刻用于估计器）、`fresh_facts_resyncs_orientation_when_the_cache_is_old`（够新用缓存、过期才跑 adb）、`fresh_facts_does_not_invoke_the_facts_callback`（补查不回调，防重入死锁；普通朝向应用仍回调一次）。真机：转屏后 1s 内压线，入口应落在与推入高度一致的位置；`service.log` 里应先出现「设备朝向变化」，再接 `cap.start`。 |
| 版本 | 2.5.6 |
| 教训 | **轮询周期 = 事实的最大陈旧时间**。几何只要依赖某条事实，那条事实的更新周期就是几何误差的上界；用户最容易踩的路径恰好是「事实刚变就动手」，所以除了缩短周期，还要有「操作开始前的事件驱动补查」（逼近贴边时提前问一次），而不是等到操作已经发生。但**异步提前问一次不够**：预热要 100ms 以上才回来，赶不上「转屏后立刻压线」，最终还得在真要动手的那一步之前按新鲜度同步补一次（有超时、一次性），把「多数时候对」补成「入口那一下确定对」。 |
| 再犯的代价 | 入口边错位容易被误判成旋转矩阵 / 镜像问题（2.5.4→2.5.5 刚修过镜像），于是去改发送方向，越改越乱；真正的判据是「入口点的 x 是不是还等于旧宽高 −1」，一眼就能从 `cap.start` 日志看出来。补查若顺手做成「同步 adb + 正常回调」，表现为**一压线整个引擎卡死**（不崩、不报错、鼠标仍被遮罩扣住），比原来的错位更难查。 |

## 40. 2.5.6 补录：首次安装后连不上无线设备，退出重开就好（启动失败留下的陈旧 facts 让 Router 永不重启）

| 项 | 内容 |
| --- | --- |
| 现象 | 全新安装后第一次添加无线设备：平板那边已经显示「已连接无线调试」，界面的「连接」一直转圈，等 30s 以上最后提示「连接超时（30s）：请确认 USB 调试已授权，且 adb 能看到设备」。把软件退出再打开、或者刷新一下设备列表重连，就又能连上。 |
| 触发条件 | 首次连接撞上任意一次**启动阶段**的瞬时失败（旧 `adb forward` 还没释放、平板刚授权、服务端刚被杀掉、端口占用……）。只要这次失败发生在「选完设备」之后、「会话真正跑起来」之前，后面就整场坏掉，直到软件重启。 |
| 相关文件 | `padlend-core/src/tablet/session.rs`（`start_locked` 写事实、`start` 的 Err 清理分支、`stop`）、`padlend-core/src/logic/router.rs`（`connect_attempt`、`read_facts`、`session.reconnect`）、`padlend-core/src/service/api.rs`（`devices_connect` 的 30s 轮询） |
| 根因 | `start_locked` 在**选完设备**时就把 `facts` 写成 `Some`（此时还没推 jar、没转发、没握手），而启动失败分支只做 `teardown()` + `started = false`，**不清 facts**。Router 的 `connect_attempt` 下一轮先 `*facts = read_facts()`，读到残留的 `Some` 就走 `session.reconnect()`；重连见「未启动」直接返回 `Ok(None)`（它不负责启动），facts 仍是那个残留值 → `session_healthy()` 失败 → 记 `E101 连接后健康检查失败`。**Router 从此再也不调 `start()`**，每一轮都重复同一句假原因。能恢复的唯一路径是 `stop()`（里面 `set_facts(None)`）—— 也就是用户「退出重开就好」。与此同时 `devices_connect` 完全不知道 Router 里已经有失败码，只会盲等 `CONNECT_TIMEOUT_S = 30`，最后报一句与真实原因无关的「请确认 USB 调试已授权」。 |
| 修法 | ① 启动失败分支加 `self.set_facts(None)`（事实只能代表「正在跑的会话」）；② `connect_attempt` 改成 `if facts.is_none() \|\| !self.session.started()` 才决定 `start()`，并在 `reconnect()` 返回 `Ok(None)` 且未启动时回落到 `start()`（新增 `SessionPort::started()`，默认 `false`，测试替身按 facts 语义实现）；③ Router 记录 `ConnectFailure { seq, code, detail }` 并提供 `connect_failure_seq()` / `connect_failure_since(seq)`，`devices_connect` 用请求开始时的序号做基线，同一个确定性失败码（E100/E101）连续两次就提前收尾，把真实 detail + 提示返回界面；④ 失败时还原 `device.serial`，避免污染下次启动的 `auto_connect`；⑤ 用户点「连接」后的头 8 次重试压到最长 2s（`FAST_RETRY_ATTEMPTS` / `FAST_RETRY_INTERVAL_S`），别让 1/2/4/8/16s 的阶梯把 30s 窗口耗在等待上；⑥ `devices.add` 不再吞掉 `adb pair` / `adb connect` 的错误。 |
| 如何验证 / 回归 | 单测：`failed_start_clears_stale_facts`（`FakeAdb` 让 `forward` 失败 → 断言 `facts().is_none()` 且 `!started()`；去掉 `set_facts(None)` 该用例立刻失败）、`connect_failure_is_recorded_and_cleared`、`early_retries_after_user_connect_are_fast`、`definitive_failure_codes_and_hints`。真实引擎探针：死端口 `devices.add` 从 34.9s 降到 2.4s 并返回真实原因；用 `net.Server` 占住 `127.0.0.1:<server_port>` 模拟「启动瞬时失败」，修复后每轮都真的重新 `start()`（stderr 出现 `[tablet.session] 启动阶段 …`），端口释放后 22.3s 自动连上。 |
| 版本 | 2.5.6 |
| 教训 | **「失败时留下的状态」比失败本身更危险**。清理分支只回滚了 `started` 却漏了 `facts`，而这个事实的下游判断（`reconnect` vs `start`）决定了「会不会再试」：一个漏清的字段就能把可自愈的瞬时失败变成必须重启的死局。凡是「写事实早于真正成功」的地方，失败路径必须把事实一起回滚，并且下游要能用 `started()` 这类显式状态校正残留事实，而不是靠「facts 是不是 Some」猜会话状态。 |
| 再犯的代价 | 症状（转圈 30s 后一句「请确认 USB 调试已授权」）与根因（陈旧 facts 导致永不重启）完全不同，而且**重开就好**，极易被当成平板端问题或 adb 授权问题反复排查；安装版的 `service.log` 还是 0 字节，真机上连这条 `E101 连接后健康检查失败` 的日志都看不到，只能靠探针抓 stderr。 |

## 41. 2.6.0 补录：CGA-W00 穿屏入口先中间后底部（大计数报文串被指针加速放大，开环 warp 必然过冲）（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | 从 Windows 屏幕中间穿到 HONOR CGA-W00（2136x3200，竖屏）：光标先在平板中部出现，几十毫秒内跳到屏幕最底部，再慢慢被拽回来。LIO-AN00 上没有这个问题。 |
| 触发条件 | 只在**入口 burst**上出现；进入之后按普通速度移动完全正常。越是"从远处穿进去"（warp 距离长）越明显。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`CursorEstimator::warp_to_calibrated`、`warp_to_entry`、`resync_along_reports`、`pin_to_edge_reports`、`enter_captured`、`maybe_fix_entry`、`learn_burst_factor`）、`padlend-core/src/tablet/session.rs`（`request_pointer_refresh` / `apply_pointer_truth` / `fresh_pointer_truth`）、`padlend-core/src/constants.rs`（`ENTRY_FIX_*`、`WARP_GAIN_*`、`POINTER_FACT_MAX_AGE_S`） |
| 根因 | 入口 burst 是"开环"的：先沿边轴重同步到端点，再 warp 到目标，最后把垂直的轴顶到边。CGA-W00 的 PointerController 会把**计数大、间隔近**的报文串当成一次高速甩动：7 计数/条、每条间隔 25–60ms 时是精确的 2.68 px/计数（线性无加速），但同样的 7 计数/条**每帧 4 条连发**（入口 burst 的节奏）实测放大到 **1.8–2.6 倍**；127 计数的报文串更夸张。于是 warp 走的是模型距离的 2 倍以上，"顶到边的假设"在 CGA-W00 上不成立：重同步没有真的顶到边，warp 从错误起点出发，落点会飘到屏幕另一端（实测 1548px 的计划走到 3044px）。 |
| 修法 | ① 入口 warp 的放大比例参数化：`motion.warp_gain`（1.0..3.0，配置页「入口 warp 放大」）；CGA-W00 实测取 **2.0**（LIO-AN00 用默认 1.5）。② 入口落点闭环：`enter_captured` 末尾登记 `EntryFix`，`maybe_fix_entry` 在 burst 排空、且最后一条报文之后静 `ENTRY_FIX_SETTLE_S`(0.25s) 后读一次 `dumpsys input` 的 `hoveringPointers` 真值，按残差补一批小报文（`ENTRY_FIX_PACE_S`=0.06s 一条，最多 `ENTRY_FIX_MAX_CHUNKS`=8 条、窗口 `ENTRY_FIX_WINDOW_S`=3s），收敛到 `ENTRY_FIX_TOLERANCE_PX`=8px 即收手。③ 倍率未知且残差 >400px 时先只走 1/3（探针批），避免"一次补满直接冲到对面边"——撞边会让真实倍率无法反解。④ 用户自己动鼠标（超过 `ENTRY_FIX_ARM_GRACE_S`=0.3s 宽限）立刻取消纠偏，别把指针往回拽。⑤ 有入口真值时（同一次连接里除第一次外都是），burst 只走 5 条报文、落点误差 ~2px，几乎看不见。⑥ 纠偏用的 burst 放大倍率 `burst_factor` 从"这一批计数实际搬了多远"反解并缓存，和 `warp_gain` 分开用（入口 warp 是 7 计数/条的小报文，两者倍率不通用）。 |
| 如何验证 / 回归 | 单测：`entry_fix_pulls_pointer_toward_truth_after_burst`（纠偏报文方向、模型跟随、有限批次内结束）、`entry_fix_learns_burst_factor_from_truth`、`calibrated_entry_warp_is_exact_on_linear_device`。真机探针 `C:\Code\PadLend\.tmp-probe\probe-fix.ps1`（先 20×`mouse_event(127,0)` 释放，再 `SetCursorPos(30,Y)` + 4×`mouse_event(-12,0)` 触发），每 ~110ms 读一次 `dumpsys input` 的 `hoveringPointers`：修复前 `(0,0) → (2135,3199)` 停在底部；修复后 `(0,0) → (2069,2040) → (2069,1533) → (2134,1651)`，日志 `cap.fix ok err=(0.8,0.2)`；同一连接里第二次穿屏 `cap.start reports=0 … point=(2135,1651)`、`cap.fix ok err=(0.0,0.2)`。 |
| 版本 | 2.6.0 |
| 教训 | **"顶到边再算"只在设备对计数线性时才成立**。同一个"7 计数/条"的模式，稀疏发是 1.0 倍、挤在帧里是 2 倍以上——把"比例"当成设备常量（尤其写死 1.5）必然在别的机型上翻车。凡是开环一次到位、又依赖"某个中间状态一定到达"的设计，都要有一条读真值的闭环收敛路径兜底；而闭环本身也必须"发完等静下来再读"，否则读到的是半路坐标（实测抓到过 `(1519,1519)`），纠出来的批次反而制造新的抖动。 |

## 42. 2.6.0 补录：USB 连过一次之后，关掉 USB 调试就再也发现不了那台平板的无线端口（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | CGA-W00 一开始用无线调试连着；换成 USB 连接后，把平板的 USB 调试关掉、想再用无线：软件不再去扫这台平板的无线调试端口，只能手动"添加设备"填 `IP:端口`。日志里是 `候选 AM4NBB5C23001691 不可用：USB 设备 AM4NBB5C23001691 未出现在 adb devices`。 |
| 触发条件 | 注册表（`devices.json`）里这台设备**只剩 USB 端点**（无线端点被"USB 优先"合并/清掉之后）。此时 `device.serial` 存的是硬件序列号，adb 里只有 `IP:端口`。 |
| 相关文件 | `padlend-core/src/service/engine.rs`（`relocate_wireless` / `relocate_wireless_with` / `discovery_targets` / `locate_discovery_target` / `should_auto_relocate`）、`padlend-core/src/tablet/locator.rs`（`scan_wireless_port`、ARP/mDNS 定位、`allow_wireless_scan`） |
| 根因 | 自动发现只遍历"记录里的**无线端点**"：USB-only 的记录没有任何无线端点，也就没有发现目标 → 永远不会再查这台设备的无线地址。而 `should_auto_relocate` 又只在"当前 serial 是无线端点"时才动作，硬件序列号（USB 身份）根本不进这条路径。于是"用 USB 连过一次"就等于把这台设备的无线能力从自动发现里删掉了。 |
| 修法 | ① `discovery_targets` 把 USB-only 的记录也列成目标（锚点 = 历史无线 IP 或该 MAC 的 ARP 地址，按硬件序列号匹配 mDNS 广播；序列号对不上的广播不连）；② 新增端口扫描兜底 `scan_wireless_port`：只扫这台设备**已知 IP** 的临时端口段，TCP 通 + adb 握手成功才算，连接目标绝不来自网段扫描；③ USB 刚掉线时立刻扫一次，之后每 6 轮（≈1 分钟）补扫；④ USB 端点还在线时保持"USB 优先"，不把配置切到无线；⑤ `should_auto_relocate` 明确两套语义：无线端点沿用"启动自动连接"开关，USB 端点不看这个开关（用户在平板上关掉 USB 调试后只能靠自动发现接回去）。 |
| 如何验证 / 回归 | 单测：`auto_relocate_runs_when_the_usb_endpoint_goes_away`、`port_scan_is_throttled_to_the_first_and_every_sixth_miss`、`usb_only_record_still_gets_a_discovery_target`、`usb_record_uses_arp_ip_as_the_scan_anchor`、`mixed_record_discovers_wireless_but_skips_the_usb_endpoint`、`usb_record_matches_the_wireless_service_by_hardware_serial`。真机：停应用 → 把 `device.serial` 改成硬件序列号（模拟"上次是 USB 连的"）→ 重启，平板只在无线 192.168.66.73:44835 可达 → 点"连接此设备"：日志 `候选 AM4NBB5C23001691 不可用…` → `[tablet.mdns] mDNS 找到 1 个 adb 服务` → `使用设备 192.168.66.73:44835（CGA-W00）` → `tablet.connect serial=192.168.66.73:44835 …` → `tablet.reconnect result=ok`。 |
| 版本 | 2.6.0 |
| 教训 | **"自动发现"要按设备身份组织，不能按"当前那条端点"组织**。一旦把 USB 与无线当成同一台设备的两种端点去合并/择优（这本身是对的），就必须保证"只剩一种端点"的记录在另一种端点不可用时仍然可被发现，否则"连过一次 USB"就成了隐式的删除操作。另外发现链要有兜底层级（mDNS → ARP 锚点 + 端口扫描），且兜底只能扫**已知 IP**，否则就是在网段里乱敲门。 |




## 43. 2.6.1：入口纠偏闭环在 HarmonyOS 上把华为手机（LIO-AN00）拖成每次穿屏先甩到左上角（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.6.0 上线后用户报「华为 LIO-AN00 的鼠标也乱跳了」：每次从 Windows 左侧穿到手机，指针先跑到屏幕左上角、再划回入口点，穿屏那一下有明显的大幅横移。CGA-W00 上反而正常。 |
| 触发条件 | 只发生在**设备不提供光标真值**的机型上，且只在入口（cap.start）那一瞬间。接管后的普通移动完全正常。 |
| 相关文件 | padlend-core/src/logic/router.rs（enter_captured 的三分支、resync_along_reports、maybe_fix_entry、SessionPort::pointer_truth_capable）、padlend-core/src/tablet/session.rs（SessionCore.pointer_truth_capable、apply_pointer_truth） |
| 根因 | ① 2.6.0 的入口把「拿不到真值」一律当成「**这台**设备有真值、只是暂时没采到」，于是走 home_pin（一长串 7 计数对角报文把指针拖到 (0,0)）再 warp。LIO-AN00 上这条串是 173 条报文，而 2.5.x 的沿边轴重同步只要 19 条 —— 用户看到的就是「先甩到左上角」。② 更糟的是闭环：LIO 的 HarmonyOS 根本不 dump CursorStatesByDisplay，hoveringPointers 永远读不到，maybe_fix_entry 每 0.12s 叫醒朝向线程跑一整份 dumpsys input（单次 73ms），空转满 ENTRY_FIX_WINDOW_S(3s) 才 cap.fix stop sent=0。日志实证：cap.entry home pin=173 → cap.start reports=232 resync=173 → 25 行 cap.fix wait truth → cap.fix stop。 |
| 修法 | 把「设备有没有真值通道」变成显式能力，而不是靠「这一次有没有采到」猜：① 会话侧 SessionCore.pointer_truth_capable: AtomicBool，apply_pointer_truth 每次解析前先 text.contains("CursorStatesByDisplay") 记下能力（HONOR 有、HarmonyOS 整段都没有）；② SessionPort::pointer_truth_capable() 默认 true，enter_captured 按能力三分支：有真值 → 对齐真值；无真值但设备支持 → 归零扫屏 + 闭环；**设备不支持 → 回到 2.5.1 的沿边轴 resync_along_reports（127 计数/条，约 2 倍轴长）**；③ maybe_fix_entry 开头对不支持的设备直接 entry_fix.take()（只打一行 cap.fix skip no-truth）；④ 附带：就算设备支持，补查真值也最多请求 4 次，之后 cap.fix stop no-truth，不再让朝向线程陪着空转。 |
| 如何验证 / 回归 | 单测：entry_without_pointer_truth_uses_along_resync（断言首条沿边报文是满幅 HID_CLAMP、入口 burst 里没有对角报文、模型不标 synced、不登记纠偏）。真机 LIO-AN00（USB 9YSGY21726000032）：cap.entry resync=19 corner=0 target=(1175,1062) → cap.burst queued=75 pin=4 → cap.start reports=70 resync=19 → 一行 cap.fix skip no-truth，对比修复前 reports=232 resync=173 + 25 行空转。CGA-W00（无线 192.168.66.73:44835，有真值）回归：cap.entry home pin=230 → cap.fix plan err=(0.0,-1330.0) → cap.fix ok err=(0.0,-2.3)，真值落在 (2135, 1648.85)，与目标 1646.6 差 2px。 |
| 版本 | 2.6.1 |
| 教训 | **「这次没采到样本」和「这台设备根本没有这个能力」必须分开**。前者可以重试，后者重试就是白烧 adb 与用户的时间；把两者混成一个 Option，闭环在无能力设备上会永远转下去，而且入口会为了「将来也许能纠回来」先做一次又长又显眼的扫屏。能力探测要选一个**恒定出现/恒定缺失**的标志（这里是 CursorStatesByDisplay 这一节的标题），而不是「某次解析是否成功」。 |

## 44. 2.6.2：穿屏落点与画布上的设备位置不一致、光标在屏幕上跳（估计器和真实指针是两个绝对位置，没人保证它们相等）（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | 用户从 2.5.0 一直修到 2.6.1 的同一个问题：鼠标穿过去的位置与画布上的设备位置对不上；入口时平板指针先甩角/冲过头，出口时 PC 光标出现在屏幕边缘的错误高度（用户 2026-12-02 确认 A、B 都有，主要在 CGA-W00）。2.6.0 加了入口闭环、2.6.1 又按能力分流，症状仍在。 |
| 触发条件 | 入口：快速二次穿屏（上一份真值被我们自己的位移报文作废，`fresh_facts` 只看 facts 年龄 → 退回 230 条 home_pin 归零扫屏，500 条/s 要 0.46s，用户 0.3s 内一动就 cancel）；全局 `motion.warp_gain` 与设备实际入口节奏不符时开环 warp 过冲。出口：每次推出边（最后一帧位移报文刚把缓存真值作废，`fresh_pointer_truth` 必判 None）。 |
| 相关文件 | padlend-core/src/logic/router.rs（`warp_to_calibrated` 971、`enter_captured` 3079、`home_pin_reports` 3324、`at_edge` 3600、`begin_return` 3610、`sync_pointer_truth` 3782、`maybe_fix_entry` 3996）、padlend-core/src/tablet/session.rs（`fresh_entry_facts` 1746、`fresh_exit_truth` 1764、`fresh_pointer_truth`、`note_pointer_moved`）、padlend-core/src/constants.rs（`EXIT_TRUTH_SYNC_S`） |
| 根因 | 系统里有两个绝对位置：估计器模型和平板真实指针。**没有任何一条路径保证它们相等**：① `warp_to_calibrated` 发完无条件 `self.x = tx; self.y = ty`（router.rs:1005-1006），模型直接相信计划；② EntryFix 每补一批又把计数 `feed` 进模型（`maybe_fix_entry` 的 pending 分支，router.rs:4040），模型被朝反方向推；③ 接管期间 `sync_pointer_truth` 直接 return（state == Captured），模型不再读真值；④ 出口 `along = estimator.y/x`，`at_edge` 与 overflow 也读模型 —— 分叉直接变成落点错误。入口比例还是全局猜的：warp 用 `scale(2.0) × warp_gain(1.5) = 3.0`，而 CGA 入口节奏实测约 4.96 px/计数（正确 gain≈2.48）；EntryFix 学到的 `burst_factor` 只用于纠偏，从不回喂下一次 warp。真值新鲜度也不一致：`fresh_facts` 只看 facts 年龄，可入口起点要的是指针真值，而真值只要发过一条位移报文就被作废。 |
| 修法 | 把"模型必须跟真实指针走"变成两个边界的硬约束：① 出口新增 `SessionPort::fresh_exit_truth`：先读缓存；缓存被自己最后一条位移报文作废且设备有真值通道时，同步补跑一次 `dumpsys input`（`EXIT_TRUTH_SYNC_S`=0.25s，只在出口一次），`sync_to` 后再算 `along`；HarmonyOS 不跑 adb。② 入口 `fresh_entry_facts` 同时判 facts 年龄与 `fresh_pointer_truth`，任一不新鲜就补查；有真值直接从真值出发（不再 home_pin）。③ 从真值出发的入口在 burst 后第一份真值里反解 `warp_ratio = Δ沿边轴 / 沿边轴计数`（要求计数≥20、位移≥120px、用户自己贡献≤1/5、落点不在边、比例 0.5–12），EMA 0.5 缓存；下一次 warp 用 `ratio / xscale` 折算。④ `maybe_fix_entry` 每读到新真值先 `sync_to` 再累计纠偏位移。⑤ facts 从 None 变 Some（新连接/换设备）清空 `warp_ratio`。 |
| 如何验证 / 回归 | 单测：`exit_landing_uses_pointer_truth_when_available`（真值 y=2000 时出口沿边坐标必须跟真值走）、`fresh_exit_truth_refreshes_after_our_own_reports`（缓存被作废后必须补查、无能力不跑 adb）、`entry_learns_warp_ratio_from_truth`（按 4.96 px/计数 模拟出 ≈4.96）、`entry_fix_pulls_pointer_toward_truth_after_burst`（模型先对齐真值再纠偏、最后回到 target）；`cargo test --lib` 611 passed。真机 CGA-W00 回归待做：快速二次穿屏、出口高度、入口一次到位的日志（`cap.warp_ratio`、`cap.exit`）。 |
| 版本 | 2.6.2 |
| 教训 | **每个"绝对位置"的写入点都要问一句：这是真值还是计划？** warp 的终点、纠偏的 feed 都是计划，计划不能写进模型当真值；模型只能在读到真值时 `sync_to`。另外，"缓存新鲜"必须按**使用它的那条判据**检查：入口要指针真值，就不能只看 facts 年龄；自己刚发过位移报文，缓存真值本来就不再有效。入口比例是设备 × 发送节奏的属性，全局 `warp_gain` 只能兜底，不能当答案。 |

## 45. 2.6.3：入口还有一次回拽（唯一的学习点在入口纠偏，用户一动就被取消；比例也不落盘）（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.6.2 消除了穿屏后的乱跳，但用户反馈（m00618）「鼠标进入平板还是有一定的回拽」：进入时指针先过冲/欠冲到别处，随后被明显拉回入口点；每次进入都可能出现。 |
| 触发条件 | 入口 warp 的比例未知或过期时。尤其是：① 重启/重连后的第一次入口（warp_ratio 只在内存）；② 连接刚建立、还没发过位移报文（没有光标 sprite，读不到真值，走 230 条 home_pin 扫角）；③ 用户穿屏后 0.3s 内就动鼠标（入口纠偏被取消，学不到样本）。 |
| 相关文件 | padlend-core/src/logic/router.rs（enter_captured、warp_to_entry、learn_warp_ratio、learn_warp_ratio_at_exit、maybe_fix_entry、begin_return、ensure_estimator、apply_facts、EntryWarp）、padlend-core/src/tablet/session.rs（WARP_RATIO_STATE、StateStore、load/save_warp_ratio、prime_pointer、fresh_exit_truth）、padlend-core/src/constants.rs（ENTRY_FIX_ARM_GRACE_S、EXIT_TRUTH_SYNC_S） |
| 根因 | 2.6.2 只用「入口纠偏读到 burst 后真值」这一个点学 warp_ratio。但纠偏要等 burst 排空 + settle 0.25s，而 handle_captured 在用户移动超过 0.3s 宽限就 entry_fix.take()；真机上用户穿屏后几乎立刻移动，所以这个学习点常常根本不执行。学到的比例又只写 Inner，进程重启即丢；下一次第一次入口仍用全局 warp_gain 猜，实际比例与配置不符（CGA-W00 配置 3.0，实测约 4.96 px/计数），必然过冲/欠冲，再由纠偏拉回 —— 这就是「回拽」。此外第一次连接没有光标 sprite，入口拿不到真值走 home_pin；2.6.2 曾把 home pin 后的起点伪造成 (0,0) 去学比例，扫角并不保证精确落地，这会把 burst_factor 学成 3.0，纠偏反而制造过冲。 |
| 修法 | ① 出口学比例：begin_return 先 fresh_exit_truth（2.6.2 已有），在 sync_to 前调 learn_warp_ratio_at_exit，用「出口真值 − 入口起点 − 用户模型位移」反解 warp 实际 px/计数；入口纠偏已经 sync_to 过（entry_fix_synced）或已发过纠偏报文（fix.sent>0）就跳过，避免同一段被算两次。守卫与入口一致（计数≥20、位移≥120、用户贡献≤1/5、落点不撞边、0.5..=12），EMA 0.5。② 比例按 serial 落盘：SessionPort 加 load_warp_ratio/save_warp_ratio，SessionCore 用 StateStore 写 warp_ratio_state.json（原子写，serial 必须匹配，越界拒绝）；ensure_estimator 与 apply_facts 建立事实时载入，devices 换 serial 清空。③ 入口 prime：拿不到真值且设备有真值通道时，先发 1 计数 nudge（send_mouse(0,0,1,0)）让 Android 建立光标 sprite，再同步补查一次 dumpsys；成功即不再 home_pin，失败/无通道保持原路。④ home pin 不再伪造 anchor：这类入口不学比例，交给出口路径。⑤ 实测比例下用户一动就立即取消入口纠偏（entry_fix_trusted）：不再等 0.3s 宽限，避免纠偏把宽限期内已经移动的指针拉回入口点。 |
| 如何验证 / 回归 | 单测：exit_learns_warp_ratio_after_quick_move（入口真值 (500,1450)，穿右边缘后按 4.96 px/计数 摆出口真值，raw(-200,0) 推出左边缘；断言 warp_ratio≈4.96 且 FakeSession 记录 save 为 (FAKE0001, ratio)）、entry_uses_persisted_warp_ratio（入口前 set_stored_warp_ratio，进入后即用该值）、prime_pointer_skips_home_pin_sweep（prime 后入口报文总数 <100，无 prime 时 278）、warp_ratio_persists_per_serial（S1 读回 4.96，S2 None；99.0/0.1 被拒）、exit_learning_subtracts_user_movement（用户沿边轴走 20 计数，真值里的用户段被减掉，比例仍≈4.96）、trusted_entry_skips_fix_on_user_move（有落盘比例时用户一动，entry_fix 立即为 None）。cargo test 617 passed / 10 ignored；npm test 95 passed。真机待回归：重启后第一次入口、快速二次穿屏、回拽是否消失；日志 cap.entry prime / cap.warp_ratio load / cap.warp_ratio exit / cap.fix ok。 |
| 版本 | 2.6.3 |
| 教训 | **学习点必须放在「信号一定到达」的时刻，而不是「我们希望它到达」的时刻**。入口纠偏的样本被用户的自然动作反复取消，比例就永远学不会；出口的真值在用户已经停手之后读，没有时序竞争，才是稳定的学习点。凡是「学到的参数」都要问：进程重启后它还在吗？第一次连接时它有过吗？没有的话，默认路径就必须是保守的（宁可欠发让纠偏往前补），而不是继续用全局值猜。另一个反复出现的教训：**不要把「中间状态已经到达」当成已知**（home pin 后伪造 (0,0)），扫角/顶边的落地精度不足以支撑比例反解。 |

## 46. 2.6.4：删掉 motion.warp_gain —— 系统已经能测的量，不要再让用户猜（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | 配置页有一个「入口 warp 放大」数字（1.0..3.0，默认 1.5），用户不知道自家平板该填多少；换设备、校准、升级后行为还会变。2.5.7 加它时是必要的，2.6.3 之后它只影响「这台设备还没学到过比例」的第一次入口。 |
| 触发条件 | 第一次安装/换设备/清掉状态文件后的第一次穿屏；或者用户手工改过这个值。 |
| 相关文件 | padlend-core/src/config.rs（MotionCfg）、padlend-core/src/logic/router.rs（enter_captured 的 configured_gain、warp_to_calibrated）、padlend-core/src/constants.rs（WARP_GAIN_*）、src/lib/configSchema.ts、src/api/types.ts、src/api/mock.ts、src/features/settings/SettingsPage.tsx |
| 根因 | 2.5.7 时系统没有测量入口比例的手段，只能把「每计数走多少像素」暴露给用户粗调；2.6.3 已经能从入口纠偏/出口真值实测、按设备 serial 落盘，这个旋钮就退化成「用户替系统记住一个它自己马上就能测到的值」。它还是每台设备不同的量，留在界面上只会制造配置负担和「为什么填 1.5 还是偏」的困惑。 |
| 修法 | 删除 MotionCfg.warp_gain 字段、解析、校验、修复、配置页字段、前端类型/默认值、校准时的归 1 逻辑；第一次入口的兜底固定为 WARP_GAIN_DEFAULT(1.5)，实测比例（warp_ratio）一存在就优先。老配置里的 warp_gain 由 serde 未知字段忽略，下次保存自然消失。 |
| 如何验证 / 回归 | cargo test 617 passed / 10 ignored；npm test 95 passed；老 config.yaml（含 warp_gain）加载不报错，保存后的 motion 段不再有该键；入口日志从 warp_gain=... configured=... 变为只打印实际用的 warp_gain 和 ratio。 |
| 版本 | 2.6.4 |
| 教训 | **一个可测量的量一旦有了测量路径，手工旋钮就应该退场**。留着手工值不仅多一个配置面，还会让用户误以为系统没在学；兜底只需要一个常量，不需要一个设置项。判断「这层能不能删」的标准不是它历史上有没有用，而是它今天是否还承担**别的路径无法承担**的职责：2.5.1/2.5.2/2.6.0/2.6.1 都还在为无真值设备、硬件线性区、第一次入口服务，所以保留；只有 warp_gain 的职责被实测+落盘完全接管。 |

## 47. 2.6.5：横屏刚进入平板落点偏（真值被按「非正立」整段丢弃）（2026-12-02）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.6.4 修完竖屏后，用户反馈平板横屏时**刚穿进去**的落点不对；进入后跟手，只是第一下偏。 |
| 触发条件 | 平板 orientation=1/3（横屏）时任意一次入口；竖屏 orientation=0 正常，所以只在横屏复现。CGA-W00 实测入口落点 logical≈(3013.85,699.22)，目标右边沿 x=3199、y≈1074，偏差约 (-185,-375)。 |
| 相关文件 | padlend-core/src/tablet/session.rs（apply_pointer_truth 约 1690、panel_to_logical 约 381、apply_orientation_value_with 约 3470）、padlend-core/src/logic/router.rs（enter_captured / warp_to_calibrated / maybe_fix_entry / fresh_exit_truth） |
| 根因 | `apply_pointer_truth` 在 `parse_orientation(text) != 0` 时直接 return，注释认为「倒置是面板坐标、横向换轴，宁可不用真值走归零路径」。但 `pointer_truth_capable` 仍为 true（dump 里有 CursorStatesByDisplay），于是横屏下：真值通道被判定可用、样本却永远是 None —— 入口退回 230 条 home_pin 扫角，EntryFix 每轮读不到真值空转，出口 fresh_exit_truth 也 None，横屏永远学不到 warp_ratio。根子是坐标系契约：hoveringPointers 是**面板坐标**，而估计器、几何、入口目标全在**逻辑显示坐标**里；不转换就只能丢弃，丢弃又让上层误以为「设备没有真值」。 |
| 修法 | 新增 `panel_to_logical`：0° 原样、90° `(panel_y, panel_w-1-panel_x)`、180° 双轴镜像、270° `(panel_h-1-panel_y, panel_x)`，last 取 dim-1；`apply_pointer_truth` 先按 `facts.orientation` 校验朝向，再用自然面板尺寸转换并 clamp 到逻辑宽高。转屏时在 `apply_orientation_value_with` 里清空旧样本，避免下一个入口拿另一坐标系的坐标去 `sync_to`。发送侧不动：相对位移仍原样发（PITFALLS 38 已确认不需要按旋转取反）。 |
| 如何验证 / 回归 | 真机 CGA-W00 横屏：捕获后发 +100,+100 计数，`hoveringPointers` 从 (1435.78,3013.85) 变到 (1167.82,3199)，截图光标红点在 (3195,970)，验证 orientation=1 公式为 `(panel_y, 2135-panel_x)`。单测：`panel_to_logical_handles_all_four_orientations`、`pointer_truth_is_transformed_from_panel_space_in_landscape`（面板 (1167.82,3199) → 逻辑 (3199,967.18)）、`orientation_change_drops_stale_pointer_truth`；cargo test 620 passed / 10 ignored，npm test 95 passed。真机 CGA-W00 横屏回归：PC 光标 y=755 压左侧边穿入，真值 logical (3199,1025.2)，目标 (3199,1021.5)，误差 3.7px（修复前 y 偏约 375px），入口不再走 230 条 home_pin 扫角。 |
| 版本 | 2.6.5 |
| 教训 | **能力标志（有 CursorStatesByDisplay）不等于数据可用（样本被坐标系检查丢掉）**。只要上游还按「有真值」分流，任何丢弃样本的分支都必须同时把能力判为 false，否则就会走进「以为有真值、实际一直空转」的最坏路径。另一个老教训再次出现：dumpsys 的坐标是面板坐标，估计器是逻辑坐标，两者之间的转换必须在一个地方显式完成；不能用「朝向不对就整段不要」来回避转换。 |

## 48. 2.6.6：鼠标速度一快，穿屏就卡顿/瞬移、还没贴边就交还（入口同步 dumpsys、出口只信模型、发送队列无上限）（2026-12-06）

| 项 | 内容 |
| --- | --- |
| 现象 | 用户反馈三个绑在一起的现象：① PC→平板穿屏的瞬间，指针从贴边的那条边以极快速度直接跳到平板底部（像瞬移）；② 平板→PC 回程时**还没贴到**平板边缘就交还了鼠标，调大 `motion.exit_overflow_px` 只缓解；③ 快速移动时平板指针卡顿、乱跳，两边的加速度手感不一致。慢速移动几乎正常 —— 这是定位的关键：慢速时异步预热来得及，快速时来不及。 |
| 触发条件 | 手速快（高 DPI/1000Hz 鼠标一次甩过边），或穿屏后立刻继续移动。慢速逐像素压线时三条路径都不会被踩到。 |
| 相关文件 | padlend-core/src/tablet/session.rs（`set_facts` 1544、`touch_facts` 1569、`refresh_orientation_blocking` 1786、`orientation_loop` 3445、`apply_orientation_value_with` 3511）；padlend-core/src/logic/router.rs（`enter_captured` 3143、`handle_captured` 3610、`start_exit_gate` 3920、`maybe_finish_exit_gate` 3959、`queue_mouse`、`sender_frame` 4418）；padlend-core/src/constants.rs。 |
| 根因 | 三件独立的事，都被"快"放大：① **入口在 Raw Input 线程同步跑 dumpsys**。`facts_at` 原来只在事实**变化**时由 `set_facts` 更新，而 `apply_orientation_value_with` 朝向不变直接 return —— 朝向稳定时时间戳停在连接那一刻，`fresh_entry_facts` 每次都判缓存过期、同步跑一次 `dumpsys input`（慢速手速下贴边预热已经把结果送到，快速时没有）。这一百多毫秒卡在输入线程上，Windows 把手的位移排队，恢复后一次性补发 —— 用户看到的就是卡顿 + 入口后的瞬时高速。② **无真值时走 230 条对角扫角**（`home_pin_reports` 把指针顶到 panel (0,0)）：横屏 orientation=1 下 `panel_to_logical` 把 panel (0,0) 映射成逻辑 (0,2135)，即**平板底部** —— 指针先瞬移到底部再 warp 回入口点，与用户说的"从贴边边直接跳到底部"吻合；这 230 条报文还要挤在入口 burst 里发出去。③ **出口只信模型**。`at_edge`/`overflow` 全读 `CursorEstimator`，而它用的是配置的 `px_per_count`（这台 1.0），真实平板约 2.4–2.9：真实指针早撞到对侧被 PointerController 夹住、那段计数丢了，模型还在屏内继续累加；回程时模型先回到入口边 → 提前交还（PITFALLS 23 已写过这个不对称，`exit_overflow_px` 只能部分抵消）。④ 附带的放大器：1000Hz 鼠标每秒 1000 个 Raw Input，而 `drain` 每帧最多 2 条普通移动（250Hz 下 500 条/s），队列只丢心跳 —— 队列无上限增长，指针越落越后、手停后追赶，看起来就是卡顿+乱跳。 |
| 修法 | ① `SessionCore::touch_facts`：朝向轮询、`refresh_orientation_blocking` 成功后都戳一下 `facts_at`，让缓存如实反映"刚查过、内容没变"。② `enter_captured` 不再同步 adb：只用 `session.facts()` 缓存 + `apply_facts`；删掉 `prime_pointer` 同步 nudge 与 `fresh_entry_facts`；起点三分支改为「有真值 → sync_to」「模型已对齐 → 直接用模型」「都不是 → 沿边轴重同步（127 计数/条、约 2 倍轴长）」，彻底删掉 230 条对角扫角（横屏下它就是"跳到底部"的直接原因）。③ 新增**出口门控** `ExitGate`：模型到边且 overflow 达阈值时不立刻交还，先登记门控（`EXIT_GATE_TIMEOUT_S` 0.45s）、暂停转发位移并把它攒在 gate 里（按键/滚轮照常），队列排空且静置 `EXIT_GATE_SETTLE_S` 0.12s 后读一份**覆盖了最后一条位移报文**的真值：真值在入口边 ±2px 内才 `begin_return`；不在边上就把模型钉到真值、把攒下的位移补发、继续接管；0.45s 等不到真值才按模型交还。门控期间不转发位移，否则自己的报文会把要等的那份样本作废。④ `queue_mouse` 合并：同一帧连续的同类位移并进队尾一条（仅无按键差、无滚轮、相加不超 `HID_CLAMP`），总位移不丢、队列不再无上限增长。 |
| 如何验证 / 回归 | 单测（cargo test 624 passed / 10 ignored）：`entering_capture_uses_cached_facts_without_adb`（入口不再跑 adb，且用缓存 1600x2560）、`entry_without_truth_resyncs_along_the_entry_edge`（第一条是沿边轴满幅 127、无对角报文）、`entry_never_sends_the_home_pin_sweep`（对角 7 计数报文数 = 0、burst < 200 条）、`queue_mouse_coalesces_and_drain_limits_movement`（10 次合并成 1 条；300px 跨帧发完且单条 ≤127）、`exit_gate_keeps_capture_when_truth_is_inside_the_tablet`（真值在屏内 → 留在 Captured、模型钉到真值）、`exit_gate_times_out_without_truth`（0.45s 无真值 → 按模型交还且不学比例）、`exit_gate_cancels_on_button_press`（按下按键 → 取消门控）、`touch_facts_keeps_the_cached_facts_usable`。真机回归待做：慢速/快速各穿一次看落点、回程是否还提前交还、快速甩动是否还卡顿；调试日志 `PADLEND_ROUTER_DEBUG=1` 关注 `cap.entry model-anchor` / `cap.entry resync` / `cap.exit gate start|truth|retry|timeout|cancel`。 |
| 版本 | 2.6.6 |
| 教训 | **入口路径上任何同步 adb 都是卡顿源**：Raw Input 回调里持锁阻塞，等于让整个桌面输入的位移排队。**"缓存"必须按"最近一次成功查询"计时，而不是按"内容有没有变"** —— 否则每次都要重新查一遍。**出口是唯一不可逆的决策，必须拿真值确认**；只信模型的比例误差会在"真实指针先撞边被夹住"时变成方向性的提前交还，调大阈值只能部分抵消。**输入速率和发送速率要显式对齐**（合并且保序），否则就是落后+追赶。 |

## 49. 2.6.7：入口已经不再同步查 adb，快速穿屏的指针还是「飘」（8 位相对轴把一次 warp 拆成 110ms 的高速串，平板把它当甩动放大）（2026-12-07）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.6.6 之后平板→PC 的提前交还、入口卡顿都没了，但**从 Windows 进平板**那一下仍然「鼠标过快」：指针落点比入口点更远，手快时直接冲到贴边那条边的尽头（横屏竖放时看着就是「瞬间跳到下面」）；慢速压线进去则几乎正常。两台设备之间的加速度手感也还是不一样。 |
| 触发条件 | 穿屏位移大（入口点离边远，例如 2100px）× 手速快；穿屏后立刻继续移动鼠标。手速慢时同一路径位移小，warp 串短，放大不明显。 |
| 相关文件 | padlend-core/src/tablet/uhid.rs（`MOUSE_REPORT_SIZE`、`HID_MOUSE_DESCRIPTOR`、`mouse_report`）；padlend-core/src/constants.rs（`HID_MOUSE_DESCRIPTOR` 副本、`HID_CLAMP`、`ENTRY_SETTLE_S`）；padlend-core/src/tablet/session.rs（`create_uhid`、flusher `MAX_BATCH`/`SEND_PACE_S`）；padlend-core/src/logic/router.rs（`CursorEstimator::warp_to_calibrated`、`enter_captured`、`handle_captured`、`queue_mouse_delayed`、`release_held_movement`、`drain`）。 |
| 根因 | 入口 warp 的位移量由几何决定（PC 光标沿边坐标绝对映射到平板对应边，`tablet_entry_point`），而 UHID 只能发**相对**计数。8 位相对轴的上限是 ±127，`warp_to_calibrated` 原来按 `WARP_STEP_LIMIT=7` 拆包 → 2100px ÷(1.0×5.4556)≈385 计数 ÷7 ≈ 55 条，`drain` 每帧最多 4 条、flusher 一条 2ms，实测量级 ≈500 条/s、总时长 ≈110ms。Android 的 `PointerVelocityControl` 按**报文间隔**估速：看到「每 2ms 7 计数」就是满速甩动，输出被放大到 1.5–2 倍；这串报文还让紧随其后的用户位移继续吃放大，落点越走越偏。换句话说：**warp 是开环的绝对落点，却被强制拆成了平板会当成甩动的高速串**。另外 2.6.6 修的入口卡顿让手快时队列一次补发更多位移，进一步把这段串喂得更热。 |
| 修法 | ① HID 鼠标报告改 16 位相对轴（buttons + X(i16) + Y(i16) + wheel = 6 字节），描述符 X/Y 段改成 `16 00 80 26 FF 7F 75 10 95 02 81 06`；`HID_CLAMP`(127) 只保留给普通移动，warp 可用 `HID_WIDE_CLAMP`(32767)。② `warp_to_calibrated` 不再按 7 计数拆包：总计数按 20%/40%/40% 份额发 ≤3 条（全零的跳过），末尾仍把模型钉到目标、清残差。③ burst 之后压住用户位移：`entry_settle_until = now + reports.len()×SEND_PACE_S + ENTRY_SETTLE_S`，报文带 `not_before`，`drain` 见未到期就停；位移只延迟不丢（模型照常前进），有按键/滚轮时 `release_held_movement` 整体放行，保证点击时序。④ 两份描述符必须同步：`create_uhid` 用的是 `constants::HID_MOUSE_DESCRIPTOR`，只改 `tablet::uhid` 那份 → 平板按 4 字节解析 6 字节报告，指针完全不动且不报错；新增 `descriptor_copies_stay_in_sync` 钉住。 |
| 如何验证 / 回归 | 单测（cargo test 627 passed / 10 ignored）：`mouse_report_is_six_bytes`、`mouse_report_spans_both_bytes_of_the_16_bit_axis`（200 → `c8 00`、-200 → `38 ff`）、`mouse_report_clamps_to_hid_ranges`、`descriptor_copies_stay_in_sync`、`calibrated_entry_warp_matches_android_saturated_ratio`（≤3 条且落点 21px 内）、`entry_without_truth_resyncs_along_the_entry_edge`（沿边重同步仍单轴、无对角报文）、`entry_cools_movement_but_never_delays_clicks`（冷却内位移不发但模型前进；点击 2 帧内到平板）。真机：进入平板的落点、进入后连续移动是否还飘、点击是否跟手；`PADLEND_ROUTER_DEBUG=1` 看 `cap.entry` 与报文条数。 |
| 版本 | 2.6.7 |
| 教训 | **协议位宽也是一种「拆包策略」**：8 位轴不只是精度问题，它决定了 warp 要被拆成多少条报文，而条数×间隔正是平板估速的输入。改协议时**所有副本一起改**（描述符有两份），并且用一个断言钉住位宽与报告长度，否则失败形态是「不报错、指针不动」。**延迟要能反悔**：按住位移但按键/滚轮到达时立刻放行，才不会把「不飘」换成「点击迟」。 |
## 50. 2.6.8：2.6.7 的「16 位轴 + 三包入口 warp + 40ms 冷却」真机比 2.6.6 更差，整体回退（2026-12-07）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.6.7 装到真机后用户反馈**体验比 2.6.6 更差**，要求回退。2.6.6 已经解决的入口卡顿/回程提前交还仍在，但入口手感没有变好，反而更难受（具体是「落点更飘」「进入后发钝」还是「点击不跟手」，回退时用户未逐项描述）。 |
| 触发条件 | 从 Windows 进入平板（手快）。 |
| 相关文件 | padlend-core/src/tablet/uhid.rs；padlend-core/src/constants.rs（`HID_MOUSE_DESCRIPTOR`、`ENTRY_SETTLE_S`、`HID_WIDE_CLAMP`）；padlend-core/src/logic/router.rs（`warp_to_calibrated`、`SendMsg.not_before`、`entry_settle_until`、`release_held_movement`、`drain`）；padlend-core/src/tablet/session.rs（`create_uhid`）。 |
| 根因 | 未定位到单一机制 —— 这版是**一次改了三件互相耦合的事**（报告位宽、warp 拆包策略、入口后的位移延迟），真机变差时无法判断是哪一件。已知的候选：① 单条报文带 200+ 计数时，Android 的速度估计看到的是「单事件巨大位移」，放大可能比「7 计数×多包」更狠，落点直接被甩出去；② 40ms 冷却让进入平板后的第一段手动位移**看不到**，手感从「飘」变成「发钝/拖」，主观上更烦；③ 三包 warp 的 20%/40%/40% 份额是按模型比例算的，比例本身是 2.6.6 那套 7 计数拆包学出来的，换策略后开环误差变大，入口纠偏要补的残差更多。 |
| 修法 | 整体回退：`git revert` 掉 955a736 与 2d1a25c（16 位轴、三包 warp、`not_before`/`ENTRY_SETTLE_S`、描述符同步测试全部撤回），`MOUSE_REPORT_SIZE` 回到 4，`warp_to_calibrated` 回到 7 计数拆包；只保留 `ports.rs` 的显示器无关测试断言（与手感无关）。版本走 2.6.8（比已装的 2.6.7 高，避免降级安装），2.6.7 从未发过 GitHub Release。 |
| 如何验证 / 回归 | `git diff 955a736^ -- padlend-core` 应只剩 `ports.rs` 与版本号；`cargo test`（padlend-core）624 passed / 10 ignored、`src-tauri` 9/2、npm 95/16。真机应回到 2.6.6 的手感。 |
| 版本 | 2.6.8（回退 2.6.7） |
| 教训 | **一次改三件耦合的事，真机一差就只能整体回退**：报告位宽、拆包策略、入口延迟应该分三次发测试包，各自单独验证。**「延迟发送」在输入路径上是高风险的**：用户对「迟钝」的容忍度低于对「飘」的容忍度，任何入口抑制都要先确认手感。**学习出来的比例是绑定在那套发送策略上的**（7 计数拆包 × 2ms），换拆包策略等于让旧比例失效，必须同时失效重学。 |

## 51. 2.7.0：从 PC 右下角穿进平板时，指针先沿上边沿从左扫到右，进入瞬间还「飘」（入口沿边轴绝对映射被拆成 74 条相对报文）（2026-12-08）

| 项 | 内容 |
| --- | --- |
| 现象 | 平板竖放在显示器下方。鼠标从平板左上角穿回 PC，再从显示器右下角推回平板时，平板指针先贴着上边沿从左上角快速扫到右上角，然后才向下；进入后头几百毫秒的位移被放大数倍（漂移）。 |
| 触发条件 | 上一次从平板穿出时停在靠角位置（实测 (0,0)），这次从显示器边的远端压线进入。沿边差 = 平板边长 − 上次出口的沿边坐标，差值越大扫得越远。 |
| 相关文件 | padlend-core/src/logic/geometry.rs（`tablet_entry_point` 742）；padlend-core/src/logic/router.rs（`enter_captured` 入口点计算与三分支、`warp_to_entry`/`warp_to_calibrated`/`edge_settle_delta`）；padlend-core/src/constants.rs（`ENTRY_ALONG_SNAP_NORMAL_PX`、`ENTRY_PIN_REPORTS`、`CALIBRATION_PIN_STEP`、`SEND_PACE_S`） |
| 根因 | 入口点由 PC 光标在显示器边上的位置**绝对映射**得到：屏幕右下角即入口 (3199,0)。而平板指针真实位置在上一次出口处 (0,0)，UHID 只能发**相对**报文 —— 3199px 的沿边差必须真的走一遍。`warp_to_calibrated` 按 7 计数/条拆包、flusher 2ms/条 ⇒ 515 计数 = 74 条 (7,0) + 4 条 pin (0,-7)，约 0.156s、峰值 ≈21,700 逻辑px/s。Android 的 `PointerVelocityControl` 按约 100ms 的报文间隔估速，看到这串就是「满速甩动」：有效比例锁在 warp_ratio=6.2074，而慢速线性是 3.06 px/计数 ⇒ 约 2 倍放大，并延续到 warp 结束后 40–100ms 的用户位移（用户感知为「进入瞬间加速度被放大数倍、漂移」）。2.6.6 之后更明显，是因为 ExitGate 把出口钉在边上 ±2px、`queue_mouse` 合并让模型≈真实，每次的沿边差都是固定的一整条边。 |
| 修法 | S1「沿边轴就地锚定」：`enter_captured` 拿到指针真值、且真值与入口边的法线距离 ≤ `ENTRY_ALONG_SNAP_NORMAL_PX`(64) 时，把入口目标的沿边轴改成真值的沿边坐标，只走法线轴 warp + pin；无真值/真值过期/法线距离过大时保持原来的绝对映射（日志 `cap.entry snap along` 与 `cap.entry truth ... gap=` 可区分）。不新增状态、不改出口、不动 EntryFix。代价是有意放弃 DESIGN AC3.2「入口点与出口位置成比例」（入口不再可见地扫动，比例只在一次穿屏内可感知）。 |
| 如何验证 / 回归 | cargo test（padlend-core）：625 passed / 10 ignored。新增 `entry_snaps_along_to_pointer_truth_when_pointer_is_on_the_edge`（真值 (5,200)、PC 光标 (1919,1000)：入口 burst 无任何 dy、模型 y=200、只有 pin 的负 x）。既有 `entry_uses_pointer_truth_instead_of_home_pin`（真值离边 500px）仍走旧路径且断言不变。**真机回归待做**：平板放在显示器下方，从显示器右下角穿入，看指针是否直接出现在入口边上（不再沿上边沿扫）、进入后头 300ms 是否还飘；`PADLEND_ROUTER_DEBUG=1` 看 `cap.entry snap along ... gap=5.0`。 |
| 版本 | 2.7.0（未发布） |
| 教训 | **相对报文设备上的「绝对定位」是伪概念**：入口点可以按 PC 侧位置算出来，但平板指针不能瞬移过去，只能把差值真的走过去；差值越大，走的时间越长、越像甩动。沿边轴本来就没有「用户想去哪」的信息 —— 只有当指针确实停在入口边上时（真值可证），它才是可以就地保留的量。另外，**2.6.6 的出口钉死把原来随机的沿边差变成固定的一整条边**：修好一个抖动，可能把一个一直被掩盖的确定性路径暴露成可见缺陷。 |

## 52. 2.7.1：设备列表凭空多出 3 台，卸载时选「删除所有数据」也清不掉（共用机器上别人的 adb server 设备表）（2026-12-08）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.7.0 装完、卸载旧版时勾了「删除应用数据」，设备页仍有 3 行：两条只有 `192.168.67.129:33951` / `:34835`，一条显示「CGA W00」（`…:36555`），全部 offline；`%APPDATA%\PadLend` 里却连 `devices.json` 都没有。 |
| 触发条件 | 机器上已有别的 adb server 占着 `127.0.0.1:5037`：本例是 `C:\Program Files (x86)\pcsuite\adb_41\adb.exe`（2026-12-01 18:34 就已启动）。PadLend 的 adb 客户端默认连 5037，于是读的是**对方的设备表**。 |
| 相关文件 | padlend-core/src/tablet/adb.rs（`prepare_command`、`server_listening`）；padlend-core/src/service/engine.rs（`publish_devices`）；src/features/devices/DevicesPage.tsx（`device.model \|\| serial`） |
| 根因 | 设备表在 adb **server 进程的内存**里，不在 PadLend 的文件里：卸载钩子（installer-hooks.nsh:31-38）删目录删得很干净，但那个常驻的第三方 server 进程不会重启，它的 offline TCP transport（TCP 已连、握手没完成）就一直挂在表里。PadLend 把 `adb devices` 结果原样列进「设备」页，于是三行凭空出现；其中 `:36555` 握手读到过 `product:CGA-W00 model:CGA_W00`，前端按 `model \|\| serial` 显示成「CGA W00」，另两条没有 banner 就只剩 IP:端口。 |
| 修法 | ① 列表归属过滤：`publish_devices` 丢弃「非注册表 / 非当前配置 / 无 locate 结论」的 **offline** 条目（在线、unauthorized 等仍显示，用户要看得到授权提示）。② 顺手修：注册表认识的 scan 行 `remembered` 置 true，离线时显示「已记住」而不是灰色 offline。③ 残留当场用 `adb disconnect` 清掉（别人的 server 不归 PadLend 杀）。**没有改 server 隔离**（考虑过 `-P` 方案，实测 `adb -P 5038` 能自己拉起 server、`-P` 也能与 `-s` 并用）：两个 adb server 同时抢同一台 USB 设备的句柄未经验证，而首次设置向导只走 USB；且 docs 里几十条手工排障命令（`adb shell dumpsys input` / `getevent`）都要改成 `adb -P 5038`，为三行脏数据显示付这个代价不划算。另记：只设 `ADB_SERVER_SOCKET` 也起不了 server（adb 报 `cannot start server on remote host`，2026-12-08 实测），真要做隔离得用 `-P`。 |
| 如何验证 / 回归 | `cargo test --lib`（padlend-core）：629 passed / 10 ignored。新增 `foreign_offline_transports_are_hidden_from_the_list`（两条陌生 offline 不进列表、在线与 unauthorized 保留）、`remembered_offline_device_stays_in_the_list`（注册表记录 + offline entry 仍在且 `remembered=true`）。手工：`adb disconnect` 清掉三条残留后 `adb devices -l` 为空；用临时配置起引擎跑 `devices.scan` 返回空表；把平板正常连上后列表只出现它自己。 |
| 版本 | 2.7.1（未发布） |
| 教训 | **共享 daemon 里的隐式状态比任何文件都难删**：用户的「删数据」预期覆盖不到别人进程的内存表。清洗点应该放在**展示口**（scan 结果先问「这条是我们认识的吗」），而不是卸载脚本；直接铺界面等于把别人的运行时状态当自己的数据。**换架构前先算代价**：隔离 server 是更彻底的 acquire 面修复，但它把「终端 `adb shell` 能不能看到设备」也一并改掉，未验证的 USB 双 server 抢句柄风险更不值得为一个显示问题承担。 |

## 53. 2.7.1：卸载清数据后快速穿屏「指针先冲到底部、再自己回拽到上边」（锚定入口误走纠偏宽限）（2026-12-08）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.7.0/2.7.1 升级时勾了「删除所有数据」之后：鼠标快速穿进平板，指针先被甩到屏幕底部，停手约 0.3 秒后又自己「拽」回上边沿的登记落点。慢速穿入无此现象。 |
| 触发条件 | warp_ratio_state.json 缺失（卸载清数据 / 新装机）+ 2.7.0 沿边锚定生效 + 快速穿屏（手势 <0.3s 结束，尾巴位移落在 `ENTRY_FIX_ARM_GRACE_S` 宽限内，取消不了纠偏）。 |
| 相关文件 | padlend-core/src/logic/router.rs（`enter_captured` 的 S1 snap 分支、`entry_fix_trusted` 赋值、`handle_captured` 的收手判定）；padlend-core/src/tablet/session.rs（`warp_ratio_state.json` 按 serial 落盘） |
| 根因 | 回拽 = EntryFix 落点纠偏往回拉；收手判定把「开环落点可信」绑在 `trusted = warp_measured`（比例缓存是否存在）上。锚定入口的落点本来就是真值，没有开环误差可纠，比例丢失时却被当成不可信掉进 0.3s 宽限：快速穿屏的手停后纠偏开始拽。冲到底部本身是另一机制：入口 pin 报文预热 + 尾巴大计数被 `PointerVelocityControl` 放大 1.5~2 倍（PITFALLS 41/49），锚定只是拿掉了原先掩护它的沿边扫动，本轮不处理。 |
| 修法 | `entry_fix_trusted = warp_measured || anchored`：S1 snap 分支置 `anchored=true`，用户一动纠偏立即让位。兜底入口（指针离边 >64px，如手动 Ctrl+Alt+S 返回后指针在屏中）保持原语义：比例缺失 → 宽限 → 纠偏 + 沿边轴自学习。 |
| 如何验证 / 回归 | cargo test（padlend-core）：628 passed / 10 ignored。新增 `anchored_entry_yields_to_user_movement_without_learned_ratio`（比例未学习 + 真值离边 5px：用户一动 `entry_fix` 立即清空；时钟未走完宽限，旧实现必挂）。真机回归待做：快速从显示器穿入平板确认不再回拽（指针仍会被甩到底部停住 —— 那是 S5/ABS 的活）；`PADLEND_ROUTER_DEBUG=1` 应见 `cap.entry snap along ...` 与 `cap.fix cancel user-move ... trusted=true`。 |
| 版本 | 2.7.1（未发布） |
| 教训 | **「落点可信」与「比例缓存存在」是两回事**：纠偏的收手时机应跟着本次入口的误差来源走，而不是跟着一个只影响兜底路径的缓存走；warp_ratio_state.json 会被用户主动清掉，「比例未学习」必须是良性的初始态而不是降级态。**采纳调研建议前先过一遍现有守卫**：s1-s6 文档提议的「learn_warp_ratio 改学法线轴」没过撞边检查 —— 法线 warp 落点永远贴边、位移被 PointerController 夹边截断，`learn_warp_ratio` 现有的撞边守卫拒绝的正是这种样本；锚定路径根本不消费比例，兜底路径沿边计数大、落点 mid-edge 不撞边，现有学习能自愈，学习侧无需改。 |

## 54. 2.8.0：首次 `devices` 一超时，`session.start` 就永久卡住、取消按钮无效（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 新机器第一次连接平板，界面一直停在「正在连接」，点取消也没反应；进程还在，只能强杀。日志里连 `adb devices` 的超时错误都没有。 |
| 触发条件 | `adb devices -l` 本身超时（server 首次拉起、机器上杀软拦截、USB 驱动异常都行），且 adb server 进程留在后台持有管道。 |
| 相关文件 | `padlend-core/src/tablet/adb.rs`（`join_reader`、`CommandRunner::run` 的超时分支） |
| 根因 | 超时分支只 `child.kill(); child.wait();`，随后 `handle.join()` **没有上限**。Windows 上 kill 只杀 adb 客户端，读管道的是 adb server（孙进程），它不退，`read_to_end` 就永不返回 —— `RunnerError::TimedOut` 这条错误根本没机会被构造出来，上层 `session.start` 于是永久阻塞。代码里紧邻的注释还写着「不能无限等」，实现却没兑现。 |
| 修法 | `join_reader` 最多等 200ms（`ABANDONED_READER_WAIT_MS`），等不到就 detach 读线程直接返回 `TimedOut`；线程留着让它慢慢收尾，不再让调用方为它陪葬。 |
| 如何验证 / 回归 | `cargo test`（padlend-core）新增超时后不等读线程的用例；手工用 `cmd /c ping -n 30 127.0.0.1` 冒充持有管道的孙进程，确认 `devices` 在超时点返回错误、取消按钮立即生效。 |
| 版本 | 2.8.0（未发布） |
| 教训 | **「有超时」不是写了一个超时枚举就叫有超时**：只要从发起命令到返回错误的路径上有一处无界 join/read，那个超时值就永远无法兑现。杀了子进程不等于关掉管道 —— 管道另一端可能是别人家的常驻进程。 |

## 55. 2.8.0：连接期一次 panic 之后，自动重连永久失效（`connect_in_progress` 永真）（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 平板偶发连接异常后，界面一直 FAULT；拔插 USB、重开无线、点「重连」都没用，只有重启 PadLend 才能再连上。 |
| 触发条件 | 连接过程中发生 panic（第三方调用、索引越界、锁中毒等），被 `guard_thread_step` 的 `catch_unwind` 吞掉。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`connect_once`、`ConnectInProgressGuard`、`connect_due`） |
| 根因 | `connect_in_progress` 在进入连接前置 true，只在 `connect_once` 正常走到末尾才清零；panic 展开时那行永远不会执行，标志永真，而 `connect_due` 的条件里有 `&& !inner.connect_in_progress` —— 于是「有空闲就重连」这条路径被自己的标志堵死。`catch_unwind` 保证了进程不死，却把状态留在了半个坑里。 |
| 修法 | 改成 RAII 守卫（`ConnectInProgressGuard`），`connect_once` 第一行构造，Drop 里无条件复位；正常返回与 panic 展开走同一条清理路径。 |
| 如何验证 / 回归 | 新增守卫在 panic 后复位的单测；router 子集 96 例全绿。 |
| 版本 | 2.8.0（未发布） |
| 教训 | **为了「不崩」而吞掉 panic，就必须同时保证被中断的代码段没有必须执行的收尾**。凡是「置标志 → 干活 → 清标志」的形式，只要中间可能 panic，正确写法就是 RAII，而不是在每个正常出口补一行。 |

## 56. 2.8.0：键盘下发失败一次，PC 上那个键就永久「按着」（suppress 记账与返回值矛盾）（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 接管期间某次按键后，PC 上像卡了键：输入法一直出大写、拖拽停不下来，必须再按一下同一个键才恢复。平板侧无异常。 |
| 触发条件 | `send_key` 下发失败（socket 瞬断、写超时）恰好发生在按下事件。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`prepare_key`、`send_key`、`passed_keys`） |
| 根因 | 按下时先按 `suppress=true` 记账（`passed_keys` 记下这个键已被吞），随后 `send_key` 失败却 `return (false, hotkey)` 让按下事件放行给 PC；抬手事件仍按「已吞」处理被 suppress 掉 —— PC 收到按下、收不到抬起，于是永远认为键是按着的。同一函数里紧挨着的注释写的就是「按下抬手必须一致」，实现却在失败路径上破了这条不变量。 |
| 修法 | 下发失败时先把 `passed_keys` 里刚记下的键回滚，再返回 false，让按下与抬起走同一条「放行给 PC」的路径。 |
| 如何验证 / 回归 | 新增「按下下发失败 → 抬手也必须放行」的单测（旧实现必挂）。 |
| 版本 | 2.8.0（未发布） |
| 教训 | **吞键计数是一份「PC 侧真实状态」的镜像，失败路径必须同时改镜像和转发决定**。只要有一处 `return` 绕过了回滚，用户看到的就是操作系统级卡键 —— 这种缺陷在测试里只要不构造下发失败就永远看不见。 |

## 57. 2.8.0：交还/急停之后，已排队的报文仍然打到平板（平板粘键、迟到点击）（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 按 Ctrl+Alt+S 交还或 Ctrl+Alt+Q 急停后，平板偶尔还冒出一次点击/滚轮；正在拖拽时更明显，松手之后又拖了一段。 |
| 触发条件 | 交还瞬间发送队列里还压着按键/鼠标报文；或从平板边缘快速划出时，出口门控把位移 replay 进队列后立刻切到 RETURNING。 |
| 相关文件 | `padlend-core/src/logic/router.rs`（`clear_send_queue`、`begin_return`、`fault`、`abort_capture`、`emergency_stop`、`drain_send_queue`、`replay_gate_movement`） |
| 根因 | 两条独立缺陷：① 全仓没有任何地方清空发送队列，`send_mouse_release` 还绕过队列直接写 socket —— 「全松」报文先到，队列里的旧报文后到；② 出口门控的成功分支完全不 replay，失败分支 replay 之后又立刻 `begin_return` 切状态，drain 把位移丢掉，注释里的「总位移不丢」从未成立。 |
| 修法 | 新增 `clear_send_queue`（与入队同一把锁）在 `begin_return`/`fault`/`abort_capture`/`emergency_stop` 全松之前调用；drain 改成「未捕获就直接丢」；出口门控两个分支统一为「不补发」，删掉超时分支的 replay 并改正文档。 |
| 如何验证 / 回归 | 新增「交还前队列被清空」「drain 在未捕获时不发送」用例；router 子集 96 例全绿。残余：drain 取出报文到写出之间的窄窗口仍可能漏一条（已从整队重放缩小到单条，记入 CHANGELOG 已知问题）。 |
| 版本 | 2.8.0（未发布） |
| 教训 | **「先发全松、再切状态」只有在队列是空的时才成立**：任何异步发送路径都必须定义「放弃」动作，否则状态机切走了、旧报文还在路上。也再次印证：注释承诺的语义（总位移不丢）要在两个分支上都成立才算数。 |

## 58. 2.8.0：键盘钩子安装超时后，状态显示 FAULT、键盘却还在被吞（热键线程抢状态）（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 高负载下偶发「接管点不动、PC 键盘也没反应」；重启才好。日志显示钩子安装超时/FAULT，但按键确实被拦下了。 |
| 触发条件 | 钩子安装线程启动慢（安装超时先行返回），或热键 stop 的 join 超时。 |
| 相关文件 | `padlend-core/src/win/keyboard_hook.rs`、`padlend-core/src/win/hotkeys.rs`、`padlend-core/src/win/join.rs` |
| 根因 | ① 热键注册表是进程级共享：stop 的 join 超时后，旧线程后来仍会 `mem::take` 走 `registered`，新线程看到的是空表；`thread_id` 从不清零。② 钩子 install 超时分支既不 take 也不 join，线程过一会儿照样 `SetWindowsHookEx` 成功 —— 状态已判 FAULT，钩子却在吞键；`health` 又只看状态不看线程。 |
| 修法 | 热键改成「每线程一份代际」：清理只注销自己的 id、只清自己的 `thread_id`，start 遇残留返回 `PreviousThreadAlive`；install 超时分支置停止标志 + `WM_QUIT` + 有界 join，线程在 `set_hook` 前检查停止标志，`health` 残留则拒绝再 install；`ThreadCleanup` 退出时用 compare_exchange 清自己的 `thread_id`；三处 `join_with_timeout` 收敛成 `win/join.rs` 一份。 |
| 如何验证 / 回归 | `win::` 127 passed / 8 ignored（新增 stop 后不误清新线程、超时后不再 install、看门狗重装失败退出等用例）。 |
| 版本 | 2.8.0（未发布） |
| 教训 | **「超时」必须伴随对后台线程的处置**：只把结果标成失败，线程还在跑，就等于让状态和现实分叉。共享静态状态在跨线程重启时最容易出这种事 —— 代际/所有权比加锁更能说明「这条状态属于谁」。 |

## 59. 2.8.0：退出被外壳 8 秒强杀，遮罩没释放、上一次的 exit.clean 还在（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 退出 PadLend 后光标偶尔被锁在屏幕边缘、平板指针速度没恢复；下次启动遮罩残留、幽灵 UHID 也没被清。 |
| 触发条件 | 机器上 adb 慢/平板掉线：引擎清理要走 5 秒会话超时 + 每台设备 3 秒 `adb disconnect`，超过外壳 8 秒等待。 |
| 相关文件 | `padlend-core/src/service/engine.rs`（shutdown、exit.clean marker）、`src-tauri/src/bridge.rs`（关停等待与 `taskkill`） |
| 根因 | 清理顺序把「本机资源」（遮罩释放、ClipCursor 解锁）排在「慢网络清理」之后，8 秒到点外壳 `taskkill /T /F`，遮罩与光标就留在半清理状态；`exit.clean` marker 也在最后才写/删，被强杀时上一轮的 marker 仍在，下次启动据此跳过孤儿清理。另外三个退出入口各自发一次 `app.shutdown`，`quit_app` 还同步阻塞主线程。 |
| 修法 | 先释放遮罩、解锁光标，再做有超时的 adb 清理；marker 在清理开始时删除、全部成功才写；外壳关停只发一次、无条件关 stdin（EOF 兜底）、主线程最多等 1.5 秒、后台最多 60 秒再 `taskkill /T /F`；`service_shutdown`/`quit_app`/托盘退出/关窗统一走 `shutdown_bridge`，等待移到后台线程。 |
| 如何验证 / 回归 | 新增 mark-order 与「全部成功才写 marker」用例；外壳 12 例全绿；残余风险：外壳先退出时看门狗随进程消失，靠引擎 stdin EOF 收尾 + 下次启动的孤儿清理兜底。 |
| 版本 | 2.8.0（未发布） |
| 教训 | **清理要按「本机可控 → 对外有超时」排序**：把可能卡 3 秒的网络调用放在释放光标之前，等于把用户最在意的副作用押在别人身上。还有一个常见的误判：审计里「上一轮 marker 仍在」这条其实不成立（启动即删），真正的窟窿是顺序 —— 回读代码比相信结论更重要。 |

## 60. 2.8.1：穿屏后头半秒，用户自己的位移仍被平板当成甩动放大（入口限速）（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.7.0 的沿边锚定、2.7.1 的纠偏收手之后，入口不再扫动也不再回拽，但**穿进平板后的头几百毫秒**指针仍然偏快：手快时冲过目标点一段，慢速压线几乎正常。 |
| 触发条件 | 从 Windows 穿入平板后 0.5s 内继续快速移动；与 PITFALLS 41/49/51 同一段「加热」——入口 warp 报文先把平板的速度估计顶到饱和（PointerVelocityControl 把有效比例锁在 warp_ratio≈6.2、慢速线性 3.06），紧随其后的用户位移继续吃这 1.5–2 倍放大。 |
| 相关文件 | padlend-core/src/logic/router.rs（`EntrySpeedLimit` 1288、`limit_entry_speed` 3744、`enter_captured` 3474 启动、`handle_captured` 3800 前后的 `estimator.feed` 与 overflow）；padlend-core/src/constants.rs（`ENTRY_SPEED_WINDOW_S` 579、`ENTRY_SPEED_MAX_PX_S` 588、`ENTRY_SPEED_BURST_PX` 594） |
| 根因 | 入口 burst 在 `enter_captured` 里一次性入队（已经受控），但它**之后的用户位移没有任何速率上限**：Windows 一帧可以送来一个很大的 delta，平板又正处在饱和估速状态，于是「用户以为自己推了 60px」在平板上走成 120px。首连时 px/count 比例也还没学到（外销场景默认值可能差一倍），同一段计数在平板上走得更远。 |
| 修法 | 入口后 0.5s 内给用户位移加令牌桶：稳态 1600 逻辑 px/s、起手一次性 48px（窗口内总量上限 800px），超出部分**按比例缩小并直接丢弃**，不排队补发 —— 2.6.7 的「延迟发送」真机比不做更差（PITFALLS 37/50），补发在窗口结束时只会变成一次瞬移。入口 burst 在限速器启动前已入队，不受影响；出口 overflow 用**限速后**的位移计算，避免「被削掉的位移却算成了推出去」。窗口过期自动关掉（惰性清理），不新增显式状态机。 |
| 如何验证 / 回归 | cargo test（padlend-core）：696 passed / 10 ignored。新增 `entry_speed_limit_caps_the_first_sweep_after_crossing`（窗口内一次 60 计数只放 48，下一次 0）、`entry_speed_limit_expires_after_the_window`（+0.51s 后原样放行 60）、`entry_speed_limit_keeps_normal_movement_intact`（8ms/5 计数的正常节奏走满 100）。出口与按键类用例照旧用瞬时大位移驱动，加 `Rig::skip_entry_speed_window()` 把窗口走完再动。真机回归待做：穿屏后立刻快甩，看是否还冲过头；`PADLEND_ROUTER_DEBUG=1` 看 `cap.speed cut ... ratio=` 与 `cap.speed off after=`。 |
| 版本 | 2.8.1（未发布） |
| 教训 | **入口 warp 的"加热"不只影响 warp 自己**：它把平板的速度估计顶到饱和，紧随其后的用户位移继续吃这个估计。所以修入口手感不能只管拼 warp 报文，还要管窗口期内用户自己那一段。**在输入路径上，丢弃优于补发**：排队补发会在窗口结束时变成一次瞬移，用户对「卡一下再瞬移」的容忍度低于对「稍慢」。 |

## 61. 2.8.3/2.8.4：入口限速窗口硬截止，结束那一帧指针速度突然翻倍（2026-12-09）

| 项 | 内容 |
| --- | --- |
| 现象 | 2.8.1 的限速让穿入平板后不再冲过头，但**窗口结束那一刻**能感觉到指针「突然变快」：正以较快速度甩动时，相邻两帧之间速度从 1600 px/s 跳到实际手速（2000+ px/s）。 |
| 触发条件 | 穿屏后持续快速移动、并跨过 0.5s 窗口边界；慢速移动（<1600 px/s）本来就不受限制，感知不到。 |
| 相关文件 | padlend-core/src/logic/router.rs（`EntrySpeedLimit` 1302、`release_progress` 1325、`limit_entry_speed` 3774、`enter_captured` 3501 启动、`handle_captured` 3856 调用）；padlend-core/src/constants.rs（`ENTRY_SPEED_WINDOW_S` 580、`ENTRY_SPEED_RELEASE_S` 592、`ENTRY_SPEED_MAX_PX_S` 602、`ENTRY_SPEED_BURST_PX` 608） |
| 根因 | 窗口判定是二值：`elapsed >= 0.5` 就把 `entry_speed` 置 None、原样放行。限速期间被削掉的位移虽然丢弃了，但**放行比例**从 r（快速甩动时约 0.5–0.8）一步跳到 1，用户感知到的速度就是一帧内翻倍。 |
| 修法 | 硬窗口缩到 0.3s（实测加热回落约 100ms，仍有 3 倍余量），其后接 smoothstep 回落（2.8.3 起 0.2s，2.8.4 延长到 0.5s）：`ratio = r + (1 - r) * s`，s 由 0 平滑到 1、两端导数为 0。令牌桶（1600 px/s、48px 起手）、丢弃策略、出口 overflow / 学比例 / 校准的统计口径都不变；总限制时长 0.3 + 0.5 = 0.8s。 |
| 如何验证 / 回归 | cargo test（padlend-core）：702 passed / 10 ignored。新增 `entry_speed_limit_releases_smoothly_after_the_hard_window`（同一 120 计数，每 1/4 回落时长采样：硬窗口 48 → 1/4 处约 60 → 中点约 85 → 3/4 处约 110 → 窗口结束后 120，单调且结束处无台阶）；原 `entry_speed_limit_expires_after_the_window` 改名并改判总窗口。真机待回归：穿屏后快速甩动跨过 0.3s/0.8s 边界，看速度是否连续；`PADLEND_ROUTER_DEBUG=1` 看 `cap.speed cut ... hard= soft=` 与 `cap.speed off after=`。 |
| 版本 | 2.8.4（未发布） |
| 教训 | **速率限制要软着陆**：输入路径上的「到点解除」本身就是一次速度阶跃，用户对阶跃的敏感度往往高于对限制值本身的敏感度；smoothstep 的零导数端点正好用来藏住「开始放开」与「完全放开」两个拐点。 |
