# service 修复报告

范围：PadLend 2.8.0 P0 批 A3/A4/A5/A12/A14/A15（服务层 + 外壳）。改动文件（均在授权写入范围内）：
`padlend-core/src/service/{engine,api,diagnostics}.rs`、`padlend-core/src/main.rs`、`padlend-core/src/win/mask.rs`（只动孤儿清理）、`src-tauri/src/bridge.rs`。
审计原文：`.audit/AUDIT-2026-12-08.md`（A3/A4/A5/A12/A14/A15），参考 `.audit/svc.md`、`.audit/winmask3.md`。前端 `src/store/events.ts`、`src/api/types.ts`、`src/lib/actions.ts`、`src/api/client.ts`、`src-tauri/src/commands.rs` 未改（越界），建议见文末。

## A3 devices 事件把在线设备列表整体覆盖成「只剩历史离线记录」

- 核对结论：**确认存在**。`publish_devices` 末尾无条件 `*lock(&self.devices) = devices.clone()` + `emit("devices")`（修前 engine.rs:1793-1797）；空 `entries` 时它先用注册表历史记录补齐离线行（修前 1746-1791）。两个非扫描调用方都传空列表：`locate_devices`（修前 1862）与 `maybe_auto_relocate`（修前 2088-2090）。前端 `src/store/events.ts:67-71` 收到即整体 `setDevices`（本轮未改，语义现已正确：事件是完整行集）。
- 根因：`publish_devices` 只有「扫描得到的权威快照」一种语义，位置刷新复用同一条通道，空列表被当成「设备全没了」广播。
- 改动：
  - `padlend-core/src/service/engine.rs:1805-1849` 新增 `fn refresh_located_rows(&self, renamed: &[(String, String)]) -> Vec<Value>`：读 `devices_snapshot()`，**为空则原样返回且不广播**（首次扫描前不能把前端列表清空）；否则逐行用 `located_map` + `registry.find_by_serial` 回填 `located`/`locatedDetail`，无线端点改名时同步 `serial`，保留原有 `state` 等字段，最后写回并 emit 一次。
  - `engine.rs:1908`（`locate_devices`）、`engine.rs:2136`（`maybe_auto_relocate`）的 `self.publish_devices(&[], "")` 改为 `self.refresh_located_rows(&moved)`。
  - `publish_devices`（engine.rs:1665 起）保持原语义：只有真正扫描过才允许整体替换列表。
- 验证：`service::engine::tests` 27 passed，新增 3 条：
  - `located_refresh_keeps_online_rows`（engine.rs:2589）：先 publish 一条 `10.0.0.5:5555` 在线设备，`set_located` 后刷新 —— 行数仍 1、`state` 仍 `device`、`located`/`locatedDetail` 写入、`devices_snapshot()` 同步、事件只广播一次 `devices`；
  - `located_refresh_renames_wireless_endpoint`（engine.rs:2615）：旧地址 → 新地址时 `serial` 同步、状态保持；
  - `located_refresh_before_first_scan_does_not_broadcast_empty_list`（engine.rs:2629）：还没有设备时不 emit 空列表。

## A4 diagnostics.run 的 summary/errors 未脱敏；device.serial 恒为字面量 "<serial>"

