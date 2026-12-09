# PadLend 2.7.1 前端只读审计报告（src/）

- 审计对象：C:\Code\PadLend（Tauri 2 + React 19），前端 `src/` 全部 .ts/.tsx（约 7900 行）
- 对照后端：`padlend-core/src/{config.rs,constants.rs,methods.rs,rpc.rs,service/{api.rs,engine.rs,serializers.rs,diagnostics.rs},logic/router.rs}` 与外壳 `src-tauri/src/{lib.rs,bridge.rs,commands.rs}`
- 方式：只读阅读 + `npx tsc --noEmit`（exit 0，无输出）+ `npx vitest run`（16 文件 / 95 用例全过）+ 与 Rust 侧逐字段核对。仓库文件未做任何修改。
- 结论：**未发现 RPC 方法名 / 事件名 / 字段名的契约漂移**（桥接层把引擎事件的 `.` 统一换成 `:`，见 `src-tauri/src/bridge.rs:210-212`，前端订阅 `diagnostics:progress` 正确）。问题集中在**启动时序竞态、设置页草稿与外部配置的覆盖、状态位复用、文案与实现不符、死设置**。
- 分级：高危 4 项 / 中危 12 项 / 低危 14 项。

---

## 一、高危

### H1 启动副作用可能被整段跳过，且「关闭窗口进托盘」会失效（bootstrap 与 ready 事件竞态）

- `src/lib/actions.ts:47-77`
  `if (store().hydrated) return;`
  `const data = await backend.call<Bootstrap>(RPC.bootstrap);`
  `store().hydrate(data); … const paths = await backend.call<SystemPaths>(RPC.systemPaths) …;`
  `await backend.setCloseToTray(data.config.ui.close_to_tray).catch(() => undefined);`
  `await syncTray(); … if (data.firstRun) store().openDialog('wizard'); void refreshDevices(); void locateDevices();`
- `src/store/events.ts:50-56`
  `backend.on('ready', (payload) => { const data = payload as Bootstrap; if (!s().hydrated) { s().hydrate(data); actions.applyTheme(data.theme); } });`
- 外壳时序：`src-tauri/src/lib.rs:63-73` 在 `setup` 里就 `bridge::Bridge::start(..)`；`bridge.rs:86-118` 只是起进程 + 起读线程，**不等待 ready**，读到 ready 行立刻 emit。而引擎进程一启动就写 ready（`rpc.rs`），早于任何 RPC。

**影响（真实缺陷）**：两条路径互斥且能力不等。若 ready 在 WebView 订阅之后才到（引擎冷启动、杀毒扫描、配置迁移时完全可能），ready 先 hydrate，随后 `bootstrap()` 在 `actions.ts:50` 直接 return，于是**以下全部不执行**：

1. `setCloseToTray(...)` 不执行 → 外壳 AtomicBool 保持初始 false（`lib.rs:74` `app.manage(Arc::new(AtomicBool::new(false)))`）→ 点窗口 X 走 `lib.rs:101-104` 的 else 分支，**直接 shutdown 引擎并退出进程**，与设置页/向导演示的「关闭窗口时最小化到托盘」相反。
2. `system.paths` 不执行 → store.paths 停在默认值（`appStore.ts:143` `configPath: ''`），设置页 `SettingsPage.tsx:197` 与关于页 `AboutPage.tsx:109` 显示回退字符串 `%APPDATA%\PadLend\config.yaml`；`openPath('config'|'logs')` 在 `actions.ts:351` 因 target 为空只弹「路径：（演示模式）」。
3. 不触发 refreshDevices()/locateDevices()；firstRun 的首启向导不再弹出（`actions.ts:70`）。
4. applyTheme 由 ready 路径补上，但 syncTray() 不执行 → 托盘标题/状态停在初始。

**建议**：bootstrap 不应以 hydrated 作为整体跳过条件；把 ready 只当「数据快照」，副作用（paths / close_to_tray / tray / 首启向导 / 扫描）固定只由 bootstrap 执行，或用 single-flight 合并两次入口。

### H2 设置页在有未保存修改时会静默丢弃引擎推来的 config，保存时又把旧值写回去

- `src/features/settings/SettingsPage.tsx:121-130`
  `const [draft, setDraft] = useState<Config>(config); const lastExternal = useRef(config);`
  `useEffect(() => { if (config !== lastExternal.current) { lastExternal.current = config; if (!dirty) setDraft(config); } }, [config, dirty]);`
- 提交范围：`src/lib/configSchema.ts:294-303`
  `return { device: config.device, placement: config.placement, motion: …, keyboard: …, hotkeys: …, ui: …, misc: … };`

