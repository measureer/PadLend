# 前端 P2/P3 一致性清理报告（fe-clean / task-4）

范围：只改 `src/**`（含测试），Rust 与 `src-tauri` 只读。未新增依赖、未改 `package.json`、未做 release 构建、未执行 git 写操作。

## 结论摘要

- C1/C2/C12/C14/C17/C22 与 D 组前端死代码：逐条核实**成立**，已按最小改动修复。
- C16 按 lead 指示调整：后端本轮删除 `config.get`/`engine.state`/`engine.metrics`，前端**不补**这三个入口；表由 25 项补成 **26 项**（`methods.rs` 的 29 项减去 3 个死 RPC），`app.shutdown` 提为表内常量 `RPC.appShutdown`。
- 验收：`npm run build` 通过（tsc --noEmit + vite build）；`npx vitest run` **20 files / 117 tests 全绿**（基线 16 files / 95 tests，净增 22 个断言用例）。
- 备注：`bootstrap.connected` 仍保留在 DTO 中（后端继续下发），只是前端不再单独存一份；mock 的 `shutdown()` 仍是空实现（后端契约改由 Rust 侧负责）。

## 逐条

### C1 配置默认值收敛 —— 成立

- 前端原有三处默认值：`api/mock.ts` 的 `defaultConfig()`、`store/appStore.ts` 的初始 state、`lib/configSchema.ts` 的 9 个热键 placeholder。
- 新增 `src/lib/defaults.ts`：导出 `DEFAULT_HOTKEYS` 与唯一一份 `defaultConfig()`，取值逐项对齐 `config.rs` 的 `Default`（`device.known: []`、`device.macs: {}`、`server_port: 1234`、`span_end: 1600`、`px_per_count: 2.0` 等）。
- `appStore` 与 `configSchema` 改为从 `lib/defaults` 取；mock 改为 `demoConfig()`（默认配置 + 演示用 `192.168.1.23:5555` 与 MAC），演示设备不再混进默认配置。
- 测试 `src/tests/defaults.test.ts`（4 例）：
  - 用 `import.meta.glob(..., { query: '?raw' })` 扫源码，断言除 `lib/defaults.ts` 外不再出现 `server_port: 1234`/`span_end: 1600`/`px_per_count: 2.0`/`entry_margin_px: 2`；
  - 默认配置 `known/macs` 为空且每次是独立副本；
  - appStore 初始 state：`devices: []`、`facts: null`、`known/macs` 为空；
  - 9 个默认热键与 Rust `HotkeyCfg` 一致。

### C2 前端配置校验与 Rust 对齐 —— 成立

- 补齐 `configSchema.ts`：`placement.corner_priority`（合法边或空）、`motion.entry_margin_px >= 0`、`layouts.devices.{serial}.{orientation}` 逐档校验（edge/scale 0.1..=4.0/corner_priority/offset 0..1/span_end>span_start，文案带 `layouts.devices.*` 前缀）。
- 删除 `passthrough_keys` 数组校验并注明原因（Rust 类型上必然是 list，原分支不可达）。
- `configSchema.test.ts` 新增 4 例：默认配置通过校验；三条新规则各自报对应中文文案且合法档不连坐；layouts 前缀文案；`passthrough_keys: undefined` 不再报错。

### C12 layout_identity 前端侧 —— 成立

- 新增 `src/lib/layout.ts` 的 `layoutIdentity()`：`hardwareSerial.trim() || serial.trim()`，与 `engine.rs` 同口径；`actions.saveLayout` 改用它。
- `layoutIdentity.test.ts`（3 例）覆盖 hardwareSerial 优先/去空白/空退回/`null`→空串；`actions.test.ts` 断言 `layout.save` 收到 `identity: 'HW-001'`（入参带空白）。

### C14 退出/关闭入口收敛 —— 成立（前端）

- `TauriBackend` 删除 `quitApp()` 与单独的 `invoke('service_shutdown')`；只剩 `shutdown()`：先 `this.call(RPC.appShutdown)`，再 `invoke('quit_app')`（与 `commands.rs` 的 `quit_app` 单一链路一致，不再重复等 8 秒）。
- `lib/actions.ts` 的 `quitApp` 只调用 `backend.shutdown()`，不再分叉 `isTauri`。
- `quit.test.ts` 断言只调用 `shutdown` 一次、不调用 `windowClose`；`rpc.test.ts` 用 mock 的 `@tauri-apps/api/core` 断言调用顺序为 `('rpc',{method:'app.shutdown',params:{}})` → `('quit_app')`。

