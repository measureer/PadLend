# router 收敛/清理报告（第二批）

范围：PadLend 2.8.0 P2#8、P2#11、router 死代码 P3、以及 5 条低风险 P1。
写入文件：`padlend-core/src/logic/router.rs`、`padlend-core/src/win/desktop.rs`（均含同文件单测）。
基线：工作区已含 router-p0 的 A8–A11 修复，未回退。
只读核对：`src/lib/geometry.ts`、`padlend-core/src/constants.rs`、`tablet/session.rs`、`simulated.rs`。

## P2#8 角落裁决三份 → 一份实现 + 一份取值来源

核对结论：**确认三份**。生产 `DesktopMap::resolve_corner`（desktop.rs 原 545-581）、测试替身 `FakeDesktop::resolve_corner`（router.rs 原 6656-6690）各写一遍打分；`reanchor_placement`（router.rs 原 5376）又手写了一遍 `corner_priority` 的取值顺序。

- 生产打分抽成模块级纯函数 `padlend-core/src/win/desktop.rs:558` `resolve_corner_segments(segments, delta, priority)`；`DesktopMap::resolve_corner`（desktop.rs:544）只转发。算法逐字保留：i64 点积转 f64、稳定降序、`best>0 && (best-second)/best.max(1.0)>CORNER_DIRECTION_RATIO`、priority 在已排序段里 find、否则 best。
- `FakeDesktop::resolve_corner`（router.rs:6704）先记 `corner_calls`（测试断言仍需要），再直接调生产函数，自身不再实现打分。
- 取值来源统一为 `Router::corner_priority_from`（router.rs:2933）：有摆位且写了偏好→该边；有摆位无偏好且 `placed_falls_back_to_config`→配置边；有摆位无偏好且不退回→`None`；无摆位→配置边。`corner_priority`（router.rs:2923）传 `true`（保持 Python `_corner_priority` 语义）；`reanchor_placement`（router.rs:5406）传 `false`。
  - 重锚定**不能**改用 `corner_priority(inner)`：那会在旧摆位 corner_priority=None 时写入配置边，拓扑变化一次界面上"无偏好"就变成 right。
- `src/lib/geometry.ts:155-178` 只读核对：同一算法的 TS 版（点积、15% 比值、priority 回退），与生产一致；不在本批写入范围，未改。

验证：
- 既有 `win::desktop::tests::resolve_corner_rules`（空/单段/方向/priority/15% 边界）继续通过。
- 新增对照测试 `logic::router::tests::fake_desktop_corner_rules_match_production`（router.rs:8590）：`DesktopMap::from_monitors` 与 `FakeDesktop` 对 4 组段集合 × 10 个 delta × 5 个 priority（含空集/单段/两段/四段、零/正负/悬殊）逐位 `assert_eq`。
- `desktop_change_refreshes_and_reanchors`（router.rs:9089）末尾新增断言：旧摆位 corner_priority=None 时，重锚定后仍为 `None`。

## P2#11 两份 learn_warp_ratio → 共用尾部

核对结论：两处（入口 `learn_warp_ratio` router.rs:4448、出口 `learn_warp_ratio_at_exit` router.rs:4508）的守卫、阈值、EMA、写回、落盘完全一致，只有**取样来源与前置条件**不同，可以安全抽公共尾部。

- 新增 `Router::warp_ratio_sample`（router.rs:4402）：`counts.abs()<20 || delta.abs()<120.0` → 丢弃；`user.abs()*5>counts.abs()` → 打 `cap.warp_ratio{tag} skip ...`；撞边（`limit>0 && (at<=1 || at>=limit-2)`）→ 丢弃；`ratio=delta/counts` 需 finite 且 `0.5..=12`；`prev*0.5+ratio*0.5`（无 prev 用 ratio）再 `clamp(0.5,12)` 写 `inner.warp_ratio`；serial 取 `inner.facts.serial` 或空串；返回 `(ratio, smoothed, serial)`。落盘仍由调用方负责（入口在锁外，出口维持原调用点）。
- 入口保留：`fix.anchor_truth` 前置、`estimator` 取宽高、按 `along_vertical` 取样、`entry_user_model` 减法、`cap.warp_ratio probe ...` 日志。
- 出口保留：`entry_fix_synced` / `entry_fix.sent>0` / `entry_warp` 三个前置 guard、`total = at - model_user - from`、`cap.warp_ratio exit total=...` 日志。
- 日志逐字不变：tag 入口 `""`、出口 `" exit"`，拼出的 `cap.warp_ratio skip...` / `cap.warp_ratio exit skip...` 与原文一致。
- 未改 `learn_burst_factor`（阈值 150、另一套语义）。

验证：既有 `entry_learns_warp_ratio_from_truth`、`entry_uses_persisted_warp_ratio`、`exit_learns_warp_ratio_after_quick_move`、`exit_learning_subtracts_user_movement` 全绿；入口/出口落盘与平滑行为未变。

