# PadLend 2.8.0 设备链路 P0 修复（task-2 / tablet-p0）

范围：`padlend-core/src/tablet/adb.rs`、`session.rs`、`server.rs`、`constants.rs`（其它文件未改）。
审计项 A1 / A2 / A6 / A7 / A13 全部核对**成立**，下文每条给出证据、根因、改动与验证。

## A1 adhoc 命令超时后仍无上限 join 读线程

- **核对结论**：成立。原 `SystemRunner::run` 在超时分支 `kill(); wait();` 之后仍对 stdout/stderr 读线程做无上限 `join()`；Windows 上 adb server 是 adb 客户端拉起的孙进程，`kill` 只杀客户端，管道写端不 EOF，`read_to_end` 永不返回 → `RunnerError::TimedOut` 构造不出来，首次 `devices -l`（server 由该命令拉起）一超时就永久卡住 start。
- **根因**：join 是"等管道 EOF"，而不是"等子进程退出"；两者在孙进程持有管道时不等价。
- **改动**：
  - `adb.rs:497` 新增 `join_reader(handle, Option<Duration>)`：正常路径仍无限 join（成功/失败退出的子进程管道必然 EOF，不白等）；只有超时路径给上限。
  - `adb.rs:638` `run()` 用 `status.is_none()` 判定超时，给读线程 `ABANDONED_READER_WAIT_MS=200ms`（`adb.rs:39`），到点放弃（drop 即 detach）并 `eprintln` 记录，随后照旧返回 `RunnerError::TimedOut`。
  - `adb.rs:441` 的注释承诺现在与实现一致（超时 = 杀进程 + 及时返回 TimedOut）。
- **验证**：
  - `tablet::adb::tests::system_runner_timeout_returns_timed_out_with_a_live_grandchild`（adb.rs:2374）：用 `cmd /c ping -n 5` 真复现"kill 只杀 cmd、ping 仍握着管道"，断言返回 `TimedOut` 且耗时 < 3s（回归前会等满 ping 的 ~4s 且拿不到 TimedOut）。
  - `join_reader_gives_up_after_the_limit`（adb.rs:2348）/ `join_reader_collects_output_without_limit`（adb.rs:2364）：有上限 / 正常收集两条路径。

## A2 一个控制 socket 两个写者且无写锁，报文在 TCP 流上交错

- **核对结论**：成立。`send_quiet` 直接 `socket.write_all`，`sender_frame` 又写同一个 `Arc<dyn SocketIo>`，`TcpSocket::write_all` 无任何互斥；`stop_flusher` 的 join 上限 1s < `SOCKET_SEND_TIMEOUT=2.0`，失败被忽略；`flusher_stop` 是同一个 `Arc<AtomicBool>`，新 `start_flusher` `store(false)` 会复活旧线程；模块头注释与实现不符。
- **根因**：写锁缺失 + 停止旗标跨代复用 + join 上限小于一次写超时。
- **改动**：
  - `session.rs:1455` 新增 `socket_write: Mutex<()>`（`session.rs:956` 初始化）；`send_quiet`（session.rs:3152）与 `sender_frame_checked`（session.rs:3247）在 `write_all` 前都取这把锁，一次报文整段写完才轮到下一帧。
  - `session.rs:1481` 新增 `FlusherHandle { handle, stop, epoch }`：每代一个私有 stop 旗标；`session.rs:1452` 新增 `flusher_epoch: AtomicU64`，start/stop 各 +1，换代在 `socket_write` 锁内做。
  - 发送线程改用 `sender_frame_for(epoch)`：出队后、拿到写锁后各核对一次代际，不符直接放弃 → 旧线程即使没 join 掉也不可能写新会话的 socket。
  - `stop_flusher`（session.rs:3364）：先换代 → 置 stop → `notify_all` → join 上限 `SOCKET_SEND_TIMEOUT + 0.5 = 2.5s`（大于一次写超时），失败 `eprintln` 警告（靠代际兜底）。
  - 模块头 `session.rs:12-19` 改成真实语义（出队/拼帧/写都由 flusher 做；各写者共用一把写锁）。
