# Windows 输入线程 / 外壳退出路径 修复报告

范围：B5-1 ~ B5-9（Windows 输入线程可靠性，P1 用户可见）+ P2#14（退出链去重）+ P3（托盘注释与死代码）+ 追加 P2#9（三份 join_with_timeout 去重）。
改动文件（均在授权写入范围内）：`padlend-core/src/win/{hotkeys,keyboard_hook,rawinput,dpi}.rs`、新建 `padlend-core/src/win/join.rs`、`padlend-core/src/win/mod.rs`（只加一行 mod，lead 明确要求）、`src-tauri/src/{commands,tray,lib}.rs`。
未改：`src-tauri/src/bridge.rs`、`padlend-core/src/win/mask.rs`（service-p0 持有）、`padlend-core/src/win/desktop.rs`、`src/**`（前端 agent 持有）。hotkeys.rs 里 lead 已加的 `MOD_NOREPEAT` 原样保留。
审计原文：`.audit/AUDIT-2026-12-08.md` 行 144-163（B5）与 P2#14/P3。

## B5-1 热键线程 detach 后旧线程偷走新线程注册表（热键静默失效）

- 核对结论：**确认存在**。修前 `hotkeys.rs` 的注册表是 `HotkeyManager` 与线程共用的一个 `Arc<Mutex<Vec<i32>>>`；`start()` 先 `*lock(&self.registered) = Vec::new(); self.thread_id.store(0)`，线程体再 `*lock(&registered) = ids`；`HotkeyCleanup::drop` 是 `let ids = std::mem::take(&mut *lock(&self.registered)); for id in ids { api.unregister(id) }`。`stop()` 在 `join_with_timeout(STOP_TIMEOUT)` 失败时只记 `hotkeys.stop_timeout` 并 detach（修前 hotkeys.rs:700-720）。
- 根因：注册表是「进程级共享」而不是「线程代际私有」；detach 的旧线程收尾时 `mem::take` 会把新线程已写入的 id 整批取走并注销，新线程的 `registered` 同时变空 → 用户看到热键全失效且无日志。
- 改动：
  - `hotkeys.rs:574-600` `HotkeyCleanup` 增加 `thread_id: Arc<AtomicU32>` + `own_id: u32`；Drop 只注销**自己那份**注册表，并用 `compare_exchange(own_id, 0)` 只清自己的 thread_id（`hotkeys.rs:592-598`）。
  - `hotkeys.rs:639-657` `start()` 不再复用共享 Vec：每次启动新建 `Arc<Mutex<Vec<i32>>>` 并只把这个 Arc 交给新线程；删除原来的 `*lock = Vec::new()` 与 `thread_id.store(0)`。
  - `hotkeys.rs:731-748` 线程体先取 `prepare_message_queue()` 得到自己的 id，再构造带 `own_id` 的清理守卫，最后才注册。
  - `hotkeys.rs:646-653` 若 `thread_id != 0` 说明上一线程（可能已 detach）还没走完，`start()` 返回新增的 `HotkeyError::PreviousThreadAlive`（`hotkeys.rs:360`），不再清零后另起新线程。
- 验证：`cargo test --lib win::hotkeys::` **20 passed / 1 ignored**。新增：
  - `cleanup_only_unregisters_its_own_generation`（hotkeys.rs:1153）：旧代清理后 `unregistered_ids` 只含旧 id，新代 Vec 原样、thread_id 仍为新值；
  - `cleanup_clears_own_thread_id`（1191）；
  - `start_refuses_after_detached_thread_is_still_alive`（1207）：thread_id 非 0 时返回 PreviousThreadAlive 且 register 调用 0 次，清零后可正常 start/stop。

## B5-2 install 超时分支丢下线程，钩子稍后仍会装上