- 核对结论：**确认存在**。`api.rs` 的 diagnostics.run（修前 899-915）只对 `text = report.to_text()` 脱敏，`summary: report.summary()` 与 `errors: report.errors.clone()` 原样返回；`diagnostics.rs:206` 的 summary 第一行就是 `设备：{serial}（state）`。同一处修前 905-908 恒返回 `"<serial>"`，而 `src/api/types.ts` 的 `DiagnosticsResult.device.serial` 类型是普通 `string`；修前测试 api.rs:1305 把占位符固化了。
- 根因：脱敏只写在 `to_text()` 内部，RPC 又去取未脱敏的结构体字段；`serial` 为了「不泄露」直接写死占位符，反而让字段名与语义不符。
- 改动：
  - `padlend-core/src/service/diagnostics.rs:236-251` 新增 `pub fn redacted_summary()` / `pub fn redacted_errors()`（都先取 `device_serials()` 再逐行 `redact`），`to_text()` 的概要/错误两段（diagnostics.rs:267/273）改为复用它们 —— 报告正文与 RPC 走同一份规则，不再有两条路径漂移。
  - `padlend-core/src/service/api.rs:902-903` 改用 `report.redacted_summary()` / `report.redacted_errors()`。
  - `api.rs:918` `device.serial` 返回真实序列号（脱敏只作用于给人看的 `text`/`summary`/`errors`；诊断包内 diagnostics.txt 只由 `to_text()` 生成，无未脱敏位置），注释写明这一点。
  - 测试 `diagnostics_static_run_export_flow`（api.rs:1301 起）改为断言 `serial == "SIMULATEDPAD"`，并新增断言：`text` 不含 `SIMULATEDPAD` 且含 `<serial>`、`summary` 每一行都不含真序列号、`summary[0] == "设备：<serial>（device）"`。
- 验证：`service::diagnostics::tests` 15 passed、`diagnostics_static_run_export_flow` 通过。

## A5 脱敏规则漏洞（短序列号 / IPv6 / 连字符 MAC / 用户目录大小写与正斜杠）

- 核对结论：**确认存在**。修前 `device_serials` 只在序列号长度 ≥4 时收集（原 diagnostics.rs:294-303），`redact` 也只替换 ≥4 的串（443-453）；MAC 只认冒号分隔（455-480）、IP 只认 IPv4（482-524）、用户目录只认小写反斜杠 `\\Users\\`（526-540）。README（原 240 与 317-321）却声明「已隐藏序列号/IP/MAC/用户名/用户目录」，声明与实现不符。
- 根因：每类信息各写一套窗口扫描，规则互不相通；缺少 IPv6、连字符 MAC、大小写/正斜杠路径，短序列号被长度过滤直接丢弃（等于不脱敏）。
- 改动：
  - `diagnostics.rs:465-471` `redact` 统一组合 5 步：序列号 → MAC → IPv4 → IPv6 → 用户目录。
  - `diagnostics.rs:477-516` 序列号：≥4 字符整串替换，<4 字符走 `replace_token` 的 token 边界（边界为字母数字与 `:-_./\\` 之外），不会被 `OFFLINE`、`usb:1-1` 误命中。
  - `diagnostics.rs:519-546` MAC：`AA:BB:..` 与 `AA-BB-..` 都认，窗口内分隔符必须一致（17 字节窗口，分隔符取 `window[2]`）。
  - `diagnostics.rs:548-594` IPv4：保留原逻辑，边界集合加上 `.`。
  - `diagnostics.rs:596-716` IPv6：只有含 `::`（压缩写法）或正好 8 组、且以单个冒号分隔的串才打码，支持 `::ffff:192.168.1.5` 这类 IPv4 结尾；`host:5555` 与时间戳 `00:52:32` 不会被打码。辅助函数 `ipv6_len`/`ipv6_literal`/`count_ipv6_groups`/`ipv4_tail`（628/649/674/705）。
  - `diagnostics.rs:718-759` 用户目录：按 `\\` 或 `/` 扫描 + `eq_ignore_ascii_case(b"Users")`，大小写不敏感、正反斜杠都覆盖，用户名换成 `<user>` 且保留后续路径。
  - `diagnostics.rs:315-325` `device_serials` 不再丢短序列号（trim + 非空 + 按长度降序 + dedup，长串优先替换）。
  - `diagnostics.rs:342` 诊断包 README 文案改为「设备序列号、IP（IPv4/IPv6）/MAC 地址、Windows 用户名与用户目录路径」，与实际实现一致。