- **验证**：
  - `concurrent_writers_never_interleave_on_the_control_socket`（session.rs:5079）：假 socket 每次写睡 3ms 并检测重叠，`send_quiet` 与 `sender_frame` 两线程并发各写 8×256B，断言重叠 0 次、总字节 4096。
  - `stale_flusher_epoch_drops_frames_instead_of_writing`（session.rs:5115）：换代后旧代帧返回 0、一个字节都不写、队列不被旧代取走。
  - `stop_flusher_retires_the_previous_generation`（session.rs:5139）：真实起停两次，断言代际单调递增且句柄清空。

## A6 adb server 归属可能误判，退出时 kill-server 掐断别的工具

- **核对结论**：成立。归属在命令执行前探测、`SERVER_OWNED != 0` 永久固化；`server_listening` 写死 5037 忽略 `ANDROID_ADB_SERVER_PORT`；`kill_server` 只看 `Some(true)` 就 kill，失败也置 false。
- **根因**：归属是一次性布尔（无复位），探测端口与 adb 实际端口可能不一致，kill 前不复核。
- **改动**：
  - `adb.rs:851/856` `server_port()/parse_server_port()`：读 `ANDROID_ADB_SERVER_PORT`，空/非法/0/越界回落 5037；`server_listening`（adb.rs:874）与 `probe_listening`（adb.rs:865）都走它。
  - `adb.rs:886` `next_ownership(current, listening) -> Option<u8>`：状态机 —— 之前认领的那台还在监听就维持；端口上已有别人的 server 永不认领（2）；端口空了才复位重判（1 = 本次命令拉起）。已知窄窗口写在注释里（自己的 server 退出后别的工具立刻补位同端口，无法区分）。
  - `adb.rs:894` `note_server_ownership` 改用它（仍在命令执行前探测，语义变为"只在观察到的那台 server 消失后重判"）。
  - `adb.rs:1630` `kill_server`：执行前复核端口，已无人监听 → 复位归属并返回 false；只有 `rc==0` 才复位为"未知"；命令失败/超时保留归属并记日志，下次退出还能重试。
- **验证**：`ownership_is_never_claimed_when_a_server_is_already_listening`（adb.rs:2335）、`parse_server_port_honours_the_env_override`（adb.rs:2322）、`kill_server_keeps_ownership_when_the_command_fails`（adb.rs:2297）、`kill_server_skips_and_resets_when_the_port_is_no_longer_listening`（adb.rs:2309），并把原有两个 kill_server 用例改为 rc(0)/注入探针（涉及进程级静态量的用例用 `OWNERSHIP_LOCK` 串行）。

## A7 adb 子进程无 Drop、stderr 抽干即丢

- **核对结论**：成立。`SystemChild/SystemStream` 无 Drop，`terminate == kill`，`spawn_stream` 把 stderr 读干丢掉；`spawn_detached`（popen_shell 走它）三个句柄全 `Stdio::null()` → app_process 启动即失败时本地零错误文本。
- **根因**：stderr 只被当作"防管道写满的排水口"，没有留证据；持有者漏 kill 时没有兜底收尸。
- **改动**：
  - `adb.rs:434/450` `ChildHandle/StreamChild` 加默认 `stderr_tail()`（替身不用改）。
  - `adb.rs:516` `capture_stderr`：抽干但只留末尾 `STDERR_TAIL_MAX=4096` 字节；`adb.rs:655` 的 `spawn_detached` 与 `adb.rs:681` 的 `spawn_stream` 都改 `stderr(Stdio::piped())` + 抽干线程。
  - `adb.rs:721 / adb.rs:787` 两个 `Drop`：已退出直接返回，否则 `kill` + `wait_child_bounded(500ms)`（`adb.rs:542`，Windows 用 `WaitForSingleObject`，其它平台轮询）。
  - `server.rs:205` `ScrcpyServer::stderr_tail()`；`session.rs:2776` 握手超时文案追加"；服务端输出: …"，把 app_process 的真实报错带到上层。
