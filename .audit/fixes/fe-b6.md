# 前端 B6 + E 组修复报告（fe-b6 / task-5）

范围：`src/**`（含 `src/tests`）。Rust / `src-tauri` 只读核对，未改。未新增依赖、未改 package.json。
基线（第一批 fe-clean 交付）：`npm run build` 通过、`npx vitest run` 117 passed；本批不回归，最终 **140 passed**（117 + 23 新增）。

## B6-1 设置页丢弃引擎推来的 config；settingsPatch 整段写回已删除 serial；无「放弃修改」
- 核对结论：确认存在。①`lastExternal.current = config` 在 `!dirty` 分支之前执行，dirty 时整份 config 被丢弃且 lastExternal 已前移，之后同一对象不再触发 effect，改回原值也不同步；②`settingsPatch` 把 `device` 整段（含 serial/known/macs）放进 patch，而 `api.rs:646-651` 的 devices_remove 会把 serial 清空/换成剩余设备，保存草稿即写回过期 serial；③页面无放弃入口。Rust 侧确认 `serializers.rs:225-275 apply_config_patch` 逐字段合并，前端只发部分字段不会动 serial。
- 根因：草稿与引擎配置的合并策略只有「整份替换」，没有按字段所有权拆分；patch 的 device 段粒度过粗。
- 改动：
  - `src/lib/configSchema.ts:322-342` 新增 `SettingsPatch`（`device?: Partial<Config['device']>`），`settingsPatch` 只发 `device: { auto_connect }`，仍发 motion/keyboard/hotkeys/ui/misc，不再发 placement（设置页不编辑摆位）。
  - `src/lib/configSchema.ts:344-352` 新增 `rebaseDraft(draft, fresh)`：以引擎配置为底，只保留设置页拥有的字段与 `device.auto_connect`，其余（serial 等）跟随引擎。
  - `src/features/settings/SettingsPage.tsx:125-142` dirty 时改为 `rebaseDraft`；新增第二个 effect：`!dirty && draft !== config` 时把草稿对齐回 config（修复 lastExternal 前移导致的永不同步）。
  - `SettingsPage.tsx:155-160` 新增 `discard()`；`:184` dirty 时显示「放弃修改」按钮。
- 验证：`settingsPage.test.tsx` 4 例：无脏时引擎推送同步进草稿；编辑中推送保留用户字段且 serial 跟随引擎；保存 patch 只含 `device.auto_connect`（无 serial/placement）；「放弃修改」清脏回原值。原有 `app.test.tsx`「有未保存的修改」徽章测试仍通过。

## B6-2 连接/断开共用 busy.connect
- 核对结论：确认存在。旧 `disconnectDevice` 用 `setBusy('connect', …)`，DevicesPage 用 `busy.connect` 同时控制「取消连接」与胶囊「连接中」，断开期间 UI 语义错误；取消连接也不复位该键。
- 根因：busy 只有 connect/scan 两个键，断开借用 connect。
- 改动：`src/lib/actions.ts:162/171` `disconnectDevice` 改用 `setBusy('disconnect', …)`；`src/features/devices/DevicesPage.tsx:61` 读 `busy.disconnect`，`:185` 只给「断开连接」按钮 loading；「取消连接」仍只看 `busy.connect`。
- 验证：`b6Store.test.ts` 断言断开期间 `busy.disconnect===true && busy.connect===undefined`；`devicesPage.test.tsx` 断言 facts 非空时 `busy.connect` 显示「取消连接」、`busy.disconnect` 只禁用「断开连接」。

## B6-3 布局页丢弃权威 placement，吞错
- 核对结论：确认存在。旧代码 `layout.desktop` 只取 monitors/segments/boundingBox，`.catch(() => undefined)` 静默；`api.rs:662-671` 返回的 placement 被丢弃，store 里过期摆位继续可编辑/保存。
- 根因：前端类型 `Desktop` 无 placement，未消费响应。
- 改动：`src/features/layout/LayoutPage.tsx:11-12` 定义 `LayoutDesktopResponse = Desktop & { placement: Placement | null }`；`:24-41` `setPlacement(data.placement ?? null, false)`（不置 dirty）；catch 改为 toast「读取桌面布局失败：…」。
- 验证：`layoutPage.test.tsx` 2 例：权威 placement 覆盖旧值且 layoutDirty=false；reject 时出现错误 toast。

## B6-4 画布 Space/Shift 无 blur 复位；keydown 不 preventDefault
- 核对结论：部分成立。blur 无复位成立（Alt+Tab 后回来可能停在平移模式）；「keydown 不 preventDefault」——若全局 preventDefault 会破坏输入框，故改为「输入控件内直接忽略」而非全局 preventDefault。
- 根因：按键状态挂在组件内 effect，窗口失焦时收不到 keyup。
- 改动：新增 `src/features/layout/viewModifiers.ts`：`isEditableTarget()`（input/textarea/select/contenteditable）与 `attachViewModifiers(space, shift, onFit)`（keydown/keyup/blur 复位、Ctrl+0 preventDefault，返回解绑）；`DesktopCanvas.tsx:167-190` 改用该模块并移除原内联监听。
- 验证：`viewModifiers.test.ts` 4 例：blur 复位、输入框内不置位、Ctrl+0 触发 onFit 且 defaultPrevented、解绑后不响应。

