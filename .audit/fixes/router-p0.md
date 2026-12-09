# router 修复报告

范围：PadLend 2.8.0 P0 批 A8–A11（router 输入路径）。唯一改动文件 `padlend-core/src/logic/router.rs`（含同文件 `#[cfg(test)]` 下的单测）。
审计原文：`.audit/AUDIT-2026-12-08.md`（A8–A11），另参考 `.audit/logic2.md`。

## A8 连接期 panic 让 connect_in_progress 永久为真，自动重连彻底失效

- 核对结论：**确认存在**。`tick_supervisor_at`：`connect_due` 要求 `!inner.connect_in_progress`；due 时置 true（原 4924）后调 `connect_once`。`connect_once` 只在 stop_flag 早退（原 4987）和正常返回（原 4998）清零；`connect_attempt` 内的 `session.start()/reconnect()/health()` 一旦 panic，被 `supervisor_loop` 的 `guard_thread_step` 吞掉，标志永真 → `connect_due` 恒假 → 永久 FAULT。
- 根因：复位只写在「正常返回」路径，panic 展开绕过了所有复位点；而该标志是重连的唯一闸门。
- 改动：`padlend-core/src/logic/router.rs:1619-1643` 新增模块级 RAII 守卫 `ConnectInProgressGuard`（`Drop` 里 `lock_inner().connect_in_progress = false`，注释说明 panic 时必然未持 Inner 锁，故 Drop 取锁安全、也不会在持锁时 emit）；`router.rs:5043-5044` `connect_once` 首行挂上 `let _in_progress = ConnectInProgressGuard::new(self);`。原两处显式清零保留（幂等，语义更直白）；看护线程侧的置位逻辑未动。
- 验证：`cargo test --lib router::`；新增 `connect_panic_resets_in_progress_and_reconnects`（router.rs:9363）：设备 facts 缺失 → 进 FAULT → 给 FakeSession 注入一次 `start()` panic → `catch_unwind(tick_supervisor)` 确认 panic 真的发生 → 断言 `connect_in_progress == false` → 恢复 facts 后下一 tick 回到 IDLE。

## A9 键盘下发失败时返回值与 suppress 记账矛盾，PC 侧可能永久卡键

- 核对结论：**确认存在**。`on_key_action` 先在锁内 `prepare_key` 完成 suppress 记账（接管中按下 → `passed_keys.remove(vk)`，放行 → insert），锁外 `send_key` 失败时直接 `return (false, hotkey)`。于是：按下被吞（suppress=true 记账）、下发失败放行给 PC；抬起时 `passed_keys` 里没有该键 → `prepare_key_inner` 按「接管中」返回 true → 抬起被吞。PC 收到 keydown 收不到 keyup → Windows 认为按键一直按着，正是 `PITFALLS 20` 的卡键形态。
- 根因：返回值（放行）与锁内记账（吞掉）在失败分支上没有保持一致，违反「同一按键的按下/抬起必须用同一个决定」。
- 改动：`router.rs:5609-5619` 失败分支先 `if event.down { self.lock_inner().passed_keys.insert(event.vk); }` 回滚成「放行」，再 `note_write_failure` 并 `return (false, hotkey)`；`router.rs:5624-5629` 的不变量注释补上「发送失败一律放行并把 suppress 记账回滚成放行」，与实现一致。抬起事件本身不新增记账（放行键的抬起由 `passed_keys.remove` 命中 → 返回放行）。
- 验证：新增 `send_key_failure_leaves_no_stuck_key`（router.rs:9390）：注入一次键盘写失败 → 0x41 按下返回 false 且 `keys()` 为空 → 0x41 抬起同样返回 false 且不转发 → 对照：正常键 0x42 按下仍返回 true 并转发 1 条。

## A10 交还/故障时发送队列从不清空，已排队报文在全松之后发出