**影响**：config 事件由多处触发（`api.rs:211` config.save、`api.rs:655` devices.remove、`api.rs:744/815` layout.save/remove、`engine.rs:1793` 设备列表变化附带 config）。用户只要在设置页改了任意一项（dirty=true），此后引擎推来的新 config 被**丢弃**，且 lastExternal 已前移——即使之后把值改回原样让 dirty 变 false，也不会再同步。

后果是**旧草稿覆盖引擎刚写入的值**，最危险的是 device 段：settingsPatch 会整段提交 device，若期间用户「从列表移除」了设备（引擎在 `api.rs:646-651` 清空 `config.device.serial`），点「保存设置」会把**已被移除设备的 serial 写回配置**，下次启动 auto_connect 去连一台已忘记的设备。ui.theme（顶部按钮 toggleTheme 保存）同样会被旧草稿回滚。

**同时**：页面没有任何「放弃修改 / 还原」入口（`SettingsPage.tsx:163-166` 只有保存按钮），用户无法主动丢弃草稿。

### H3 busy.connect 被连接、断开、取消三种操作复用，「取消连接」按钮出现在错误时机

- `src/lib/actions.ts:115` `store().setBusy('connect', true);`（连接）
- `src/lib/actions.ts:151` `store().setBusy('connect', true);`（断开，disconnectDevice）
- `src/features/devices/DevicesPage.tsx:87-101`
  `{busyConnect ? (<Button variant="danger" … onClick={() => void cancelConnect()}>取消连接</Button>) : (<Button … onClick={() => void connectDevice(selected)} disabled={!selected}>连接此设备</Button>)}`
- 同键还用于状态徽章：`DevicesPage.tsx:63` / `Shell.tsx:62,67` 的 `presentState(state, facts, Boolean(busy))`。

**影响**：点「断开连接」（`DevicesPage.tsx:160`）期间 busy.connect=true，连接区按钮变成「取消连接」，用户点它会去 devices.cancel——一个与当前动作无关的 RPC（引擎侧是无害空操作，见 mock 注释 `mock.ts:392-394`），但语义完全错误；状态胶囊同时显示「连接中」而不是「断开中」。取消连接本身又不复位该键（`actions.ts:139-148` 有意如此），一旦引擎侧 devices.connect 长时间不返回，按钮会一直卡在「取消连接」。

**建议**：拆 busy.connect / busy.disconnect / busy.cancel，或引入 busyAction: 'connect' | 'disconnect' | null。

### H4 布局页静默失败 + 丢弃 layout.desktop 返回的权威 placement，导致可保存「过期摆位」

- `src/features/layout/LayoutPage.tsx:21-28`
  `void backend.call<Desktop>(RPC.layoutDesktop).then((data) => { if (alive) setDesktop(data); }).catch(() => undefined);`
- 引擎实际返回三个字段：`padlend-core/src/service/api.rs:662-671`
  `let mut value = S::desktop_dict(&monitors, &segments, &bounds); value["placement"] = S::placement_dict(engine.placement().as_ref()); value["tablet"] = S::facts_dict(engine.facts().as_ref());`
- 兜底数据：`src/store/appStore.ts:22-26` `const EMPTY_DESKTOP: Desktop = { monitors: [], segments: [], boundingBox: { …1920×1080 } };`

**影响**：

1. `.catch(() => undefined)` 把 layout.desktop 的失败彻底吞掉，画布继续用 EMPTY_DESKTOP 或上一次的桌面渲染——用户看不到任何错误，还以为看到的是当前显示器布局。
2. 返回里的 placement（引擎权威值，layout_desktop 内部先 refresh_desktop()）被丢弃，store 里可能仍是旋转/换屏前的旧摆位；用户此时拖动平板再保存，layout.save 会用这份过期摆位（`api.rs:692-694` 只在显示器不存在时拒绝），而 DesktopCanvas 的吸附目标来自**新**的 desktop.segments。

**建议**：把返回类型写成 Desktop & { placement?: Placement | null; tablet?: DeviceFacts | null }，setPlacement(data.placement, false) 并给出失败横幅。

---

## 二、中危

### M1 诊断包文案与引擎实现不符（承诺附带 512 KB 日志）

- `src/features/dialogs/DiagnosticsDialog.tsx`（副标题）：`导出的 zip 会附带最近 512 KB 日志，并自动隐藏序列号、IP/MAC、用户名与用户目录路径`
- 引擎：`padlend-core/src/service/diagnostics.rs:5-6` `包内只有 README.txt 与 diagnostics.txt，不含 Python 版的 logs/ 与 meta.json（README 里已写明）`；`:315-325` 只写入 `("README.txt", …)` 与 `("diagnostics.txt", …)`。

