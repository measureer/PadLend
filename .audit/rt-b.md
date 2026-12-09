# 范围

padlend-core/src/logic/router.rs:4701-9252（只读审计；4701-5891 为 Router 生产代码，5897-9251 为 `#[cfg(test)]` 测试模块。为判定一致性另读了 1103-1140、1620-1660、2050-2100、2860-3110、4218-4300、4400-4700 作为上下文，未改动任何源文件）。

## 高

- [padlend-core/src/logic/router.rs:5543] 键盘下发失败时返回 suppress=false，但 prepare_key 已按 suppress=true 记账（5561-5567 只把「放行」的键写入 passed_keys）：按下漏给 Windows、抬起仍被吞，PC 侧该键永久处于按下。证据：`"return (false, hotkey);"`。影响：socket 抖动或写失败期间会出现卡键（左 Alt/字母全变菜单键），与 5551-5554 声明的不变量直接矛盾。
- [padlend-core/src/logic/router.rs:4924] connect_in_progress 在看护周期内置位，只有 connect_once 正常走到 4998 才清零；connect_once 里 session.start/reconnect panic 会被 supervisor 的 guard_thread_step（2092）吞掉，标志永久为 true，4921 的 `&& !inner.connect_in_progress` 使 connect_due 永远为假。证据：`"inner.connect_in_progress = true;"`。影响：一次连接期 panic 后路由器永久停在 FAULT、不再自动重连，直接抹掉 P0-4 线程护栅的意义（测试只注入了 health panic，未覆盖连接路径）。
- [padlend-core/src/logic/router.rs:5365] poll_pointer_speed 在 link_probe 成功后直接 return，ensure_pointer_speed 永不调用；注释却承诺「只要 adb 还通就继续做 pointer_speed 复查」。证据：`"只要 adb 还通就继续做 pointer_speed 复查"`。影响：pointer_speed 被应用改坏后不再每 10s 自动纠正，函数名与常量 POINTER_SPEED_POLL_S 所述行为整体消失；SessionPort::ensure_pointer_speed 随之成为死接口。

## 中

- [padlend-core/src/logic/router.rs:5235] check_desktop 先把 desktop_sig 写成新签名再 refresh，refresh 失败直接 return：同一拓扑签名不会再触发，失败一次即永久不重试；且跳过 reload_monitors、validate_placement 与 Captured 下的 begin_return。证据：`"inner.desktop_sig = Some(signature.clone());"`。影响：monitor_signature 内部的 reload_monitors(2949) 已刷新显示器缓存而外轮廓段仍是旧的，显示器热插拔失败一次后摆位/角落裁决长期用旧拓扑，接管也不会被交还。
- [padlend-core/src/logic/router.rs:5009] connect_once 在持有 inner 锁的块内调用 emit_metrics（5009/5013/5053），与 4968-4969 注释「必须在释放 Inner 锁之后做」及测试 supervisor_metrics_run_outside_inner_lock 相反。证据：`"self.emit_metrics(&mut events);"`。影响：连接/重连时把进程 CPU/内存采样 + 256 条延迟排序放进 1kHz 输入线程要抢的锁里，正是该注释要避免的停顿。
- [padlend-core/src/logic/router.rs:5414] recover 的转屏重建用 candidate.xscale_or_one()，漏掉 model_scale()；apply_facts:5185 与 ensure_estimator:2989 都用 self.model_scale(...)。证据：`"candidate.xscale_or_one(),"`。影响：重连恰逢转屏时 motion.px_per_count 校准被覆盖成 Android xscale，正是 5180 注释声明要避免的回归。
- [padlend-core/src/logic/router.rs:5177] apply_facts 仅按 width/height/orientation 判 changed，未变时提前 return 且不回写 inner.facts：换一台同分辨率的平板（serial 变）或仅改 density/xscale 时 facts 仍是旧的。证据：`"if !changed {"`。影响：save_warp_ratio 会记到旧 serial、xscale 变更不重建估计器，RPC/GUI 读到的 serial 也可能是上一台设备。
- [padlend-core/src/logic/router.rs:5729] ensure_keymap 只构造一次，update_config(1628) 既不重置 keymap_loaded 也不重建 1418 的 passthrough_vks：设置页改 keyboard.passthrough_keys 必须重启才生效，与 cfg 字段注释「保存后…立刻生效」(1572-1573) 不一致。证据：`"if inner.keymap_loaded {"`。影响：键位透传列表的热更新静默失效（forward/suppress 这类逐事件读的开关不受影响）。
- [padlend-core/src/logic/router.rs:5160] 换设备分支重置 warp_ratio/entry 状态，却漏掉 burst_factor（按设备实测的大计数放大倍率，见 4479-4484）。证据：`"if facts.serial != old.serial {"`。影响：从 CGA-W00（≈1.8x）换到线性平板后，入口纠偏按旧倍率折算计数，首轮偏差被 4530 的 [1.0, MAX] clamp 放大，只能靠后续轮次收敛。

