# PadLend padlend-core/src/win/ 只读审计报告

- 审计对象：C:\Code\PadLend（Rust 引擎 padlend-core 2.7.1，Windows sidecar）
- 范围：padlend-core/src/win/ 全部 10 个文件（约 6.1k 行）
- 方式：纯静态审计，未修改任何源文件，未运行被测程序（只用 grep/read 交叉核对调用点）
- 分级：高 = 功能错误 / 进程级破坏 / 不可恢复状态；中 = 特定条件下功能异常、明显性能或资源缺陷、契约与实现不一致；低 = 可维护性、诊断误导、理论风险
- 已知无需复核（用户已核）：hotkeys.rs 与 src/lib/hotkeys.ts 的键名映射一致；resolve_corner 与 src/lib/geometry.ts 一致
- 统计：高 5 条、中 20 条、低 27 条

| 文件 | 行数 | 问题（高/中/低） |
|---|---|---|
| mod.rs | 10 | 0 / 0 / 0 |
| buttons.rs | 128 | 0 / 0 / 0 |
| process.rs | 124 | 0 / 0 / 0 |
| double_tap.rs | 248 | 0 / 0 / 1 |
| rawinput.rs | 457 | 0 / 3 / 5 |
| dpi.rs | 536 | 0 / 1 / 4 |
| hotkeys.rs | 1072 | 2 / 2 / 4 |
| desktop.rs | 1090 | 0 / 3 / 4 |
| keyboard_hook.rs | 1176 | 2 / 2 / 4 |
| mask.rs | 2365 | 1 / 9 / 5 |

---

## 一、高

