# 范围

只读审计 `padlend-core/src/logic/router.rs` 第 1–4700 行（逐行读完；另读 4700–5520、geometry.rs、state.rs、events.rs、session.rs、api.rs 用于交叉验证）。未修改任何源文件，未运行构建/测试。当前基线：cargo test 628 passed / 10 ignored，vitest 95 passed。

## 高

- [padlend-core/src/logic/router.rs:3012] 释放报文绕过发送队列，但队列未清；手动交还/stop/fault 发生在按键仍按住、对应按下报文尚在队列时，release 之后 drain 仍会把该报文发出，而 RETURNING 分支不再转发按键，平板按键会一直按住。证据：`/// 补一条"全松"鼠标报告（绕过发送队列，与 Python 一致）。`。影响：3013-3016 直接 `send_mouse(0,0,0,0)`；begin_return/3144/fault 3128 均不 `queue.clear()`；drain 4209 只丢位移、button-only 报文照发；2553-2560 的 Returning 分支只更新按键状态、不再发释放。用户在按住键时手动交还或故障，平板会粘键。
- [padlend-core/src/logic/router.rs:4091] 出口门控的 `held` 补发实际上从未送达：replay 入队后立刻 begin_return 把状态切到 Returning，drain 4209 会把位移报文丢掉；成功分支 4053 更是完全不 replay。证据：`self.replay_gate_movement(&mut inner, held, 0);`。影响：平板侧门控位移必然丢失；成功分支 begin_return 先 sync 到 truth，PC 落点也不含这段，超时分支无真值时只能靠模型补偿（报文仍没到平板）。3918 注释"总位移不丢"不成立，两个出口分支行为也不一致。

## 中

- [padlend-core/src/logic/router.rs:3254] 手动接管把 `cursor_x`（法线轴）设到平板左右中点，但 geometry.rs:754 的 `tablet_entry_point` 对 Left/Right 只用 `pc_y`，该赋值是死存储；入口并未固定在边中点，3296-3298 的注释也不成立。证据：`cursor_x = round_ties_even_i32((tablet.left + tablet.right) / 2.0);`。影响：手动接管入口的沿边位置实际取自当前 PC 光标，可能落在平板另一端；注释还称"估计器刚 reset 到中点"，但该分支没有任何 reset。
- [padlend-core/src/logic/router.rs:1346] `truth_seen` 注释为"本次连接"，但全仓只在 3313/4249/4673 置 true，连接、断开、apply_facts 均不清零；重连后第一次出口会误开门控，等 0.45s 超时才交还。证据：`/// 2.6.6：本次连接是否成功读到过指针真值。`。影响：每次重连后首次穿屏出口多冻结 0.45s，且新会话此时根本没有可等的真值样本；注释与生命周期不符。
- [padlend-core/src/logic/router.rs:1634] 把 `motion.px_per_count` 从非 0 改回 0 时，`model_scale(estimator.xscale())` 用当前旧校准值作兜底，估计器不会退回设备 xscale。证据：`estimator.set_scale(self.model_scale(estimator.xscale()));`。影响：用户"取消校准"后比例仍按旧校准值运行，直到重连或重建估计器；设置页操作静默无效。
- [padlend-core/src/logic/router.rs:4637] `maybe_fix_entry` 在 4603 克隆 fix 后读真值，再于 4666 锁内 sync，却不重查 `entry_fix` 是否已被用户移动取消（3716-3725）；取消后仍把模型钉回旧真值并清空用户位移记账。证据：`let Some((truth_x, truth_y)) = self.session.pointer_truth(C::POINTER_FACT_MAX_AGE_S) else {`。影响：用户已接管仍可能被"回拽"到旧位置；出口比例学习窗口被错误清零。
- [padlend-core/src/logic/router.rs:4179] drain 先读 `captured`，再锁队列；两步之间 `enter_captured` 可以改状态并 `enqueue_burst`，随后 drain 按 `captured=false` 把新入口 burst 整批丢弃（4202-4206）。证据：`let captured = self.lock_inner().state == State::Captured;`。影响：入口 warp/pin 丢失，指针停在旧模型位置；概率低但每次入口都存在窗口。

## 低/可疑