**影响**：用户按提示以为 zip 里有日志可用于排障，实际没有；引擎自己 README 与 UI 文案直接矛盾。脱敏（序列号/MAC/IPv4/用户名）那半句是真的（`diagnostics.rs:248-259,443-450`）。

### M2 单击/双击平板都会把未改动的 placement 提交并置 dirty

- `src/features/layout/DesktopCanvas.tsx:295-304`
  `panRef.current = null; const drag = dragRef.current; dragRef.current = null; setDragging(false); if (drag) onPlacementChange(drag.placement);`
- 提交端：`LayoutPage.tsx:30-32` `setPlacement(next, next !== null)` → `appStore.ts:172` `layoutDirty: placement ? dirty : false`
- 双击旋转：`DesktopCanvas.tsx:404-408`（`tabletSizeRef.current = { width: size.height, height: size.width }`）
- Shift 换角：`DesktopCanvas.tsx:259-267`

**影响**：在平板上按下就抬（哪怕 0 像素位移）、双击切横竖、按 Shift 换优先边，都会走 onPlacementChange，于是「有未保存的布局改动」徽章（`LayoutPage.tsx:51`）**假阳性**；用户点一下平板就以为有改动，随后按「保存布局」把 store 里那份未更新的摆位写进配置。应在 computeSnap 产生的新对象与 drag.placement 有差异时才提交。

### M3 Space / Shift 键状态没有失焦复位，画布可能永久停在「平移模式」

- `src/features/layout/DesktopCanvas.tsx:154-163`
  `const onKeyDown = (e: KeyboardEvent) => { if (e.key === ' ') spaceRef.current = true; if (e.key === 'Shift') shiftRef.current = true; if (e.ctrlKey && e.key === '0') { e.preventDefault(); fitRef.current(); } };`
  `const onKeyUp = (e: KeyboardEvent) => { if (e.key === ' ') spaceRef.current = false; if (e.key === 'Shift') shiftRef.current = false; };`
- 使用点：`DesktopCanvas.tsx:283` `if (spaceRef.current || !onTablet || !placement) { … 平移 … }`

**影响**：按住 Space 时 Alt+Tab 切走，keyup 丢失 → 回到布局页后**任何**拖动都在平移视野、拖不动平板，只能再按一次 Space 恢复。keydown 里也没有 preventDefault，焦点在「自定义缩放」输入框（`DesktopCanvas.tsx:449-460`）时空格既被输入进输入框、又置位平移标记。布局页横幅（`LayoutPage.tsx:70`「按住 Space 平移」）说的就是这个交互，但实现没有 blur 兜底。

### M4 keyboard.layout 是死设置：UI 承诺「影响 HID 映射」，引擎只在日志里打印

- UI 承诺：`src/lib/configSchema.ts:130-133`
  `{ id: 'layout', section: 'keyboard', key: 'layout', label: '布局', kind: 'select', options: LAYOUT_OPTIONS, hint: '平板上当前输入法的键盘布局，影响按键到 HID 码的映射。' }`
- 引擎唯一使用点：`padlend-core/src/logic/router.rs:5624-5629`
  `if suppress && !inner.suppress_logged { inner.suppress_logged = true; eprintln!("[router] kbd.suppress.on layout={}", keyboard.layout); }`
- 全仓 keyboard.layout 其它出现位置只有 config.rs 的默认值/校验/修复（874-876、1020-1022）与测试。

**影响**：用户在 us/uk/de/fr/es/ru/ja 之间切换不会有任何行为差异（VK→HID 扫描码映射与布局无关，engine 侧也没有对应分支）。这是「死设置 + 文案撒谎」的组合，应删除该项或实现真实映射。

### M5 「从列表移除」没有二次确认，禁用条件恒为 false，可一键断流并清空当前设备

- `src/features/devices/DevicesPage.tsx:102-110`
  `disabled={!chosen || (!chosen.remembered && !chosen.id)}`，注释自称「在线且已被记住的设备拿到的行是 scan 结果（remembered=false），但它带着注册表 id」。
- 引擎会真的断流：`padlend-core/src/service/api.rs:599-605`
  `if was_active { if let Some(router) = engine.router() { router.disconnect_device(); } … emit_log("DEVICE", "已断开在线设备 {serial}") }`
  并在 `api.rs:646-651` 把 config.device.serial 改成剩余设备里的第一台或空串。

**影响**：device_entry_dict 的 id 与 serial 同源（serializers.rs），所以任何选中项都满足 Boolean(chosen.id) → 按钮永远可点；误点一次就断开正在接管的平板并清空「上次连接的设备」，只有一条 toast，没有确认也没有撤销。

### M6 服务断开后界面仍显示「接管中」，没有任何降级

- `src/store/events.ts:96-98`
  `backend.on('service:disconnected', () => { s().pushToast('业务服务已断开，请重启应用', 'err'); });`
