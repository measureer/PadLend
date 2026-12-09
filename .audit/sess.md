# 范围

`padlend-core/src/tablet/session.rs`（5386 行，含 3751–5382 的测试）逐行通读。为核对契约与调用方，另只读了 `padlend-core/src/{constants.rs,config.rs,tablet/{server,uhid,protocol,registry,simulated}.rs,logic/router.rs,service/{engine,api,diagnostics}.rs}` 的相关片段。全程只读：未修改任何源文件，未执行构建/测试。行号对应当前 2.7.1 工作树。

## 高

- [padlend-core/src/tablet/session.rs:3130] 控制 socket 有多个写者且没有写锁：`send_quiet` 直接 `match socket.write_all(payload)`，`sender_frame` 在 3220 `match socket.write_all(&buffer)`，两者共用同一个 `Arc<dyn SocketIo>`（`TcpSocket::write_all` 只是 `reference.write_all(data)`，551-554，无互斥）。证据：`"match socket.write_all(payload)"`（3130）、`"match socket.write_all(&buffer)"`（3220）、模块文档 `"真正的 socket 写由 sender_frame() 在锁外完成"`（13）。影响：`reconnect → restart_transport`（2251-2269）不停 flusher，`create_uhid` 的 UHID_CREATE 与鼠标报文可能在线性 TCP 流上交错，设备端控制解析错位后只能等重连；并且 `stop_flusher` 的 join 上限只有 1 秒（3295 `"join_thread(handle, Duration::from_secs(1))"`），小于 `SOCKET_SEND_TIMEOUT = 2.0s` 的单次写阻塞，join 失败被丢弃返回值，旧 sender 线程可与新会话的 sender 并存，进一步放大交错窗口。

- [padlend-core/src/tablet/session.rs:3592] `teardown()` 只停 flusher 与朝向线程，漏掉 adb 心跳线程：`"self.stop_flusher(); self.stop_orientation_watch();"`（3592-3594），`stop_link_watch()` 只在 `stop()` 里单独补（2196）。证据：半启动路径 2010-2013 `"self.teardown(); self.set_facts(None);"` 之后再调 `start_link_watch`，而 3367-3370 是 `"if self.link.lock()...is_some() { return; }"` 直接早退，线程无法重建。影响：`start()` 走到半启动清理、或 `stop()` 在 start 未完成时先停 link watch 而 start 随后又在 2027 拉起一个时，心跳线程会带着旧 `device`（旧 serial）继续每 2 秒跑 adb 探针；换设备后探针打到错误设备，且线程永远不被回收。

- [padlend-core/src/tablet/session.rs:2100] 生产路径永远 pin 一个端口，`SERVER_PORT_RANGE` 的多端口回退不可达：`ScrcpyServer::with_parts(device.clone(), Some(config.server_port), ...)`，而 server.rs:315-317 是 `"None => C::SERVER_PORT_RANGE.collect()"`。证据：server.rs 的 `forward_falls_back_to_the_next_port` 因此只有测试能覆盖。影响：1234 被其它程序（或残留 listener）占住时 `adb forward` 失败返回 E104，`start()` 直接失败，没有换端口、也没有重试；`config.device.server_port` 允许 1024..=65535，与 1234..1245 的“范围”语义已经脱节。

## 中

- [padlend-core/src/tablet/session.rs:1983] `force_cleanup` 的转发清理与设置还原在生产路径上是死代码：`"if let Some(port) = port { dev.forward_remove(port); }"`，唯一生产调用方 engine.rs:515 是 `"session.force_cleanup(None);"`，恒传 None；同函数 1986 的 `"if !serial.is_empty() {"` 又让默认配置（自动选设备、serial 为空串）跳过 pointer_speed / pointer_location 写入，1973-1976 算出的 `restore` 随之作废。证据：1968 行文档承诺 `"杀残留、摘转发、还原 pointer_speed"`。影响：崩溃残留的 adb forward 不会被摘（下一会话 forward 前会 forward_remove，因此实际危害有限），但文档承诺的兜底还原在自动模式下并不发生；`port` 参数是只为测试存在的遗留形状。

- [padlend-core/src/tablet/session.rs:3578] `HealthReport.alive` 的取值与字段语义（“服务端进程存活”）不符，3565-3568 算出的 `server_alive` 从不参与健康判定：`"alive: self.started.load(Ordering::SeqCst) && socket_ok && !self.sock_broken.load(Ordering::SeqCst)"`；router.rs:274-276 `"pub fn is_healthy(&self) -> bool { self.alive && self.socket_ok }"` 中 `alive` 已含 `socket_ok`，`server_alive` 被完全忽略。证据：全仓（service/ 与 *.ts）无人读取 `HealthReport` 的其余字段。影响：服务端进程卡死但 socket 尚未断开时健康检查永远报健康，router.rs:5094 的 `"if inner.health_failures >= C::CONSECUTIVE_WRITE_FAILURES"` 永远不会因为“进程没了”触发；这组字段本身也是只写不读。