- **验证**：`system_runner_timeout_returns_timed_out_with_a_live_grandchild` 覆盖 kill/wait 路径；编译期验证 Drop 覆盖（`cargo test` 全绿）。stderr 末尾截断为纯函数式逻辑，未单独造 4KB 流式用例（现有 `system_runner_blocks_and_reports_exit_status` 覆盖 stderr 读取）。

## A13 F7 幽灵 UHID 清理校验永远通过（模式串写错）

- **核对结论**：成立。`VERIFY_CMD = "dumpsys input | grep -c scrcpy"`，而程序注册的设备名是 `PadLend Mouse` / `PadLend Keyboard`；`dumpsys input` 里不会出现 scrcpy → 恒 0 → `verify_clean` 恒 clean，补刀 pkill 与 `EVENT_TABLET_CLEANUP_GHOST` 全是死代码。
- **根因**：校验模式串是硬编码的第二份字符串，与注册设备名无关联。
- **改动**：
  - `constants.rs:341` 新增 `HID_KEYBOARD_DEVICE_NAME: &str`（与 `HID_MOUSE_DEVICE_NAME` 对称）。
  - `server.rs:39` `verify_cmd()` 由两个 constants 生成 `dumpsys input | grep -c -e 'PadLend Mouse' -e 'PadLend Keyboard'`，删除 `VERIFY_CMD` 常量（全仓无其它引用）。
  - `server.rs:432` `verify_clean` 改为带 deadline 的轮询（`VERIFY_POLL_MS=100`，`server.rs:50`）：计数 0 → 干净；窗口内持续非 0 → 脏（真幽灵不会自己消失）；不可解析 → 脏。detail 文案改为"仍有 N 处 PadLend UHID 设备残留"。
  - `session.rs:3703` teardown 第一次校验用 0.6s 短窗口（给内核异步摘除时间，避免正常退出误报），补刀后用 2.0s 完整窗口；模块头说明同步。
- **验证**：`verify_cmd_counts_padlend_uhid_devices_not_scrcpy`（server.rs:1191）、`grep_count_matches_clean_and_ghost_dumpsys_output`（server.rs:1202，用真实 dumpsys 文本的干净 0 / 双幽灵 2）、`verify_clean_waits_for_async_uhid_removal`（server.rs:1181）、`verify_clean_reads_the_last_numeric_line`（server.rs:1161）、`stop_retries_pkill_when_the_device_stays_dirty`（server.rs:1254，模型：pkill 之前持续脏、重试后干净）。

## 回归与验收

- `cargo check --manifest-path padlend-core/Cargo.toml`：通过（`Finished dev profile`）。
- `cargo test --lib tablet::adb`：49 passed；`tablet::server`：23 passed；`tablet::session`：59 passed；失败 0。
- `cargo test --manifest-path padlend-core/Cargo.toml --lib`：**665 passed / 0 failed / 10 ignored**（基线 628 passed / 10 ignored，新增 13 个用例；其余增量为同批次其它模块并行改动）。
- 行为有意变更的旧用例已同步：`kill_server_never_raises_and_only_when_owned`（rc 改为 0、注入"端口在监听"）、`verify_clean` 脏分支（"持续脏 + 短窗口"）、`stop_retries_pkill_when_the_first_check_fails` → `stop_retries_pkill_when_the_device_stays_dirty`（先脏后净的模型变了：轮询窗口内先脏后净会判干净，不再补刀）。

## 未做 / 风险

- A6 的已知窄窗口（自己的 server 退出与别人 server 启动之间无法区分）保留并在注释里写明，未引入 pid 文件等更强机制（超出本批次最小改动）。
- A7 的 stderr 末尾未加独立 4KB 截断用例（覆盖成本高于收益）；`Drop` 的 500ms 收尸上限与 `join_reader` 的 200ms 放弃上限是经验值，均在注释里说明理由。