- 验证：新增 5 条（diagnostics.rs:906/922/936/948/963）：
  - `redact_masks_hyphen_mac_and_ipv6`：连字符 MAC + 三种 IPv6（完整/压缩/[方括号]）+ IPv4 映射，端口保留；
  - `redact_keeps_ports_and_timestamps`：`2026-12-09T00:52:32` 与 `host:5555` 不被误伤；
  - `redact_masks_user_dir_in_any_case_and_slash`：`C:\\Users\\Alice`、`c:/Users/bob`、`D:\\users\\carol`、`E:/USERS/dave` 四种形态，恰好 4 个 `<user>`；
  - `redact_masks_short_serial_only_as_token`：serials `["ABC","1"]` 时 `OFFLINE`/`usb:1-1` 不被拆坏、独立的短序列号被替换；
  - `rpc_summary_and_errors_are_redacted`：summary 无 `SIMULATEDPAD`、errors 无 `192.168.1.5` 与 `alice`，同时确认内部 `summary()` 仍含真序列号（证明只是出口打码）。

## A12 PADLEND_SIMULATE 两侧语义相反

- 核对结论：**确认存在**。修前 `src-tauri/src/bridge.rs:244` `let simulate = env::var("PADLEND_SIMULATE").is_ok();`（存在即为真）并据此拼 `--simulate`；引擎 `padlend-core/src/main.rs:112-121` 只认 `"1|true|yes|on"`。所以 `PADLEND_SIMULATE=0` 时外壳加 `--simulate`、引擎的 `args.simulate` 为真 → 进演示模式连不上真机。外壳注入本身也冗余：`main.rs:98` 已是 `args.simulate || simulate_requested()`，子进程还继承环境变量。
- 根因：同一个环境变量被两侧各解析一次，且一侧把「存在」当成「为真」。
- 改动：
  - `padlend-core/src/main.rs:125-130` 抽出纯函数 `parse_simulate_value(value: &str) -> bool`（trim + 小写，只有 `1/true/yes/on` 为真），`simulate_requested()`（main.rs:112-118）改用它，注释写明 `0/false/off/空值` 都是真实设备。
  - `src-tauri/src/bridge.rs:286-289` 删除 `simulate` 读取与两处 `--simulate` 注入（`SERVICE_CMD` 分支只透传用户给的参数，exe 分支空参数），引擎自己读环境变量。
- 验证：`main.rs:174-187` 新增 `simulate_env_accepts_only_explicit_truthy_values`：真值 `1/true/TRUE/ yes /On`，假值 `0/false/off/no/空/空白/2/simulate`。`cargo test --bins` 1 passed。

## A14 退出链：强杀时来不及释放遮罩，且外壳固定 8s 阻塞主线程

- 核对结论：**部分成立，审计有一处前提不成立**。
  - 不成立部分：审计说「被强杀时上一轮的 exit.clean 仍在，下次启动跳过孤儿清理」。实际 `engine.rs:390-396` 启动时先 `previous_clean = marker.exists()` 再**立即** `remove_file`，所以被强杀后盘上没有 marker，下次启动一定走强制清理（`engine.rs:397-403` 里还无条件 `unclip_on_exit()`）。这条不成立，但同一段代码暴露了真问题。
  - 成立部分：修前 `shutdown()`（原 engine.rs:2144-2208）的顺序是「5s 会话 teardown → N×3s adb disconnect → 2s kill_server → **才** `mask_release`/`unclip_on_exit` → 最后写/删 marker」，而外壳修前 `bridge.rs:160-206` 只等 80×100ms=8s 就 `taskkill /T /F`：遮罩释放与 ClipCursor 兜底排在慢 adb 清理之后，8s 一到就被砍，鼠标会锁在 1px 边条、平板指针速度可能停在 2.5x。同时 `quit_app` 是同步 Tauri 命令（`commands.rs:120-124`，跑主线程），最坏阻塞 8s；退出链路还有多处重复 shutdown：前端 `actions.ts:413-418` → `client.ts:119-122` 先 RPC `app.shutdown` 再 `invoke('service_shutdown')` → `commands.rs:112-114`，`quit_app` 自己又调一次，`lib.rs:103` 窗口关闭事件也调, `bridge.rs` 修前自己还复用同一个 8s 流程。