- 外壳触发点：`src-tauri/src/bridge.rs:120-124`（子进程退出后把 pending 全部 reject 并 emit service:disconnected）。

**影响**：只弹一个 3.8 秒 toast（`components/ui.tsx` Toast 自计 3800ms），state/facts/metrics 都不清 → 顶栏仍显示「接管中/已连接」，底栏照旧提示「从屏幕右侧边缘滑入平板」，用户继续操作毫无反应。此后所有 RPC 都返回「业务服务已退出」，也只能靠 toast 得知。建议置 state=''、facts=null，并挂持久横幅 + 「重启引擎」入口。

### M7 平板→PC 复制的内容会被回灌回平板一次（剪贴板回环）

- `src/lib/actions.ts:26-31`
  `export async function noteTabletClipboard(text: string): Promise<void> { if (!text || !store().config.misc.clipboard_sync) return; tabletClipboardSuppressUntil = Date.now() + 1000; await backend.clipboardWrite(text) … }`
- `src/lib/actions.ts:34-42`
  `const text = await backend.clipboardRead()…; if (!text || text === lastPcClipboard) return false; lastPcClipboard = text; await backend.call(RPC.engineInjectClipboard, { text })`

**影响**：noteTabletClipboard 没有把写入 PC 剪贴板的文本记进 lastPcClipboard，1 秒抑制窗过后下一轮 tick 会认为「PC 剪贴板变了」，把**刚从平板同步过来的文本再注入回平板**（多一次 RPC + 覆盖平板剪贴板 + 可能触发平板复制工具栏）。一行 lastPcClipboard = text; 即可消除。

### M8 mock 与真实 Backend 的行为差异（演示模式下功能不可用/行为失真）

| 位置 | mock 行为 | 真实引擎 | 影响 |
|---|---|---|---|
| `src/api/mock.ts:275-287` + pointer.calibrate_state | active: this.calib.active，除 calibrate_end 外永不为 false；engine.toggle 也不清 | 交还控制权后 active=false（`api.rs:465-473`） | 演示模式校准**永远无法完成**，`PointerCalibration.tsx:46-61` 只能一直轮询，用户只能点「取消」（cancel 后立刻 onClose，永远看不到 done 结果页） |
| `src/api/mock.ts:255-267` startTimers() | 每次 on() 都调用（有 if (this.timer) return 守卫），但**没有 stopTimers** | — | HMR / 单测里 setInterval 泄漏，2s 持续 emit metrics |
| `src/api/mock.ts:411-418` devices.remove | 只从数组里删，不 emit config、不清 config.device.serial | `api.rs:646-655` 会改并广播 config | 演示模式下「移除当前设备」后设备页仍把已删除序列号当当前设备 |
| `src/api/mock.ts:369-384` devices.connect | 返回 {ok:false,message}，无 cancelled；不刷新 devices 列表 | {ok:false,cancelled:true,message} | 前端不读 cancelled，暂无功能差；取消时 cancelConnect 与 connectDevice 各弹一遍「连接已取消」 |
| `src/api/mock.ts` diagnostics.run | summary/errors 恒 []，text 写死 | 真实采集（diagnostics.rs） | 诊断弹窗在演示模式下永远「无问题」 |
| `src/api/mock.ts:30-40` defaultConfig() | known: ['192.168.1.23:5555']、macs 为**演示数据** | Rust 默认均为空 | 见 L5：这份 config 被当作 store 初始 state |
| `src/api/mock.ts` 事件面 | 注释自认不发 ready / clipboard / orientation / diagnostics:progress | 引擎全发 | 演示模式覆盖不到这些事件路径 |

### M9 validateConfig 与 Config::validate 不同步（两处缺失）

- `src/lib/configSchema.ts:256-291` 校验了 server_port、placement、hid_clamp、report_hz、gain、arm_px、arm_window_ms、exit_overflow_px、px_per_count、edge_band_px、debounce_ms、boundary_inset_px、keyboard.layout、passthrough_keys、9 个热键 —— 但**没有**：
  - motion.entry_margin_px >= 0（Rust `config.rs:870-872` 有这条，默认 2）
  - layouts 内每台设备每个方向的 placement（Rust `config.rs:828-833`）
- 另：`configSchema.ts:286` `if (!Array.isArray(keyboard.passthrough_keys)) problems.push('keyboard.passthrough_keys 必须是列表');` —— Rust 侧注释（`config.rs:877-878`）明确称这是**不可达分支**，前端保留了它。

**影响**：前端「保存设置」前校验通过、后端拒绝时用户看到引擎中文错误（尚可接受）；反过来 entry_margin_px 越界只能靠后端兜底修复并在 configIssues 里报「已自动修复」。两套规则的真源应是后端，前端副本迟早再次漂移。