- 核对结论：**前半成立，后半（幂等判据）不成立**。
  - 成立：修前 `keyboard_hook.rs` 的 `match ready_rx.recv_timeout(INSTALL_TIMEOUT) { ... Err(Timeout|Disconnected) => Err(HookError::InstallTimeout) }` 既不 `take` 也不 join（证据：HEAD 的 install 只有 `Ok(Err(err)) => { if let Some(handle) = self.thread.take() { let _ = join_with_timeout(handle, JOIN_TIMEOUT); } Err(err) }`；Timeout 分支直接返回）。线程随后照常 `SetWindowsHookExW` + `health.set_installed(true)`，而上层 `engine.install_input_hooks` 收到 Err 后只记日志、把钩子对象 drop，于是「FAULT/release 了但钩子还在吞键」。
  - 不成立：审计说「幂等判据用的是 health 原子位而非 JoinHandle 状态」——修前 `install()` 第一行是 `if self.thread_alive() { return Ok(()) }`，`thread_alive()` 读的就是 `Option<JoinHandle>::is_finished()`，不是 health 原子位。
  - 真正让「丢线程」变永久故障的机制：超时分支保留了 `self.thread=Some(handle)`，直到对象 drop 才 `uninstall()`；但 `uninstall()` 只在 `thread_id != 0` 时投 `WM_QUIT`，超时通常发生在钩子线程还没执行到 `prepare_message_queue`（thread_id 仍 0），所以从不投递；旧线程体也没有检查 stop → 装上钩子后永久泵消息，没人能卸载。
- 改动：
  - `keyboard_hook.rs:648-657`：JoinHandle 已 detach 但 `health.thread_alive()` 仍为 true 时返回新增的 `HookError::PreviousThreadAlive`（`keyboard_hook.rs:115`），避免两份钩子挂同一条链。
  - `keyboard_hook.rs:690-708`：超时/断连分支先 `self.stop.set()`，再 `take` 线程；thread_id 非 0 时投 `WM_QUIT`，`join_with_timeout(handle, JOIN_TIMEOUT)` 有界回收，失败才 detach 并打印 `install_timeout_thread_alive`。
  - `keyboard_hook.rs:821-828`：线程体在 `set_hook` **之前**检查 `stop.is_set()`，已叫停则 `mark_startup_error()` + 回 `Err(InstallTimeout)` 后返回，绝不再装钩子。
- 验证：`cargo test --lib win::keyboard_hook::` **20 passed / 2 ignored**。新增：
  - `stop_before_thread_starts_prevents_hook_install`（keyboard_hook.rs:1321）：直接以已置位的 StopFlag 跑 `hook_thread_main`，断言 `set_hook_calls==0`、`startup_failed()==true`、`thread_alive()==false`；
  - `install_refuses_when_previous_thread_is_alive`（1306）：health 标记线程仍活时 `install()` 返回 PreviousThreadAlive 且不 set_hook。
  - 真实 5s 超时无法在单测里稳定制造（需要可注入的慢启动线程），上述两条分别钉住「叫停后不装」与「拒绝双线程」两个关键判定。

## B5-3 thread_id 只写不清零，WM_QUIT 可能投给复用的无关线程

- 核对结论：**确认存在**。修前 keyboard_hook 线程体 `shared.thread_id.store(thread_id)` 之后没有任何清零；hotkeys 同样只存不清。线程退出后 id 留在原处，下一次 `uninstall()/stop()` 会用旧 id 调 `PostThreadMessageW`；Windows 线程 id 复用后可能把 `WM_QUIT` 投给一个无关线程。
- 根因：thread_id 被当成「当前线程句柄」缓存，但没有生命周期终点。
- 改动：
  - `keyboard_hook.rs:572-600` `ThreadCleanup::drop` 在 unhook、清 ACTIVE 之后 `shared.thread_id.store(0, Release)`；
  - `hotkeys.rs:583-599` 只清自己的 id（compare_exchange，见 B5-1），不会误清新线程已写入的 id。