- 根因：把「必须尽快完成的安全动作」（释放遮罩/解锁光标）和「可以慢的 adb 收尾」串在一条链上，顺序还排在后面；外壳用固定 8s 一刀切，且调用方是同步命令。
- 改动：
  - `padlend-core/src/service/engine.rs:2194-2199`：`shutdown()` 开头（非 simulate）先删 `exit.clean`，表示「本次退出进行中」。
  - `engine.rs:2215-2221`：`self.mask_release()` 与 `unclip_on_exit()` 提前到 `router.stop()` 之后、会话 teardown 与 adb 清理**之前**（这是本次最关键的顺序改动）。
  - `engine.rs:2251-2263`：只有会话清理成功（`session_clean`）才写回 marker；被强杀时不写 → 下次启动无 marker → 走强制清理。marker 的写/删都挪到了慢清理的前后两端，不再「最后一步才写」。
  - `src-tauri/src/bridge.rs`：`shutdown_sent: AtomicBool`（29/92/145-147）保证 `app.shutdown` 只发一次（`call()` 收到该 method 也置位）；`shutdown()`（188-219）先发请求再**无条件关 stdin**（EOF 是引擎读循环的兜底），主线程最多等 `SHUTDOWN_QUICK_WAIT=1.5s`（34），未退出就把 `Child` 交给后台线程等 `SHUTDOWN_KILL_AFTER=60s`（38/212-218），仍未退出才 `taskkill /T /F` + `kill` + `wait`。新增 `wait_child`（223-234，100ms 轮询 `try_wait`）与 `kill_process_tree`（237-252）。
- 验证：进程生命周期无法在单测里覆盖真实子进程，未加自动化测试（`cargo check` 通过；行为需真机验证）。补充证据：`rpc.rs:196-199` 收到 `app.shutdown` 后先 `engine.shutdown()` 再写响应，引擎侧会把清理跑完；即使外壳先退出，引擎读循环也会因 stdin EOF 在 `rpc.rs:209` 再调一次 `shutdown()`（本身幂等），所以「外壳不等待也不截断清理」。
- 重复入口收敛（本轮只动 bridge.rs 那次）：`commands.rs:112-114`/`120-124` 仍会调 `bridge.shutdown()`，但因 `AtomicBool` 去重 + stdin EOF，重复调用幂等且最多阻塞 1.5s（不再是 8s）。`actions.ts`/`client.ts` 的双发建议由前端 agent 收敛，`quit_app` 建议改 `async`（`commands.rs` 不在本 agent 写入范围）。
- 残余风险（已知、可接受）：若外壳进程先退（`quit_app → app.exit`），后台 60s 看门狗线程随进程结束消失，引擎靠 stdin EOF 自己跑完**有界**清理（遮罩 ≤5s、会话 teardown ≤5s、adb 每条 3s、kill_server 2s）。若引擎自身死锁则不会被强杀，但下次启动 A15 的孤儿清理会收掉它（身份校验通过时），必要时由用户结束进程。

## A15 孤儿遮罩只凭类名 + 标题就 TerminateProcess