### H1 hotkeys.rs:509-519 —— RegisterHotKey 未加 MOD_NOREPEAT，长按热键连续触发接管/交还

    fn register(&self, hotkey_id: i32, modifiers: u32, vk: u32) -> bool {
        match unsafe { RegisterHotKey(None, hotkey_id, HOT_KEY_MODIFIERS(modifiers), vk) } {
            Ok(()) => true,
            ...

系统在未设置 MOD_NOREPEAT（0x4000）时，按住热键会以键盘重复率持续投递 WM_HOTKEY（约 2~30 次/秒）。而 HotkeyRouter::dispatch（hotkeys.rs:399-415）只按 id 调回调、没有任何节流（全文件 grep MOD_NOREPEAT|repeat|重复 零命中）：

    pub fn dispatch(&self, hotkey_id: i32) {
        let Some(callback) = self.handlers.get(&hotkey_id) else { ... };
        match catch_unwind(AssertUnwindSafe(callback)) {

- 影响：配置里的接管键与交还键都是开关语义（engine.rs:782-853 注册 takeover / release 回调），按住 1 秒就是 takeover → release → takeover …，表现为遮罩闪烁、adb 会话反复建立/断开、WM_HOTKEY 队列积压。用户按住热键是常态，不是理论风险。
- 建议：HOT_KEY_MODIFIERS(modifiers | 0x4000)，并在 dispatch 里再做一层「同 id N ms 内忽略」的兜底。

### H2 hotkeys.rs:557-569、616、700-720 —— 停止/启动竞态把新线程刚注册的热键注销掉

HotkeyCleanup 与 manager 共享同一个 Arc<Mutex<Vec<i32>>> registered；新线程在 start() 里整体覆盖：

    // hotkeys.rs:616
    *lock(&self.registered) = Vec::new();

旧线程的收尾是「取走当前内容再逐个 UnregisterHotKey」：

    let ids = std::mem::take(&mut *lock(&registered));
    for id in ids { api.unregister(id); }

- 触发条件：stop() 的 join_with_timeout 超时（hotkeys.rs:646-660）后线程被 detach，紧接着 start() 起新线程并注册 id；旧线程随后退出，mem::take 拿走的是新线程的 id 列表并全部注销。
- 影响：热键静默失效（hotkeys 的计数看着正常，系统层面已注销），用户按接管键毫无反应，只能重启应用。与 H1 叠加更易发生。
- 建议：registered 按线程世代隔离（每线程持有自己的 id 列表，收尾只注销自己那份），或用 thread_id 做 compare-and-swap。

### H3 keyboard_hook.rs:665-677 + 639-645 —— install() 超时分支不回收线程，健康位与返回值矛盾

        match ready_rx.recv_timeout(INSTALL_TIMEOUT) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                if let Some(handle) = self.thread.take() {
                    let _ = join_with_timeout(handle, JOIN_TIMEOUT);
                }
                Err(err)
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                Err(HookError::InstallTimeout)
            }
        }

- Timeout / Disconnected 分支既不 take 也不 join：self.thread 仍是 Some，而线程可能只是 SetWindowsHookExW 慢（keyboard_hook.rs:791 之后才 ready.send(Ok)），随后照样 shared.set_hook(hook) + health.set_installed(true)。
- 结果：install() 返回 E200，上层（engine.rs）按失败进 FAULT 并 release，但低级键盘钩子已经装上且仍在吞键 —— PC 键盘看起来"死了"，UI 显示"已交还"。
- 幂等判据不一致：install() 开头用 if self.thread_alive()（keyboard_hook.rs:639），读的是 HookHealth.thread_alive 原子位而不是 JoinHandle::is_finished()。超时后线程若已退出，该位被 ThreadCleanup 置 false，但 self.thread 仍是旧句柄 → 再 install() 会把旧 JoinHandle 直接丢弃（detach）并复用同一 shared；若旧线程还没退出，则第二次 install() 直接返回 Ok(()) 而实际没有钩子。
- 建议：超时分支与 Ok(Err) 一样先 stop.set() 再 take + join；幂等判据改用 JoinHandle::is_finished()；健康态用三态（未安装/安装中/已安装）。

### H4 keyboard_hook.rs:688-691、785 —— 陈旧 thread_id 会把 WM_QUIT 投给被复用的无关线程

            let thread_id = self.shared.thread_id();
            if thread_id != 0 && !self.api.post_thread_message(thread_id, WM_QUIT) {

thread_id 只在钩子线程启动时写入一次：

    let thread_id = api.prepare_message_queue();
    shared.thread_id.store(thread_id, Ordering::Release);

线程退出、uninstall()、reinstall 都从不把它清零（全文件仅一处 store）。

- 影响：uninstall() 在 handle.is_finished() 为 false 时用该 id 投 WM_QUIT；若线程早已退出、TID 被系统回收给同桌面的其它进程线程，这条消息会投进别人的消息循环，可能直接终止一个无关线程。TID 复用是常态，属"低概率、不可恢复"。
- hotkeys.rs:646-660 的 stop() 同样只丢 thread_id 不复位，是同一类缺陷。
- 建议：ThreadCleanup 里 compare_exchange(tid, 0) 清零；PostThreadMessageW 前同时确认句柄未完成与 tid 非 0。

### H5 mask.rs:731-753、705-714 —— 孤儿遮罩清理只按窗口类名+标题就 TerminateProcess

    if !gone && !api.terminate_process(pid) {
        eprintln!("[mask] 无法终止孤儿 sidecar pid={pid}（可能已退出）");
    }

判定条件只有 FindWindowW(WINDOW_CLASS_NAME, WINDOW_TITLE) + pid != 自己（mask.rs:732-736），不校验进程镜像路径、启动时间、父进程。

- 影响：同机第二个 PadLend（用户故意开两个，或 GUI 判定"上一个 sidecar 已死"但实际它正在启动/正忙）会被 TerminateProcess 直接杀掉，跳过它自己的 UnhookWindowsHookEx、ClipCursor(None)、恢复光标、恢复平板指针速度等收尾。结果可能是屏幕光标被锁在 1px 边缘条里、平板指针速度停在 2.5x。
- 建议：动手前 QueryFullProcessImageNameW 比对镜像路径；或只发 WM_CLOSE + 等待，超时也不 Terminate，改为在 UI 上报「发现疑似残留实例」。

---

## 二、中

### M1 rawinput.rs:54-56、85-86、294-297 —— 全局 HANDLER 从不清空

    static HANDLER: std::sync::Mutex<
        Option<Arc<dyn Fn(crate::decode::MousePacket) + Send + Sync>>,
    > = std::sync::Mutex::new(None);

只有 start_with 写、on_raw_input 读；stop()（rawinput.rs:142）与 Drop（rawinput.rs:179）都不清空（全 crate grep HANDLER 仅 3 处）。

- 影响：① handler 捕获的 service/router 状态被永久保活，停止后仍不释放；② 先 start_with(handler) 再 start()（计数/调试模式）时，线程仍回调旧 handler，MousePacket 被投进已停止的 router。
- 建议：stop()/Drop 里 *slot = None；或把 handler 挂进 Stats，去掉全局静态。

### M2 rawinput.rs:294-297 —— 每个鼠标事件都拿全局互斥锁 + Arc::clone

    let handler = {
        let slot = HANDLER.lock().unwrap_or_else(|err| err.into_inner());
        slot.clone()
    };

1000Hz 鼠标 = 每秒 1000 次锁进出 + 原子增减，且在 Raw Input 窗口过程线程上。锁内没有调回调（不会死锁），但锁本身在热路径。

- 建议：ArcSwap / RwLock 读，或按 M1 把 handler 挂到 Stats（一次 GetWindowLongPtr 即可）。

### M3 rawinput.rs:381、204-210 —— 用裸指针伪造 &'static Stats

    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(&stats) as isize);
    ...
    fn stats_of(hwnd: HWND) -> Option<&'static Stats> {
        let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as usize;
        Some(unsafe { &*(raw as *const Stats) })
    }

生命周期由"窗口在本线程内销毁、且 Arc<Stats> 比窗口活得久"隐式保证（rawinput.rs:380 注释承认）。当前单线程安全，但 'static 是假的：HWND 一旦被别的线程用于 SendMessage，或窗口晚于 Arc 释放，就是 UAF。

- 建议：Into_raw/From_raw 成对管理，或让 stats_of 返回 &Stats 而非 'static。

### M4 rawinput.rs:389-392 —— RegisterRawInputDevices 失败时不销毁窗口

    if let Err(err) = RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) {
        let _ = ready.send(Err(format!("RegisterRawInputDevices 失败：{err}")));
        return Err("RegisterRawInputDevices 失败".to_string());
    }