## B6-5 单击/双击/Shift 无位移也置 dirty
- 核对结论：确认存在。pointerup 无条件 `onPlacementChange(drag.placement)`，即使摆位未变也置 dirty。
- 根因：只判 `drag` 是否存在，未比较起点与终点摆位。
- 改动：`DesktopCanvas.tsx` dragRef 增加 `start: Placement`；新增 `samePlacement()`（:58-68，逐字段比较）；pointerup 仅当不同才回调（:308-311）。
- 验证：`desktopCanvas.test.tsx`：pointerdown 进入拖动态后 pointerup 无位移 → onPlacementChange 未调用；`__test__.samePlacement` 5 例字段比较。

## B6-6 keyboard.layout 文案承诺影响 HID 映射
- 核对结论：确认成立（死设置）。`tablet/keymap.rs` 只有固定 `APPENDIX_B_TABLE`（VK→HID usage），`router.rs:5690-5706` 仅在 `:5702` `eprintln!("[router] kbd.suppress.on layout={}") ` 打印，`:5803-5812 ensure_keymap` 只用 `keyboard.passthrough_keys`。接真正多布局键表需新键表数据与映射分支，成本高且无真机验证条件。
- 选择：保留字段（配置兼容）并如实改文案。
- 改动：`src/lib/configSchema.ts:130-136` hint →「平板上当前输入法的键盘布局。当前版本只记录该值，不影响按键到 HID 码的映射（引擎使用固定键表）。」并在字段上补注释说明。
- 验证：`configSchema.test.ts` 23 字段断言仍过；build 通过。

## B6-7 「从列表移除」禁用条件恒 false、无二次确认
- 核对结论：确认存在。`serializers.rs:151-164` 扫描行 `id=entry.serial`、`remembered:false`，旧条件 `!chosen || (!chosen.remembered && !chosen.id)` 恒 false；`api.rs:572-658 devices_remove` 会真断流并在 `:646-651` 清 `config.device.serial`。
- 改动：`DevicesPage.tsx:68-76` 新增两段式确认（`confirmRemove` serial + 4s 自动撤回 + 卸载清理）；`:113-130` 第一次点击变「确认移除」（danger），第二次才 `forgetDevice`；disabled 改为 `!chosen`。
- 验证：`devicesPage.test.tsx`：第一次点击不调 `devices.remove` 且出现「确认移除」，第二次点击调用 `devices.remove {serial}`。

## B6-8 service:disconnected 只弹 toast
- 核对结论：确认存在。events.ts 旧代码只 pushToast（3.8s），state/facts/metrics 不清，顶栏仍「接管中」、后续 RPC 全失败。
- 改动：`src/store/events.ts:98-109` 增加 setState('')、setFacts(null)、setMetrics({})、busy.connect/scan=false、setDeviceError('业务服务已断开，请重启应用')。
- 验证：`b6Store.test.ts` 捕获 handler 后触发事件，断言四项归零 + 错误提示 + err toast。

## B6-9 noteTabletClipboard 不更新 lastPcClipboard（回写环）
- 核对结论：确认存在。仅设 1s 抑制窗，`tickClipboardSync` 之后会把从平板同步来的文本当成本机新内容注入回平板。
- 改动：`src/lib/actions.ts:28-47` `noteTabletClipboard` 在写剪贴板前同步 `lastPcClipboard = text`；移除旧的重复声明。
- 验证：`b6Store.test.ts` fake timers 推 5s 后 tick 返回 false 且未注入；PC 新内容（跨抑制窗）仍正常注入；未接管时不读剪贴板。

## B6-10 checkUpdates 吞 Rust 错误 + CSP 拦截
- 核对结论：确认存在。旧代码 `catch { result = null }` 后回落到 WebView fetch；`src-tauri/tauri.conf.json:30` CSP `connect-src` 仅 ipc:/http://ipc.localhost，`https://api.github.com` 必被 CSP 拦，用户只看到 CSP 错误。`src-tauri/src/commands.rs:84-94` check_update 返回 `Result<_, String>`，错误可原样展示。
- 改动：`src/lib/actions.ts` checkUpdates：isTauri 分支只走 `backend.checkUpdate()`，成功 `resultFromTag`，失败 `setUpdate({ error: `检查更新失败：${message}（请检查网络或系统代理）` })` 并 return；非 Tauri（浏览器预览/mock）仍保留 `fetchLatestRelease`，与 CSP 无关；同步清理未用导入/注释。
- 验证：`updateCheck.test.ts`：isTauri 下 backend reject「HTTP 403: rate limit exceeded」→ error 含原文 + 网络/代理提示，fetch 未被调用。