- 验证：keyboard 的 `install_then_uninstall_reports_health`（keyboard_hook.rs:1236）增加断言 `shared.thread_id()==0`；hotkeys 的 `cleanup_clears_own_thread_id`。另：hotkeys 的 start 拒绝条件依赖「清零只由本线程做」，不会把新 id 清掉（cleanup_only_unregisters_its_own_generation 同时断言 0x8888 保留）。

## B5-4 重装失败后线程活着但钩子没了；record_call 污染看门狗判据

- 核对结论：**确认存在**。修前 `reinstall_hook` 失败分支只 `shared.take_hook(); health.set_installed(false);` 然后返回到消息循环继续跑：线程仍活着、钩子已卸，`uninstall()` 的兜底 `if !health.thread_alive() { take_hook → unhook }` 也不会触发（线程活着），状态自相矛盾。另 `hook_proc` 在 `if n_code == HC_ACTION && is_key_message(...)` **之前**无条件 `ctx.health.record_call()`，鼠标移动等非按键回调也会推高 calls；`watchdog_stalled(last_calls, calls, last_tick, tick) = tick 变了 && calls 没变` 因此永远认为有按键活动，真正「钩子不再收到键盘」时看门狗不告警。
- 改动：
  - `keyboard_hook.rs:158-160` 新增纯函数 `counts_as_hook_call(n_code, w_param) = n_code == HC_ACTION && is_key_message(w_param)`；`hook_proc`（keyboard_hook.rs:455-465）改为只有该判定为真才 `record_call()`。
  - `reinstall_hook` 改返回 `bool`（`keyboard_hook.rs:921-943`）：失败分支打印 `kbd.hook.reinstall_failed` 并返回 false；消息循环 `keyboard_hook.rs:905-912` 收到 false 直接 `return`，线程退出 → ThreadCleanup 兜底 unhook、health.thread_alive=false，上层能看出钩子不可用。
  - `keyboard_hook.rs:859-862`：消息循环退出后 `stop.set()` 叫停看门狗，避免 uninstall 尚未 join 看门狗时空转。
- 验证：`counts_as_hook_call_only_for_real_key_events`（1297：HC_ACTION+WM_KEYDOWN/WM_SYSKEYUP 为真；-1 与 WM_MOUSEMOVE 为假）；`reinstall_failure_stops_thread_and_releases_hook`（1344：fail_set_hook 后 request_reinstall，线程自行退出、thread_id 归零、旧钩子被 unhook，再 uninstall 不重复 unhook）。

## B5-5 全局 HANDLER 永不清空（handler/状态泄漏、先 start_with 再 start 仍回调旧 handler）

- 核对结论：**确认存在**。修前 `rawinput.rs` 有 `static HANDLER: Mutex<Option<Arc<dyn Fn(MousePacket)>>>`；`start_with` 写槽位后从不清理，`start()` 不读也不清它，但 `on_raw_input` 每个事件都从全局槽 clone 并回调 → 旧 handler 捕获的状态活到进程结束，且 `start_with` 之后 `start` 仍回调上一轮 handler；每事件还要抢一次全局 Mutex + Arc::clone。
- 改动（整体重构为「窗口上下文」）：
  - `rawinput.rs:52-62` 新增 `struct RawInputContext { stats: Arc<Stats>, handler: Option<Arc<dyn Fn(MousePacket)+Send+Sync>> }`，删除全局 `HANDLER`；
  - `rawinput.rs:107-126` `start_with(handler)` / `start()` 都走 `start_inner(Option<handler>)`，handler 随 `Arc<RawInputContext>` 交给窗口线程；
  - `rawinput.rs:411-414` 窗口把 `Arc::into_raw(Arc::clone(context))` 存进 `GWLP_USERDATA`；`on_raw_input` 通过 `with_context`（`rawinput.rs:64-82`）借用，事件路径不再有全局锁；
  - `teardown_window`（461-473）清 USERDATA、销毁窗口并 `Arc::from_raw` 归还强引用 → handler 与 stats 随源销毁，无全局残留。