## P3 死代码逐条核实

- `ExitGate.requests: u8` / `held_buttons: i32`：确认无意义。`held_buttons` 唯一写点在 `inner.buttons==0` 分支（恒 0），初始化 0，两处 replay 都传 0，无任何读取；`requests` 受 0.45s deadline / 0.08s 节流限制最多约 6 次，`requests<8` 恒真。**已删两个字段及全部初始化/自增/写点**（ExitGate 现 router.rs:1264-1276）；门控重试现在只受 `EXIT_GATE_RETRY_S` 节流、deadline 是唯一上界（router.rs:4155-4163 注释写明）。
- `CursorEstimator::last_report`：全仓 grep 零引用（只在 feed/warp 里写）。**已删 getter、字段、new 初始化及三处写**。
- `SessionPort::ensure_pointer_speed / fresh_entry_facts / fresh_exit_truth / prime_pointer`：生产 Router 确实零调用，但 `tablet/session.rs`、`tablet/simulated.rs` 等**范围外文件**实现了它们，测试替身与测试也调用；硬删会牵动范围外文件。按 BRIEF「优先改注释与可见性」保留方法，各加「扩展面：生产 Router 当前不调用；会话实现与测试保留」（router.rs:372、463、477、503）。
- `CursorQuery::Unsupported` 的 `#[allow(dead_code)]`：确认注释不实——`DesktopPort::cursor_pos` 的默认实现就构造它（router.rs:573-574）。**已删 allow 并改正注释**（router.rs:317-324）。
- 取舍：P3 的目标是"不留误导"，不是"行数最少"；trait 方法保留是刻意的范围控制。

## P1 顺手修复

1. `truth_seen`（router.rs:1343-1346）注释写"本次连接"，但连接/断开/apply_facts 从不清零 → 重连后首次出口白等 0.45s。已清零：`connect_device`（2238）、`disconnect_device`（2272）、`connect_once` 成功分支（5100）、`apply_facts` 的 facts=None 分支（5246）与 serial 变化分支（5266）。真实置 true 点不变（enter_captured / sync_pointer_truth / maybe_fix_entry）。新增 `truth_seen_resets_on_disconnect_and_new_connection`（9185）覆盖新连接、断开、换设备三条路径。
2. `maybe_finish_exit_gate` 的 `requests < 8` 不可达：已随 `requests` 字段一并删除，见 P3。
3. `load_winmm_timer`（router.rs:5972）：原来每次 begin/end 都 `LoadLibraryW+GetProcAddress`。改为两个函数级 `OnceLock<Option<WinmmTimerFn>>`（timeBeginPeriod / timeEndPeriod），真正解析移到 `resolve_winmm_timer`（5985），只执行一次；winmm 是系统常驻模块，仍不 FreeLibrary（注释已更新）。
4. `C::CONSECUTIVE_WRITE_FAILURES` 三义：constants.rs 不在写入范围，故在 router.rs:70-74 新增 `WRITE_FAILURE_LIMIT` / `HEALTH_FAILURE_LIMIT` / `ADB_LINK_FAILURE_LIMIT` 三个具名别名（数值不变），`note_write_failure`（4943，判断在 4958）、`check_health`（5178，判断在 5184）、`poll_pointer_speed`（5439，判断在 5460）分别改用对应名字。
5. `sender_frame` 每帧为日志多遍历三趟：统计（burst 数、dx、dy 求和）包进 `if !messages.is_empty() && router_debug_enabled()`（router.rs:4844-4856），rdebug 关闭时零额外遍历，发送行为不变。

## 验证汇总

- `cargo check --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml`：**通过**（最终一次编译无 warning；期间其他 agent 正在改 `win/dpi.rs` 时曾失败，已由其修复，与本批无关）。
- `cargo test ... --lib router::`：**96 passed / 0 failed**（含 2 条新增测试）。
- `cargo test ... --lib win::desktop`：**19 passed / 0 failed / 1 ignored**（忽略的是需要真实显示器的既有手工用例）。
- 全量 `cargo test ... --lib`：**685 passed / 0 failed / 10 ignored**（通过时）。但连续 3 次全量运行中有 2 次失败于 `logic::paths::tests::missing_localappdata_falls_back_to_constants_log_dir`（改 LOCALAPPDATA 的测试与并行用例互相干扰，属其他 agent 的 `logic/paths.rs`，不在本批范围，未改）；router/desktop 子集多次运行稳定全绿。此前 router-p0 报告提到的 `service::diagnostics` 失败已由对应 agent 修复。
- 未做：release 构建、git 写操作（按 BRIEF 由 lead 统一出包）。临时核对副本 C:/Temp/padlend-check 已删除。