## B6-11 loadRecentLogs 重复追加
- 核对结论：确认存在。每次「重新载入」把最近 200 条再 append 一次，点 5 次 1000 行重复挤掉新日志。
- 改动：`src/lib/actions.ts:429-441` 新增 `logKey(entry)`（timestamp+event+message），用 `new Set(store().logs.map(logKey))` 过滤后 appendLogs。
- 验证：`b6Store.test.ts`：同一 entry 载入两次 logs 仍 1 条；新日志追加到 2。

## B6-12 SetupWizard 无条件 close；下一步不 disabled
- 核对结论：确认存在。`actions.ts` 的 wizardFinish 已成功才 close，组件 finish 又无条件 close → 保存失败也关；「下一步」在检测中可点。
- 改动：`src/features/dialogs/SetupWizard.tsx:54-63` finish 改 try/finally，不再 close()；`:79-87` `disabled={busy || states[step] === 'running'}`。
- 验证：build + 既有 wizard/about 测试通过（失败路径由 wizardFinish 的 close 语义保证）。

## B6-13 每次点「设备」都 refreshDevices
- 核对结论：确认存在（真实 adb 扫描秒级，连点叠加）。
- 改动：`src/lib/actions.ts:96` refreshDevices 首行 `if (store().busy.scan) return;`；`src/features/shell/Shell.tsx:148-153` 仅在「从别的页进入设备页」时 refresh。
- 验证：`b6Store.test.ts`：busy.scan=true 时不调 backend.call。

## B6-14 HotkeyRecorder / Slider 每次渲染重绑
- 核对结论：HotkeyRecorder 成立（onChange 来自 SettingsPage 每次渲染新建的 `(value) => onChange(field, value)`，effect 依赖含它 → 每渲染重绑）。Slider/NumberField **不成立**：`ui.tsx:147` deps `[value, editing, text, format]`、`:214` `[value, editing, text]`，不含 onChange；`text/format` 来自模块级 `SETTING_GROUPS`（`configSchema.ts:69-98` 模块加载时创建一次），引用稳定，SettingsPage 只传 `field.format/field.text`。不改。
- 改动：`HotkeyRecorder.tsx:34-40` 用 `onChangeRef` 保存最新回调，effect deps 改 `[recording]`。
- 验证：`hotkeyRecorder.test.tsx`（录制/Esc/双击修饰键）+ `sliderField.test.tsx` 全过。

## B6-15 500ms tickClipboardSync 无条件
- 核对结论：不成立。`actions.ts:41-43` `tickClipboardSync` 首行判 `clipboard_sync` 与 `state==='captured'`，未接管时直接 return，无 IPC。语义正确，不改代码；`src/App.tsx:56-59` 补注释说明（审计要求「若无需改就补一句注释」）。

## E 组
- **E1 诊断对话框「附带最近 512KB 日志」**：确认不实（`diagnostics.rs:327-349` zip 只有 README.txt + diagnostics.txt）。改 `DiagnosticsDialog.tsx:14` 副标题：「…导出的 zip 只有 README.txt 与 diagnostics.txt（不含系统日志与配置文件）…」。
- **E2「已导出到桌面」**：确认不实（`diagnostics.rs:446-459 default_export_dir` 优先 Downloads，其次 Desktop，最后 temp）。改 `actions.ts:335` toast：「诊断包已导出：${result.path}」。
- **E3「校验失败保留原文件并标红」**：确认不实——只有一条 Banner，无字段标红；且页脚旧文案假定 %APPDATA%。改 `SettingsPage.tsx:217`：「配置文件：{configPath || '（路径尚未读取）'} · 校验失败时会保留原文件，并在页面上方提示原因」。
- **E4「连接后自动进入托盘」/ 硬编码热键**：确认不实（真实触发是关闭窗口；热键可自定义）。改 `SetupWizard.tsx:128` label/hint 为「关闭窗口时最小化到托盘」，`:132` 用 `config.hotkeys.toggle/panic`（空则回退默认值）。
- **E5 LogsPage 引用 `core.metrics.snapshot()`**：确认是 Python 时代符号（Rust 侧有 `metrics.snapshot()`，`logic/router.rs:1858`，但前端指标经 `metrics` 事件下发：`engine.rs:985 on_metrics`、`router.rs:3193 RouterEvent::Metrics`）。改 `LogsPage.tsx:31`：「键名来自引擎的 metrics 事件（…），不做别名猜测。」
- **E6「命令行仅用于开发验证」指向已移除的 Python CLI**：改 `format.ts:82-83`：「在设备页连接平板 · Ctrl+, 可打开设置」。

## 新增/修改测试
新增 7 个文件 23 例：`b6Store.test.ts`(8)、`viewModifiers.test.ts`(4)、`desktopCanvas.test.tsx`(2)、`devicesPage.test.tsx`(2)、`layoutPage.test.tsx`(2)、`settingsPage.test.tsx`(4)、`updateCheck.test.ts`(1)。均只依赖 vitest + @testing-library/react（仓库已有），未加 jest-dom。

## 验证汇总
- `npm run build`（tsc --noEmit && vite build）：exit 0。
- `npx vitest run`：27 files / 140 tests passed（基线 117 不回归）。
