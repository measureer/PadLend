//! 26 个 RPC 方法的实现（对应 Python service/api.py 的 handlers）。
//!
//! 返回值形状由 serializers 与前端 DTO 约定；错误文案尽量沿用 Python 版本，
//! 便于旧日志与用户截图对照。
//!
//! 2.8.0 之前方法名单有三份：这里的 match 分支、methods.rs 手抄的 26 个名字、
//! 前端 RPC 表。删一个方法要改三处，漏一处就只剩运行期「未知方法」。现在
//! [`HANDLERS`] 是唯一的方法表：dispatch 直接查表，methods.rs 的白名单与
//! 单测都读它（前端 src/api/client.ts 的 RPC 表是另一份，由 rpc.test.ts 断言）。

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::constants as C;
use crate::logic::adb_devices;
use crate::logic::net::{is_usb_endpoint, is_wireless_endpoint};
use crate::methods::Reply;
use crate::tablet::adb::normalize_address;

use super::diagnostics;
use super::engine::Engine;
use super::registry::DeviceRecord;
use super::serializers as S;

/// RPC 连接等待上限（1.6.0 由 Python 版的 45s 缩到 30s）。
const CONNECT_TIMEOUT_S: f64 = 30.0;
/// 点击连接时对无线地址做的一次 adb connect 超时。
///
/// 20s 只适合"添加设备"那种明确的新地址；界面点连接时地址通常已经在
/// adb devices 里，真不可达也应该在几秒内给出结果，而不是让"连接中"空转。
const CONNECT_ADB_TIMEOUT_S: f64 = 6.0;
/// 连接过程中每隔多久写一条"仍在连接"日志（用户能看到进度）。
const CONNECT_PROGRESS_S: f64 = 8.0;
/// 同一个"确定性失败"连续出现几次就不必再等（一次失败可能是设备正在唤醒）。
const CONNECT_DEFINITIVE_REPEATS: u32 = 2;

/// 再等也不会变好的失败码：地址/端口错了、adb 根本不在。
///
/// 这类失败以前会一直空转到 CONNECT_TIMEOUT_S（真机上是 35s 白等），
/// 最后还给用户一句"请确认 USB 调试已授权"——与真正的原因无关。
fn definitive_connect_code(code: &str) -> bool {
    matches!(code, "E100" | "E101")
}

/// 失败码对应的可操作提示（拼在真实原因后面）。
fn connect_failure_hint(code: &str) -> &'static str {
    match code {
        "E100" => "找不到 adb：请确认 PadLend 安装目录下的 vendor\\adb 还在（重装可恢复）",
        "E101" => "请回到平板的「无线调试」页面确认 IP:端口（关掉再打开会分配新端口），确认平板没有休眠后重试",
        "E102" => "平板没有开放 /dev/uhid：请确认开发者选项里的「USB 调试（安全设置）」可用",
        "E103" => "平板端服务启动失败：确认平板没有锁屏、空间充足，然后重试",
        "E104" => "端口转发失败：本机 1234 端口可能被占用（关掉其它 PadLend/scrcpy 实例再试）",
        "E105" => "握手失败：平板端服务没起来，重试一次通常就好",
        _ => "请确认平板已连接、未锁屏，且无线调试仍然开启",
    }
}

/// 去掉只给开发者看的内部备注：界面上只留"原因本身"，别让用户读工程细节。
fn user_facing_detail(detail: &str) -> &str {
    let trimmed = detail.trim();
    match trimmed.strip_suffix("（已跳过，避免等待 adb connect 超时）") {
        Some(head) => head.trim(),
        None => trimmed,
    }
}

/// 从列表移除在线设备时，逐条 `adb disconnect` 的超时（与断开按钮一致）。
const REMOVE_ADB_DISCONNECT_TIMEOUT_S: f64 = 3.0;

/// 一个 RPC 处理器的统一签名：都拿引擎与参数，返回 JSON 或中文错误。
pub type Handler = fn(&Arc<Engine>, &Value) -> Result<Value, String>;

/// RPC 方法表：全仓唯一的方法名单（methods.rs 的白名单、单测都读这里）。
///
/// 顺序与前端 `src/api/client.ts` 的 `RPC` 表一致；新增/删除方法必须两边一起
/// 改 —— 前端 `src/tests/rpc.test.ts` 会断言 26 项，这里
/// `method_table_matches_rpc_contract` 断言同样的数字。
pub static HANDLERS: &[(&str, Handler)] = &[
    // -- app -------------------------------------------------------------
    ("app.bootstrap", |engine, _| Ok(engine.snapshot())),
    // app.shutdown 只回 ok：真正退出外壳由 src-tauri 的 shutdown 处理。
    ("app.shutdown", |_, _| Ok(json!({ "ok": true }))),
    // -- 系统 / 配置 -----------------------------------------------------
    ("system.paths", |engine, _| Ok(system_paths(engine))),
    ("config.save", config_save),
    // -- 设备 -----------------------------------------------------------
    ("devices.scan", |engine, _| Ok(devices_scan(engine))),
    ("devices.locate", |engine, params| Ok(devices_locate(engine, params))),
    ("devices.add", devices_add),
    ("devices.connect", devices_connect),
    ("devices.disconnect", |engine, _| Ok(devices_disconnect(engine))),
    ("devices.cancel", |engine, _| Ok(devices_cancel(engine))),
    ("devices.remove", devices_remove),
    // -- 布局 -----------------------------------------------------------
    ("layout.desktop", |engine, _| Ok(layout_desktop(engine))),
    ("layout.initial", |engine, _| Ok(layout_initial(engine))),
    ("layout.save", layout_save),
    // -- 引擎 -----------------------------------------------------------
    ("engine.toggle", |engine, _| Ok(engine_toggle(engine))),
    ("engine.panic", |engine, _| Ok(engine_panic(engine))),
    ("engine.reconnect", |engine, _| Ok(engine_reconnect(engine))),
    ("engine.inject_clipboard", |engine, params| {
        Ok(engine_inject_clipboard(engine, params))
    }),
    // -- 指针校准（2.0.0）------------------------------------------------
    ("pointer.calibrate_begin", |engine, _| pointer_calibrate_begin(engine)),
    ("pointer.calibrate_state", |engine, _| {
        Ok(pointer_calibrate_state(engine))
    }),
    ("pointer.calibrate_end", |engine, _| Ok(pointer_calibrate_end(engine))),
    // -- 诊断 -----------------------------------------------------------
    ("diagnostics.run", |engine, _| diagnostics_run(engine)),
    ("diagnostics.export", diagnostics_export),
    ("diagnostics.static", |_, _| Ok(json!({ "text": diagnostics::static_summary() }))),
    // -- 向导 / 日志 -----------------------------------------------------
    ("wizard.check", |engine, params| Ok(wizard_check(engine, params))),
    ("logs.recent", |engine, params| Ok(logs_recent(engine, params))),
];