### M10 事件日志 / 提示重复（同一件事两行、两条）

- 旋转：`src/store/events.ts:85-91` 自己 appendLogs(makeLog('ORIENT', '平板旋转为…'))，而引擎 on_orientation 也会 emit_log("ORIENT", "屏幕方向：WxH（orientation=…）") → 每次旋转两行。
- 连接：`src/lib/actions.ts:116` appendLogs(makeLog('DEVICE', '连接请求：' + serial))，引擎 `api.rs:305` emit_log("DEVICE", "连接请求：{serial}") 同文案 → 两行。
- 主题保存失败：`actions.ts:275-280` 回滚后再 pushToast('主题未保存，已恢复原主题','warn')，而 saveConfig 内部（`actions.ts:262-266`）已 push 一条 err toast → 两条。
- 连接失败：`actions.ts:119-121` 同时 setDeviceError(result.message) 与 pushToast(result.message,'err') → 错误条 + toast 同一句。

### M11 loadRecentLogs 不去重，反复点「重新载入」会成倍追加

- `src/lib/actions.ts:420-427` `const result = await backend.call<{logs: LogEntry[]}>(RPC.logsRecent, { limit: 200 }); store().appendLogs(result.logs);`
- 引擎返回环形缓冲最近 200 条（`api.rs:1018-1022`），与前端已收到的内容高度重叠；appendLogs（`appStore.ts:193-199`）只按 MAX_LOGS=2000 截断。
- 按钮：`src/features/logs/LogsPage.tsx:79`。

**影响**：点 5 次就有 1000 行历史日志重复，把真实新日志挤出 2000 行窗口，日志页看起来「卡住不动」。

### M12 文案与实现不符的其余几处

1. `src/features/settings/SettingsPage.tsx:197` `校验失败时会保留原文件并标红` —— 界面只有一条 Banner tone="err"（`:170`），没有字段级「标红」；这行还把 `%APPDATA%\PadLend\config.yaml` 当回退，H1 触发时就是错误路径。
2. `src/features/dialogs/SetupWizard.tsx:116` 标签「连接后自动进入托盘」与同行 Toggle label「关闭窗口时最小化到托盘」（:117）、hint「关闭窗口不退出」互相矛盾，真实行为是**关闭窗口**触发（`lib.rs:91-105`），与「连接后」无关。
3. `src/features/dialogs/SetupWizard.tsx:120` 硬编码「热键：Ctrl+Alt+S … Ctrl+Alt+Q」，忽略用户已自定义的 config.hotkeys；同仓库 `PointerCalibration.tsx:119` 正确用了 toggleKey || 'Ctrl+Alt+S'。
4. `src/lib/actions.ts:332` pushToast('诊断包已导出到桌面') —— 引擎默认目录优先 Downloads，其次 Desktop（`diagnostics.rs:424-436`）；result.path 已在同一行写进 status（:331），toast 应改用文件名。
5. `src/features/logs/LogsPage.tsx:27-29` 指标面板提示「键名与 core.metrics.snapshot() 一致」——core.metrics 是 Python 时代命名，现在没有这个模块，属历史残留。
6. `src/lib/format.ts:82` `'在设备页连接平板 · 命令行仅用于开发验证'` —— 仓库已无 Python CLI（`bridge.rs:238-240` 注释「1.7.0 起只剩 Rust 引擎」），底栏这句指向不存在的东西。

---

## 三、低危

### L1 store 里只写不读的字段与动作
- `src/store/appStore.ts:54,124,156,169` 的 connected 只在 hydrate/setFacts 里写（`setFacts: (facts) => set({ facts, connected: facts !== null })`），全仓无组件读它（仅 tests 读）。它同时是第二份「是否连接」真源（第一份是 facts）。
- `src/store/appStore.ts:84,173` setLayoutDirty 无调用者（脏标记只经 setPlacement(..,dirty) 设置）。

### L2 未被前端使用的引擎能力（死接口面）
`src/api/client.ts:141-168` 的 RPC 表缺 config.get、engine.state、engine.metrics（`padlend-core/src/methods.rs:14-43` 三者均已实现）。前端全程靠事件推送本身没错，但「读一次当前状态」不可用，M6 的断线恢复也就没有可用手段。

### L3 无 UI 的配置项（11 项），其中 6 项前端仍在替它们报错
- 无控件：device.prefer_usb / device.server_port / device.known / device.macs、misc.restore_pointer_speed、motion.entry_margin_px / hid_clamp / debounce_ms / arm_window_ms / edge_band_px / boundary_inset_px。
- 仍在 validateConfig 里校验：server_port（:259）、hid_clamp（:270）、arm_window_ms（:276）、edge_band_px（:282）、debounce_ms（:283）、boundary_inset_px（:284）。
**影响**：用户被报「motion.hid_clamp 必须在 1..127」，界面上却没有这一项的输入框（只能手改 yaml），错误无从修复。