### C16 RPC 表 —— 按 lead 指示调整后成立

- `methods.rs` 共 29 项；前端表原有 25 项，缺的 4 项中三个是即将删除的死 RPC，另一个 `app.shutdown` 原本以裸字符串出现在 `shutdown()` 里。
- 处理：表补 `appShutdown: 'app.shutdown'` 成为第 26 项（=29-3），删除裸字符串调用；不补三个死 RPC。
- `rpc.test.ts`（4 例）：断言 26 项、key/value 格式、`RPC.appShutdown==='app.shutdown'`、不含 `config.get/engine.state/engine.metrics`；源码扫描断言 `'app.shutdown'` 字面量只剩表内一处且不含 `invoke('service_shutdown')`。

### C17 Segment 死字段 —— 成立

- `api/types.ts` 的 `Segment` 删除 `offset?/scale?/cornerPriority?`，注释改为与 `serializers.rs` 的 `segment_dict` 一致（只有 monitorHandle/edge/spanStart/spanEnd/length）。
- `Placement` 上真正存在的 `offset/scale/cornerPriority` 原样保留。`tsc --noEmit` 通过，证明无消费者依赖死字段。

### C22 mock 与真实引擎行为差异 —— 四类均成立

1. 校准：新增 `endCalibration()`，在 `engine.toggle` 交还、`engine.panic`、`devices.disconnect`、`devices.remove`（被移除的是当前设备）时置 `active=false`，计数保留（与 `router.rs` 的 `calib_active=false` 一致）。
2. 定时器：`startTimers` 配套 `stopTimers`；`on()` 返回的退订函数在删掉最后一个监听者时清理时钟，不再空转。
3. `devices.remove`：对齐 `api.rs:572-658`——被移除的是当前设备时清 facts、转 idle、记日志；`config.device.serial` 改为剩余设备的第一个或空串；总会 emit `config` 并返回 `{ ok: true, config }`。
4. `diagnostics.run`：输出固定 6 行 summary（设备/XScale/pointer_speed/UHID 组/UHID 可打开/server jar），设备序列号打码为 `<serial>` 或空；无设备时 `errors` 非空。
5. 另对齐 `devices.connect` 被 `devices.cancel` 打断时返回 `{ ok: false, cancelled: true }`（`api.rs:313-315`）。
- `mockContract.test.ts`（5 例）逐条锁住以上契约，并断言演示 known 仍来自 demoConfig、移除后 config 事件确实下发。用假时钟推进人为延迟（不用 `runAllTimersAsync`，避免 metrics 的 `setInterval` 死循环）。

### D 前端死代码 —— 全部成立

- `appStore` 删除 `connected`（唯一读点 `actions.syncTray` 改用 `s.facts !== null`；`bootstrap.connected` 恒等于它）；删除 `setLayoutDirty`（无调用者）。
- `hotkeys.ts` 的 `MODIFIERS` 去掉 `export`（仅文件内 `modifierOf` 使用）。
- `actions.removeLayout` 删除 `readPlacement` 回退（引擎 `layout_remove` 总是返回 `placement`，可能为 null），直接用 `result.placement ?? null`。
- `events.ts` 的 `placement.reason` 保持不消费，加注释说明避免误以为漏接。
- `configSchema.ts` 的 passthrough 死校验已删（见 C2）。

## 验证

- `npm run build`：exit 0（tsc --noEmit + vite build，74 modules）。
- `npx vitest run`：20 files / 117 tests passed；新增 5 个测试文件（defaults/layoutIdentity/rpc/mockContract/quit 重写），configSchema +4、actions +2。
- `git status -- src`：仅列出的 12 个修改文件与 6 个新增文件，无越界写入；无 `package.json`/`package-lock.json` 改动。

## 未做/交给后续批次

- B6 的 P1 项（设置草稿、`busy.connect`、CSP、`layout.desktop` 丢 placement、`service:disconnected` 状态清理等）按 brief 留给下一批。
- Rust 侧退出链去重（`commands.rs`/`bridge.rs`）由其他 agent 负责；前端只保证 `shutdown()` 单入口且不重复触发。