- 验证：`cargo test --lib win::rawinput::` **3 passed**。新增 `handler_is_released_when_source_stops`（rawinput.rs:551）：`start_with(handler.clone())` 后 `Arc::strong_count(handler) >= 2`，`stop()` 后回到 1（钉住「没有全局槽替调用方保活」）。

## B5-6 伪造 &'static Stats（裸指针生命周期只靠约定）

- 核对结论：**确认存在**。修前 `fn stats_of(hwnd) -> Option<&'static Stats>` 把 `GWLP_USERDATA` 里的裸指针直接 `&*(raw as *const Stats)` 返回 'static 引用；对象实际由 `Arc<Stats>` 持有、窗口线程外还有 stop/join 并发，编译器完全不知道边界。
- 改动：`with_context`（rawinput.rs:64-82）用 `Arc::increment_strong_count(raw)` + `Arc::from_raw(raw)` 还原一个真正的 Arc，借用只在闭包内成立；对象在窗口销毁时由 `teardown_window` 归还最后一份强引用。注释写明「裸指针只存在于 GWLP_USERDATA，且只在拥有窗口的同一线程读写」这一不变量。
- 验证：编译期消除假 'static；运行时由上述 stop 计数测试 + 原有 start/stop 回归覆盖。要证明「假 'static 导致 UAF」需要人为制造窗口销毁后 wndproc 仍被调用，Win32 不提供该路径，故无法单测。

## B5-7 RegisterRawInputDevices 失败不销毁窗口

- 核对结论：**确认存在**。修前失败分支 `let _ = ready.send(Err(...)); return Err(...)`，而正常路径末尾会 RIDEV_REMOVE + 清 USERDATA + DestroyWindow；失败时窗口、窗口类引用与 stats 的 Arc::as_ptr 绑定的窗口数据全部遗留。
- 改动：`rawinput.rs:422-427` 失败时先 `teardown_window(hwnd, window_context)` 再返回；`teardown_window` 同正常路径（461-473）。
- 附带修复（同一函数内、同一类「启动失败仍让调用方等待」）：`run_message_loop`（344-357）统一把 inner 的启动错误 `ready.send(Err)` 一次；修前 `GetModuleHandleW`/`CreateWindowExW` 失败时线程静默返回，`start()` 的 `rx.recv()` 永久阻塞。
- 验证：无法在单测里让真实 RegisterRawInputDevices 失败（需要损坏的 hwnd 或桌面限制）；错误路径的对称性由 `teardown_window` 单一实现保证，正常路径的 `stop_after_start_returns_within_timeout` 仍通过。

## B5-8 DPI 感知把 System-Aware 回退记成成功（多屏不同缩放坐标错位）