### L4 无引用的导出
`src/lib/hotkeys.ts:15` `export const MODIFIERS`（文件内 :119 使用，导出名对外无引用）。

### L5 mock 代码与演示数据进入生产包
- `src/api/client.ts:138` `export const backend: Backend = isTauri ? new TauriBackend() : new MockBackend();` —— 三元表达式无法摇树，MockBackend（575 行 + DESKTOP 双屏数据 + FACTS）都会打进生产 bundle。
- 更实际的影响：`src/store/appStore.ts:4` `import { defaultConfig } from '../api/mock';` 并用它做 **store 初始 state**，而 defaultConfig() 里带演示 known: ['192.168.1.23:5555'] 与演示 macs（`mock.ts:30-40`），与 Rust 默认的空数组/空表不同。hydrate 之前（或 H1 触发的失败路径下）设置页/关于页可能显示这台不存在的演示设备。

### L6 常驻轮询的开销与语义
- `src/App.tsx:58` `const timer = window.setInterval(() => void tickClipboardSync(), 500);` —— 即使不接管、窗口在托盘里也每 500ms 调一次（tickClipboardSync 首行就 getState() 并检查 state !== 'captured'）。开销很小，属可接受，但注释应补一句「只在 captured 时才真正读剪贴板」。
- `src/features/shell/Shell.tsx:148-151` 每次点侧栏「设备」都会 refreshDevices()：真实引擎 devices.scan 会跑 adb（秒级），连点导航会叠加扫描（busy('scan') 只有 loading，无去抖）。

### L7 依赖数组不稳定 / 缺项（已核实无害或影响很小）
- `src/features/settings/HotkeyRecorder.tsx:34-81` 依赖 [recording, onChange]，而 onChange 在 SettingsPage 里每次渲染都是新函数 → 每改一个字符就重新绑定 keydown 捕获监听（功能正确，无谓开销）。
- `src/components/ui.tsx` Slider（138-188）/ NumberField（205-243）的 effect 依赖含每次渲染新建的 text/format 闭包 → 每渲染重跑一次同步 effect（内部 setDraft 幂等，无害）。
- `src/features/logs/LogsPage.tsx:59-62` useEffect(…, [filtered.length])：过滤词变化但命中条数不变时不回滚到底部。
- `src/features/dialogs/SetupWizard.tsx:50-52` 用 `// eslint-disable-line react-hooks/exhaustive-deps` 省掉 runCheck/states；effect 只在 step 变化时跑一次，行为可接受，但 states[step] === 'idle' 读的是旧闭包（快速上一步/下一步可能重复检测或不检测）。

### L8 向导与对话框的交互缺口
- `src/features/dialogs/SetupWizard.tsx:54-59` `const finish = async () => { setBusy(true); await wizardFinish(autoConnect, closeToTray); setBusy(false); close(); };` —— 无条件 close()；`actions.ts:402-411` 里 wizardFinish 已「成功才 openDialog(null)」，职责重复。保存失败时向导照样关闭，用户只看到一条 err toast。
- 同文件「下一步」按钮没有 disabled={busy || states[step]==='running'}，检测中可直接跳到「完成」页保存。
- `src/features/devices/AddDeviceDialog.tsx:56` `invalid={Boolean(error) && !code}`：只要出过一次错且配对码为空就标红（与「地址错误」无关），提示与真实原因可能不符。

### L9 presentState 的边界（已核实与注释一致，仅记录）
`src/lib/format.ts:28-32` `if (!facts && (state === 'idle' || state === 'fault')) return connecting ? 'connecting' : 'disconnected';` —— 与注释「未拿到设备事实前不把 FAULT 显示成故障」一致；state=''（Bootstrap 初始）落到 STATE_LABELS[state] ? state : 'disconnected'。无缺陷，但 busy.connect 混入（H3）让「连接中」也会在断开时出现。

### L10 退出路径的重复 shutdown
`src/lib/actions.ts:413-418` `await backend.shutdown(); if (isTauri) await backend.quitApp();`；`client.ts:119-122` 先 call('app.shutdown') 再 invoke('service_shutdown')；`commands.rs:121-123` 的 quit_app 又 bridge.shutdown() 一次。实现幂等（`bridge.rs:178` child.take()），但 service_shutdown 是**同步命令**，内部最多阻塞 8 秒（`bridge.rs:180-185` 的 80×100ms 轮询），期间 UI 卡住（退出场景可接受）。