## 低/可疑

- [padlend-core/src/logic/router.rs:5314] reanchor_placement 手工重写了 2891 corner_priority 的解析（摆位优先、配置 edge 兜底），同概念两份实现。证据：`"None => self.config_edge_opt(),"`。影响：后续改角落优先级时只改一处会漂移。
- [padlend-core/src/logic/router.rs:5464] 入参已判非空、上限 4096，truncate_utf8 不可能返回空串，payload.is_empty() 是不可达分支。证据：`"if payload.is_empty() {"`。影响：死代码，阅读时误以为存在「截断后为空」的合法路径。
- [padlend-core/src/logic/router.rs:5870] load_winmm_timer 每次 timer_period_begin/end 都 LoadLibraryW+GetProcAddress 且从不 FreeLibrary；注释称「句柄泄漏一次可忽略」，实际每次进出接管各加一次模块引用。证据：`"let module = unsafe { LoadLibraryW(PCWSTR(module_name.as_ptr())) }.ok()?;"`。影响：频繁接管时 winmm 引用计数无界增长，且每次重复解析导出地址。
- [padlend-core/src/logic/router.rs:5094] C::CONSECUTIVE_WRITE_FAILURES 同时充当写失败(4875)、健康检查(5094)、adb 链路(5369)三种阈值，同常量三义。证据：`"if inner.health_failures >= C::CONSECUTIVE_WRITE_FAILURES {"`。影响：调任一阈值会同时改变另外两条降级路径。
- [padlend-core/src/logic/router.rs:4763] sender_frame 每帧无条件对 messages 做三次遍历（1 次 count + 2 次 sum）只为 rdebug，而 rdebug 的开关判断在宏内（701-707），三行统计在宏外。证据：`"let bursts = messages.iter().filter(|message| message.burst).count();"`。影响：1000Hz 出帧路径在非 debug 下也白扫三趟。
- [padlend-core/src/logic/router.rs:6581] 测试替身 FakeDesktop::resolve_corner 复制了生产端 win/desktop.rs:545-571 的裁决算法与 CORNER_DIRECTION_RATIO，靠手工同步。证据：`"let ratio = f64::from(top_score - second) / f64::from(top_score.max(1));"`。影响：裁决规则一改，角落相关测试仍会对旧算法通过。

## 确认未使用符号

- [padlend-core/src/logic/router.rs:361] SessionPort::ensure_pointer_speed 在 router 生产代码中已无调用者（5364 改调 link_probe）；实现留在 tablet/session.rs:1235 与 tablet/simulated.rs:373，只被测试替身触达。证据：`"fn ensure_pointer_speed(&self) -> Option<Result<(), RouterError>> {"`。
- [padlend-core/src/logic/router.rs:6360] FakeSession::ensure_pointer_speed_calls 只自增，全文件无读取或断言（grep 仅 6059 声明与 6360 写入）。证据：`"self.ensure_pointer_speed_calls.fetch_add(1, Ordering::SeqCst);"`。
- [padlend-core/src/logic/router.rs:6049] FakeSession::reconnect_error 只在 6353 被读，测试里没有任何写入点（无 setter、无直接赋值），Err 分支永远不可达。证据：`"reconnect_error: Mutex<Option<ErrorCode>>,"`。

## 跨文件契约

- [padlend-core/src/logic/router.rs:1103] RouterEvent 只有 State/Metrics/Orientation/Clipboard 四个变体，没有 placement/desktop 事件；check_desktop→reanchor_placement(5322-5333) 会静默把 inner.placement 换成新边段、offset=0.5（保留 scale），引擎只在 RPC 快照里序列化 placement（padlend-core/src/service/engine.rs:1438、2233）。证据：`"enum RouterEvent {"`。影响：多显示器热插拔后前端缓存的摆位会一直显示旧边段/旧监视器，直到用户手动重拉。
- [padlend-core/src/logic/router.rs:5450] 入站剪贴板没有长度上限（平板文本原样推给 GUI），而出站 inject_clipboard 按 4096 字节截断（5458 注释「最多 4KB」）。证据：`"events.push(RouterEvent::Clipboard(text.to_string()));"`。影响：两侧契约不对称，超大入站文本会整串进入 JSON 事件与前端，缺少与出站一致的 4KB 约定。