- 核对结论：**确认存在**。修前 `dpi.rs`：`static AWARENESS_SET: AtomicBool`；`set_dpi_awareness()` 只要 `set_dpi_awareness_with` 返回 true 就缓存 true，而后者是 `V2 ok → true；否则 set_legacy_aware().is_ok()`。于是 `SetProcessDPIAware()` 成功（System-Aware）也被缓存成 true，注释因此宣称「本进程现在是 Per-Monitor V2」。
- 为什么以前是错的：返回 true 只代表「至少一个 API 调用成功」，不代表进程拿到了 Per-Monitor。System-Aware 下 `GetCursorPos`/显示器矩形是 DPI 虚拟化坐标，多显示器不同缩放时遮罩与边段会按错误的物理坐标摆放；缓存下来的 true 又让后续调用完全不再尝试。
- 改动：
  - `dpi.rs:127-176` 新增 `pub enum DpiAwareness { Unaware, System, PerMonitor, PerMonitorV2, Unknown }` + `is_per_monitor()/as_str()/code()/from_code()`。
  - `DpiApi` 增加 `process_awareness() -> Option<DpiAwareness>`（`dpi.rs:199`），Win32 实现用 `GetProcessDpiAwareness(NULL, &mut level)` 查询真实级别（249-267）。
  - `set_dpi_awareness_with`（510-520）判定顺序：V2 成功 → PerMonitorV2；否则**先查真实级别**，已经是 Per-Monitor 就直接采用（不降级、不误报失败），再决定是否调 `SetProcessDPIAware`；最后再查一次，用查询结果为准。
  - `resolve_awareness(v2_ok, legacy_ok, observed)`（527-543）纯函数：观察值优先，其次 legacy_ok→System，否则 Unknown。便于单测。
  - 缓存从 bool 改为 `AtomicU8` 存**真实级别**（473）：Per-Monitor/System 是 Windows 锁定后的事实才缓存，Unknown 不缓存、下次重试（保持 Python 失败可重试）；`cached_dpi_awareness()` 对外可读（476-478）。
  - `set_dpi_awareness()`（486-501）保持原 `-> bool` 签名供 `main.rs:81` 使用，但语义收紧为「是否 Per-Monitor」；非 Per-Monitor 时 `eprintln![warn] dpi.awareness level=...` 恰好一次，留下可诊断证据。
- 行为变化（如实说明）：`main.rs:81` 的返回值现在会在 System-Aware 回退时为 false，从而打印它自己的「Per-Monitor V2 设置失败」提示（与我的 WARN 各一行，属可接受的重复）。坐标错位无法对已锁定为 System-Aware 的进程事后补救，本次能做的是「不再谎报成功 + 明确日志 + 级别可查询」，供后续按级别降级处理（如禁用遮罩吸附）。调用方目前只用到 bool，不需要改 main.rs。
- 验证：`cargo test --lib win::dpi::` **9 passed / 2 ignored**。新增/改写：`awareness_falls_back_to_legacy`（695，V2 失败 + legacy 成功 → System；V2 成功 → PerMonitorV2 且不调 legacy；全失败 → Unknown）；`awareness_keeps_already_declared_per_monitor`（726，V2 失败但查询已是 PerMonitor → 直接采用、不调 legacy；查询 System 时以 System 为准）；`resolve_awareness_trusts_query`（753）；`awareness_level_helpers`（783）。真实 `real_set_dpi_awareness_is_idempotent` 保持 ignored（会在测试进程里锁死 DPI 感知）。

## B5-9 每次 DPI 查询都 GetProcAddress（与「首次解析后缓存」注释不符）

- 核对结论：**确认存在**。修前 `set_awareness_context_fn()` / `get_dpi_for_monitor_fn()` 每次都 `GetProcAddress`（HEAD dpi.rs 约 286-316），`Win32DpiApi` 的每次 `monitor_dpi()` / `set_awareness_context_v2()` 都要走一遍 loader；而文件顶部注释写着「首次解析后缓存」。这些调用还出现在 `desktop.rs:306-339` 的 `EnumDisplayMonitors` 回调里（那个文件不归我，未动）。
- 改动：`dpi.rs:344-361` 新增三个 `OnceLock<Option<...Fn>>`（SetProcessDpiAwarenessContext / GetDpiForMonitor / GetProcessDpiAwareness），解析函数（384-453）只在 `get_or_init` 里 `GetProcAddress`；失败也缓存 None（旧系统不会每帧重试 loader）。错误原因（模块缺失 vs 导出缺失）在调用点按模块重新组装，保持原 `DpiError` 变体语义。
- 验证：函数指针缓存无法在单测直接观测（有没有缓存调用结果一样）；由 `win::dpi` 9 条测试保证行为不变，另外真实路径在 Windows 10/11 上由忽略测试与 `dpi_helpers_are_safe_on_invalid_handles` 覆盖。