- [padlend-core/src/logic/router.rs:1347] 注释称 `burst_factor` 用于"下一次入口的 warp 直接按它少发计数"，但入口 warp 只用 `warp_ratio`/`WARP_GAIN_DEFAULT`（3285-3290），`burst_factor` 仅在纠偏折算 4697/4716 使用。证据：`下一次入口的 warp 直接按它少发计数`。影响：注释与代码矛盾，维护者会误判入口增益来源。
- [padlend-core/src/logic/router.rs:4325] `learn_warp_ratio` 与 4405 的 `learn_warp_ratio_at_exit` 是约 70 行复制：阈值 20/120、用户计数 1/5、撞边、0.5..=12、0.5 平滑、落盘全相同，只有取样来源和 4409 的 guard 不同。证据：`fn learn_warp_ratio_at_exit(&self, inner: &mut Inner, truth: (f64, f64)) {`。影响：两套学习逻辑容易漂移；当前 guard 已经不一致。
- [padlend-core/src/logic/router.rs:3144] `abort_capture` 在 Captured 时先 `begin_return`（内部 3847-3853 已 release_mask/send_keyboard_zero/reset_keymap/send_mouse_release），3151-3154 又整套重复；只有非 Captured 状态第二遍才必要。证据：`self.begin_return(inner, events, reason, false, None);`。影响：每次停止/切设备多 4 次 RPC 和双 release_mask，错误路径更慢且更难排查。
- [padlend-core/src/logic/router.rs:4517] `learn_burst_factor` 的 `moved` 含用户位移，不扣 `entry_user_model`，也不看 `fix.user_counts`；`learn_warp_ratio` 4340 则扣了模型位移。证据：`let observed = delta / counts as f64;`。影响：用户宽限期内移动会把 burst_factor 学大，后续纠偏欠发。
- [padlend-core/src/logic/router.rs:2498] `on_raw` 每事件（1kHz）调用 `DesktopPort::cursor_pos()` 做 Win32 查询；该值只用于维护 `pc_cursor`，而 `pc_cursor` 仅在入口/Returning 读取，Captured 稳态的 `handle_captured` 完全不用它。证据：`let cursor = self.desktop.cursor_pos();`。影响：接管时每秒 1000 次系统调用可改为按需/降频查询，当前抬高输入热路径开销。
- [padlend-core/src/logic/router.rs:4097] `requests < 8` 不可达：deadline 0.45s / retry 0.08s 最多约 6 次请求，条件永假。证据：`if now - gate.last_request_at >= C::EXIT_GATE_RETRY_S && gate.requests < 8 {`。影响：死条件掩盖真实重试上限；改常量时行为不直观。
- [padlend-core/src/logic/router.rs:1974] `start()` 释放 Inner 锁之后才 `stop_flag.clear()`/起线程；并发 `stop()` 可在间隙置 stopped=true 并跳过 join，start 再把线程起起来，形成线程泄漏且 stopped 仍为 true。证据：`self.stop_flag.clear();`。影响：仅在并发 start/stop 时触发；当前 Engine 正常生命周期只 start 一次，但 `pub fn start` 暴露了该竞态。
- [padlend-core/src/logic/router.rs:2038] sender/supervisor 线程 spawn 失败只 `eprintln!`，`start()` 仍返回成功且无重试；之后没有发送线程/看护线程，自动重连与健康检查全部失效。证据：`Err(err) => eprintln!("[router] sender.spawn_failed err={err}"),`。影响：资源耗尽时静默退化为"无发送、无看护"，GUI 无法感知。
- [padlend-core/src/logic/router.rs:313] `CursorQuery::Unsupported` 标 `#[allow(dead_code)]` 并注释"模块内没有构造点"，但 556 的 `DesktopPort::cursor_pos` 默认实现会构造它。证据：`#[allow(dead_code)] // 由 DesktopPort 实现方按需返回，模块内没有构造点。`。影响：标注不实，掩盖该变体的真实使用面。
- [padlend-core/src/logic/router.rs:3014] 释放报文失败只 `rdebug!`，`begin_return`/stop 继续走完；3007 的键盘全零同样吞错。证据：`if let Err(err) = self.session.send_mouse(0, 0, 0, 0) {`。影响：RPC 失败时平板按键/键盘保持按下，无重试、无事件通知，属于"失败返回成功"。

## 确认未使用符号

- [padlend-core/src/logic/router.rs:1276] `ExitGate.held_buttons` 全仓无读取；且 3883 在 `buttons != 0` 时已提前 return，3905 的赋值恒为 0，三处 replay 调用也都传 0。证据：`/// 累计位移发生时的按键位图（补发时用）。`。影响：死字段 + 注释误导，门控补发永远无法带上按键位图。
- [padlend-core/src/logic/router.rs:863] `CursorEstimator::last_report()` 无调用者；字段只在 943/973/1024 写入。证据：`pub fn last_report(&self) -> (i32, i32) {`。影响：只写不读的访问器，增加无效状态面。
- [padlend-core/src/logic/router.rs:462] `SessionPort::fresh_exit_truth`、`fresh_entry_facts`（450）、`prime_pointer`（486）、`ensure_pointer_speed`（361）在 Router 生产路径均无调用（8297 只是注释提及旧实现；其余引用为 trait impl 和测试替身）。证据：`fn fresh_exit_truth(&self, _timeout_s: f64) -> Option<(f64, f64)> {`。影响：444-488 的"只在这一下调用"注释已过时；session.rs/simulated.rs 仍需维护这些死 API。

## 跨文件契约

- [padlend-core/src/service/api.rs:443] `CalibrationState` 没有 `Serialize`，字段集由 api.rs 手抄成 camelCase（`countsX`/`pxPerCount`），前端 src/lib/calibration.ts 按同名字段读取；改名或加字段不会有编译期约束。证据：`"pxPerCount": (state.px_per_count() * 1000.0).round() / 1000.0,`。影响：手工同步的平行结构，字段漂移只能靠测试发现（本次核对 px_per_count/pointerSpeed 数值含义一致，未发现现网不一致）。