- [padlend-core/src/tablet/session.rs:3625] teardown 清空发送队列与并发入队没有同步，`ensure_connected` 也不检查 closing：`"if let Ok(mut guard) = self.queue.lock() { guard.clear(); }"` 在 close_socket 之后执行，而 3112-3120 只判断 `socket_ok()`。证据：`ensure_connected` 的判定（3112-3120）里没有 `closing` / `started`。影响：队列清空之后、`started = false` 之前压进来的鼠标/键盘报文会被下一次会话发出（旧按钮状态或按键残留），属于失败清理不全；窗口很小但可复现。

- [padlend-core/src/tablet/session.rs:3215] `sender_frame` 在持有 `send_buffer` 互斥锁的情况下做网络 IO，与自己 3190 的文档和模块文档直接矛盾：`"let mut buffer = self.send_buffer.lock()..."` 一直持有到 3220 的 `write_all`。证据：3190 `"/// 在锁外批量写出队列（最多 MAX_BATCH 条）"`、13-14 `"不会在锁内做 IO（PITFALLS 4.2）"`。影响：一次写最长阻塞 2 秒（`SOCKET_SEND_TIMEOUT`），期间任何 `sender_frame` 调用（Router 的 flush、测试驱动、以及若将来 Router 真按文档手工驱动发送）都会被这把锁卡住，与“锁外写、不阻塞输入线程”的设计承诺相反。

- [padlend-core/src/tablet/session.rs:3195] `MAX_BATCH = 1` 之后整套批量机制空转：`"let mut batch: [Option<Vec<u8>>; C::MAX_BATCH]"`，加上 3192-3193 `"同一帧的所有报文拼进复用缓冲后一次 write_all"`；而 constants.rs:468 是 `"pub const MAX_BATCH: usize = 1;"`（注释自承 2.5.7 起固定为 1）。影响：每帧多一次批量数组、一次拷贝与一次额外的 `write_all` 记账，`send_buffer` 复用缓冲纯属冗余；测试 4964-4980 的 `sender_frame_writes_one_message_per_call` 只是把这个退化固化下来。

- [padlend-core/src/tablet/session.rs:805] 文档注释错位，且引用了不存在的符号：`"/// 判断 serial 是否像无线地址（与 DeviceEntry::is_wireless 同义）。"` 贴在 `android_api_level`（810）上，真正的 `looks_wireless`（821）反而没有注释；全仓没有 `DeviceEntry::is_wireless`（实际是 `registry::is_wireless_serial`）。影响：维护者按注释找不到函数，810 起 adb 调用超时语义也被这段错位文档掩盖。

- [padlend-core/src/tablet/session.rs:821] 同一个“是否无线”概念有三份实现且判定口径不一致：session 侧 `"serial.contains(':') || serial.contains(\"_adb-tls-connect\") || serial.contains(\".tcp\")"`；engine.rs:2461-2470 额外认 `_adb-tls` 与 `"serial.parse::<std::net::IpAddr>().is_ok()"`；registry.rs:54-60 用 `VOLATILE_SUFFIXES`。影响：裸 IP 形式的无线 serial（如 `192.168.1.20`）在这里被判成 USB，2355 的 `"if !looks_wireless(serial)"` 会报 “USB 设备 ... 未出现在 adb devices” 并直接放弃 `adb connect`，用户侧表现为“设备明明连着却连不上”。

- [padlend-core/src/tablet/session.rs:1993] 清理时只把 pointer_location 写成 0，全仓没有任何地方把它置 1：`"&[\"settings\", \"put\", \"system\", \"pointer_location\", \"0\"]"`。证据：grep 全仓 `pointer_location` 仅此一处写入。影响：这是 Python 版的遗留动作（当时别处会打开“指针位置”显示），现在每次清理都白跑一条 adb，还会改写一个与本工具无关的系统设置。

- [padlend-core/src/tablet/session.rs:811] 同一条 `adb shell` 的超时分散在三处且互不一致：`android_api_level` 把超时硬编码为 `5.0`；`read_facts`（2493）用 `C::ADB_SHELL_TIMEOUT`（5s）跑 `dumpsys input`；朝向线程用 214 行的 `ORIENTATION_QUERY_TIMEOUT_S: f64 = 8.0` 跑同一条命令。影响：慢设备上首连那次 `dumpsys` 只有 5 秒预算，一旦超时 `read_facts` 直接 `?` 让 start 失败（不重试）；constants 里已有 `C::ADB_SHELL_TIMEOUT`，硬编码 5.0 属于重复定义。