## P2#14 service_shutdown 与 quit_app 重复 + 主线程同步等待

- 核对结论：**确认存在（其中「最坏 8s」的前提已被 service-p0 的 bridge.rs 改成主线程最多 1.5s）**。修前 `commands.rs` `service_shutdown` 与 `quit_app` 前半段都只有 `bridge.shutdown()`；`quit_app` 是同步 Tauri 命令，在 UI/主线程上等。
- 改动：
  - `src-tauri/src/commands.rs:111-118` 新增 `pub(crate) fn shutdown_bridge(&Bridge)`：四条退出路径（RPC、quit_app、托盘退出、关窗）唯一的收尾入口。
  - `commands.rs:120-131` 新增 `pub(crate) fn quit_after_shutdown(&AppHandle, Arc<Bridge>)`：后台线程 `shutdown_bridge → app.exit(0)`，主线程立即返回；Tauri 2.12.5 的 `AppHandle::exit` 内部走 `runtime_handle.request_exit`，可从任意线程调用（已核对 tauri-2.12.5/src/app.rs:581 与 runtime handle 实现）。
  - `commands.rs:133-147`：`service_shutdown` 克隆 Arc 后 `std::thread::spawn(shutdown_bridge)` 立即返回；`quit_app` 只剩一行 `quit_after_shutdown(&app, Arc::clone(&bridge))`。
  - `src-tauri/src/tray.rs:72-79` 托盘「退出」不再自己 `shutdown + app.exit`，改调同一 helper；`src-tauri/src/lib.rs:101-105` 关窗且未开托盘最小化时调 `shutdown_bridge`，不再各写一份。
- 不变量：`app.exit(0)` 一定在 `shutdown_bridge` 返回后执行；即使进程抢先退出，bridge 已无条件关 stdin，引擎靠 EOF 跑完有界清理（service-p0 报告 A14 已论证）。`bridge.shutdown()` 自身幂等（shutdown_sent AtomicBool + child mutex 取走），RPC 与 quit 双发无害。
- 验证：`cargo check --manifest-path C:/Code/PadLend/src-tauri/Cargo.toml` 通过、`cargo test --manifest-path src-tauri` **12 passed / 2 ignored**。AppHandle 需要真实 Tauri 运行时才能构造，去重函数本身没有单测；行为要点（后台线程再 exit、四条路径共用）靠上述编译 + 代码审阅覆盖，真机退出路径仍需手工点一次。

## P3 托盘头注释与实际动作不一致 / 死代码