对比正常退出路径（rawinput.rs:411-421）先 RIDEV_REMOVE 再 DestroyWindow。错误路径直接 return，窗口靠线程退出时由系统回收（同线程拥有的窗口会随线程销毁），不是永久泄漏，但两条路径不对称，回收前窗口过程仍可被投递消息。

- 建议：错误路径显式 DestroyWindow + 清 GWLP_USERDATA。

### M5 rawinput.rs:162-174 —— stop() 2ms 忙等轮询

    while !join.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }

最长 2s、约 1000 次唤醒；超时后 drop(join) detach，线程仍持有 Arc<Stats>，与"已停止"语义不符。

- 建议：PostThreadMessageW(WM_QUIT) 后直接 join（线程保证会退），或把间隔提到 10~20ms。

### M6 dpi.rs:328-359 —— "DPI 感知已设置"缓存把 System-Aware 也记成成功

    /// 首次成功后直接返回 true …调用方拿到的语义「本进程现在是 Per-Monitor V2」反而更准确
    static AWARENESS_SET: AtomicBool = AtomicBool::new(false);
    ...
    pub fn set_dpi_awareness_with(api: &dyn DpiApi) -> bool {
        if api.set_awareness_context_v2().is_ok() {
            return true;
        }
        api.set_legacy_aware().is_ok()
    }

注释声称调用方拿到的语义是"本进程现在是 Per-Monitor V2"，但 V2 失败后回退的 SetProcessDPIAware() 是 System-Aware，同样返回 true 并被缓存。调用方（main.rs:81）只在 false 时打印警告，于是进程静默处于 System-Aware。

- 影响：多显示器不同缩放（150% + 100%）时 GetMonitorInfoW / GetCursorPos 返回虚拟化逻辑坐标，遮罩尺寸位置错位、segments_at 命中错误边段 —— 正是 mask.rs:344-345 注释声称已消除的那类故障。
- 建议：区分 PMv2 / SystemAware / 失败三态，只在 PMv2 时缓存；SystemAware 也要在 stderr 与 UI 上提示。

### M7 dpi.rs:286-299、302-316 —— 每次 DPI 查询都重新 GetProcAddress

模块句柄有 OnceLock 缓存（dpi.rs:276-283），但导出符号每次调用都解析一次，与模块文档「导出函数首次调用时解析并缓存（对应 Python lru_cache）」（dpi.rs:17-18）不符。get_monitor_dpi 还在 desktop.rs:306-339 的 EnumDisplayMonitors 回调里被调用，每次建窗/枚举都可能触发。

- 建议：static ONCE: OnceLock<Result<F, Err>>。

### M8 mask.rs:296-301、1317-1336 —— set_cursor 吞错，cursor_hidden 记账与真实状态脱节

    fn set_cursor(&self, handle: Option<isize>) -> Result<(), MaskError> {
        let cursor = handle.map(|raw| HCURSOR(raw as *mut c_void));
        let _ = unsafe { SetCursor(cursor) };
        Ok(())
    }