### L11 layout.remove 的前端回退分支基本不可达
`src/lib/actions.ts:234` `const placement = result.placement !== undefined ? result.placement : await readPlacement();` —— 引擎 `api.rs:824-829` 一定返回 placement 字段（可能为 null），readPlacement()（:244-251）只在旧引擎/异常时触发；属防御性冗余。

### L12 DesktopCanvas 的 minor 细节
- preview()（:233-240）在 monitorForSegment 找不到显示器时直接 return，平板停在旧位置，而 dragRef.current.placement 已指向失效 segment——松手仍会提交（见 M2）。
- highlight()（:198-209）用 setAttribute('class', …) 全量重写 canvas-edge 的 class，与 React 渲染的 className（:392）并存，属「React 与手工 DOM 双写」。
- viewBox/getScreenCTM 组合依赖 preserveAspectRatio="xMidYMid meet"（:345），若改成 none，toScene 的坐标换算会静默错位。

### L13 自定义缩放没有越界提示
`src/features/layout/DesktopCanvas.tsx:318-325` `const percent = Number.parseFloat(customScale); if (Number.isFinite(percent)) setScale(percent / 100);` —— clampScale（`geometry.ts:60-64`）静默夹到 0.1..4.0，用户输入 500 得到 400%，没有任何提示。

### L14 日志虚拟滚动的两个小问题
- `src/features/logs/LogsPage.tsx:64-66` 假定行高恒为 ROW_HEIGHT=22，与 log-list 的 CSS 行高是隐式契约，样式改动会让可视区错位。
- `src/features/logs/LogsPage.tsx:108` key={entry.seq ?? 组合串}：logs.recent 条目由 stampLogs（`appStore.ts:109-111`）补 seq，若同秒同事件同文案，回退 key 会重复（React key 冲突警告），概率很低。

---

## 四、契约对照结果（逐项核对，未发现漂移）

### 4.1 RPC 方法（前端 `client.ts:141-168` ↔ 引擎 `methods.rs:14-43`）
全部一致：app.bootstrap、app.shutdown、config.save、devices.scan|locate|connect|disconnect|cancel|add|remove、layout.desktop|initial|save、engine.toggle|panic|reconnect|inject_clipboard、diagnostics.run|export|static、system.paths、wizard.check、logs.recent、pointer.calibrate_begin|state|end。引擎另有 config.get、engine.state、engine.metrics 未被前端使用（见 L2）。

### 4.2 参数与返回
- devices.connect {serial} → {ok, message, cancelled?}；前端只读 ok/message（`actions.ts:118`），忽略 cancelled 不影响正确性。
- devices.remove {serial} → {ok, config}；前端 forgetDevice 忽略 config，但引擎同时 emit config 事件（`api.rs:655`），store 能同步。
- layout.save {placement, identity?, orientation?, remove?} ↔ `api.rs:677-759,766-830`：字段名、remove:true 分支、返回 {config, placement} / {ok, removed, config, placement} 全部匹配；identity/orientation 为空时引擎自行回退（`api.rs:695-702,767-777`），前端传空串安全。
- pointer.calibrate_* ↔ `api.rs:443-453`：{active, captured, countsX, countsY, width, height, pxPerCount} 与 `src/lib/calibration.ts` 完全一致（pxPerCount = (px_per_count*1000).round()/1000）。
- diagnostics.run → {text, summary[], errors[], device:{serial,state}, collectedAt}；device.serial 恒为脱敏占位（`api.rs:905-908`），前端 `actions.ts:316` 已正确处理。
- system.paths 六键 configPath/logDir/noticesPath/version/license/appName ↔ SystemPaths；注意 logDir 是 %LOCALAPPDATA%\PadLend（`api.rs:157-166`），不是 config 目录下的 logs。
- 外壳命令：set_close_to_tray{enabled}、set_tray_state{captured,connected,device}、open_path{path}、open_url{url}、check_update、service_shutdown、quit_app 与 commands.rs 参数名逐字一致。

### 4.3 事件
- 引擎 state/metrics/facts/devices/placement/config/log/clipboard/orientation/diagnostics.progress + 外壳 ready/service:disconnected/tray:action/tray:minimized/app:present，经 normalize_event 把 . → : 后，与 `store/events.ts:48-105` 的 15 个订阅一一对应。
- placement 载荷含 {placement, dirty, reason}，前端只读前两者（`events.ts:72-75`），reason 未用（可用于区分 saved/removed/global/rotated，非缺陷）。
- app:present 由单实例回调发出（`lib.rs:34-44`），前端 `events.ts:104` 直接 setPage('devices') —— 双击快捷方式时会被强制拉回设备页（低）。