/// 方法是否在 [`HANDLERS`] 里（methods.rs 的「未知方法」判定用）。
pub fn is_known(method: &str) -> bool {
    HANDLERS.iter().any(|(name, _)| *name == method)
}

/// 表里的方法名（顺序与 [`HANDLERS`] 一致；单测与文档用）。
pub fn method_names() -> impl Iterator<Item = &'static str> {
    HANDLERS.iter().map(|(name, _)| *name)
}

/// 分派一个方法；app.shutdown 由 methods 层提前拦截。
pub fn call(engine: &Arc<Engine>, method: &str, params: &Value) -> Reply {
    match dispatch(engine, method, params) {
        Ok(value) => Reply::Ok(value),
        Err(message) => Reply::Error(message),
    }
}

fn dispatch(engine: &Arc<Engine>, method: &str, params: &Value) -> Result<Value, String> {
    match HANDLERS.iter().find(|(name, _)| *name == method) {
        Some((_, handler)) => handler(engine, params),
        None => Err(format!("未知方法：{method}")),
    }
}

// -- 小工具 --------------------------------------------------------------

/// 取字符串参数（去空白），缺失/类型不符返回空串。
fn text_param(params: &Value, key: &str) -> String {
    params
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 取整数参数（接受数字与数字字符串）。
fn int_param(params: &Value, key: &str) -> i64 {
    match params.get(key) {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn config_path_text(engine: &Engine) -> String {
    engine.config_path().display().to_string()
}

/// 真实日志目录：外壳把引擎 stderr 重定向到 %LOCALAPPDATA%\PadLend\service.log
/// （src-tauri/src/bridge.rs），shell.log 也在同目录。历史设计里的 config_dir/logs
/// 在 2.x 没有任何写入者，前端的「打开日志目录…」不能打开那个空目录。
///
/// 2.8.0 起判定只在 crate::logic::paths::log_dir 一份（外壳的 bridge.rs 与
/// shell_log.rs 同源），这里只负责转成字符串返回。
fn log_dir_text() -> String {
    crate::logic::paths::log_dir().display().to_string()
}

// -- app / config --------------------------------------------------------

fn system_paths(engine: &Engine) -> Value {
    json!({
        "configPath": config_path_text(engine),
        "logDir": log_dir_text(),
        "noticesPath": C::app_dir().join("THIRD_PARTY_NOTICES.md").display().to_string(),
        "version": C::VERSION,
        "license": C::LICENSE,
        "appName": C::APP_NAME,
    })
}

/// 把引擎里的最新配置推给会话。
///
/// Python 的会话共享同一个 Config 对象，保存即可见；Rust 的会话配置是构造期快照，
/// 只在连接时读取的开关（转发平板声音、熄屏、端口、指针速度）必须显式推送。
fn sync_session_config(engine: &Arc<Engine>) {
    if let Some(session) = engine.session_port() {
        session.sync_config(&engine.config_clone());
    }
}

fn config_save(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    let patch = match params.get("patch") {
        None | Some(Value::Null) => json!({}),
        Some(value) => value.clone(),
    };
    if !patch.is_object() {
        return Err("配置补丁必须是对象".to_string());
    }
    let audio_before = engine.with_config(|config| config.misc.forward_audio);
    let backup = engine.config_clone();
    let mut problems = Vec::new();
    engine.with_config(|config| {
        problems.extend(S::apply_config_patch(config, &patch));
        problems.extend(config.validate());
    });
    if !problems.is_empty() {
        // 先改后校验：失败必须整体回滚，避免污染运行中的配置。
        engine.replace_config(backup);
        return Err(problems.join("；"));
    }
    if let Err(err) = engine.save_config() {
        // 写盘失败时内存配置也必须回滚，否则下一次无关保存会把未保存的配置落盘。
        engine.replace_config(backup);
        return Err(err.to_string());
    }
    // 1.7.7：一处推给所有组件 —— Router 的配置、会话参数、全局快捷键。
    // 以前 Router 拿的是构造期快照，鼠标倍率/键盘开关改了要重连才生效。
    engine.apply_live_config();
    let config = engine.config_dict()?;
    engine.emit("config", json!({ "config": config.clone(), "issues": [] }));
    engine.emit_log("CONFIG", format!("配置已保存：{}", config_path_text(engine)));
    let audio_after = engine.with_config(|config| config.misc.forward_audio);
    if audio_before != audio_after {
        engine.emit_log("AUDIO", "音频转发设置已保存，重新连接平板后生效");
    }
    Ok(json!({ "config": config, "issues": [], "path": config_path_text(engine) }))
}

// -- 设备 ----------------------------------------------------------------

fn devices_scan(engine: &Arc<Engine>) -> Value {
    let (entries, error) = engine.scan_devices();
    let devices = engine.publish_devices(&entries, &error);
    let hint = if !error.is_empty() {
        if error.to_lowercase().contains("adb") {
            "未找到 adb（打包版应内置）".to_string()
        } else {
            error.clone()
        }
    } else {
        let online = devices
            .iter()
            .filter(|item| item.get("online").and_then(Value::as_bool).unwrap_or(false))
            .count();
        format!("{online} 台设备")
    };
    engine.emit_log("DEVICE", format!("扫描设备：{hint}"));
    json!({ "devices": devices, "hint": hint, "error": error })
}

fn devices_locate(engine: &Arc<Engine>, _params: &Value) -> Value {
    // 与 Python 一致：忽略请求参数，查找对象来自设备注册表（simulate 下直接回放缓存）。
    let located = engine.locate_devices();
    json!({ "located": located })
}

fn devices_add(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    let address = normalize_address(&text_param(params, "address"));
    if address.is_empty() {
        return Err("请填写平板上的 IP 地址与端口".to_string());
    }
    let Some(adb) = engine.adb_api() else {
        return Err("adb 接口不可用".to_string());
    };
    let code = text_param(params, "code");
    if !code.is_empty() {
        // 配对结果不能丢：配对失败时后面必然连不上，用户只会看到一句
        // 与本机无关的"连接超时"，而真正的原因（配对码过期/端口不对）被吞掉。
        if let Err(err) = adb.pair(&address, &code, C::ADB_PAIR_TIMEOUT) {
            // adb 的原文已经带地址和判断，这里只补"下一步怎么做"。
            let detail = err.detail.trim().to_string();
            engine.emit_log("DEVICE", detail.clone());
            return Err(format!(
                "{detail}。请趁平板「使用配对码配对设备」弹窗还开着填：弹窗关掉后配对码和配对端口都会失效"
            ));
        }
    }
    // 只有网络地址才需要先 adb connect：USB 序列号交给 devices_connect 走 USB 路径
    // （对 USB 序列号跑 adb connect 必然报错，不能因此拦下 USB 添加）。
    if is_wireless_endpoint(&address) {
        if let Err(err) = adb.connect(&address, C::ADB_CONNECT_TIMEOUT) {
            let detail = err.detail.trim().to_string();
            engine.emit_log("DEVICE", detail.clone());
            // 配对成功却连不上，最常见的原因是用户填了"配对端口"——它不能用来连调试。
            return Err(if code.is_empty() {
                detail
            } else {
                format!(
                    "{detail}。配对本身已成功，能连接的是「无线调试」主页面上的 IP:端口，和配对弹窗里的端口不是同一个"
                )
            });
        }
    }
    devices_connect(engine, &json!({ "serial": address }))
}

fn devices_connect(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    let serial = text_param(params, "serial");
    if serial.is_empty() {
        return Err("请选择一个已授权的设备".to_string());
    }
    let Some(router) = engine.router().cloned() else {
        return Err("引擎未启动".to_string());
    };
    // 先把目标写进引擎配置：会话的候选串来自 device_candidates()，不同步会出现
    // "点了新端口、会话仍连配置/注册表里的旧端口"（真机日志里的 44731）。
    // 取代次要在触发连接之前：此刻之后任何一次 devices.cancel 都会让本轮
    // 轮询立刻收尾（否则用户只能干等 CONNECT_TIMEOUT_S）。
    let epoch = engine.connect_epoch();
    // 失败时把 device.serial 还原：否则配置里会留下一个连不上的地址，
    // 下次启动的 auto_connect 会照着它去连，用户以为"软件坏了"。
    let previous_serial = engine.requested_serial();
    engine.set_requested_serial(&serial);
    engine.emit_log("DEVICE", format!("连接请求：{serial}"));
    if is_wireless_endpoint(&serial) {
        if let Some(adb) = engine.adb_api() {
            let _ = adb.connect(&serial, CONNECT_ADB_TIMEOUT_S);
        }
    }
    // adb connect 可能占了整整 CONNECT_ADB_TIMEOUT_S，期间用户已经点了「取消连接」；
    // 这时再 connect_device 会把刚被 disconnect_device 挂起的会话重新拉起来。
    if engine.connect_cancelled(epoch) {
        if previous_serial != serial && engine.requested_serial() == serial {
            engine.set_requested_serial(&previous_serial);
        }
        engine.emit_log("DEVICE", "连接已取消（用户主动）");
        return Ok(json!({ "ok": false, "cancelled": true, "message": "连接已取消" }));
    }
    router.connect_device(Some(serial.as_str()));
    engine.enable_facts();
    let deadline = Instant::now() + Duration::from_secs_f64(CONNECT_TIMEOUT_S);
    let mut found = None;
    let mut last_progress = Instant::now();
    // 只看"本次请求之后"新产生的失败：上一次尝试的失败与本轮无关。
    let failure_base = router.connect_failure_seq();
    let mut last_failure: Option<crate::logic::router::ConnectFailure> = None;
    let mut last_failure_seq = 0u64;
    let mut repeated_code = String::new();
    let mut repeated = 0u32;
    while Instant::now() < deadline {
        if engine.connect_cancelled(epoch) {
            // 取消可能发生在 connect_device 之后，会话已经在后台跑起来了：
            // 再挂起一次，保证被取消的连接不会自己在后面连上。
            router.disconnect_device();
            if previous_serial != serial && engine.requested_serial() == serial {
                engine.set_requested_serial(&previous_serial);
            }
            engine.emit_log("DEVICE", "连接已取消（用户主动）");
            return Ok(json!({ "ok": false, "cancelled": true, "message": "连接已取消" }));
        }
        if let Some(facts) = router.facts() {
            if !facts.serial.trim().is_empty() {
                found = Some(facts);
                break;
            }
        }
        if let Some(failure) = router.connect_failure_since(failure_base) {
            // 同一确定性失败连续两次（端口不可达之类）说明再等也不会好：
            // 立刻收尾，把 router 里记录的真实原因返回给界面，而不是空转到 30s。
            // 只数**新的**失败序号，否则同一个失败会被每 100ms 的轮询重复数到。
            if failure.seq != last_failure_seq {
                last_failure_seq = failure.seq;
                if failure.code == repeated_code {
                    repeated += 1;
                } else {
                    repeated_code = failure.code.clone();
                    repeated = 1;
                }
            }
            last_failure = Some(failure);
            if repeated >= CONNECT_DEFINITIVE_REPEATS && definitive_connect_code(&repeated_code) {
                break;
            }
        }
        if last_progress.elapsed() >= Duration::from_secs_f64(CONNECT_PROGRESS_S) {
            last_progress = Instant::now();
            engine.emit_log("DEVICE", format!("仍在连接 {serial}（可点「取消连接」中止）"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    match found {
        Some(facts) => {
            engine.remember_device(&serial, "", Some(&facts));
            // 与 Python 的 _capture_mac 一致：无线设备连上后**后台**读一次 Wi-Fi MAC，
            // 路由器换 IP 时还能靠它找回平板。读不到就保持空串，绝不阻塞连接流程。
            if is_wireless_endpoint(&serial) {
                if let Some(adb) = engine.adb_api() {
                    let engine_bg = Arc::clone(engine);
                    let serial_bg = serial.clone();
                    std::thread::spawn(move || {
                        let mac = adb.wifi_mac(Some(serial_bg.as_str()));
                        let mac = mac.trim();
                        if !mac.is_empty() {
                            engine_bg.remember_mac(&serial_bg, mac);
                        }
                    });
                }
            }
            engine.sync_facts_now();
            engine.emit_log("DEVICE", format!("已连接 {serial}"));
            Ok(json!({ "ok": true, "message": "" }))
        }
        None => {
            // 没连上：还原配置里的地址，并按 router 记录的真实原因给出提示。
            if previous_serial != serial && engine.requested_serial() == serial {
                engine.set_requested_serial(&previous_serial);
            }
            let message = match &last_failure {
                Some(failure) if definitive_connect_code(&failure.code) => {
                    // 确定性失败：后台重试也不会成功，挂起会话免得一直空转。
                    if let Some(router) = engine.router() {
                        router.disconnect_device();
                    }
                    format!(
                        "连接失败（{}）：{}。{}",
                        failure.code,
                        user_facing_detail(&failure.detail),
                        connect_failure_hint(&failure.code)
                    )
                }
                Some(failure) => format!(
                    "连接超时（{CONNECT_TIMEOUT_S:.0}s）：{}。{}",
                    user_facing_detail(&failure.detail),
                    connect_failure_hint(&failure.code)
                ),
                None => format!(
                    "连接超时（{CONNECT_TIMEOUT_S:.0}s）：还没收到 {serial} 的设备信息。请确认平板上的无线调试已开启、平板已解锁回到桌面，然后重试（首次连接可能需要十几秒）"
                ),
            };
            engine.emit_log("DEVICE", format!("操作失败：{message}"));
            Ok(json!({ "ok": false, "message": message }))
        }
    }
}

/// 取消正在进行的首连（设备页"取消连接"按钮）。
///
/// 线程化 RPC 之后这条请求不会再被 devices.connect 挡住，所以用户随时能按。
fn devices_cancel(engine: &Arc<Engine>) -> Value {
    engine.cancel_connect();
    json!({ "ok": true })
}

fn devices_disconnect(engine: &Arc<Engine>) -> Value {
    if let Some(router) = engine.router() {
        router.disconnect_device();
    }
    // 1.7.2：会话 teardown 不会关 adb 连接，这里补一刀，否则平板一直挂在
    // adb devices 里（用户会以为「点断开」并没有断开无线调试）。
    engine.release_adb_connections();
    engine.emit_log("DEVICE", "已断开");
    json!({ "ok": true })
}

// -- 指针校准（2.0.0）--------------------------------------------------

/// 校准读数转 JSON。
fn calibration_value(state: crate::logic::router::CalibrationState) -> Value {
    json!({
        "active": state.active,
        "captured": state.captured,
        "countsX": state.counts_x,
        "countsY": state.counts_y,
        "width": state.width,
        "height": state.height,
        "pxPerCount": (state.px_per_count() * 1000.0).round() / 1000.0,
    })
}

fn pointer_calibrate_begin(engine: &Arc<Engine>) -> Result<Value, String> {
    let Some(router) = engine.router() else {
        return Err("尚无设备会话：请先连接平板".to_string());
    };
    router
        .calibrate_begin()
        .map(calibration_value)
        .map_err(|err| err.detail().to_string())
}

fn pointer_calibrate_state(engine: &Arc<Engine>) -> Value {
    match engine.router() {
        Some(router) => calibration_value(router.calibrate_state()),
        None => json!({
            "active": false, "captured": false, "countsX": 0, "countsY": 0,
            "width": 0, "height": 0, "pxPerCount": 0.0,
        }),
    }
}

fn pointer_calibrate_end(engine: &Arc<Engine>) -> Value {
    match engine.router() {
        Some(router) => calibration_value(router.calibrate_end()),
        None => pointer_calibrate_state(engine),
    }
}

/// 当前会话的事实快照（Router 是权威；测试环境没有 Router 时退回引擎镜像）。
fn current_facts(engine: &Arc<Engine>) -> Option<crate::logic::router::DeviceFacts> {
    match engine.router() {
        Some(router) => router.facts(),
        None => engine.facts(),
    }
}

/// 当前连着的那台设备是否就是这条注册表记录（serial/别名或硬件序列号命中）。
fn live_serial_for(
    record: &DeviceRecord,
    facts: Option<&crate::logic::router::DeviceFacts>,
) -> Option<String> {
    let facts = facts?;
    let serial = facts.serial.trim();
    if !serial.is_empty() && record.endpoint(serial).is_some() {
        return Some(serial.to_string());
    }
    let hardware = facts.hardware_serial.trim();
    if !hardware.is_empty()
        && !record.hardware_serial.is_empty()
        && record.hardware_serial.eq_ignore_ascii_case(hardware)
    {
        return Some(serial.to_string());
    }
    None
}

/// 最近一次扫描结果里在线的 serial。
fn online_device_serials(engine: &Arc<Engine>) -> Vec<String> {
    engine
        .devices_snapshot()
        .into_iter()
        .filter(|dto| dto.get("online").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|dto| {
            dto.get("serial")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

fn record_is_online(record: &DeviceRecord, online: &[String]) -> bool {
    record.endpoints.iter().any(|endpoint| {
        online
            .iter()
            .any(|serial| endpoint.matches(serial) || serial.eq_ignore_ascii_case(&endpoint.serial))
    })
}

/// 移除设备前关掉它的无线 adb 链路；只动这条记录里的端点，不碰别的设备。
///
/// USB 设备没有可断开的 adb 链路，能断的只有 PadLend 会话本身（由调用方先停掉）。
fn disconnect_removed_wireless(
    engine: &Arc<Engine>,
    record: &DeviceRecord,
    online: &[String],
    active: bool,
) -> usize {
    let Some(adb) = engine.adb_api() else {
        return 0;
    };
    let mut targets: Vec<String> = Vec::new();
    for endpoint in &record.endpoints {
        let serial = endpoint.serial.trim();
        if serial.is_empty() || !is_wireless_endpoint(serial) {
            continue;
        }
        let is_online = online
            .iter()
            .any(|item| endpoint.matches(item) || item.eq_ignore_ascii_case(serial));
        if !active && !is_online {
            continue;
        }
        if !targets.iter().any(|item| item.eq_ignore_ascii_case(serial)) {
            targets.push(serial.to_string());
        }
    }
    let count = targets.len();
    for target in targets {
        let text = adb.disconnect(Some(target.as_str()), REMOVE_ADB_DISCONNECT_TIMEOUT_S);
        let text = text.trim();
        eprintln!(
            "[api] 从列表移除前断开无线调试连接 {target}：{}",
            if text.is_empty() { "（adb 无输出）" } else { text }
        );
    }
    count
}

fn devices_remove(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    let serial = text_param(params, "serial");
    if serial.is_empty() {
        return Ok(json!({ "ok": false }));
    }
    let current = engine.config_clone().device.serial;
    let record = engine.with_registry(|registry| registry.find_by_serial(&serial).cloned());

    // 2.4.0：在线设备先断开，再从列表删除。旧实现只删记录，PadLend 的会话照旧连着，
    // 用户看到的是「点了移除，平板还在接管」；无线设备还会继续挂在 adb devices 里。
    let facts = current_facts(engine);
    let was_active = record
        .as_ref()
        .and_then(|record| live_serial_for(record, facts.as_ref()))
        .is_some()
        || facts.as_ref().is_some_and(|facts| {
            facts.serial.trim().eq_ignore_ascii_case(serial.trim())
        });
    let online = online_device_serials(engine);
    let online_matched = record
        .as_ref()
        .map(|record| record_is_online(record, &online))
        .unwrap_or_else(|| {
            online
                .iter()
                .any(|item| item.eq_ignore_ascii_case(serial.trim()))
        });
    if was_active {
        if let Some(router) = engine.router() {
            router.disconnect_device();
        }
        engine.sync_facts_now();
        engine.emit_log("DEVICE", format!("已断开在线设备 {serial}"));
    }
    let disconnected_wireless = match &record {
        Some(record) => {
            disconnect_removed_wireless(engine, record, &online, was_active || online_matched)
        }
        None => {
            // 不在注册表里的在线无线设备（其它工具连上 / 已删记录）：同样要断开 adb 链路。
            if is_wireless_endpoint(&serial) && (was_active || online_matched) {
                if let Some(adb) = engine.adb_api() {
                    let text = adb.disconnect(Some(serial.as_str()), REMOVE_ADB_DISCONNECT_TIMEOUT_S);
                    eprintln!(
                        "[api] 从列表移除前断开无线调试连接 {serial}：{}",
                        if text.trim().is_empty() { "（adb 无输出）" } else { text.trim() }
                    );
                    1
                } else {
                    0
                }
            } else {
                0
            }
        }
    };
    if !was_active && disconnected_wireless > 0 {
        engine.emit_log("DEVICE", format!("已断开无线调试连接 {serial}"));
    }

    let mut removed = false;
    let mut removed_current = false;
    match &record {
        Some(record) => {
            for endpoint in record.endpoints.clone() {
                removed =
                    engine.with_registry(|registry| registry.remove(&endpoint.serial)) || removed;
                for alias in &endpoint.aliases {
                    engine.remove_located(alias);
                }
                engine.remove_located(&endpoint.serial);
                if endpoint.serial == current
                    || endpoint.aliases.iter().any(|alias| alias == &current)
                {
                    removed_current = true;
                }
            }
        }
        None => {
            removed = engine.with_registry(|registry| registry.remove(&serial));
        }
    }
    if removed {
        // 写盘失败（磁盘满、目录只读）以前被 save_registry 的 bool 吞掉：界面显示删掉了，
        // 重启后记录又回来。这里把原因交给事件日志，至少用户能在诊断里看到（P1-26）。
        if let Err(err) = engine.with_registry(|registry| registry.save_checked()) {
            engine.emit_log("DEVICE", format!("保存设备记录失败：{err}"));
        }
        engine.remove_located(&serial);
    }
    if removed_current || current == serial || was_active {
        let remaining = engine.with_registry(|registry| registry.serials(""));
        engine.with_config(|config| {
            config.device.serial = remaining.first().cloned().unwrap_or_default();
        });
    }
    engine.save_config()?;
    sync_session_config(engine);
    let config = engine.config_dict()?;
    engine.emit("config", json!({ "config": config.clone(), "issues": [] }));
    engine.emit_log("DEVICE", format!("已从列表移除 {serial}"));
    Ok(json!({ "ok": true, "config": config }))
}

// -- 布局 ----------------------------------------------------------------

fn layout_desktop(engine: &Arc<Engine>) -> Value {
    engine.refresh_desktop();
    let monitors = engine.monitors();
    let segments = engine.exterior_segments();
    let bounds = engine.bounding_box();
    let mut value = S::desktop_dict(&monitors, &segments, &bounds);
    value["placement"] = S::placement_dict(engine.placement().as_ref());
    value["tablet"] = S::facts_dict(engine.facts().as_ref());
    value
}

fn layout_initial(engine: &Arc<Engine>) -> Value {
    json!({ "placement": S::placement_dict(engine.placement().as_ref()) })
}

fn layout_save(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    // `remove:true` 走独立分支 —— 删除某设备某方向的存档只需要
    // identity + orientation，不再要求带一个完整的 placement 对象。
    if params
        .get("remove")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return layout_remove(engine, params);
    }
    let data = params.get("placement").cloned().unwrap_or(Value::Null);
    if !data.is_object() {
        return Err("没有可保存的布局".to_string());
    }
    let placement = S::placement_from_dict(&data);
    if engine.monitor_device(placement.segment.monitor_handle).is_empty() {
        return Err("摆位对应的显示器已不存在，请重新拖动".to_string());
    }
    let mut identity = text_param(params, "identity");
    if identity.is_empty() {
        identity = engine.layout_identity(None);
    }
    let mut bucket = text_param(params, "orientation");
    if bucket.is_empty() {
        bucket = engine.orientation_bucket(None);
    }
    let path = engine.config_path().to_path_buf();
    let problems = engine.with_config(|config| {
        let backup = config.clone();
        let mut problems = Vec::new();
        if !identity.is_empty() && (bucket == "landscape" || bucket == "portrait") {
            let mut profile = crate::config::PlacementCfg::default();
            engine.apply_placement_to_config(&placement, &mut profile);
            config.layouts.set(&identity, &bucket, profile);
            // 缩放两个方向共用（DESIGN_LAYOUT_SCALE Q1）：另一方向已有存档时
            // 只同步 scale，保留它自己的边与位置。
            let other = if bucket == "landscape" { "portrait" } else { "landscape" };
            config.layouts.set_scale(&identity, other, placement.scale);
        }
        engine.apply_placement_to_config(&placement, &mut config.placement);
        // 布局页只校验自己负责的字段。
        problems.extend(
            config
                .validate()
                .into_iter()
                .filter(|problem| problem.starts_with("placement.")),
        );
        if problems.is_empty() {
            if let Err(err) = config.save(&path) {
                problems.push(err.to_string());
            }
        }
        if !problems.is_empty() {
            // 先改后校验/写盘：失败必须整体回滚，不能把未落盘的摆位留在内存配置里。
            *config = backup;
        }
        problems
    });
    if !problems.is_empty() {
        return Err(problems.join("；"));
    }
    engine.set_placement_value(placement.clone());
    engine.set_layout_key(&identity, &bucket);
    engine.emit(
        "placement",
        json!({
            "placement": S::placement_dict(Some(&placement)),
            "dirty": false,
            "reason": "saved",
        }),
    );
    let config = engine.config_dict()?;
    engine.emit("config", json!({ "config": config.clone(), "issues": [] }));
    let bucket_text = if bucket == "landscape" { "横屏" } else { "竖屏" };
    engine.emit_log(
        "PLACE",
        format!(
            "布局已保存（{bucket_text}）：吸附 {} offset={:.2} scale={:.2}",
            placement.segment.edge.as_str(),
            placement.offset,
            placement.scale
        ),
    );
    Ok(json!({
        "config": config,
        "placement": S::placement_dict(Some(&placement)),
    }))
}

/// 删除一台设备某个方向的布局存档（`layout.save` + `remove:true`）。
///
/// 删掉的可能正是当前生效的那条：先无条件清掉 `layout_key`，再按"现在的事实"
/// 重算一次 —— 有设备就走 `apply_layout_for_facts`（同设备另一方向还在就切过去，
/// 都没有就回退全局 `placement`）；没设备（模拟/已断开）就直接回退全局摆位。
fn layout_remove(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    let mut identity = text_param(params, "identity");
    if identity.is_empty() {
        identity = engine.layout_identity(None);
    }
    if identity.is_empty() {
        return Err("没有可删除的布局：请先连接平板或指定设备".to_string());
    }
    let mut bucket = text_param(params, "orientation");
    if bucket.is_empty() {
        bucket = engine.orientation_bucket(None);
    }
    let bucket_text = if bucket == "portrait" { "竖屏" } else { "横屏" };

    let path = engine.config_path().to_path_buf();
    let (removed, problems) = engine.with_config(|config| {
        let backup = config.clone();
        let removed = config.layouts.remove(&identity, &bucket);
        let mut problems = Vec::new();
        if removed {
            if let Err(err) = config.save(&path) {
                problems.push(err.to_string());
            }
        }
        if !problems.is_empty() {
            *config = backup;
        }
        (removed, problems)
    });
    if !problems.is_empty() {
        return Err(problems.join("；"));
    }

    engine.set_layout_key("", "");
    match engine.facts() {
        Some(facts) => engine.apply_layout_for_facts(&facts),
        None => {
            let global = engine.with_config(|config| config.placement.clone());
            if let Some(placement) = engine.placement_from_config(&global, false) {
                engine.set_placement_value(placement.clone());
                engine.emit(
                    "placement",
                    json!({
                        "placement": S::placement_dict(Some(&placement)),
                        "dirty": false,
                        "reason": "global",
                    }),
                );
            }
        }
    }

    let config = engine.config_dict()?;
    engine.emit("config", json!({ "config": config.clone(), "issues": [] }));
    engine.emit_log(
        "PLACE",
        format!(
            "布局已移除（{bucket_text}）：{identity}{}",
            if removed { "" } else { "（原本没有存档）" }
        ),
    );
    let placement = engine.placement();
    Ok(json!({
        "ok": true,
        "removed": removed,
        "config": config,
        "placement": S::placement_dict(placement.as_ref()),
    }))
}

// -- 引擎 ----------------------------------------------------------------

pub(crate) fn engine_toggle(engine: &Arc<Engine>) -> Value {
    if let Some(router) = engine.router() {
        router.toggle_manual();
    }
    engine.emit_log("MANUAL", "手动接管 / 交还");
    json!({ "ok": true })
}

pub(crate) fn engine_panic(engine: &Arc<Engine>) -> Value {
    if let Some(router) = engine.router() {
        router.emergency_stop();
    }
    engine.mask_release();
    engine.emit_log("PANIC", "急停：已释放遮罩与输入");
    json!({ "ok": true })
}

fn engine_reconnect(engine: &Arc<Engine>) -> Value {
    if let Some(router) = engine.router() {
        router.resync_pointer();
    }
    engine.emit_log("RECONNECT", "重新同步指针");
    json!({ "ok": true })
}

fn engine_inject_clipboard(engine: &Arc<Engine>, params: &Value) -> Value {
    let text = params.get("text").and_then(Value::as_str).unwrap_or_default();
    let mut ok = false;
    if !text.is_empty() {
        if let Some(router) = engine.router() {
            ok = router.inject_clipboard(text);
        }
    }
    json!({ "ok": ok })
}

// -- 诊断 ----------------------------------------------------------------

fn diagnostics_run(engine: &Arc<Engine>) -> Result<Value, String> {
    let mut results: Vec<diagnostics::CommandResult> = Vec::new();
    for (label, args) in diagnostics::STEPS.iter() {
        let (code, stdout, stderr) = engine.run_adb(args);
        results.push(diagnostics::CommandResult {
            label: label.to_string(),
            code,
            stdout,
            stderr,
        });
        engine.emit("diagnostics.progress", json!({ "label": label }));
    }
    let report = diagnostics::build_report(&results);
    let device = report
        .primary_device()
        .map(|entry| (entry.serial.clone(), entry.state.clone()));
    let text = report.to_text();
    // A4：RPC 出口一行都不能带真序列号 / IP / 用户名。text 早就走脱敏，
    // 但 summary / errors 以前原样返回（summary 第一行就是真序列号）。
    let summary = report.redacted_summary();
    let errors = report.redacted_errors();
    let collected_at = report.collected_at.clone();
    engine.set_report(report);
    engine.emit_log("DIAG", "诊断采集完成");
    // A4：device.serial 返回真实序列号（src/api/types.ts 对该字段的语义就是这样），
    // 脱敏只作用于给人看的 text / summary / errors；诊断包内的 diagnostics.txt
    // 同样走 to_text()，不存在未脱敏位置。
    let (serial, state) = match device {
        Some((serial, state)) => (serial, state),
        None => (String::new(), String::new()),
    };
    Ok(json!({
        "text": text,
        "summary": summary,
        "errors": errors,
        "device": { "serial": serial, "state": state },
        "collectedAt": collected_at,
    }))
}

fn diagnostics_export(engine: &Arc<Engine>, params: &Value) -> Result<Value, String> {
    let Some(report) = engine.report() else {
        return Err("请先采集诊断信息".to_string());
    };
    let directory = text_param(params, "directory");
    let directory = if directory.is_empty() {
        None
    } else {
        Some(Path::new(&directory))
    };
    let path = report.export(directory)?;
    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
        engine.emit_log("DIAG", format!("已导出诊断包：{name}"));
    }
    Ok(json!({ "path": path.display().to_string() }))
}

// -- 向导 / 日志 ---------------------------------------------------------

/// 从 `adb devices -l` 输出里取在线设备序列号。
///
/// 解析交给 [`adb_devices::parse`]（与诊断包、设备页共用）：以前这里按空白切
/// 前两个 token，mDNS 那种 serial 自带空格的设备会被截成半截，`no permissions`
/// 也会被当成 `no`。
fn online_serials(stdout: &str) -> Vec<String> {
    adb_devices::parse(stdout)
        .into_iter()
        .filter(|entry| entry.online())
        .map(|entry| entry.serial)
        .collect()
}

/// 首次向导只接受 USB 设备：无线调试（IP:端口 / mDNS / 裸 IP）在首次设置里一律忽略。
fn usb_online_serials(stdout: &str) -> Vec<String> {
    online_serials(stdout)
        .into_iter()
        .filter(|serial| is_usb_endpoint(serial))
        .collect()
}

fn wizard_check(engine: &Arc<Engine>, params: &Value) -> Value {
    let step = int_param(params, "step");
    if step == 0 {
        let (code, stdout, stderr) = engine.run_adb(&["devices", "-l"]);
        let all_serials = online_serials(&stdout);
        let usb_serials = usb_online_serials(&stdout);
        if stdout.contains("unauthorized") {
            return json!({
                "ok": false,
                "text": "设备显示 unauthorized：请在平板上点「允许 USB 调试」。",
            });
        }
        if code != 0 {
            let text = if stderr.is_empty() {
                "adb 检测失败，请重试。"
            } else {
                stderr.as_str()
            };
            return json!({ "ok": false, "text": text });
        }
        if all_serials.is_empty() {
            return json!({
                "ok": false,
                "text": "未检测到设备，请检查数据线与 USB 调试。",
            });
        }
        if usb_serials.is_empty() {
            // 首次设置必须走 USB：无线调试只添加了 adb 链路，没法在向导里完成
            // 授权与 UHID 检查，而且端口会变，用户很容易在第一步卡住。
            return json!({
                "ok": false,
                "text": format!(
                    "只看到无线调试设备（{}）；首次设置必须用 USB 数据线连接平板，无线调试不能完成首次添加。",
                    all_serials.join("、")
                ),
            });
        }
        return json!({
            "ok": true,
            "text": format!("已通过 USB 连接：{}；USB 调试已开启。", usb_serials.join("、")),
        });
    }
    if step == 1 {
        let (_, group, _) = engine.run_adb(&["shell", "id"]);
        let (_, opened, _) = engine.run_adb(&["shell", "exec 3<>/dev/uhid && echo OPEN_OK"]);
        let has_group = diagnostics::parse_uhid_group(&group);
        let can_open = diagnostics::parse_uhid_open(&opened);
        let text = [
            format!("uhid 组：{}", if has_group { "有" } else { "无" }),
            format!("/dev/uhid 可打开：{}", if can_open { "是" } else { "否" }),
            format!("相对鼠标注入{}。", if can_open { "可用" } else { "不可用" }),
        ]
        .join("\n");
        return json!({ "ok": can_open, "text": text });
    }
    json!({ "ok": true, "text": "一切就绪，回到主窗口开始使用。" })
}

fn logs_recent(engine: &Arc<Engine>, params: &Value) -> Value {
    let limit = int_param(params, "limit");
    let limit = if limit <= 0 { 200 } else { limit as usize };
    json!({ "logs": engine.logs_recent(limit) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::engine::EngineOptions;
    use std::sync::Mutex;

    fn engine_for(name: &str) -> Arc<Engine> {
        let mut dir = std::env::temp_dir();
        dir.push(format!("padlend-api-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        Engine::open(EngineOptions {
            simulate: true,
            no_hooks: true,
            config_path: Some(dir.join("config.yaml")),
            emit: Some(Arc::new(move |event: &str, data: Value| {
                if let Ok(mut guard) = sink.lock() {
                    guard.push((event.to_string(), data));
                }
            })),
            start_router: Some(false),
        })
        .expect("测试引擎应能构造")
    }

    fn ok_value(reply: Reply) -> Value {
        match reply {
            Reply::Ok(value) => value,
            Reply::Error(message) => panic!("期望成功，得到错误：{message}"),
        }
    }

    #[test]
    fn system_paths_has_six_keys() {
        let engine = engine_for("paths");
        let value = ok_value(call(&engine, "system.paths", &json!({})));
        let object = value.as_object().expect("应是对象");
        assert_eq!(object.len(), 6);
        assert!(object.contains_key("configPath"));
        assert!(object.contains_key("noticesPath"));
        assert!(
            value["logDir"].as_str().map(|text| !text.is_empty()).unwrap_or(false),
            "logDir 必须指向真实日志目录（外壳的 service.log/shell.log 所在）"
        );
        assert_eq!(value["license"], "Apache-2.0");
        assert_eq!(value["appName"], "PadLend");
    }

    #[test]
    fn config_save_roundtrip_success_and_rollback() {
        let engine = engine_for("config");
        // config.get 已于 2.8.0 删除：配置快照直接从引擎取（前端只走 app.bootstrap
        // 拿配置，config.save 返回保存后的快照）。
        assert!(engine.config_dict().expect("配置应能序列化").is_object());
        assert!(engine.issues().is_empty(), "默认配置不应有修复问题");
        assert!(!engine.config_path().display().to_string().is_empty());

        let saved = ok_value(call(
            &engine,
            "config.save",
            &json!({ "patch": { "ui": { "theme": "light" } } }),
        ));
        assert_eq!(saved["issues"], json!([]));
        assert_eq!(saved["config"]["ui"]["theme"], "light");
        assert_eq!(engine.config_clone().ui.theme, "light");

        // 非法端口要整体回滚并返回中文问题。
        match call(
            &engine,
            "config.save",
            &json!({ "patch": { "device": { "server_port": 1 } } }),
        ) {
            Reply::Error(message) => assert!(message.contains("device.server_port")),
            other => panic!("非法端口应失败：{other:?}"),
        }
        assert_eq!(engine.config_clone().ui.theme, "light", "失败后必须回滚");
    }

    #[test]
    fn config_save_requires_object_patch() {
        let engine = engine_for("patch-type");
        match call(&engine, "config.save", &json!({ "patch": 42 })) {
            Reply::Error(message) => assert_eq!(message, "配置补丁必须是对象"),
            other => panic!("应报错：{other:?}"),
        }
    }

    /// 只有地址/端口类错误才算"再等也不会好"，且每种失败码都要有可操作提示。
    #[test]
    fn definitive_failure_codes_and_hints() {
        assert!(definitive_connect_code("E100"), "adb 缺失不该继续等");
        assert!(definitive_connect_code("E101"), "端口不可达不该继续等");
        assert!(!definitive_connect_code("E105"), "握手失败值得重试");
        assert!(!definitive_connect_code(""));
        for code in ["E100", "E101", "E102", "E103", "E104", "E105", "E106", "E900"] {
            assert!(
                !connect_failure_hint(code).trim().is_empty(),
                "{code} 必须给用户一句下一步怎么做"
            );
        }
    }

    #[test]
    fn layout_save_without_placement_is_rejected_verbatim() {
        let engine = engine_for("layout-save");
        match call(&engine, "layout.save", &json!({})) {
            Reply::Error(message) => assert_eq!(message, "没有可保存的布局"),
            other => panic!("应报错：{other:?}"),
        }
    }

    #[test]
    fn devices_scan_hint_and_shape_when_simulated() {
        let engine = engine_for("scan");
        let value = ok_value(call(&engine, "devices.scan", &json!({})));
        assert!(value["devices"].is_array());
        assert_eq!(value["hint"], "1 台设备");
        assert_eq!(value["error"], "");
        let first = &value["devices"][0];
        for key in [
            "serial",
            "id",
            "state",
            "model",
            "transport",
            "online",
            "remembered",
            "located",
            "locatedDetail",
            "lastSeen",
        ] {
            assert!(first.get(key).is_some(), "缺键 {key}");
        }
        assert_eq!(first["serial"], "sim:5555");
        assert_eq!(first["transport"], "无线");
        assert_eq!(first["online"], true);
    }

    /// 2.7.1：别的 adb server 留下的 offline transport 不再进列表（用户实测 3 行）。
    #[test]
    fn foreign_offline_transports_are_hidden_from_the_list() {
        let engine = engine_for("foreign-offline");
        let entries = vec![
            crate::tablet::adb::DeviceEntry::new("192.168.67.129:33951", "offline"),
            crate::tablet::adb::DeviceEntry::new("192.168.67.129:36555", "offline"),
            crate::tablet::adb::DeviceEntry::new("10.0.0.9:5555", "device"),
            crate::tablet::adb::DeviceEntry::new("USB123", "unauthorized"),
        ];
        let listed = engine.publish_devices(&entries, "");
        let serials: Vec<&str> = listed
            .iter()
            .filter_map(|item| item["serial"].as_str())
            .collect();
        assert!(!serials.contains(&"192.168.67.129:33951"));
        assert!(!serials.contains(&"192.168.67.129:36555"));
        assert!(serials.contains(&"10.0.0.9:5555"), "在线设备必须保留");
        assert!(
            serials.contains(&"USB123"),
            "未授权 USB 要留着，用户才看得到授权提示"
        );
    }

    /// 2.7.1：注册表记住的设备即使 offline 也留在列表里（过滤只针对陌生条目）。
    #[test]
    fn remembered_offline_device_stays_in_the_list() {
        let engine = engine_for("remembered-offline");
        let serial = "10.0.0.5:5555";
        engine
            .with_registry(|registry| registry.upsert(serial, "", "CGA W00", "", "", "test"))
            .expect("应写入设备记录");
        let listed = engine.publish_devices(&[crate::tablet::adb::DeviceEntry::new(serial, "offline")], "");
        let row = listed
            .iter()
            .find(|item| item["serial"] == serial)
            .expect("记住的设备必须留在列表里");
        assert_eq!(row["remembered"], true);
    }

    #[test]
    fn engine_controls_return_ok() {
        let engine = engine_for("controls");
        for method in ["engine.toggle", "engine.panic", "engine.reconnect"] {
            let value = ok_value(call(&engine, method, &json!({})));
            assert_eq!(value, json!({ "ok": true }), "{method}");
        }
        let injected = ok_value(call(
            &engine,
            "engine.inject_clipboard",
            &json!({ "text": "padlend" }),
        ));
        assert!(injected["ok"].is_boolean());
    }

    #[test]
    fn online_serials_accepts_spaces_and_tabs() {
        let spaced = "List of devices attached\n192.168.68.129:40639   device product:CGA model:CGA_W00\n";
        assert_eq!(online_serials(spaced), vec!["192.168.68.129:40639"]);
        let tabbed = "List of devices attached\nSIMULATEDPAD\tdevice usb:1-1\n";
        assert_eq!(online_serials(tabbed), vec!["SIMULATEDPAD"]);
        let mixed = "List of devices attached\nOFFLINE\tunauthorized\n* daemon started\n";
        assert!(online_serials(mixed).is_empty());
    }

    #[test]
    fn usb_online_serials_ignores_wireless_devices() {
        let mixed = "List of devices attached\n10.0.0.5:5555   device product:CGA\nUSB123\tdevice usb:1-1\n";
        assert_eq!(usb_online_serials(mixed), vec!["USB123"]);
        let wireless = "List of devices attached\n10.0.0.5:5555   device product:CGA\n";
        assert!(usb_online_serials(wireless).is_empty());
    }

    #[test]
    fn devices_remove_disconnects_online_wireless_then_forgets_it() {
        let engine = engine_for("remove-online");
        let serial = "10.0.0.5:5555";
        engine
            .with_registry(|registry| {
                registry.upsert(serial, "", "CGA W00", "", "", "test")
            })
            .expect("应写入设备记录");
        engine.with_config(|config| config.device.serial = serial.to_string());
        // 模拟最近一次扫描里这台无线设备在线。
        engine.publish_devices(
            &[crate::tablet::adb::DeviceEntry::new(serial, "device")],
            "",
        );

        let value = ok_value(call(&engine, "devices.remove", &json!({ "serial": serial })));
        assert_eq!(value["ok"], true);
        assert_eq!(value["config"]["device"]["serial"], "");
        assert!(
            engine.with_registry(|registry| registry.find_by_serial(serial).is_none()),
            "记录应被删除"
        );
        let logs = engine.logs_recent(20);
        let messages: Vec<&str> = logs
            .iter()
            .filter_map(|entry| entry["message"].as_str())
            .collect();
        assert!(
            messages.iter().any(|text| text.contains("已断开无线调试连接")),
            "在线无线设备应先断开：{messages:?}"
        );
        assert!(
            messages.iter().any(|text| text.contains("已从列表移除")),
            "断开后仍要删除记录：{messages:?}"
        );
    }

    #[test]
    fn wizard_step0_reports_simulated_device() {
        let engine = engine_for("wizard");
        let value = ok_value(call(&engine, "wizard.check", &json!({ "step": 0 })));
        assert_eq!(value["ok"], true);
        assert_eq!(value["text"], "已通过 USB 连接：SIMULATEDPAD；USB 调试已开启。");
        let step1 = ok_value(call(&engine, "wizard.check", &json!({ "step": 1 })));
        assert_eq!(step1["ok"], true);
        assert!(step1["text"].as_str().unwrap_or_default().contains("uhid 组：有"));
    }

    #[test]
    fn diagnostics_static_run_export_flow() {
        let engine = engine_for("diag");
        let static_value = ok_value(call(&engine, "diagnostics.static", &json!({})));
        assert!(static_value["text"].as_str().unwrap_or_default().contains("PadLend"));
        match call(&engine, "diagnostics.export", &json!({})) {
            Reply::Error(message) => assert_eq!(message, "请先采集诊断信息"),
            other => panic!("未采集时导出应失败：{other:?}"),
        }
        let run = ok_value(call(&engine, "diagnostics.run", &json!({})));
        // A4：device.serial 是真实序列号（与 src/api/types.ts 一致），
        // 但给人看的 text / summary / errors 里不能出现它。
        assert_eq!(run["device"]["serial"], "SIMULATEDPAD");
        assert_eq!(run["summary"].as_array().map(Vec::len), Some(6));
        assert!(run["errors"].is_array());
        let text = run["text"].as_str().unwrap_or_default();
        assert!(!text.contains("SIMULATEDPAD"), "diagnostics.txt 正文不得含序列号");
        assert!(text.contains("<serial>"), "正文应保留打码占位符");
        let summary = run["summary"].as_array().cloned().unwrap_or_default();
        assert!(
            summary.iter().all(|line| !line
                .as_str()
                .unwrap_or_default()
                .contains("SIMULATEDPAD")),
            "summary 必须脱敏：{summary:?}"
        );
        assert_eq!(summary[0], "设备：<serial>（device）");
        // 导出写到临时目录，检查返回 path 与文件落盘。
        let mut dir = std::env::temp_dir();
        dir.push(format!("padlend-diag-export-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exported = ok_value(call(
            &engine,
            "diagnostics.export",
            &json!({ "directory": dir.display().to_string() }),
        ));
        let path = exported["path"].as_str().unwrap_or_default().to_string();
        assert!(std::path::Path::new(&path).exists(), "导出文件应存在：{path}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn logs_recent_respects_limit() {
        let engine = engine_for("logs");
        for index in 0..5 {
            engine.emit_log("TEST", format!("第 {index} 条"));
        }
        let value = ok_value(call(&engine, "logs.recent", &json!({ "limit": 3 })));
        assert_eq!(value["logs"].as_array().map(Vec::len), Some(3));
        assert!(value["logs"][0]["timestamp"].is_string());
        let default = ok_value(call(&engine, "logs.recent", &json!({})));
        assert!(default["logs"].as_array().map(Vec::len).unwrap_or(0) >= 5);
    }

    #[test]
    fn unknown_method_is_reported_by_dispatch() {
        let engine = engine_for("unknown");
        match call(&engine, "no.such", &json!({})) {
            Reply::Error(message) => assert_eq!(message, "未知方法：no.such"),
            other => panic!("应报未知方法：{other:?}"),
        }
    }
}