- 核对结论：**确认存在**。修前 `padlend-core/src/win/mask.rs:731-753` `cleanup_orphan_mask` 只做 `FindWindowW(类名, 标题)` + `pid != 自己` 就 `hide_window`/`PostMessage(WM_CLOSE)`，20 次轮询（50ms）仍不消失就 `TerminateProcess`（原 705-714）；不校验进程镜像路径、启动时间、父进程。同机第二个 PadLend 实例或正在启动的 sidecar 会被误杀，而被杀进程来不及跑自己的 `UnhookWindowsHookEx`/`ClipCursor(None)`/指针速度恢复，可能留下光标锁边条、平板指针 2.5x。
- 根因：把「窗口类名 + 标题」当成归属凭据，类名虽然是私有常量，但同一程序的其它实例/启动中的 sidecar 具有相同类名与标题。
- 改动（只改孤儿清理，未触碰遮罩 show/hide 时序 —— 留待下一批 P1）：
  - `mask.rs:654-665` 新增 `pub struct ProcessIdentity { image: PathBuf, created: u64 }`（FILETIME 100ns，越小越早）。
  - `mask.rs:668-690` `OrphanApi` 新增 `process_identity(pid)` / `self_identity()`；`mask.rs:727-733` `Win32OrphanApi` 实现；`mask.rs:750-778` `process_identity_of`：`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` → `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)` → `GetProcessTimes` 取创建时间，任一步失败返回 `None`（不需要 SeDebugPrivilege）。
  - `mask.rs:781-785` `normalize_image_path`（`/`→`\\`、去 `\\?\` 前缀、转小写）；`mask.rs:787-795` 纯函数 `is_our_stale_process(candidate, ours)` = 镜像路径相同 **且** `candidate.created < ours.created`。
  - `mask.rs:817-831` 清理前门禁：任一身份读不到 → 打印一行并 `return None`（不 hide / 不 post_close / 不 terminate / 不 unclip，光标解锁由引擎启动路径的 `unclip_on_exit` 兜底）；不属于「本程序旧进程」→ 同样跳过。
  - 测试替身 `FakeOrphanApi`（mask.rs:2720 起）新增 `identity`/`own_identity` 字段，默认候选 created=1000、自身 created=2000、镜像 `C:/Apps/PadLend/padlend-core.exe`。
- 验证：`win::mask` 孤儿测试 6 passed（原有 3 条语义未变）：`cleanup_orphan_mask_skips_newer_instance`（mask.rs:2776，created 9000 → None，且没有 hide/post/terminate/unclip）、`cleanup_orphan_mask_skips_foreign_image`（2792，`C:/Elsewhere` → None）、`cleanup_orphan_mask_skips_unknown_identity`（2805，候选/自身身份各缺一次 → None）、`orphan_identity_normalizes_paths_and_requires_earlier_creation`（2822，`\\?\` 前缀 + 大小写 + 正斜杠归一化后相等为 true；创建时间相等、不同目录为 false）。

## 验证汇总

- `cargo check --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml`：**Finished**，无 warning。
- `cargo check --manifest-path C:/Code/PadLend/src-tauri/Cargo.toml`：**Finished**（padlend-desktop）。
- `cargo test --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml --lib`：**665 passed / 0 failed / 10 ignored**（基线 628 不回归；差额含其它 agent 新增用例与本批 13 条）。
- `cargo test --manifest-path C:/Code/PadLend/padlend-core/Cargo.toml --bins`：**1 passed**（simulate 解析）。
- 本批新增单测 13 条：diagnostics 5、main 1、engine 3、mask 4。
- 未做：release 构建、git 写操作、前端改动（按要求由各自 agent 负责）。

## 给其它 agent / lead 的建议（本轮未改）

1. `src/store/events.ts:67-71` 现在可以继续整体 `setDevices`（引擎事件已是完整行集）；若想更稳，可在收到 located 刷新时按 `serial` 合并而不是整体替换 —— 前端 agent 决定。
2. `src-tauri/src/commands.rs:116-124` 的 `quit_app` 注释「先等 sidecar 完成 teardown」已不准确（bridge 现在最多等 1.5s），且同步命令仍会卡 1.5s；建议改 `async` 并用 `app.exit` 前 await 一个 `bridge.shutdown_and_wait()`（需新增）。
3. `src/lib/actions.ts:413-418` 与 `src/api/client.ts:119-122` 的「RPC + invoke」双发建议保留其中一条；bridge 侧已幂等，不收敛也不会出错。
4. `src/api/types.ts` 里 `DiagnosticsResult.device.serial` 现在确实是真实序列号（仅用于显示/排障，不随诊断包外发）；如需在 UI 上打码请前端处理。