### 4.4 默认值（`src/api/mock.ts` defaultConfig() ↔ `config.rs` + constants.rs）
逐字段一致：server_port=1234、prefer_usb=true、auto_connect=false、placement{monitor:"",edge:"right",span_start:0,span_end:1600,offset:0.5,scale:1.0,corner_priority:"right"}、motion{gain:1.0,report_hz:125,hid_clamp:127,entry_margin_px:2,exit_overflow_px:120,debounce_ms:250,arm_px:10,arm_window_ms:80,edge_band_px:1,boundary_inset_px:0,px_per_count:2.0}、keyboard{forward:true,suppress_pc:true,layout:"us",passthrough_keys:["VK_LWIN","VK_RWIN"]}、热键 9 项 Ctrl+Alt+S/Q/B/H/R/N/P/PageUp/PageDown、ui{zh_CN,dark,true,true}、misc{clipboard_sync:true,keep_screen_on:false,restore_pointer_speed:-3,forward_audio:false}。
唯一差异：device.known/macs 带演示数据（见 M8/L5）。

### 4.5 几何常量
`lib/geometry.ts` 的 SCALE_MIN=0.1 / SCALE_MAX=4.0、roundHalfEven（注释称对应引擎 py_round_int）、resolveCorner 的方向优先 → priority → best 顺序，与 `logic/geometry.rs` 的 DesktopMap::resolve_corner 一致（本次核对范围内唯一与引擎算法 1:1 复刻的前端模块，未发现漂移）。

---

## 五、死代码 / 死设置清单

| 项 | 位置 | 说明 |
|---|---|---|
| connected store 字段 | `store/appStore.ts:54,124,156,169` | 只写不读，且是 facts 的第二真源 |
| setLayoutDirty | `store/appStore.ts:84,173` | 无调用者 |
| MODIFIERS 导出 | `lib/hotkeys.ts:15` | 仅文件内使用 |
| passthrough_keys 数组校验 | `lib/configSchema.ts:286` | Rust 注释称不可达分支 |
| keyboard.layout 选择项 | `lib/configSchema.ts:130-133` | 引擎只打日志（M4） |
| 11 个无 UI 的 config 字段 | 见 L3 | 其中 6 项仍在 validateConfig 中报错 |
| 三个未使用的 RPC | `api/client.ts:141-168` | config.get / engine.state / engine.metrics |
| MockBackend 全量 | `api/mock.ts` | 生产 bundle 内联 + 演示 config 作初始 state |
| readPlacement 回退 | `lib/actions.ts:244-251` | 引擎总返回 placement |
| placement.reason 字段 | `store/events.ts:72-75` | 前端未消费 |

---

## 六、已核查但**不构成**问题的点（避免误报）

1. setInterval 清理：`App.tsx:58-62`（clearInterval + detach）、`PointerCalibration.tsx:29-36`（`useEffect(() => stopPolling, [])`）、ui.tsx Toast 的一次性 timer、useDebouncedValue 的 clearTimeout 均正确。
2. PointerCalibration 的 Modal `onClose={cancel}`（:115），Escape/✕ 都会 calibrateEnd()，不存在「关掉对话框却把引擎留在校准态」的问题。
3. lib/version.ts 从 package.json 取版本，store.paths.version 默认同源。
4. deviceAddress.ts 的 IPv6/端口规范与文案不与引擎 normalize_address 冲突（debug 端口 5555 与 SERVER_PORT_RANGE 1234..1245 是两回事）。
5. updates.ts 的 parseVersion/compareVersions/pickInstaller 与 Rust updates.rs 的 tag 语义一致；checkUpdates 先走外壳（WinHTTP）再回退 fetch 的顺序正确（`actions.ts:363-383`）。
6. zustand 选择器基本只取标量/稳定引用；DesktopCanvas 用 ref + rAF 合帧、只在 pointerup 提交，性能设计正确（M2 是语义问题）。
7. logs.recent 的 {limit:200}、logs 上限 2000（MAX_LOGS）与 UI 文案「最多保留 2000 行」一致。
8. mock.defaultConfig 与 Rust 默认值逐字段一致（除演示 known/macs）。

---

## 七、修复优先级建议

1. **H1**：把启动副作用移出 hydrated 守卫；close_to_tray 必须在两条路径上都同步到外壳（否则「点 X 退出」是用户可感知的严重回归）。
2. **H2**：设置页改为「外部 config 到达时保留草稿但提示冲突」，或保存时只提交用户**改动过的字段**（按 section/key diff），并提供「放弃修改」。
3. **H3**：拆 busy 键。
4. **H4 + M2**：layout.desktop 返回类型补 placement/tablet 并写回；onPointerUp 只在 placement 真变化时提交。
5. **M6**：service:disconnected 必须降级界面状态，并提供重试。
6. **M4/L3**：删掉无效设置或补实现；不要让用户改不到的值参与前端校验。