- [padlend-core/src/tablet/session.rs:2579] pointer_speed 原值为 0 或不可解析时“还原”被静默跳过，设备停留在被改写后的状态：`parse_pointer_speed` 在 487 行不可解析时返回 0，`normalize_pointer_speed`（2543-2549）把这个 0 当原值落盘，`restore_pointer_speed` 见 `"if target == 0 {"`（2579）就直接清状态返回。证据：498-501 行已经承认 `"\"unknown\" | NULL_SETTING | \"0\" | \"none\""` 是“未设置”的已知写法，但 `parse_pointer_speed` 没有复用。影响：`settings get system pointer_speed` 输出 `null` 的设备，原值 null 被永久改成显式 0，状态文件也被清掉，事后无法还原。

- [padlend-core/src/tablet/session.rs:2583] `restore_pointer_speed` 成功后不清 `pointer_original`，与 `restore_keep_screen_on` 不对称：2583-2588 成功分支只 `eprintln!` + `self.store.clear(...)`，没有 `set_pointer_original(None)`；而 2659 是 `"self.set_screen_original(None);"`。影响：重复的 stop/teardown（`stop()` → `start()` 失败 → `stop()`）会用同一个旧值再写一次系统设置；`pointer_original` 也永不复位，切设备后可能把旧值写到新设备上。

- [padlend-core/src/tablet/session.rs:2710] `refresh_facts`（以及门面 `refresh`，1004）在生产路径上没有调用者，且绕过转屏时的指针真值作废：`"self.set_facts(Some(facts.clone()));"`；而 `apply_orientation_value_with` 在朝向变化时会 `"*guard = None;"`（3536-3538）。影响：谁按文档调用 `refresh()`，转屏后就会保留旧坐标系的 `pointer_truth`（`fresh_pointer_truth` 只看 `last_pointer_move`，1756-1768），入口 warp 拿错坐标；同时这也是 Router 永远拿不到新 facts 的死路径。

## 低/可疑

- [padlend-core/src/tablet/session.rs:1149] 门面文档仍在描述 2.2.0 的“Router 自己驱动发送”契约：`"Router 若自己驱动发送节拍，必须周期性调用本方法"`（模块文档 15 行同义），实际 Router 只调自己的 flusher（router.rs:2067），`TabletSession::sender_frame` 仅测试调用。影响：会误导后续改动去手工驱动发送，而 `sender_frame` 与 flusher 并发正是“高”第 1 条的写者问题。

- [padlend-core/src/tablet/session.rs:1195] `"（16 个 trait 方法逐条映射 Python 的同名方法）"` 与实际不符：`SessionPort` 现在约 25 个方法（router.rs:325-515），其中一半（link_probe / set_capturing / pointer_truth / fresh_entry_facts ...）是 Python 版没有的 2.5/2.6 新增。影响：契约规模被低估，新增实现时容易漏方法、漏测。

- [padlend-core/src/tablet/session.rs:9] 模块文档仍在描述已被 2.5.7 移除的批量发送：`"发送队列 + 1000Hz 批量 flush"`，与 constants.rs:468 的 `MAX_BATCH = 1` 冲突；同一段 12-15 行还把“真正的 socket 写由 sender_frame() 在锁外完成”写成事实，而 `send_quiet`（3130）直接写 socket。影响：文档与代码矛盾，是“高”第 1 条、“中”第 5/6 条的诱因。

- [padlend-core/src/tablet/session.rs:198] `ORIENTATION_SCRIPT` 是死常量，注释还引用了同样不存在的符号：`"2.0.2 起不再使用：改成 PC 侧按 ORIENTATION_POLL_S 跑一次 ORIENTATION_VIEWPORT_SH。"`（197 行），全仓只有这里出现 `ORIENTATION_VIEWPORT_SH`；真正实现（206-213）是直接跑 `dumpsys input` 再本地解析。同类还有 190 行 `ORIENTATION_RESTART_S`，唯一用途是 3487 行 `"let _ = ORIENTATION_RESTART_S;"` 的空读。影响：两条死代码靠“让编译器别报 dead_code”的手法存活，注释会把读者引向不存在的设计。

- [padlend-core/src/constants.rs:300] 首连重试窗口注释写 40s、实际 20s：`"6.1.1 首连重试：40s 内每 2s 一次"` 对 `"pub const INITIAL_RETRY_WINDOW_S: f64 = 20.0;"`；session.rs:2193 的 `"卡在 40s 首连等待里的 start()"` 与 2327-2330 的日志（打印常量，实为 20s）同样矛盾。影响：日志与注释给出错误的时间预期，排查“首连要等多久”时会按 40s 判断。