永不返回 Err，所以 hide_cursor（mask.rs:1317-1326）永远把 public.cursor_hidden 置真、show_cursor 永远当成功。真隐藏只发生在遮罩窗口自己的 WM_SETCURSOR（mask.rs:574-593 + refresh_all_cursors，mask.rs:1362-1368）；从 router 线程 SetCursor 得到的形状会被指针下窗口的下一次 WM_SETCURSOR 立即覆盖。注释 mask.rs:314-317 称它为「WM_SETCURSOR 之外唯一的隐藏入口」，与能力不符。另外 destroy_window（mask.rs:432-435）与 hide()/release() 都没有在遮罩线程上补 SetCursor(arrow)，遮罩销毁后若指针未移动，可能停在空光标上。

- 建议：删掉跨线程隐藏，只保留遮罩线程的 WM_SETCURSOR + refresh；或在销毁任务里（遮罩线程上）显式 SetCursor(IDC_ARROW)。

### M9 mask.rs:1023-1073、1146-1182 —— 持 public 锁同步等待遮罩线程，最坏 5s × 显示器数

show() / hide() / release() 全程持 public 锁，内部 destroy_one → run_on_mask_thread → recv_timeout(thread_timeout = 5s，mask.rs:1252)。release() 对每个窗口各等一次：

        for hwnd in windows {
            self.destroy_one(hwnd);
        }

遮罩线程一旦卡住（SetWindowPos/ShowWindow 被 DWM 或开始菜单卡住，mask.rs:1104-1106 注释描述的现场），三屏就是 15s；这段时间 watchdog_tick（mask.rs:1529-1535 也要 public 锁）与 router 的接管/交还全部阻塞。

- 建议：第一次超时后把剩余窗口全部改走"跨线程 hide + WM_CLOSE"快速路径；public 锁只保护状态字段，不覆盖等待。

### M10 mask.rs:1077-1083 —— 复用旧遮罩窗口时不再枚举显示器

        if !self.windows_snapshot().is_empty() {
            self.reassert_topmost();
            return Ok(());
        }

只在"没有窗口"时才 monitor_rects()。两次接管之间插拔显示器、改分辨率、改主屏，第二次接管直接复用旧窗口 + 旧尺寸，只重新置顶。

- 影响：遮罩没盖住新增显示器（PC 光标在那里重新可见），或盖住已断开的区域；ClipCursor 仍按旧段计算。
- 建议：缓存上次枚举的显示器集合并与当前值比较，不一致就销毁重建；或处理 WM_DISPLAYCHANGE。

### M11 mask.rs:491-494 —— window_topmost 永不返回 None，None 契约失效

    fn window_topmost(&self, hwnd: isize) -> Result<Option<bool>, MaskError> {
        let style = unsafe { GetWindowLongPtrW(hwnd_of(hwnd), GWL_EXSTYLE) };
        Ok(Some((style as u32 & WS_EX_TOPMOST) != 0))
    }

GetWindowLongPtrW 失败返回 0（不再有可判断的错误码），于是"读不到"（窗口已销毁、hwnd 无效）被当成"确定未置顶"。

- 影响：topmost_state()（mask.rs:1371-1376）与 configure_mask_window（mask.rs:422-428）对无效窗口反复重试置顶并打印误导日志；diagnose() 的 topmost= 无法区分"未置顶"与"读不到"。
- 建议：SetLastError(0) 后再读并检查错误码，或改用 GetWindow(hwnd, GW_HWNDPREV) 判定 z 序。

### M12 mask.rs:1427-1435、1385-1424 —— 每次 show() 派生看门狗线程，停止只丢 Sender 不 join

    fn stop_watchdog(&self) {
        // 不 join：看门狗 tick 要抢 public 锁，而调用方正持有它（Python 同样只置停止位）。
        let mut slot = lock(&self.watchdog);
        if let Some(mut watchdog) = slot.take() {
            watchdog.stop.take();
        }
    }

start_watchdog 里 Ok(_handle) 直接丢弃 JoinHandle（mask.rs:1417-1420）。每次接管/交还各一次 CreateThread，旧线程可能在下一次 start_watchdog 之后才真正退出（alive 是异步置 false）。

- 建议：改为常驻线程 + 原子 active 位 + Condvar；或至少在新线程把 alive 置 false 后 join 一次。

### M13 desktop.rs:173-211 —— free_runs 逐像素扫描，O(周长 × 显示器数)

    let mut along = along_start;
    while along < along_end {
        let blocked = monitors.iter().any(|other| { ... other.rect.contains(line, along) ... });
        ...
        along += 1;
    }

4K 屏 2160 高 × 三屏 × 四条边 ≈ 每轮 refresh 26k 次迭代，每次再线性扫 3 台显示器。desktop.rs:171-172 把逐像素当作"设计文档 6.3.3 的原始口径"，但同样语义可用区间差集在 O(显示器数 log 显示器数) 内算出。

