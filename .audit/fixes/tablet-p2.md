# tablet 链路 P2/P3 修复报告（2.8.0）

- 基线：第一批 P0 已落地的当前工作区（tablet/adb.rs、session.rs、server.rs、constants.rs 的 A1/A2/A6/A7/A13 语义未动、未回退）。
- 写入范围：padlend-core/src/tablet/**、padlend-core/src/constants.rs、src-tauri/src/audio.rs；其余只读。
- 行号以当前工作区为准。

## 1. P2 设备名三处传播 —— 部分成立

**成立的部分**：`constants.rs` 里设备名原本手写两遍（`HID_MOUSE_NAME` 字节串 + `HID_MOUSE_DEVICE_NAME`，键盘同）；
`tablet/uhid.rs` 还整段复制了 9 个设备标识常量（与 constants.rs 逐字节相同），注册 UHID 用的是 uhid 那份，
`dumpsys` 校验用 constants 那份，两边改一侧就会漂移。

**不成立的部分**：审计说的 `uhid.rs:65` 的 "PadLend Tablet" 与 src-tauri 侧那份第三副本都不存在——
全仓 grep `PadLend Tablet` 0 命中；`PadLend Mouse/Keyboard` 字面量只在 `constants.rs:340/345`、docs、
以及单测里的 golden 断言（uhid.rs:279/280、constants.rs:746/747 等，属于固定期望值，不是实现副本）。

**改动**
- `constants.rs:332-345`：`HID_MOUSE_NAME: &[u8] = HID_MOUSE_DEVICE_NAME.as_bytes()`、键盘同理（`str::as_bytes` 是 const fn，rust-version 1.82 可用）；
  注释写明「设备名唯一来源：UHID_CREATE / dumpsys 认设备 / server.rs verify_cmd 的 grep 模式共用」。
- `tablet/uhid.rs:145-157`：删本地副本，改 `pub use crate::constants::{...}` 重新导出（报告布局仍以 uhid 为家、设备标识以 constants 为家，模块头已写清）。
- 新增测试 `constants::tests::hid_device_names_have_a_single_source`，`uhid::tests::descriptors_and_names_match_python_lengths` 补两条同源断言。

## 2. P3 uhid::KeyboardState —— 成立，已删除

全仓 grep 0 引用（仅 uhid.rs 自己的 5 个测试）。删除结构体整套 113 行与 5 个测试；
真机键盘状态由 session/simulated 各自的连接状态维护，不经过这个结构。

## 3. P3 keymap::key_report —— 成立（无生产调用），保留并标注

生产热路径是 `session.rs` 调 `crate::tablet::uhid::keyboard_report` 组装 8 字节报告（去重、跳 0、6KRO 优先）；
`keymap::key_report` 只有 3 个单测在用。但它是 Python `keymap.key_report` 的严格对照版：
`KeymapError` 的 `TooManyUsages`/`ModifierOutOfRange`/`UsageOutOfRange` 三个变体只由它覆盖，删掉会级联出死枚举。
→ 保留，文档标注「生产不发包、只服务单测与 Python 对照、两套组装器语义不同（这个拒收第 7 键、不跳 0、不去重）」。

## 4. P3 protocol 死常量 —— 成立

`MSG_INJECT_TOUCH_EVENT = 2` / `MSG_INJECT_SCROLL_EVENT = 3` 全仓各 1 处定义、0 引用（本项目绝对注入不用 type 2、滚轮走 UHID）→ 删除，改为 4 行注释说明空号保留原义（与 scrcpy control_msg.h 对齐）。
另按审计逐条核对、**保留**：`back_or_screen_on`（tests/tablet_vectors.rs:119 + fixtures 覆盖，写入范围外）、`open_hard_keyboard_settings`（同 :120）、`uhid_report`（session 生产在用的纯别名）。

## 5. P3 session/server 死辅助 —— 成立，按「确证零调用」处理

**删除**（全仓 grep 0，含 tests/src-tauri）：`ORIENTATION_RESTART_S` 及其空读 `let _`、`refresh`、`refresh_facts`（含测试 `refresh_facts_reloads_screen_size`）、`set_clipboard_with_sequence`、`state_dir`、`diagnostics`、`SessionCore::probe_diagnostics`、`ScrcpyServer::audio()`、`ScrcpyServer::jar()`。

**保留**（有调用面或文档引用，已加注释说明）：`is_started`/`health_report`/`pending_len`/`sender_frame`/`current_facts`/`reconnect_attempts`（单测观测面；删了测试得直接摸私有字段）、`ORIENTATION_SCRIPT`（docs/PITFALLS.md 24.3 直接引用常量名）、`server.rs start/stop/pushed/running`（单测调用；生产序列在 session.rs）、`uhid::all_released_report`（4 行纯函数 + 1 测试，属报告布局）。

## 6. src-tauri/src/audio.rs 与 core 音频重复 —— 部分成立

- **不是两份实现**：`tablet/audio.rs` 是「采集→TCP 转发」（SocketFactory/AudioRelay），`src-tauri/src/audio.rs` 是 cpal 播放、设备跟随、水位缓冲。没有可合并的逻辑。
- **真正重复的是 16 字节协议头常量**：core `AUDIO_SAMPLE_RATE/CHANNELS/BITS/AUDIO_HEADER` vs src-tauri `MAGIC/SAMPLE_RATE/CHANNELS/BITS/HEADER_LEN`。
- **不能 use 收敛**：src-tauri 不依赖 padlend-core，仓库根也没有 workspace（两个独立 package），且两份 Cargo.toml 不在本次写入范围。
- 改动：两侧注释互指真源与副本（core audio.rs:22-28 → src-tauri/src/audio.rs:55-59、头校验在 194-198）；src-tauri 新增 `audio_header_constants_match_the_engine_protocol` 钉值+字节序。
- 风险留档：只改一侧时控制通道正常、播放器头校验失败直接关连接——排查先看头 16 字节。

## 7. P2#3 无线端点判定收敛（lead 追加）—— 成立

- 副本：`tablet/adb.rs` 的 `DeviceEntry::is_wireless`（只认冒号/_adb-tls-connect/.tcp）与 `tablet/session.rs` 的 `looks_wireless`（同样的窄规则）。
- 改动：两处都改调 `crate::logic::net::is_wireless_endpoint`（`adb.rs:221-223`、`session.rs:2345`），删本地副本；新增 `adb.rs` 测试 `is_wireless_uses_the_shared_endpoint_rule`。
- 未动（不是端点判定副本）：`tablet/adb_links.rs:21-29` 的「必须带端口才登记」（adb disconnect 需要端口）、`tablet/locator.rs:159` 的 IPv6 方括号拼接。
- **行为差异**：裸 IP 与 `*_adb-tls-pairing` 现在算无线。
  1) `adb.rs` `select_device` 的 `prefer_usb` 不再把裸 IP 当 USB 候选（adb devices 正常情况下不会出现裸 IP）；
  2) `session.rs` `select_candidate`：配置里写裸 IP 时，以前直接报「USB 设备未出现在 adb devices」，现在走 TCP 5555 探测（0.6s）+ `adb connect`（最多 4s）；
  3) `service` 侧 transport 标签随共享规则变化（不在本范围）。
  USB 序列号判定不变。

## 8. 验证

- `cargo check` core / src-tauri：通过。
- `cargo test --lib tablet::`：**248 passed / 0 failed / 2 ignored**（减少的 5 条是随 KeyboardState 删除）。
- `cargo test --lib constants::` 11 passed；`logic::net` 5 passed；**全量 lib 667 passed / 10 ignored / 0 failed**。
- `cargo test --lib audio::`（src-tauri）：9 passed / 1 ignored（真实音频输出设备的用例仍 ignored）。
- 期间 padlend-core 曾因 `win/dpi.rs`、`win/rawinput.rs` 的并发改动短暂不可编，与本批无关，对方修好后复测如上。

## 9. 未动 / 后续

- `tests/tablet_vectors.rs` 与 docs 未改（只读范围）；`logic/net.rs` 未改（避免与 service-p2 冲突）。
- 审计里 P2「设备名三处」的 src-tauri 第三副本不成立，发布说明不必提。