- 核对结论：**确认存在**。修前 tray.rs 第 1 行写「动作统一以事件交给前端编排」，但 `quit` 与 `open-logs` 在壳内直接处理并 `return`，从不 `emit("tray:action")`。`shell_log.rs` 逐个函数核对后都有调用方（`init/log_path/log_dir/write_line` 与宏），没有可删的死代码。
- 改动：`tray.rs:1-5` 注释改为如实描述「默认走 tray:action；退出与打开日志目录两个例外在壳内直接处理」；`quit` 分支改走 P2#14 的 `quit_after_shutdown`（行为仍是退出，但不在托盘事件线程等引擎）。
- 前端遗留（**我无权改 src/**，请 lead 转给前端 agent）**：`src/store/events.ts:26-42` 的 `handleTrayAction` 仍有 `'open-logs'`（`actions.openPath('logs')`）与 `'quit'`（`actions.quitApp()`）两个 case。由于后端在这两个 id 上不再 emit，它们是**不可达死代码**，可以删；删之前请确认没有其它 emit 源（当前只有 tray.rs 发 `tray:action`）。

## P2#9 三份 join_with_timeout 去重（lead 追加）

- 核对结论：确认存在三份语义相同的「轮询 is_finished + 超时 detach」：keyboard_hook.rs 本地 fn、hotkeys.rs 本地 fn、rawinput.rs stop() 内联循环（轮询 5ms，超时放弃 join）。
- 改动：新建 `padlend-core/src/win/join.rs`，`join_with_timeout(handle, timeout) -> bool`（join.rs:20-30）为唯一实现；`win/mod.rs:8` 加 `pub(crate) mod join;`；调用点：
  - `hotkeys.rs:43`（import）+ `hotkeys.rs:696`（stop）；
  - `keyboard_hook.rs:48` + `686`（install 失败收尾）、`702`（install 超时）、`726`（uninstall）、`733`（看门狗）；
  - `rawinput.rs:29` + `197`（stop）。
  语义保持不变：返回 true 表示已结束并 join，false 表示超时且句柄已 drop（detach），各调用方照旧决定日志。
- 验证：三模块测试全绿；编译期即证明没有第四份实现残留（grep `join_with_timeout` 仅 join.rs 定义 + 上述调用点）。

## 验证汇总

- `cargo check --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml --tests`：**Finished**（含 bins/main.rs）。
- `cargo check --manifest-path C:/Code/PadLend/src-tauri/Cargo.toml`：**Finished**。
- `cargo test --lib win::hotkeys::` 20 passed / 1 ignored；`win::keyboard_hook::` 20 passed / 2 ignored；`win::rawinput::` 3 passed；`win::dpi::` 9 passed / 2 ignored；`win::` 合计 **127 passed / 8 ignored / 0 failed**。
- `cargo test --manifest-path padlend-core --lib` 全量：**691 passed / 2 failed / 10 ignored**，2 条失败均在他人范围且由他人改动引起：`config::tests::validate_and_validate_tree_report_the_same_problems`（配置校验文案不一致）与 `service::serializers::tests::orientation_bucket_prefers_width_over_orientation_bit`（宽度优先判定），与 win/* 改动无关（win:: 子集全绿，且这两处在 service/config 文件）。修复批次期间 api.rs 一度因他人改动编译失败，恢复后本报告所有测试均在实际工作区跑出。
- `cargo test --manifest-path src-tauri/Cargo.toml`：12 passed / 2 ignored。
- 未做：release 构建、git 写操作、前端改动。验证过程中曾在临时目录拷贝 core 做独立编译（现已清理），工作区未留下临时文件。

## 残余风险 / 建议（本轮未改）

1. 热键跨管理器：B5-1 的世代隔离只覆盖**同一个 HotkeyManager** 的 stop→start。引擎重建时 `install_hotkeys` 会丢掉旧 manager、新建一个（新的 thread_id Arc），若旧线程 join 超时被 detach，它仍持有系统热键，新 manager 的 RegisterHotKey 可能因同组合已注册而失败（旧线程收到过 WM_QUIT，通常很快释放）。彻底解法是进程级「热键线程唯一」守卫，改动更大，未在本批做。
2. install 超时后 join 1s 仍活着的线程会 detach 并自行收尾（stop 已置位 + 已投 WM_QUIT），`health.thread_alive` 阻止再次 install；若该线程卡死在 Win32 调用里，钩子可能继续存在到进程结束——这是与旧行为相同的极端情况，但现在上层至少不会再「无声地以为没装钩子」。
3. 托盘退出现在由后台线程 `app.exit`；退出后 bridge 的后台 60s 看门狗线程随进程消失，引擎靠 stdin EOF 有界收尾（与 service-p0 A14 结论一致）。真机仍需验证：点托盘退出、关窗、RPC 三条路径都能正常结束且遮罩释放。
4. DPI WARN 与 main.rs:81 的 `[warn]` 在回退时各打一行；若要合并，需要改 main.rs（本批未授权），收益不大。
5. `src/store/events.ts` 的两个不可达 case（见 P3）建议前端 agent 删除；`quit_app` 现在立即返回，前端 `actions.quitApp()` 若依赖 invoke 结束后才做 UI 收尾，需要知道进程可能在下一次事件循环才真正退出。