- [padlend-core/src/tablet/session.rs:2518] `probe_diagnostics` 没有任何调用者，却串行跑 5 条 adb（含 `dumpsys input | grep`），单次最坏 5×5 秒；门面 `diagnostics`（1162）同样零调用，api 的诊断走 service/diagnostics。影响：一个会阻塞约 25 秒的公开方法留在 RPC 面上，误用即卡死；形状也是 1.x `tools/probe.py` 的遗留。

- [padlend-core/src/tablet/session.rs:734] `SessionConfig::jar` 永远是 None：`from_config`（778）写死 `"jar: None"`，`SessionBuilder`（837-902）没有 setter，`ScrcpyServer::with_parts` 的 jar 形参只在测试里被填过 Some。影响：自定义 jar 的整条链路（配置 → 会话 → server）实际不可达，属于为兼容旧 Python 选项保留的死字段。

- [padlend-core/src/logic/router.rs:386] `SessionPort::send_keycode` 的默认实现把参数当 usage（`"let usage = vk.clamp(0, 255) as u8;"`），文档却写 `"直接发一个 VK（诊断/扩展面）"`；session 侧（session.rs:1274-1275）又按 Windows VK 走 `send_vk` 的 keymap 转换。影响：同一 trait 方法两种语义，替身实现与真实会话对同一个数字会产出不同键，调试时极易误判。

- [padlend-core/src/tablet/session.rs:1998] `force_cleanup` 恒返回 true：最后一句就是 `"true"`，pkill 与 `settings put` 全是 `let _ =`。影响：调用方（含测试 5213）无法区分“清理成功”与“什么都没做成”，1139 行文档承诺的“返回是否做成了尽力清理”落空。

## 确认未使用符号

- `session.rs:198` `pub const ORIENTATION_SCRIPT` — 全仓零引用。
- `session.rs:190` `ORIENTATION_RESTART_S` — 仅 3487 行 `let _ = ORIENTATION_RESTART_S;` 空读。
- `session.rs:1004` `TabletSession::refresh` 与 `2710` `refresh_facts` — 生产零调用（全仓 `.refresh()` 命中只在 ports.rs 的 DesktopMap）。
- `session.rs:1157` `state_dir`、`1082` `set_clipboard_with_sequence`、`1162` `diagnostics`、`2518` `probe_diagnostics` — 零调用。
- `session.rs:1024` `health_report`、`1145` `pending_len`、`1014` `is_started`、`1019` `port`、`996` `reconnect_attempts`、`1009` `current_facts`、`1152` `sender_frame`、`1097` 固有 `ensure_pointer_speed` — 仅测试使用（4796 / 4999 / 5165 等）。
- `session.rs:734` `SessionConfig::jar` — 结构字段，无 setter，`from_config` 恒 None。
- `session.rs:3565-3587` `HealthReport` 的 `server_alive / uhid_created / consecutive_failures / last_error / uptime_s / sent` — 构造后无人读取，router 只读 `alive` 与 `socket_ok`。
- `session.rs:141` `NULL_SETTING` — 只被 `clean_serial` 复用；`parse_pointer_speed` 与 `restore_pointer_speed` 都没有用它。

## 跨文件契约

- 健康：session.rs:3564-3589 产出 `HealthReport`，router.rs:272-276 的 `is_healthy` 只读 `alive` 与 `socket_ok`，而 `alive` 已包含 `socket_ok`；RPC/service/*.ts 层完全没有 health 字段（grep `health` 在 `*.ts` 与 service/ 无命中），用户界面看不到“服务端存活 / 收发计数”。
- 端口：config 允许 1024..=65535，constants 的 `SERVER_PORT_RANGE` 是 1234..=1245，session 恒用单个 `config.server_port`，三处语义不一致（见“高”第 3 条）。
- 启动判定：router.rs:406-409 说 `started()` 是“扩展面；Router 核心路径不调用”，实际 router.rs:5064 `"if facts.is_none() || !self.session.started()"` 与 5071 都用它决定 start 还是 reconnect。
- 键码：`SessionPort::send_keycode` 的文档、默认实现、session 实现三者语义不一致（见“低”第 8 条）。
- 清理：`force_cleanup(port)` 的 `port` 形参与 engine.rs:515 的实际调用（None）不符；`restore_pending_*` 按状态文件里的 serial 还原，与 `force_cleanup` 里 1973-1976 的 `restore` 计算重复且结论不同（前者会做，后者在自动模式下不会）。
- “未设置”值有三种表示：config.rs:557 默认 `restore_pointer_speed: -3`（对应 `FACTORY_POINTER_SPEED`）、`settings get` 的 `null` 被解析成 0、`restore_pointer_speed` 见 0 直接跳过——同一个“恢复出厂”概念在配置、解析、还原三处各有一套判断。