- 核对结论：**确认存在**。`send_mouse_release` 绕过队列直写，但 `begin_return`/`fault`/`abort_capture`/`emergency_stop` 都不清队列；`sender_frame` 的 `drain` 只丢「有位移」的报文，`dx=dy=0` 的按键报文在非接管期照样发出 → 全松之后平板收到旧的按下报告（粘键）或迟到的点击。
- 根因：全松报文与队列报文走两条不同的通路，且没有「作废队列」的同步点；drain 的过滤条件只覆盖位移、漏掉按键。
- 改动：`router.rs:4152-4166` 新增 `fn clear_send_queue(&self)`（与入队共用同一把 Queue 锁；非空时 `rdebug!` 记录丢弃条数）。四个调用点都在全松报文之前：`begin_return` router.rs:3813-3816（state 检查之后立即清）、`fault` router.rs:3153-3154（`release_mask` 之前）、`abort_capture` router.rs:3182、`emergency_stop` router.rs:2302（`send_keyboard_zero` 之前）。`drain` 的过滤条件改为 `if !captured { continue; }`（router.rs:4266-4271），非接管期一律不发 —— 按键报文不再有机会穿过。`send_mouse_release` 保持绕过队列直写（全松必须能穿过一切）。
- 验证：新增 `return_clears_pending_send_queue`（router.rs:9415，交还后队列为空且之后只出全零报文）、`fault_clears_pending_send_queue`（router.rs:9449）、`drain_drops_all_messages_outside_capture`（router.rs:9436，Idle 下排队的按钮报文不得被 drain 发出）。既有 `sender_loop_survives_injected_panics`（router.rs:8482）原先靠「Idle 下空报文会被转发」做 sender 存活探针，A10 之后该行为不再成立，故探针改为先 `capture_manually()` 再投递真实报文（注释已说明原因，断言语义不变）。
- 残余窗口（已知、可接受）：sender 帧在 `drain` 里取出报文之后、`send_mouse_message` 写出之前，若另一线程正好完成 `begin_return` 的全松直写，这一批（≤4 条）仍可能排在松手之后。彻底消除需要让「全松直写」和「报文写出」共用一把锁，改动面超出本 P0 且会影响 1kHz 输入路径，故不在本批处理。

## A11 出口门控的位移补发实际从未送达，两个出口分支行为也不一致

- 核对结论：**确认存在**。`maybe_finish_exit_gate` 超时分支先 `replay_gate_movement(held)` 入队、紧接着 `begin_return` 切 RETURNING，下一帧 `drain` 因非接管期把位移丢掉 → 补发无效；而「真值确认贴边」出口完全不 replay。两处行为不一致，`router.rs` 里「总位移不丢」的注释与事实不符（且该位移从未送达平板，喂给模型反而让模型偏离真实指针位置）。
- 根因：补发被放在「即将交还」的路径上，而交还后 drain 只发接管期报文；两个出口对同一问题做了不同选择，且没有测试覆盖 replay 的到达语义（既有 `exit_gate_times_out_without_truth` / `exit_gate_cancels_on_button_press` 的 held 恒为 0，测不到补发）。
- 改动：统一为「两个出口都不补发」——实现代价最小，且不会让门控期攒下的位移在 RETURNING 之后落到平板。`router.rs:4124-4137` 删掉超时分支的 `replay_gate_movement` 调用（`gate.held` 仅保留在 `rdebug!` 日志里），并写明理由；`router.rs:3957-3960` 把 `replay_gate_movement` 的文档改成真实语义：只在「继续接管」（按键取消门控、真值仍在屏内 retry）时补发，两个交还出口都不补发。保留 `handle_captured_gated` 里按键取消时的 replay（此时确实继续接管）。
- 验证：重写两条门控测试的几何（入口点在平板左边缘，向 -x 推才穿出边触发门控；模型 x=0 被夹紧，故门控期用 +50 才能观察补发是否喂给模型）：
  - `exit_gate_timeout_discards_held_movement`（router.rs:9472）：门控中超时交还后 state 离开 CAPTURED、队列为空、**估计器位置不变**（修前会被 replay 推走 50）、交还后不再出任何报文；
  - `exit_gate_cancel_replays_held_movement_to_tablet`（router.rs:9502）：门控中按键取消 → 攒下的 +50 必须补发到平板（dx 总和 == 50 且存在 buttons==1 报文），确认保留路径仍然有效。

## 验证汇总

- `cargo check --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml`：通过（期间因其他 agent 正在编辑 `service/diagnostics.rs`、`tablet/adb.rs` 失败过两次，等其修好后 Finished；未改动这些文件）。
- `cargo test --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml --lib router::`：**94 passed / 0 failed**（既有 router 用例 + 本批 6 条新用例 + 1 条适配用例）。
- 全量 `cargo test --lib`：**664 passed / 1 failed / 10 ignored**；唯一失败是 `service::diagnostics::tests::redact_masks_hyphen_mac_and_ipv6`（IPv6 打码断言），属另一 agent 正在改的 `service/diagnostics.rs`，与本文件改动无关（router 子集全绿）。
- 未做：release 构建、git 写操作（按 BRIEF 由 lead 统一出包）。