- 影响：拓扑变化/启动时一次性开销（十几万次 Rect::contains），低端机 + 6 屏有可感知卡顿。
- 建议：收集每条边线上所有显示器的覆盖区间，排序后做差集。

### M14 desktop.rs:508-527 —— segments_at_with_band 每个鼠标事件分配 Vec + monitor_by_handle 线性查找

    pub fn segments_at_with_band(&self, x: i32, y: i32, band: i32) -> Vec<EdgeSegment> {
        let band = band.max(0) as i64;
        let mut found: Vec<EdgeSegment> = Vec::new();
        for seg in &self.segments {
            let Some(monitor) = self.monitor_by_handle(seg.monitor_handle) else { continue; };
            let line = edge_line(monitor, seg.edge) as i64;

调用点：router.rs:2668、router.rs:2775（每次鼠标事件）、router.rs:2642（方向预热）→ 1000Hz 下每秒上千次小 Vec 分配 + 每段一次线性查找 + 每次重算 edge_line。

- 建议：EdgeSegment 旁挂预计算的 (line, span_start, span_end) 表；或复用缓冲区 / SmallVec。

### M15 desktop.rs:306-339 —— 枚举回调里 DLL 加载 + GetProcAddress，且 extern 回调无 catch_unwind

monitor_enum_proc 内调 dpi::get_monitor_dpi(handle) → 首次触发 LoadLibraryW(shcore.dll) + GetProcAddress（见 M7）。EnumDisplayMonitors 回调里做 loader 操作有 loader lock 死锁/长延迟风险。所有 extern "system" 回调（desktop.rs:306、rawinput 的 wndproc、mask.rs:574-593）都没有 catch_unwind：Rust 2021 下 panic 穿过 FFI 边界是 UB（实际多半直接 abort sidecar）。当前路径没有显式 panic，但任何 expect 触发都会以 FFI unwind 出现。

- 建议：回调体内 catch_unwind；DPI 查询移到枚举之后统一做。

### M16 keyboard_hook.rs:871-891 —— 看门狗重装失败后静默失活

reinstall_hook 先 shared.take_hook()（此时 hook 已被 unhook）再 set_hook；失败只 health.set_installed(false)，消息循环继续跑，也不置 startup_error。

- 影响：healthy() 变 false（能查出），但线程不退出也不重试；uninstall() 里 health.thread_alive() 为真 → 兜底 unhook 被跳过 → 状态是"线程活着、钩子没了"，键盘直接透传给 PC，UI 可能仍显示接管中。
- 建议：重装失败即 stop + 退出循环（让 healthy() 与线程存活一致），或退避重试。

### M17 keyboard_hook.rs:437-463 —— hook_proc 裸指针解引用缺存活保证

    let current = ACTIVE.load(Ordering::Acquire);
    if current.is_null() { return CallNextHookEx(...); }
    let ctx = unsafe { &*current };
    ctx.health.record_call();

ThreadCleanup（keyboard_hook.rs:568-573）用 compare-exchange 只清自己的槽，依赖"低级钩子回调在安装线程投递"，逻辑成立；但 ACTIVE 是进程级 static，install() 会先 *lock(&self.shared.hook) = None 再写新 ctx，两次 install 之间若旧线程仍在跑，短时间会出现"槽里是 A、钩子是 B"。

- 建议：安装新钩子前确保旧线程已 join（当前靠 thread_alive() 提前返回，见 H3 隐患）。

### M18 mask.rs:349-364 —— monitor_rects 忽略 EnumDisplayMonitors 失败并退回虚拟桌面包围盒

        let _ = EnumDisplayMonitors(None, None, Some(monitor_enum_proc), LPARAM(...));
        if rects.is_empty() {
            eprintln!("[mask] EnumDisplayMonitors 未返回显示器，退回虚拟桌面包围盒");
            rects.push(virtual_desktop_rect());
        }

用包围盒代替逐屏窗口时，显示器之间的内缝也会被遮罩盖住，而 6.3.3 的设计立场是"内缝不吸附、不应被拦"；单窗口跨全部屏幕还会让"每屏一窗"的释放语义（逐屏 WM_CLOSE、逐屏 topmost 回读）失效。失败原因（GetMonitorInfoW 失败）被完全吞掉。

- 建议：枚举失败直接返回 Err 让上层 FAULT，不要降级成一个巨大的窗。

### M19 mask.rs:452-463 —— clip_rect 在"未裁剪"时返回整屏矩形

    fn clip_rect(&self) -> Result<Option<Rect>, MaskError> {
        let mut native = RECT::default();
        if unsafe { GetClipCursor(&mut native) }.is_err() { return Ok(None); }
        Ok(Some(Rect::new(native.left, native.top, native.right, native.bottom)))
    }

GetClipCursor 在没有活动 clip 时把矩形填成屏幕/虚拟桌面矩形而不是失败，所以 diagnose() 的 clip= 永远显示一个矩形，"未锁"与"锁到全屏"不可区分；None 只表示 API 失败。

- 建议：与 public.clip_owned 联合判定，或与虚拟桌面矩形比较后归一化为 None。

### M20 mask.rs:596-622 —— 窗口类注册失败被 OnceLock 永久固化

ensure_window_class 用 OnceLock<Result<(), i64>>：一次非 ERROR_CLASS_ALREADY_EXISTS 的失败会让之后每次 show() 都返回 Err，直到进程重启，没有重试也没有第二次机会。

- 建议：永久错误与临时错误分开缓存，允许重试。

---

## 三、低

L1 hotkeys.rs:646-660 —— stop() 不清 thread_id：thread_id.store(0) 只在 start() 的线程里发生，stop() 后再 start() 前若有代码读它，会拿到上一代 id（同类问题见 H4）。

L2 hotkeys.rs:215-246 —— parse_combo 对 "Ctrl++" 的处理：切出两个空 token，第二个空 token 走 key = Some("+") 分支，不报"多主键"错误；"Ctrl+Alt+S+T" 才报。与前端一致（用户已核），但错误提示不对称。

L3 hotkeys.rs:316-331 —— punctuation_vk 固定 VK_OEM_PLUS 0xBB：非美式布局下 '+'/'=' 的物理键不同，热键落到别的字符键上。

L4 hotkeys.rs:608-614 —— 只有 start() 有 !cfg!(windows) 守卫，keyboard_hook / mask 的等价守卫只存在于文档里；crate 只构建 Windows，实际无影响，但三处不对称。

L5 double_tap.rs —— from_vk 用 0x5B/0x5C 覆盖左右 Win 键，逻辑自洽；仅可读性（未用 VK_LWIN/VK_RWIN 常量名，值相同）。

L6 rawinput.rs:259-288 —— 二次 GetRawInputData 忽略 written：之后用旧的 size 切 bytes（rawinput.rs:285-287），理论上报文变短时会解码到 thread_local 缓冲里上一包的残留字节。

L7 rawinput.rs:402-409 —— GetMessageW 返回 -1 静默 break，不区分 WM_QUIT 与错误，-1 无日志。

L8 rawinput.rs:142-174 —— stop() 超时 detach 后线程仍持有 Arc<Stats>；调用方若在 stop() 后立即 start()，两个线程会短暂同时持有 Raw Input（RIDEV_REMOVE 由旧线程收尾）。

L9 keyboard_hook.rs:336 —— 注释乱码："返回��只表示"（UTF-8 损坏）。

L10 keyboard_hook.rs:444-446 —— HC_ACTION 之外也 record_call：ctx.health.record_call() 在 if n_code == HC_ACTION 之前调用，nCode < 0 时也计数，watchdog_stalled 的判据会被污染。

L11 keyboard_hook.rs:349-354 —— hMod 传 GetModuleHandleW(None)：低级钩子允许 NULL，传模块句柄也正确，记录为已核对。

L12 keyboard_hook.rs:581-591 —— join_with_timeout 5ms 忙等，与 rawinput.rs:162-174、hotkeys.rs:736-746 三份重复实现，应合并成一个工具函数。

L13 desktop.rs:356、dpi.rs:219-225 —— 失败后再读 GetLastError：windows-rs 的 Result 已内部取过错误，再读可能被 monitor_enum_proc 里的 GetMonitorInfoW 覆盖，日志错误码可能不准。

L14 desktop.rs:345-368 —— 枚举失败条件组合判断：if !ok && (!monitors.is_empty() || last_error != 0)，failures 与 ok 可能不同步，最终错误码来自被覆盖的 last error。

L15 desktop.rs:159-167 vs router.rs:6543 —— left - 1 的溢出处理不一致：edge_line 用 saturating_sub(1)，测试替身用 rect.left - 1；仅 i32::MIN 时不同，实际不可能出现。

L16 mask.rs:84、109、112 —— 死常量：WS_EX_TRANSPARENT 仅剩 mask.rs:2195 的断言在用（用常量证明常量未被使用）；GWL_EXSTYLE_INDEX = -20、HWND_TOPMOST_VALUE = -1 全 crate 零引用（grep 仅定义处），实现用的是 windows crate 的 GWL_EXSTYLE/HWND_TOPMOST。

L17 mask.rs:314-317 —— 注释与能力不符（见 M8）。

L18 mask.rs:574-593 —— 遮罩窗口过程不看命中码：WM_SETCURSOR 无条件 SetCursor(None) 并 return 1，不检查 lParam 低位的 HTCLIENT/HTNOWHERE；也不处理 WM_NCHITTEST/WM_MOUSEACTIVATE。点击被吞是设计，但非客户区边缘也返回 1，跳过了 DefWindowProc 的默认光标恢复。

L19 mask.rs:1487-1490 —— drain_mask_tasks 每任务 catch_unwind，但若将来把 sidecar 设为 panic = "abort"（padlend-desktop 已是 abort），该兜底立即失效。

L20 mask.rs:1562-1608 —— topmost_state 在持 work 锁时调 Win32（GetWindowLongPtrW）；一旦阻塞，建窗/销毁任务全部排队。

L21 mask.rs:726-736 —— cleanup_orphan_mask 的 pid == 0 早退：window_process_id 失败返回 0 时直接 return None，孤儿窗口永远不会被清理，连 ClipCursor(None) 也不做。

L22 mask.rs:1005-1018 —— diagnose() 的 clip= 永远非空（见 M19）。

L23 desktop.rs:530-537 —— segment_exists 用 self.segments.contains(seg)（值相等而非 handle 相等）；跨 refresh 后同一物理段值恰好相等才为真，语义正确但与调用意图（router.rs:5257 "摆位还指向现存段"）之间没有额外的 monitor 存活校验。

L24 mask.rs:465-467 —— set_cursor_hidden 只是转发，生产路径几乎只用于记账（M8），属冗余接口。

L25 mask.rs:1293-1315 —— apply_clip 失败不重试：ClipCursor 失败只打日志并清 clip_owned，之后 hide() 不再 ClipCursor(None)，系统里可能仍是上一次的 clip。

L26 desktop.rs:262-272 —— 空显示器时 bounding_box 返回 Rect(0,0,0,0)，调用方若拿它做 ClipCursor 会把光标锁死在 0×0 区域（当前调用点只用于建窗）。

L27 process.rs / buttons.rs / double_tap.rs / mod.rs —— 未发现缺陷（见第六节）。

---

## 四、注释 vs 实现不一致（汇总表）

| 位置 | 注释说法 | 实际实现 |
|---|---|---|
| dpi.rs:330-334 | 幂等缓存后语义是「本进程现在是 Per-Monitor V2」 | V2 失败回退 SetProcessDPIAware（System-Aware）也返回 true 并缓存（M6） |
| dpi.rs:17-18 | 导出函数首次解析后缓存（对齐 lru_cache） | 每次调用都 GetProcAddress（M7） |
| mask.rs:245-249 | window_topmost 读不到返回 None | 永远 Some(bool)（M11） |
| mask.rs:314-317 | set_cursor_hidden_with 是 WM_SETCURSOR 之外唯一的隐藏入口 | 跨线程 SetCursor 会被下一次 WM_SETCURSOR 覆盖（M8/L17） |
| mask.rs:171-172 | 逐像素扫描是"6.3.3 的原始口径" | 语义等价但可区间差集，当前 O(周长×屏)（M13） |
| keyboard_hook.rs:637 | 幂等：线程还活着时直接返回 Ok(()) | 判据是 HookHealth.thread_alive 而非 JoinHandle，超时后两者可能不一致（H3） |
| hotkeys.rs:485 | RegisterHotKey(None, id, modifiers, vk) | 少 MOD_NOREPEAT（H1） |
| mask.rs:640-641 | 5ms 一次 idle 轮询 | 线程无退出条件，200 次/秒唤醒永久存在 |

---

## 五、冗余 / 重复 / 死代码

1. 角落裁决的第三份复制：生产实现是 desktop.rs:545-581，前端是 src/lib/geometry.ts（用户已核一致），而 padlend-core/src/logic/router.rs:6557-6591 的测试替身 FakeDesktop::resolve_corner 重写了整套打分（而不是委托 DesktopMap）：

        scored.sort_by(|left, right| right.0.cmp(&left.0));
        let ratio = f64::from(top_score - second) / f64::from(top_score.max(1));
        if top_score > 0 && ratio > C::CORNER_DIRECTION_RATIO {

   与 desktop.rs 的 f64 版本在 top_score.max(1)（i32 的 1 vs f64 的 1.0）上等价，但三份实现意味着任何一处改常量/改判定都要改三次。用户提示的 router.rs:5314 实际是 corner_priority 的取值：

        let corner_priority = match &old {
            Some(placement) => placement.corner_priority,
            None => self.config_edge_opt(),
        };

   它与 desktop.rs 的 priority: Option<Edge> 参数同源，属于"优先级来源"的第二份复制，不是裁决算法本身。
2. join_with_timeout 三份：keyboard_hook.rs:581-591、rawinput.rs:162-174（手写循环）、hotkeys.rs:736-746。
3. free_runs 逐像素 + compute_exterior_segments 的合并逻辑与 EdgeSegment::contains_along 有部分语义重叠，可合并为"区间差集 + 合并"。
4. 死常量：mask.rs:84 WS_EX_TRANSPARENT、mask.rs:109 GWL_EXSTYLE_INDEX、mask.rs:112 HWND_TOPMOST_VALUE（后两个零引用）。
5. MaskApi::set_cursor_hidden / CursorOps / set_cursor_hidden_with 三层转发，生产路径只用来记一个与实际能力不符的状态位（M8）。
6. desktop.rs:530-537 的 segment_exists / placement_valid 是 contains 的一行包装（保留可读性，非缺陷）。

---

## 六、已核对、确认无问题（避免后续误报/误改）

1. buttons.rs 全模块：is_down 用 state & 0x8000（高位，不是 0x0001 的切换位）；reconcile_sticky = sticky & physical 只清位不造按下；OnceLock<Win32ButtonsApi> 无并发问题。
2. process.rs：GetProcessTimes / GetProcessMemoryInfo 全部 .ok()?；PROCESS_MEMORY_COUNTERS.cb 已填；Instant 单调，elapsed <= 0 / total < prev 都归零。
3. double_tap.rs：只在 down 时判定、非修饰键清 pending，左右成对识别，窗口 400ms。
4. mod.rs：只有 9 个 pub mod。
5. SetWindowsHookExW(WH_KEYBOARD_LL, hook_proc, hmod, 0) + CallNextHookEx(None, ...)：写法合法（低级钩子忽略 hhk），dwThreadId = 0 是正确全局钩子。
6. mask.rs 的建窗/销毁线程归属：run_on_mask_thread + work.epoch 的时序我逐一推演过 —— epoch +1 与 windows.take() 在同一把 work 锁内完成，任务侧"读 epoch + push hwnd"也在同一把锁内完成，两条路径互斥，因此不会出现"超时后无人认领的 topmost 窗口"（mask.rs:1077-1158）。这是本次审计里唯一一个看着像竞态、实际安全的地方，特此记录以免后续误改。
7. mask.rs:1472-1489 drain_mask_tasks 逐个 catch_unwind(AssertUnwindSafe(task.func))，任务 panic 转 MaskError::TaskFailed，不会毒化锁。
8. desktop.rs:545-581 与 src/lib/geometry.ts 一致（用户已核，不重复）。
9. hotkeys.rs:215-331 与 src/lib/hotkeys.ts 一致（用户已核，不重复）。

---

## 七、范围说明 / 未覆盖

- SendInput / JOBOBJECT 在本 crate 内不存在：全 padlend-core/src grep SendInput、JOBOBJECT、AssignProcessToJobObject、LLMHF_INJECTED、dwExtraInfo 均零命中。因此任务点名的「SendInput 注入与低级钩子重入」「JOBOBJECT 指针还原」不适用于 win/（输入侧只有 Raw Input 与 SetWindowsHookEx），按"不适用"处理，未编造条目。
- LLKHF_INJECTED 未检查：event_from_raw（keyboard_hook.rs:152-171）只读 LLKHF_EXTENDED，注入型按键（其它自动化工具、远程桌面）会被同等捕获并转发。本 crate 不注入，故列为观察项；若未来加 SendInput，必须同时加注入标记过滤，否则会自我回环。
- DPI 上下文：padlend-desktop（GUI，Tauri）与 padlend-core（sidecar）是两个进程；sidecar 无嵌入 manifest，DPI 由 main.rs:81 自己在任何窗口创建前声明，顺序正确。M6 的风险来自回退路径，不是顺序。
- 未覆盖：src/logic/*、src/decode.rs、engine.rs 的编排（只在核对调用点与生命周期时引用行号）。
- 本次为纯静态审计，未在真机复现；H1/H3/H4 建议各补一条集成测试（hotkeys.rs 已有 #[ignore] 的真注册用例可扩展）。
