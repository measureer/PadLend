# service/config/logic P2+P3 修复报告

范围：`padlend-core/src/service/**`、`padlend-core/src/config.rs`、`padlend-core/src/logic/{geometry,metrics,ports,net}.rs`、新建 `logic/{adb_devices,paths}.rs`、`src-tauri/src/bridge.rs`（另加 `src-tauri/Cargo.toml` 的 path 依赖）。未触碰 router.rs / win/* / tablet/* / constants.rs / src-tauri 其它文件 / src/**。

验证汇总（本机实测）：
- `cargo check --lib`（padlend-core）：Finished，无 warning。
- `cargo check`（src-tauri）：Finished，无 warning。
- `cargo test --lib`（padlend-core）：**693 passed / 0 failed / 10 ignored**（基线 665 passed / 10 ignored，净增 28）。
- `cargo test --lib`（src-tauri）：12 passed / 0 failed / 2 ignored（含新增的 2 个 normalize_event 测试）。

## P2#1 配置默认值 4 份（Rust 侧：Default vs saved fixture）
- 核对结论：**确认**。`tests/fixtures/config_default_saved.yaml` 的 `hotkeys` 只有 toggle/panic，缺 back/home/recents/notifications/power/volume_up/volume_down 共 7 个（而 `HotkeyCfg` 的 Default 有 9 个）。旧测试 `python_saved_yaml_roundtrips` 先把 fixture 反序列化成 `Config`（`#[serde(default)]` 静默补齐缺键）再比 `to_dict()`，所以缺键测不出来。
- 根因：fixture 是 Python 时代手抄的"默认配置快照"，Rust 的 Default 加键后没人同步；测试路径本身抹平了差异。
- 改动：
  - `padlend-core/tests/fixtures/config_default_saved.yaml`：补齐 7 个热键（Ctrl+Alt+B/H/R/N/P、PageUp/PageDown）。
  - `padlend-core/src/config.rs:2616-2635`：新增 `yaml_shape()` + `default_config_matches_saved_fixture_field_by_field` —— `Config::default().to_yaml()` 与 fixture 都转成 YAML 形状（含键集合）再用 `assert_json_eq` 逐字段比较，缺键/多键/值不同都会红。
  - 前端 `src/lib/defaults.ts` 复核：9 个热键、server_port 1234、placement/motion/keyboard/ui/misc 全部与 Rust Default 一致（:12-82）；`configSchema.ts:281-282` 的端口校验文案也与 Rust 一致。本轮未改前端。
- 验证：`cargo test --lib default_config_matches_saved_fixture_field_by_field` 通过。

## P2#2 配置校验 3 套（validate / validate_tree / serializers 手抄）
- 核对结论：**确认**。`Config::validate`（config.rs:832）与 `validate_tree`（config.rs:1361）当时是两份并行实现，规则集合逐条比对一致（server_port、placement edge/scale/corner_priority/offset/span、layouts 全设备、motion 13 项、keyboard.layout、9 个热键），文案也逐字一致；树版只是多了 Option 守卫。`placement_problems` 只有 validate 用，`placement_tree_problems` 只有 validate_tree 用。两份并行维护正是 P1-23/24（serializers 手抄第三份漏字段）的温床。
- 根因：历史上从 Python 两个入口（保存补丁树 / 内存对象）各翻译了一份校验，没有单一实现。
- 改动：
  - `config.rs:832-841`：`validate()` 改为 `match self.to_dict() { Ok(tree) => validate_tree(&tree), Err(_) => Vec::new() }`，删掉整份重复规则与 `placement_problems`。
  - `config.rs:1353-1360`：`validate_tree` 文档改为"全仓唯一实现，Config::validate 也落这里"。
  - `config.rs:2636-2710`：新增 `validate_and_validate_tree_report_the_same_problems`：21 条规则各造一例（含 layouts.hw1.landscape.scale、hotkeys.back 为空），断言 `invalid.validate() == validate_tree(&tree)`、每条问题都真的出现、把坏树反序列化（不经 repair）后两入口仍一致、默认配置两边都空。
- 验证：上述测试 + 既有 `fixture_cases_match_python`（config.rs:2492，读 `tests/fixtures/config_cases.json` 对拍）通过。

## P2#3 无线判定 5 份
- 核对结论：**确认存在多份**。Rust 侧原副本：`service/registry.rs:57 is_wireless_serial`（自制 `_adb-tls`/端口规则）、`service/engine.rs` 私有 `is_wireless_serial`、`service/api.rs` 四处裸 `contains(':')`（devices_add 291、devices_connect 326、391、disconnect 567）；tablet 侧 `adb.rs:221` 与 `session.rs:2345` 已由 tablet-p2 改为调 `net`，但 `adb.rs:220` 的注释仍写"裸 IP 被判成 USB，与引擎相反"（已过时）。
- 根因：端点判定规则（冒号 / `_adb-tls` / `.tcp` / 裸 IP）每处各写一份且版本不同，裸 IP 在引擎算无线、旧 tablet 代码算 USB。
- 改动：
  - `logic/net.rs`：维持 lead 的 `is_wireless_endpoint`:19 / `is_usb_endpoint`:35（严格互补），补 `plain_domain_names_are_usb_but_host_port_is_wireless`:74（`tablet.local`/`example.com` 算 USB，带 `:5555` 算无线）。
  - `service/registry.rs:57`：`is_wireless_serial` 改为直接委托 `crate::logic::net::is_wireless_endpoint`（保留函数名给注册表内部调用）。
  - `service/engine.rs:2101/2452`：两处重定位判定改调 `net::is_wireless_endpoint`；删除私有副本及其旧测试。
  - `service/api.rs:19` 引入 `{is_usb_endpoint, is_wireless_endpoint}`；:291/:326/:391/:567 四处裸 `contains(':')` 全部替换。
- 验证：`net.rs` 测试 `host_port_is_wireless`/`bare_ip_is_wireless`/`mdns_names_are_wireless`/`usb_serials_are_not_wireless`/`plain_domain_names_are_usb_but_host_port_is_wireless`/`usb_is_the_complement`；api/registry/engine 测试全绿。
- 待办（不在可写范围）：`tablet/adb_links.rs:23` 与 `tablet/locator.rs:159` 仍有裸 `contains(':')`（端点启发式，是否统一由 lead 定）；`tablet/adb.rs:220` 过时注释需改。

## P2#4 adb devices -l 解析 3 份
- 核对结论：**确认**。解析原在 `service/diagnostics.rs`（build_report 内联）、`service/api.rs:956/965`（online_serials/usb_online_serials）与 `tablet/adb.rs:233-315 parse_devices` 三份，字段/状态集合各写一遍。
- 根因：服务层从 tablet 解析器复制粘贴，`KNOWN_STATES` 也跟着复制。
- 改动：
  - 新建 `padlend-core/src/logic/adb_devices.rs`：`KNOWN_STATES`:16（12 个状态，含 no permissions）、`DeviceEntry`（serial/state/model/product/device/transport_id + `online()`/`is_wireless()`）、`parse_line`:35（多 token serial、两 token 的 no permissions、表头/daemon 跳过、未知状态丢弃）、`parse`:91（重复 serial 留第一条 + 带空格的 mDNS 重复项清理，照抄 tablet 语义）。
  - `logic/mod.rs` 注册两个新模块（只加 adb_devices/paths 两行）。
  - `service/diagnostics.rs:117`：`report.devices = crate::logic::adb_devices::parse(&result.stdout)`。
  - `service/api.rs:956/965`：`online_serials` / `usb_online_serials` 改走 `adb_devices::parse` + `is_usb_endpoint` 过滤。
- 验证：`adb_devices.rs` 10 个测试：`parses_full_list_line_with_attributes`、`unauthorized_and_offline_are_kept`、`no_permissions_needs_two_tokens`、`blank_and_daemon_lines_are_skipped`、`extra_spaces_and_tabs_are_one_separator`、`bare_serial_without_model_is_parsed`、`unknown_state_line_is_dropped`、`multi_token_mdns_serial_is_kept_whole`、`mdns_duplicate_with_spaces_is_dropped`、`duplicate_serials_keep_the_first_line`。
- 待办：`tablet/adb.rs:233-315 parse_devices` 与 `adb.rs:47 KNOWN_STATES` 仍是原实现（tablet 范围），直接改调 `logic::adb_devices`，行为已对齐（重复保留第一条、带空格 mDNS 清理）。

## P2#10 日志目录 3 份拼接
- 核对结论：**确认**。三份：`src-tauri/src/bridge.rs:46-54`（LOCALAPPDATA→PadLend\service.log，否则 `temp_dir()/padlend-core.log`）、`service/api.rs:176-184`（LOCALAPPDATA→PadLend，否则 `C::log_dir()`）、`src-tauri/src/shell_log.rs:30-33`（又一份）。兜底目录/文件名互不一致，托盘"打开日志目录"可能打开空目录。
- 根因：外壳与引擎各写一份环境变量判断，没有共享路径函数。
- 改动：
  - 新建 `padlend-core/src/logic/paths.rs`：`log_dir()`:24 = `resolve(LOCALAPPDATA, C::log_dir().ok())`；`resolve`:30 纯函数（LOCALAPPDATA 空串视为未设置 → config 的 logs 目录 → 临时目录/PadLend）。
  - `service/api.rs:179`：`log_dir_text()` 改为 `paths::log_dir().display()`。
  - `src-tauri/Cargo.toml:25-28`：新增 `padlend-core = { path = "../padlend-core" }`（注释说明只为共享纯函数；core 的 lib 不依赖 GUI）。
  - `src-tauri/src/bridge.rs:48`：`let log_path = padlend_core::logic::paths::log_dir().join("service.log")`。
  - 语义说明：**不存在** `PADLEND_DATA_DIR`（全仓 grep 无命中），所以按现有行为用 LOCALAPPDATA → C::log_dir（%APPDATA%\PadLend\logs）→ temp$/PadLend；与审计"含 %APPDATA%/PADLEND_DATA_DIR 覆盖语义"的猜测不同，报告以此为准。
- 验证：`paths.rs` 4 个测试：`localappdata_wins_and_gets_padlend_subdirectory`、`blank_localappdata_is_ignored`、`missing_localappdata_uses_constants_log_dir`、`temp_dir_when_localappdata_and_config_dir_both_missing`（纯参数化，不改进程环境变量，避免与 constants.rs 的环境变量测试并行 flake）。
- 待办：`src-tauri/src/shell_log.rs:28-42` 仍是自己的实现，改调 `padlend_core::logic::paths::log_dir()` 即可与 service.log 对齐（tray.rs:84 通过 shell_log::log_dir() 间接受益）。

## P2#12 朝向桶两份
- 核对结论：**确认**。`engine.rs` 的 `orientation_bucket(Option<&DeviceFacts>)` 与 `serializers.rs facts_dict` 内的内联分支逐字重复（宽高>0 时 width>=height 判横屏，否则 orientation&1）。另核对 `layout_identity`（engine.rs:1351）：Rust 侧只有这一份（调用点 engine.rs:1396/1611/1636、api.rs:697/769；第二份只在前端 `src/lib/layout.ts` / `actions.ts:206`）。
- 根因：facts DTO 与布局计算各写一份，边界改动容易只改一边。
- 改动：
  - `service/serializers.rs:126`：新增 `pub fn orientation_bucket(facts: &DeviceFacts) -> &'static str` 唯一实现；`facts_dict`:145 调它。
  - `service/engine.rs:1369`：改为 `facts.map(|f| serializers::orientation_bucket(f).to_string()).unwrap_or_default()`，删内联分支。
- 验证：`serializers.rs:586` `orientation_bucket_prefers_width_over_orientation_bit`（1707x1067 横屏、1067x1067 横屏、1066x1067 竖屏、1068x1067 横屏、宽高缺失时看 orientation 位）、`:606` `facts_dict_orientation_matches_the_shared_bucket`。

## P2#13 metrics 两个入口 + P3 三个死 RPC
- 核对结论：**确认**。原 `current_metrics_value()`（实时算 router.metrics_snapshot）供 `engine.metrics` 用，`metrics_value()`（读缓存）供 `engine.state`/bootstrap 用；前端 RPC 表 `src/api/client.ts` 26 项不含这三个方法，`src/tests/rpc.test.ts:28-30` 反向断言 `config.get/engine.state/engine.metrics` 不存在。三个 RPC 在生产无调用者。另外 `engine.rs:533` 的 `*lock(&engine.metrics) = current_metrics_value()` 是无作用写（RouterEvent::Metrics 推送会写缓存，见 push_metrics 原 1017）。
- 根因：Python 的两个 RPC（state 用推送缓存、metrics 用实时值）各配一个 Rust 入口，RPC 删除后实时入口只剩自写缓存。
- 改动：
  - `service/api.rs:74-129`：RPC 改表驱动 —— `Handler` 类型、`HANDLERS` 26 项、`is_known`、`method_names`；删 `config.get`/`engine.state`/`engine.metrics` 分支与 `config_get`/`engine_state` 函数。
  - `service/engine.rs:1198`：只保留 `metrics_value()`（bootstrap 用，文档写明 2.8.0 收敛）；删 `current_metrics_value()` 与 :533 的预填写（现 :530-534 注释说明由 push 更新）。
  - `methods.rs:40-48`：分派改为 `api::is_known` 判定 + `api::call`。
- 验证：`methods.rs:103 removed_dead_endpoints_are_unknown`（三个名字都报 `未知方法：X`）、`:58 method_table_matches_rpc_contract`（26 项/无重复/关键 7 项）、`:122 dispatch_requires_engine_installation`；`cargo test --lib` 全绿。
- 前端：RPC 表已 26 项、三个死 RPC 已不在且 rpc.test.ts 断言反向存在，无需再改（与前端任务一致）。

## P2#18 methods.rs 硬编码 29 与手抄名单
- 核对结论：**确认**。`methods.rs` 原 :90/:94 写死 29，:142-176 手抄 26 个方法名；与 `api.rs` 的真实白名单漂移（审计 C16：RPC 表 25 项 vs 白名单 29 项）。
- 根因：白名单与分派各维护一份，数量常量手写。
- 改动：`methods.rs` 删 `pub const METHODS` 与手抄名单；`dispatch`:40 直接查 `api::is_known`/`api::call`；数量由 `api::HANDLERS.len()`（26）推导。测试改为互相校验：`method_table_matches_rpc_contract`:58（26 项、无重复、required 7 项）、`every_handler_passes_the_whitelist`:81（每个 `method_names()` 都能 dispatch 且不报未知方法，另含 pointer 3 项）、`removed_dead_endpoints_are_unknown`:103、`unknown_method_is_reported_as_unknown`:114。
- 验证：上述 4 个测试全绿。

## P2#19 device_entry_dict 的 id 占位
- 核对结论：**确认**。原 `serializers::device_entry_dict` 把 `entry.serial` 当 `id`，`engine.rs publish_devices` 之后再覆盖成 `record.id`；注册表未收录的设备（无 record）最终 id 就是原始序列号（未脱敏），中间态还会事件里出现 serial 当 id。
- 根因：序列化函数拿不到注册表 id，用 serial 占位、再由调用方补丁式覆盖。
- 改动：
  - `service/serializers.rs:164`：签名改 `device_entry_dict(entry: &DeviceEntry, id: &str)`；`id.trim()` 为空时回退端点形式 `ep:<serial 小写>`（与 registry::record_id 的无硬件序列号分支一致）。
  - `service/engine.rs:1716-1717`：`publish_devices` 直接传 `record.id`（无记录传空串），删掉原 `dto["id"] = record.id` 覆盖。
- 验证：`serializers.rs:565 device_entry_id_is_the_registry_id_not_the_serial`（`hw:r58m123abc` 且 id != serial）、`:577 device_entry_id_falls_back_to_endpoint_form`（`ep:simulatedpad` 且 != serial）；旧调用点测试同步更新。

## P3 死代码 / 无效状态
- `engine.rs` `started()`（原 1126）：全仓零调用者（grep 命中的都是 `SessionPort::started` 等其它类型）→ **删除**。
- `engine.rs` `system_adb()`（现 1141-1142）、`log_count()`（现 1245-1246）：只有测试调用 → 改 `#[cfg(test)]`，生产二进制不再带这两个公开方法。
- `engine.rs` shutdown 空 if（原 2145-2147）：`if !self.started.swap(false, SeqCst) { 注释 }` 改为 `self.started.store(false, SeqCst)`（现 :2177）+ 注释，去掉无用分支。
- `diagnostics.rs` `server_jar` 字段：全仓只写不读 → **删除**（build_report/static_summary 两处初始化去掉）；`server_jar_present` 保留（summary 报告用，:56/:111/:191/:396）。
- `logic/metrics.rs` `Metrics::with_usage`（原 177-183）：零调用者（连测试都没有）→ **删除**；`with_parts`（现 :178）保留，router.rs:1733 生产使用。
- `logic/geometry.rs`、`logic/ports.rs`：逐项 grep 全仓，无可删项 —— `Placement::new`（router.rs:5400）、`EdgeSegment::new`（geometry.rs:374/503 的 PlacementRaw 转换 + 布局路径使用，属几何核心构造器）、`MonitorInfo::new`（win/desktop.rs:331/613）、`tablet_footprint`/`tablet_exit_point`（router.rs:2706/3857/3875）、`DesktopAdapter::with_win32`（engine.rs:431）、`MaskAdapter::with_win32`（engine.rs:441）均有生产调用者；`Snapshot::to_json` 只有 Python 对拍测试（metrics.rs:656）使用，属指标快照核心 API，**保留**并在测试继续锁 JSON 文本形状。
- service/ 下 `#[allow(dead_code)]` 不实注释：grep `service/**` 无任何 `#[allow(dead_code)]`，该审计子项**不成立**（service-p0 已清理）。
- `src-tauri/src/bridge.rs` 第三个 sidecar 候选 `resources/padlend-core.exe`（原 :315）：tauri externalBin 不往 resources/ 放 sidecar，全仓无生产者 → **删除**该候选（现只认带 triple 与裸名两个）。

## P3 device.server_port 范围脱节
- 核对结论：**部分成立，修法选注释澄清（不改校验范围）**。事实：`tablet/session.rs:772-780` 把 `config.device.server_port`（1..=65535 才取，否则 1234）写进 `SessionConfig`；`tablet/server.rs:328-346 forward()` 在显式端口时 `candidates = vec![port]` 只试这一个，只有 `port()` 为 None 才扫 `C::SERVER_PORT_RANGE`（1234..1245）。会话路径永远带显式端口，所以 `SERVER_PORT_RANGE` 只是"没配端口"时的自动扫描窗口，**不是**用户可配端口的合法域；把它套到 config 校验上会砍掉合法的自定义端口，并破坏 `config_cases.json` 锁定的文案。
- 根因：两个常量语义不同却相邻命名（DEFAULT_SERVER_PORT / SERVER_PORT_RANGE），审计把"自动扫描窗口"误读成"合法端口范围"。
- 改动（行为零变化，只补注释）：`config.rs:209-216` `DeviceCfg::server_port` 字段文档；`config.rs:1364-1370` `validate_tree` 校验处注释，写明显式单端口与自动扫描窗口的区别。
- 验证：`validate_and_validate_tree_report_the_same_problems` 仍按原文案 `device.server_port 必须在 1024..65535` 通过；`fixture_cases_match_python`（config_cases.json 对拍）通过。

## 跨文件待办（交给 lead / 其它 owner）
1. `padlend-core/src/tablet/adb.rs:233-315` `parse_devices` 与 `:47 KNOWN_STATES`：改调 `crate::logic::adb_devices::{parse, KNOWN_STATES}`（行为已对齐，含 mDNS 带空格去重）。
2. `padlend-core/src/tablet/adb.rs:220` 注释过时（"裸 IP 被判成 USB，与引擎相反"）：现已委托 `logic::net`，裸 IP 算无线；请改注释。
3. `padlend-core/src/tablet/adb_links.rs:23`、`tablet/locator.rs:159`：仍有裸 `contains(':')` 端点判断，是否统一走 `logic::net` 由 lead 决定（locator 那条含 IPv6 方括号特判）。
4. `src-tauri/src/shell_log.rs:28-42`：改调 `padlend_core::logic::paths::log_dir()`；`tray.rs:84` 随之对齐。若不想让外壳二进制做改动，也可只换 `log_dir()` 一行。
5. 前端：`src/lib/defaults.ts` 已与新的 fixture/Rust Default 全字段一致（本报告逐字段核对）；`configSchema.ts:281-282` 端口文案与 Rust 一致；`client.ts` RPC 表 26 项、`rpc.test.ts` 已断言三个死 RPC 不存在 —— 后续改默认值请以 fixture 为准。
6. `tablet/server.rs` 的 `SERVER_PORT_RANGE` 扫描从会话路径已不可达（session 恒传 Some）；不属缺陷，勿删扫描（server 单测仍依赖它，例如 server.rs:1135-1138）。

## 验证记录（复现命令）
- `cd padlend-core && cargo check --lib` → Finished（无 warning）
- `cd src-tauri && cargo check` → Finished（无 warning）
- `cd padlend-core && cargo test --lib` → 693 passed; 0 failed; 10 ignored
- `cd src-tauri && cargo test --lib` → 12 passed; 0 failed; 2 ignored（含 bridge::tests::normalize_event_maps_dotted_names_to_colons / normalize_event_keeps_names_without_dots）
