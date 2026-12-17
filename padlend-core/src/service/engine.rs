//! 业务引擎组装（对应 Python `service/api.py` 的 `PadLendService` 生命周期）。
//!
//! 职责：
//! * 持有配置、设备注册表、日志环形缓冲、事实镜像、摆位缓存；
//! * 组装 Router（Session + Desktop + Mask）并注入回调；
//! * `--simulate` 时用 `SimulatedSession` + `SimulatedAdb` + 无操作遮罩，**不碰 adb**；
//! * 给 `service::api` 提供 RPC 方法所需的最小操作面。
//!
//! 与 Python 的偏差：时间戳用本地时间（`clockfmt` 走 `GetLocalTime`，与 UI 一致；
//! 注释里曾误写成 UTC）；simulate 下遮罩换成 `NoopMask`（不建窗、不锁光标）。

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{Config, PlacementCfg};
use crate::constants as C;
use crate::logic::geometry::{clamp_scale, Edge, EdgeSegment, MonitorInfo, Placement, Rect};
use crate::logic::ports::{DesktopAdapter, MaskAdapter};
use crate::logic::router::{CaptureHotkey, DesktopPort, DeviceFacts, MaskPort, Router, SessionPort};
use crate::tablet::adb::{Adb, AdbApi, AdbErrorCode, DeviceEntry, STATE_OFFLINE};
use crate::tablet::locator;
use crate::tablet::mdns::MdnsService;
use crate::tablet::session::{SessionBuilder, TabletSession};
use crate::tablet::simulated::{SimulatedAdb, SimulatedSession};
use crate::win::desktop::DesktopMap;
use crate::tablet::protocol::AndroidAction;
use crate::win::hotkeys::{
    parse_combo, HotkeyAction, HotkeyBinding, HotkeyHandler, HotkeyManager, MOD_ALT, MOD_CONTROL,
    MOD_SHIFT, MOD_WIN,
};
use crate::win::double_tap::{parse_double_tap, DoubleTapMatcher, ModifierFamily};
use crate::win::keyboard_hook::KeyboardHook;
use crate::win::mask::MaskConfig;
use crate::win::power::PowerEvents;

use super::{clockfmt, diagnostics, registry, serializers};

/// 事件发射器：`(event, data)` → 传输层（生产实现写 stdout）。
pub type EmitFn = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// 日志环形缓冲上限（Python `deque(maxlen=1000)`）。
pub const LOG_CAPACITY: usize = 1000;
/// `snapshot()` 携带的日志条数（Python `[-200:]`）。
pub const SNAPSHOT_LOGS: usize = 200;
/// 无线端点自动重定位的节拍：连不上时每 10 秒小步探一次局域网。
const AUTO_RELOCATE_INTERVAL: Duration = Duration::from_secs(10);
/// 连续落空多少次后给一次可操作的提示（只发一次，避免刷屏）。
const AUTO_RELOCATE_HINTS: u32 = 3;
/// USB 端点掉线后做端口扫描兜底的预算（秒）：只扫这台设备已知的 IP。
const WIRELESS_SCAN_BUDGET_S: f64 = 3.5;
/// 端口扫描里单次 adb connect 握手的超时（秒）。
const WIRELESS_SCAN_HANDSHAKE_S: f64 = 4.0;

/// 手动刷新时重连已知无线端点的超时（秒）。
///
/// 刷新是在 UI 里等的同步操作：平板关机时每个端点都要等满超时，所以既要短，
/// 也只能试少数几个——够接回「端口没变」的常见情况就行。
const REFRESH_CONNECT_TIMEOUT_S: f64 = 2.5;

/// 手动刷新最多尝试重连几个已知无线端点（当前配置的端点排在最前）。
const REFRESH_CONNECT_LIMIT: usize = 2;

/// `adb disconnect` 的超时（秒）。断开/退出是同步路径，宁可放过也不能卡住。
const ADB_DISCONNECT_TIMEOUT_S: f64 = 3.0;

/// 粘性按键位图的自愈节流：200ms 一次，跟得上人手又不必每个报文都去查系统。
const BUTTON_HEAL_INTERVAL: Duration = Duration::from_millis(200);

/// 看门狗的自愈节拍。位图非零时每 20ms 按物理状态校正一次——比一次点击还短，
/// 所以「丢了的抬起」来不及在平板上变成一段拖拽，也不会把紧接着的下一次点击吞掉
/// （那正是现场「点一下没反应、得点第二下」的成因）。
const BUTTON_WATCHDOG_INTERVAL: Duration = Duration::from_millis(20);

/// Raw Input 按键排障日志开关（`PADLEND_RAW_DEBUG=1`）：只在按键变化时打，
/// 记下设备名、向量类型与当时的物理状态，用来判断是哪个设备在发不配对的 DOWN。
fn raw_debug() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| std::env::var_os("PADLEND_RAW_DEBUG").is_some())
}

/// Raw Input 的粘性按键位图。
///
/// Raw Input 只报「按下 / 抬起」的变化，位图负责合成当前状态。这条链路**没有自愈能力**：
/// 锁屏、休眠唤醒、设备重连会切走输入桌面，此时发生的抬起永远不会送达，位图就永久停在
/// 按下状态。后果见 `win/buttons.rs` 的模块注释——出口判定永远跳过（鼠标推进平板就回
/// 不来），平板侧还会因为 `neutral_until_release` 收不到任何点击。
///
/// 所以每次读位图都可能顺手用物理按键状态（`GetAsyncKeyState`）校正一次：只清掉物理上
/// 没按住的位，绝不凭空造出按下（那样会把用户真按住的那一路剪掉）。
struct StickyButtons {
    state: Mutex<i32>,
    last_heal: Mutex<Option<Instant>>,
    /// 最近一条带按键 flag 的报文来自哪个设备（只给排障日志看）。
    last_device: Mutex<u64>,
}

impl StickyButtons {
    fn new() -> Self {
        Self {
            state: Mutex::new(0),
            last_heal: Mutex::new(None),
            last_device: Mutex::new(0),
        }
    }

    /// 用一条 Raw Input 报文更新位图（没有按键 flag 的报文完全不进锁）。
    ///
    /// 返回位图是否真的变了——调用方据此决定要不要信这条报文、要不要打排障日志。
    fn apply(&self, flags: u16, device: u64) -> bool {
        if flags == 0 {
            return false;
        }
        if let Ok(mut last) = self.last_device.lock() {
            *last = device;
        }
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let before = *state;
        for bit in [0x0001u16, 0x0004, 0x0010, 0x0040, 0x0100] {
            if flags & bit != 0 {
                if let Some(mask) = crate::constants::raw_button_flag(bit) {
                    *state |= i32::from(mask);
                }
            }
        }
        for bit in [0x0002u16, 0x0008, 0x0020, 0x0080, 0x0200] {
            if flags & bit != 0 {
                if let Some(mask) = crate::constants::raw_button_flag(bit) {
                    *state &= !i32::from(mask);
                }
            }
        }
        *state != before
    }

    /// 当前位图（只读，不自愈）。
    fn value(&self) -> i32 {
        *self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// 用给定的物理按键状态校正位图，返回校正后的值（不节流；看门狗与测试都走这里）。
    ///
    /// 先读设备号再拿状态锁——`apply` 也是这个顺序，两把锁不会反向抱死。
    fn heal_with(&self, physical: i32) -> i32 {
        let device = *self.last_device.lock().unwrap_or_else(|err| err.into_inner());
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let healed = crate::win::buttons::reconcile_sticky(*state, physical);
        if healed != *state {
            if raw_debug() {
                eprintln!(
                    "[engine] buttons.healed sticky=0x{:02x} physical=0x{:02x} healed=0x{:02x} dev={}",
                    *state,
                    physical,
                    healed,
                    crate::win::rawinput::device_name(device)
                );
            } else {
                eprintln!(
                    "[engine] buttons.healed sticky=0x{:02x} physical=0x{:02x} healed=0x{:02x}",
                    *state, physical, healed
                );
            }
            *state = healed;
        }
        healed
    }

    /// 事件路径入口：位图非零时按 200ms 节流用系统真实按键状态自愈一次。
    fn current(&self, packet_changed_buttons: bool) -> i32 {
        self.current_with_physical(packet_changed_buttons, || {
            crate::win::buttons::physical_buttons()
        })
    }

    /// `current` 的可注入版本（测试用；生产实现只把物理状态换成了系统调用）。
    fn current_with_physical(
        &self,
        packet_changed_buttons: bool,
        physical: impl FnOnce() -> i32,
    ) -> i32 {
        let state = self.value();
        if state == 0 {
            return 0;
        }
        // 带按键变化的报文直接信它：这一刻去问系统，可能读到「还没把这一下算进去」的旧
        // 状态，真按下的那一键就被剪掉了。丢抬起由纯位移报文与看门狗兜住。
        if packet_changed_buttons {
            return state;
        }
        if !self.heal_window_open() {
            return state;
        }
        self.heal_with(physical())
    }

    /// 报文路径的自愈节流：窗口开着就推开窗口并返回 true。
    fn heal_window_open(&self) -> bool {
        let mut last = self.last_heal.lock().unwrap_or_else(|err| err.into_inner());
        match *last {
            Some(prev) if prev.elapsed() < BUTTON_HEAL_INTERVAL => false,
            _ => {
                *last = Some(Instant::now());
                true
            }
        }
    }
}

/// 按键位图看门狗：位图非零时每 20ms 用物理状态校正一次，校正掉了就把新的按键状态
/// 推给 Router。
///
/// 为什么必须有它：粘性位图只能靠「抬起的报文」清零，而报文可能永远不来（锁屏/唤醒/设备
/// 掉线/虚拟鼠标只发 DOWN）。报文路径的 200ms 节流只能在下一条鼠标报文到达时才生效——
/// 用户点完就停手的话，平板会一直以为左键按着（拖拽状态），紧接着的下一次点击还会被吞掉。
/// 看门狗不依赖鼠标报文，20ms 内就能把抬起补上。
fn spawn_button_watchdog(
    router: Arc<Router>,
    buttons: Arc<StickyButtons>,
) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name("padlend-button-watchdog".to_string())
        .spawn(move || loop {
            thread::sleep(BUTTON_WATCHDOG_INTERVAL);
            let before = buttons.value();
            if before == 0 {
                continue;
            }
            let healed = buttons.heal_with(crate::win::buttons::physical_buttons());
            if healed == before {
                continue;
            }
            // 只补按键状态：位移为 0 的报文不推动指针，也不会误触发出口判定。
            router.on_raw(&crate::logic::events::RawDelta {
                dx: 0,
                dy: 0,
                buttons: healed,
                wheel: 0,
                absolute: false,
                ts: 0.0,
            });
        })
        .ok()
}

/// 一条日志。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub timestamp: String,
    pub event: String,
    pub message: String,
}

impl LogEntry {
    /// `{"timestamp","event","message"}`。
    pub fn to_value(&self) -> Value {
        json!({
            "timestamp": self.timestamp,
            "event": self.event,
            "message": self.message,
        })
    }
}

/// 引擎构造选项（`Engine::new` 的测试友好版本）。
#[derive(Default)]
pub struct EngineOptions {
    pub simulate: bool,
    pub no_hooks: bool,
    pub config_path: Option<PathBuf>,
    pub emit: Option<EmitFn>,
    pub start_router: Option<bool>,
}

/// 完整设备事实：只比较 serial/尺寸/方向/xscale 会漏掉 model、pointer_speed、
/// hardware_serial 的变化，界面与布局身份会停在旧值。
type FactsKey = Option<DeviceFacts>;

/// `--simulate` 用的无操作遮罩：不建窗、不锁光标，只记录调用次数。
#[derive(Debug, Default)]
struct NoopMask {
    released: Mutex<usize>,
}

impl NoopMask {
    fn new() -> Self {
        Self::default()
    }
}

impl MaskPort for NoopMask {
    fn show(&self, _clip: Option<Rect>) -> Result<(), crate::logic::router::RouterError> {
        Ok(())
    }

    fn release(&self) {
        if let Ok(mut count) = self.released.lock() {
            *count += 1;
        }
    }

    fn diagnose(&self) -> String {
        "noop".to_string()
    }
}

/// 取锁（被毒化时继续用内部数据）。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 业务引擎。
/// 只启动一次 Raw Input（进程内单例）。
static RAW_INPUT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Engine {
    simulate: bool,
    no_hooks: bool,
    config_path: PathBuf,
    first_run: bool,
    config: Mutex<Config>,
    registry: Mutex<registry::Registry>,
    desktop: Arc<DesktopAdapter>,
    mask: Arc<dyn MaskPort>,
    adb: Option<Arc<dyn AdbApi>>,
    system_adb: Option<Arc<Adb>>,
    /// 键盘低级钩子（必须由服务自己安装；见 install_input_hooks）。
    keyboard: Mutex<Option<KeyboardHook>>,
    /// 全局热键（Ctrl+Alt+S 切换接管、Ctrl+Alt+Q 急停）。
    hotkeys: Mutex<Option<HotkeyManager>>,
    /// 「双击修饰键」的绑定（例如 Ctrl+Ctrl=接管 / 交还）。
    ///
    /// `RegisterHotKey` 注册不了裸修饰键，这部分只能在键盘钩子回调里识别；
    /// 钩子闭包与 `install_hotkeys` 共享同一份绑定表，保存配置后原地替换。
    double_taps: Arc<Mutex<Vec<(ModifierFamily, HotkeyAction)>>>,
    session: OnceLock<Arc<dyn SessionPort>>,
    /// 真实模式的会话（保留具体类型：退出/启动兜底要用 restore_pending_*，
    /// 这两个方法不在 SessionPort 上）；simulate 下为空。
    tablet: OnceLock<Arc<TabletSession>>,
    router: OnceLock<Arc<Router>>,
    logs: Mutex<VecDeque<LogEntry>>,
    facts: Mutex<Option<DeviceFacts>>,
    facts_key: Mutex<FactsKey>,
    placement: Mutex<Option<Placement>>,
    layout_key: Mutex<Option<(String, String)>>,
    located: Mutex<BTreeMap<String, Value>>,
    devices: Mutex<Vec<Value>>,
    report: Mutex<Option<diagnostics::DiagnosticsReport>>,
    metrics: Mutex<Value>,
    state: Mutex<String>,
    emit_fn: EmitFn,
    stop: Arc<AtomicBool>,
    watcher: Mutex<Option<JoinHandle<()>>>,
    started: AtomicBool,
    /// 首次 devices.connect 前不镜像事实（保持 bootstrap 的 facts=null）。
    facts_ready: AtomicBool,
    /// 自动重定位：上次探测时刻（连上后清空，重新断开才再计时）。
    relocate_at: Mutex<Option<Instant>>,
    /// 自动重定位：连续落空次数（连上或迁移成功后清零）。
    relocate_misses: AtomicU32,
    /// 连接请求代次：用户点"取消连接"时 +1，正在轮询 facts 的 devices.connect
    /// 立刻发现并返回"已取消"，不必干等 45s 超时。
    connect_epoch: AtomicU64,
    /// 系统休眠/恢复通知（simulate 与测试不注册）。
    power: Option<Arc<PowerEvents>>,
    /// 本次休眠前是否真的断开过会话（恢复后据此决定要不要重连）。
    power_suspended: AtomicBool,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Engine")
            .field("simulate", &self.simulate)
            .field("config_path", &self.config_path)
            .finish()
    }
}

impl Engine {
    /// 生产入口：默认配置路径、stdout 事件、启动 Router。
    pub fn new(simulate: bool, no_hooks: bool) -> Result<Arc<Engine>, String> {
        Engine::open(EngineOptions {
            simulate,
            no_hooks,
            ..EngineOptions::default()
        })
    }

    /// 通用入口（测试注入 emitter / 关闭 Router 线程）。
    pub fn open(options: EngineOptions) -> Result<Arc<Engine>, String> {
        let config_path = match options.config_path.clone() {
            Some(path) => path,
            None => C::config_path()
                .map_err(|err| crate::service::ServiceError::ConfigPath(err.to_string()))?,
        };
        let first_run = !config_path.exists();
        let start_router = options.start_router.unwrap_or(true);
        // 退出兜底（DESIGN 12.3）：exit.clean 存在 = 上次正常退出；缺失 = 崩溃/被杀。
        // 启动时先把它删掉表示"本次运行中"，异常退出就会留下"缺失"供下次识别。
        let marker_path = config_path.with_file_name("exit.clean");
        let mut previous_clean = true;
        if start_router && !options.simulate {
            previous_clean = marker_path.exists();
            let _ = std::fs::remove_file(&marker_path);
            if !previous_clean && !first_run {
                if let Some(pid) = crate::win::mask::cleanup_orphan_mask() {
                    eprintln!("[engine] 上次未正常退出，已清理残留遮罩进程 pid={pid}");
                }
                crate::win::mask::unclip_on_exit();
                eprintln!("[engine] 上次未正常退出：已解除光标裁剪并清理孤儿遮罩");
            }
        }
        // 上次异常退出：等会话建好后还要在平板上强制清理（pkill/摘转发/还原设置）。
        let stale_run = start_router && !options.simulate && !previous_clean && !first_run;
        let cfg = Config::load(&config_path);
        if first_run {
            let _ = cfg.save(&config_path);
        }
        let registry_path = match config_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join("devices.json"),
            _ => PathBuf::from("devices.json"),
        };
        let mut registry = registry::Registry::load(&registry_path);
        let mut save_registry = registry.needs_rebuild;
        if registry.devices.is_empty() {
            let macs: Vec<(String, String)> = cfg
                .device
                .macs
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect();
            if !cfg.device.known.is_empty() || !macs.is_empty() {
                let _ = registry.import_legacy(&cfg.device.serial, &cfg.device.known, &macs);
                save_registry = true;
            }
        }
        if save_registry {
            if let Err(err) = registry.save_checked() {
                eprintln!("[engine] 保存设备记录失败：{err}");
            }
        }

        let desktop = match DesktopAdapter::with_win32() {
            Ok(adapter) => adapter,
            Err(err) => {
                eprintln!("[service] 枚举显示器失败，退化为空桌面：{err}");
                DesktopAdapter::new(DesktopMap::from_monitors(Vec::new()))
            }
        };
        let mask: Arc<dyn MaskPort> = if options.simulate {
            Arc::new(NoopMask::new())
        } else {
            Arc::new(MaskAdapter::with_win32(MaskConfig::default()))
        };
        let system_adb: Option<Arc<Adb>> = if options.simulate {
            None
        } else {
            Some(Arc::new(Adb::new()))
        };
        let adb: Option<Arc<dyn AdbApi>> = if options.simulate {
            Some(Arc::new(SimulatedAdb::new()))
        } else {
            match system_adb.as_ref() {
                Some(adb) => {
                    let api: Arc<dyn AdbApi> = adb.clone();
                    Some(api)
                }
                None => None,
            }
        };

        let emit_fn: EmitFn = match options.emit {
            Some(emit) => emit,
            None => Arc::new(|event: &str, data: Value| {
                crate::rpc::write_event(event, &data);
            }),
        };

        let power = if start_router && !options.simulate {
            let events = PowerEvents::new();
            if events.start() {
                Some(events)
            } else {
                None
            }
        } else {
            None
        };

        let engine = Arc::new(Engine {
            simulate: options.simulate,
            no_hooks: options.no_hooks,
            config_path,
            first_run,
            config: Mutex::new(cfg.clone()),
            registry: Mutex::new(registry),
            desktop: Arc::new(desktop),
            mask,
            adb,
            system_adb,
            keyboard: Mutex::new(None),
            hotkeys: Mutex::new(None),
            double_taps: Arc::new(Mutex::new(Vec::new())),
            session: OnceLock::new(),
            tablet: OnceLock::new(),
            router: OnceLock::new(),
            logs: Mutex::new(VecDeque::new()),
            facts: Mutex::new(None),
            facts_key: Mutex::new(None),
            placement: Mutex::new(None),
            layout_key: Mutex::new(None),
            located: Mutex::new(BTreeMap::new()),
            devices: Mutex::new(Vec::new()),
            report: Mutex::new(None),
            metrics: Mutex::new(json!({})),
            state: Mutex::new("idle".to_string()),
            emit_fn,
            stop: Arc::new(AtomicBool::new(false)),
            watcher: Mutex::new(None),
            started: AtomicBool::new(false),
            facts_ready: AtomicBool::new(false),
            relocate_at: Mutex::new(None),
            relocate_misses: AtomicU32::new(0),
            connect_epoch: AtomicU64::new(0),
            power,
            power_suspended: AtomicBool::new(false),
        });

        engine.init_router(&cfg, engine.adb.clone())?;

        // 崩溃遗留的 pointer_speed / 熄屏超时：有状态文件才发 adb 命令（无文件立即返回）。
        // 放后台线程：设备暂时离线时不能让启动卡在 adb 超时上。
        if start_router && !options.simulate {
            if let Some(session) = engine.tablet.get().cloned() {
                let _ = thread::Builder::new()
                    .name("padlend-restore-pending".to_string())
                    .spawn(move || {
                        if stale_run {
                            // 上次崩溃/被杀：杀平板上的残留服务端、摘转发、还原 pointer_speed。
                            session.force_cleanup(None);
                        }
                        session.restore_pending_pointer_speed();
                        session.restore_pending_screen_timeout();
                    });
            }
        }

        let initial = engine.placement_from_config(&cfg.placement, false);
        if let Some(placement) = &initial {
            if let Some(router) = engine.router.get() {
                router.set_placement(placement.clone());
            }
        }
        *lock(&engine.placement) = initial;
        if let Some(router) = engine.router.get() {
            *lock(&engine.state) = router.state().as_str().to_string();
        }
        // metrics 缓存不在这里预填：RouterEvent::Metrics 的推送会写它（见 push_metrics），
        // 这里再算一次只是把同一份数据抄进缓存 —— 审计 P3 的"无作用写"。

        if start_router {
            // auto_connect 的首次连接由 Router::start() 里的 supervisor 线程完成，
            // **不经过** devices.connect；如果只在 devices.connect 里 enable_facts()，
            // supervisor 自己连上之后 poll_facts_once 会一直被 facts_ready=false 挡掉，
            // 于是 bootstrap 的 facts 恒为 null、facts 事件也永远不推——界面明明
            // 已经连上平板却一直显示「未连接」（1.7.3 修复）。
            if cfg.device.auto_connect {
                engine.enable_facts();
            }
            if let Some(router) = engine.router.get() {
                router.start();
            }
            engine.spawn_watcher();
            engine.install_input_hooks();
            engine.install_hotkeys();
        }
        engine.emit_log(
            "APP",
            format!("{} {} 业务服务已就绪", C::APP_NAME, C::VERSION),
        );
        engine.started.store(true, Ordering::SeqCst);
        Ok(engine)
    }

    /// 构造会话与 Router，并挂上回调（回调捕 Weak，避免 Engine↔Router 成环）。
    fn init_router(
        self: &Arc<Self>,
        cfg: &Config,
        adb: Option<Arc<dyn AdbApi>>,
    ) -> Result<(), crate::service::ServiceError> {
        let session: Arc<dyn SessionPort> = if self.simulate {
            Arc::new(SimulatedSession::new())
        } else {
            let Some(adb) = adb else {
                return Err(crate::service::ServiceError::Init(
                    "缺少 adb 接口，无法构造会话".to_string(),
                ));
            };
            let weak = Arc::downgrade(self);
            let weak_candidates = weak.clone();
            let candidates: Arc<dyn Fn() -> Vec<String> + Send + Sync> =
                Arc::new(move || match weak_candidates.upgrade() {
                    Some(engine) => engine.device_candidates(),
                    None => Vec::new(),
                });
            let verify: Arc<dyn Fn(&str, &DeviceFacts) -> bool + Send + Sync> =
                Arc::new(move |serial, facts| match weak.upgrade() {
                    Some(engine) => engine.verify_device_facts(serial, facts),
                    None => true,
                });
            let built: Arc<TabletSession> = SessionBuilder::from_config(adb, cfg)
                .candidates(candidates)
                .verify_facts(verify)
                .build();
            // 保留具体类型：退出/启动兜底要用 restore_pending_*（不在 SessionPort 上）。
            let _ = self.tablet.set(built.clone());
            built
        };
        let _ = self.session.set(session.clone());
        // 真实 CPU/内存采样：UI 的指标条要显示真实占用，不能恒 0。
        let router = Arc::new(
            Router::new(cfg.clone(), session, self.desktop.clone(), self.mask.clone())
                .with_process_usage(Box::new(crate::win::process::Win32ProcessUsage::new())),
        );
        self.install_callbacks(&router);
        self.router
            .set(router)
            .map_err(|_| crate::service::ServiceError::Init("Router 已经初始化过".to_string()))?;

        // --no-hooks 的承诺是"不安装 Raw Input / 键盘钩子"（--help / README），
        // 但这里原先无条件启动 Raw Input：--no-hooks 只挡了键盘钩子，鼠标事件照收。
        if self.simulate || self.no_hooks {
            eprintln!(
                "[engine] 跳过 Raw Input（simulate={} no_hooks={}）",
                self.simulate, self.no_hooks
            );
            return Ok(());
        }

        // 服务模式必须自己启动 Raw Input。Python 的 Runtime 会起它，Rust 版最初漏了这一步：
        // 接管能成功（入口脉冲靠会话直接发），但 PC 侧鼠标位移永远进不到 Router，
        // 表现就是"平板指针出现在入口边、然后一动不动"。
        if RAW_INPUT_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(router) = self.router().cloned() {
            let desktop = Arc::clone(&self.desktop);
            let buttons = Arc::new(StickyButtons::new());
            // 看门狗要用自己的克隆：下面那个闭包会把 router 与 buttons 移走。
            let watchdog_router = Arc::clone(&router);
            let watchdog_buttons = Arc::clone(&buttons);
            let last_abs = Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::<u64, (i32, i32)>::new(),
            ));
            let handler: Arc<dyn Fn(crate::decode::MousePacket) + Send + Sync> =
                Arc::new(move |packet| {
                    // 纯位移事件占绝大多数：没有按键 flag 就完全不碰这把锁。
                    let changed = buttons.apply(packet.button_flags, packet.device);
                    if changed && raw_debug() {
                        eprintln!(
                            "[engine] raw.btn dev={} abs={} flags=0x{:04x} mask=0x{:02x} phys=0x{:02x}",
                            crate::win::rawinput::device_name(packet.device),
                            packet.is_absolute(),
                            packet.button_flags,
                            buttons.value(),
                            crate::win::buttons::physical_buttons()
                        );
                    }
                    let (dx, dy) = if packet.is_absolute() {
                        let rect = desktop.bounding_box();
                        let width = i64::from(rect.right - rect.left).max(1);
                        let height = i64::from(rect.bottom - rect.top).max(1);
                        let x = rect.left + (i64::from(packet.x) * width / 65_535) as i32;
                        let y = rect.top + (i64::from(packet.y) * height / 65_535) as i32;
                        let mut last = last_abs.lock().unwrap_or_else(|err| err.into_inner());
                        match last.insert(packet.device, (x, y)) {
                            Some((px, py)) => (x - px, y - py),
                            None => (0, 0),
                        }
                    } else {
                        (packet.x, packet.y)
                    };
                    let wheel = if packet.has_wheel() {
                        i32::from(packet.button_data as i16)
                    } else {
                        0
                    };
                    if dx == 0 && dy == 0 && wheel == 0 && !packet.has_button_change() {
                        return;
                    }
                    let delta = crate::logic::events::RawDelta {
                        dx,
                        dy,
                        buttons: buttons.current(changed),
                        wheel,
                        absolute: packet.is_absolute(),
                        ts: 0.0,
                    };
                    router.on_raw(&delta);
                });
            match crate::win::rawinput::RawInputSource::start_with(handler) {
                // 源必须活到进程结束：忘掉句柄比"drop 掉立刻停止采集"更符合这里的需求。
                Ok(source) => {
                    eprintln!("[engine] Raw Input 已启动（服务模式）");
                    match spawn_button_watchdog(watchdog_router, watchdog_buttons) {
                        Some(handle) => {
                            eprintln!(
                                "[engine] 按键位图看门狗已启动（{}ms）",
                                BUTTON_WATCHDOG_INTERVAL.as_millis()
                            );
                            std::mem::forget(handle)
                        }
                        None => eprintln!("[engine] 按键位图看门狗启动失败"),
                    }
                    std::mem::forget(source)
                }
                Err(err) => eprintln!("[engine] Raw Input 启动失败：{err}"),
            }
        }
        Ok(())
    }

    /// 安装键盘低级钩子。
    ///
    /// Python 的 Runtime 会创建 KeyboardHook(router.on_key)、由 PadLendService.start()
    /// 显式 install()；Rust 服务最初只补了 Raw Input，键盘钩子整条漏掉——于是鼠标能
    /// 进平板，PC 键盘却永远留在本机。钩子回调必须非阻塞、不拿锁（docs/PITFALLS.md 2.5），
    /// 这里只把事件转成逻辑层结构后交给 Router::on_key；安装失败不阻断鼠标链路
    /// （与 Python 的 warning 分支一致）。
    fn install_input_hooks(self: &Arc<Self>) {
        if self.simulate || self.no_hooks {
            return;
        }
        let Some(router) = self.router().cloned() else {
            return;
        };
        // 双击修饰键（如 Ctrl+Ctrl）只能挂在钩子上识别：RegisterHotKey 不收裸修饰键。
        // 回调里只做「短锁读状态 + spawn」，不动 socket、不写日志（PITFALLS 2.5）。
        let weak_engine = Arc::downgrade(self);
        let double_taps = Arc::clone(&self.double_taps);
        let matcher = Mutex::new(DoubleTapMatcher::new());
        let mut hook = KeyboardHook::new(move |event: &crate::logic::events::KeyEvent| {
            // 抬起也要喂给匹配器，才能区分物理连按与系统自动重复的 keydown。
            let fired = matcher.try_lock().ok().and_then(|mut state| {
                state.feed(event.vk as u32, event.down, Instant::now())
            });
            if event.down {
                if let Some(family) = fired {
                    let action = double_taps
                        .try_lock()
                        .ok()
                        .and_then(|bound| {
                            bound
                                .iter()
                                .find(|(candidate, _)| *candidate == family)
                                .map(|(_, action)| *action)
                        });
                    if let Some(action) = action {
                        if let Some(engine) = weak_engine.upgrade() {
                            // 真正动作（可能走 RPC / 发键）不能跑在钩子线程上。
                            std::thread::spawn(move || engine.fire_hotkey(action));
                        }
                    }
                }
            }
            let (suppress, hotkey) = router.on_key_action(event);
            if let Some(action) = hotkey {
                if let Some(engine) = weak_engine.upgrade() {
                    // 动作可能走 RPC / 注入按键，绝不能跑在钩子线程上。
                    std::thread::spawn(move || engine.fire_hotkey(action));
                }
            }
            suppress
        });
        match hook.install() {
            Ok(()) => {
                eprintln!("[engine] 键盘钩子已安装（服务模式）");
                self.emit_log("KBD", "键盘钩子已安装");
                *lock(&self.keyboard) = Some(hook);
            }
            Err(err) => {
                eprintln!("[engine] 键盘钩子不可用：{err}");
                self.emit_log("KBD", format!("键盘钩子不可用：{err}"));
            }
        }
    }

    /// 注册全局快捷键（按配置：接管 / 急停 + 安卓导航键）。
    ///
    /// Python 的 PadLendService._start_hotkeys 在启动时注册它们；Rust 服务最初漏了这一步，
    /// README 里写的热键整个不可用。1.7.7 起绑定表来自配置，**保存后重装一遍立刻生效**
    /// （旧的先 drop 掉，Drop 里会 UnregisterHotKey）。注册失败只记日志，不影响接管。
    fn install_hotkeys(self: &Arc<Self>) {
        // 先卸掉上一套：设置页改了快捷键要立刻生效，不能留着旧组合键占着系统。
        *lock(&self.hotkeys) = None;
        *lock(&self.double_taps) = Vec::new();
        // 接管期间的快捷键副本也一起清掉：配置改坏时不能让旧的还在钩子里生效。
        if let Some(router) = self.router() {
            router.set_capture_hotkeys(Vec::new());
        }
        if self.simulate || self.no_hooks {
            return;
        }
        let cfg = self.config_clone();
        let mut bindings = Vec::new();
        let mut handlers: Vec<(i32, HotkeyHandler)> = Vec::new();
        let mut double_taps: Vec<(ModifierFamily, HotkeyAction)> = Vec::new();
        // 接管期间由键盘钩子直接识别的副本（PITFALLS 22：suppress_pc 把 Ctrl/Alt 吞了，
        // WM_HOTKEY 不会来，只能自己比对）。
        let mut capture_hotkeys: Vec<CaptureHotkey> = Vec::new();
        for action in HotkeyAction::ALL {
            let combo = action.combo(&cfg.hotkeys).to_string();
            // 「Ctrl+Ctrl」这种双击写法：RegisterHotKey 注册不了裸修饰键（按下 Ctrl 时系统在等
            // 后续主键，不会发 WM_HOTKEY），只能交给键盘钩子按时间窗识别。
            if let Some(family) = parse_double_tap(&combo) {
                double_taps.push((family, action));
                continue;
            }
            match parse_combo(&combo) {
                Ok((modifiers, vk)) => {
                    bindings.push(HotkeyBinding {
                        id: action.id(),
                        modifiers,
                        vk,
                    });
                    capture_hotkeys.push(CaptureHotkey {
                        ctrl: modifiers & MOD_CONTROL != 0,
                        alt: modifiers & MOD_ALT != 0,
                        shift: modifiers & MOD_SHIFT != 0,
                        win: modifiers & MOD_WIN != 0,
                        vk: vk as i32,
                        action,
                    });
                    let weak = Arc::downgrade(self);
                    handlers.push((
                        action.id(),
                        Box::new(move || {
                            if let Some(engine) = weak.upgrade() {
                                engine.fire_hotkey(action);
                            }
                        }),
                    ));
                }
                Err(err) => {
                    eprintln!(
                        "[engine] 快捷键 {:?} = {combo:?} 无效：{err}",
                        action.config_key()
                    );
                    self.emit_log(
                        "HOTKEY",
                        format!("快捷键「{}」无效（{combo}）：{err}", action.label()),
                    );
                }
            }
        }
        *lock(&self.double_taps) = double_taps.clone();
        if let Some(router) = self.router() {
            router.set_capture_hotkeys(capture_hotkeys);
        }
        let double_summary = double_taps
            .iter()
            .map(|(family, action)| format!("双击{}=>{}", family.label(), action.label()))
            .collect::<Vec<_>>()
            .join("，");
        if bindings.is_empty() && double_taps.is_empty() {
            self.emit_log("HOTKEY", "没有可用的全局快捷键（配置全部无效）");
            return;
        }
        if bindings.is_empty() {
            // 全部配成双击：没有 RegisterHotKey 要注册，但双击仍然可用。
            self.emit_log("HOTKEY", format!("双击快捷键已启用：{double_summary}"));
            if lock(&self.keyboard).is_none() {
                self.emit_log("HOTKEY", "双击快捷键需要键盘钩子，当前钩子不可用");
            }
            return;
        }
        let mut hotkeys = HotkeyManager::new(bindings, handlers);
        match hotkeys.start() {
            Ok(()) => {
                let ids = hotkeys.registered();
                eprintln!("[engine] 全局快捷键已注册（id={ids:?}）");
                let summary = HotkeyAction::ALL
                    .iter()
                    .filter(|action| ids.contains(&action.id()))
                    .map(|action| format!("{}=>{}", action.label(), action.combo(&cfg.hotkeys)))
                    .collect::<Vec<_>>()
                    .join("，");
                let summary = if double_summary.is_empty() {
                    summary
                } else if summary.is_empty() {
                    double_summary.clone()
                } else {
                    format!("{summary}，{double_summary}")
                };
                self.emit_log("HOTKEY", format!("全局快捷键已注册：{summary}"));
                // 被别的程序占用的组合键不会出现在 summary 里：单独报一条，
                // 否则用户只会在设置页看到「能改但不生效」的快捷键（PITFALLS 17.1）。
                let missing: Vec<String> = HotkeyAction::ALL
                    .iter()
                    .filter(|action| !ids.contains(&action.id()))
                    .filter(|action| !double_taps.iter().any(|(_, bound)| bound == *action))
                    .map(|action| format!("{}（{}）", action.label(), action.combo(&cfg.hotkeys)))
                    .collect();
                if !missing.is_empty() {
                    eprintln!("[engine] 快捷键注册失败：{}", missing.join("、"));
                    self.emit_log(
                        "HOTKEY",
                        format!(
                            "快捷键未注册：{}。可能已被其他程序占用，换一个组合键再试",
                            missing.join("、")
                        ),
                    );
                }
                if !double_taps.is_empty() && lock(&self.keyboard).is_none() {
                    self.emit_log("HOTKEY", "双击快捷键需要键盘钩子，当前钩子不可用");
                }
                *lock(&self.hotkeys) = Some(hotkeys);
            }
            Err(err) => {
                eprintln!("[engine] 全局快捷键不可用：{err}");
                self.emit_log("HOTKEY", format!("全局快捷键不可用：{err}"));
            }
        }
    }

    /// 热键线程上的分发：保命键走引擎动作，其余是「操作平板」。
    ///
    /// 回调**必须非阻塞**（PITFALLS 2.5）：这里只做一次状态切换 / 一次入队。
    fn fire_hotkey(self: &Arc<Self>, action: HotkeyAction) {
        match action {
            HotkeyAction::Toggle => {
                super::api::engine_toggle(self);
            }
            HotkeyAction::Panic => {
                super::api::engine_panic(self);
            }
            _ => {
                self.android_key(action);
            }
        }
    }

    /// 快捷键 → 安卓动作（两者用同一份名字，避免出现两套叫法）。
    fn android_action_of(action: HotkeyAction) -> Option<AndroidAction> {
        match action {
            HotkeyAction::Back => Some(AndroidAction::Back),
            HotkeyAction::Home => Some(AndroidAction::Home),
            HotkeyAction::Recents => Some(AndroidAction::Recents),
            HotkeyAction::Notifications => Some(AndroidAction::Notifications),
            HotkeyAction::Power => Some(AndroidAction::Power),
            HotkeyAction::VolumeUp => Some(AndroidAction::VolumeUp),
            HotkeyAction::VolumeDown => Some(AndroidAction::VolumeDown),
            HotkeyAction::Toggle | HotkeyAction::Panic => None,
        }
    }

    /// 操作平板（快捷键入口）；返回是否成功。
    pub fn android_key(&self, action: HotkeyAction) -> bool {
        let Some(android) = Self::android_action_of(action) else {
            return false;
        };
        self.press_android(android)
    }

    /// 直接执行一个安卓动作（热键与指针校准共用）；`engine.android_key` RPC 已移除。
    pub fn press_android(&self, action: AndroidAction) -> bool {
        let Some(router) = self.router() else {
            self.emit_log("KEY", "引擎未启动，无法操作平板");
            return false;
        };
        match router.android_key(action) {
            Ok(()) => {
                self.emit_log("KEY", format!("平板：{}", action.label()));
                true
            }
            Err(err) => {
                self.emit_log("KEY", format!("平板{}失败：{}", action.label(), err.detail()));
                false
            }
        }
    }

    /// 配置保存后立刻生效：路由配置、会话参数与全局快捷键。
    ///
    /// 设置页此前改了鼠标参数/键盘开关要重连才生效（Router 拿的是构造期快照），
    /// 1.7.7 起 Router 的配置可运行期替换，这里一处推给所有组件。
    pub fn apply_live_config(self: &Arc<Self>) {
        let cfg = self.config_clone();
        if let Some(router) = self.router() {
            router.update_config(cfg.clone());
        }
        if let Some(session) = self.session_port() {
            session.sync_config(&cfg);
        }
        self.install_hotkeys();
    }

    fn install_callbacks(self: &Arc<Self>, router: &Arc<Router>) {
        let weak = Arc::downgrade(self);
        let state_weak = weak.clone();
        router.set_on_state_changed(move |old, new, reason| {
            if let Some(engine) = state_weak.upgrade() {
                engine.on_state_changed(old, new, reason);
            }
        });
        let metrics_weak = weak.clone();
        router.set_on_metrics(move |snapshot| {
            if let Some(engine) = metrics_weak.upgrade() {
                engine.on_metrics(snapshot);
            }
        });
        let orientation_weak = weak.clone();
        router.set_on_orientation_changed(move |facts| {
            if let Some(engine) = orientation_weak.upgrade() {
                engine.on_orientation(facts);
            }
        });
        router.set_on_clipboard_received(move |text| {
            if let Some(engine) = weak.upgrade() {
                engine.emit("clipboard", json!({ "text": text }));
            }
        });
    }

    fn on_state_changed(&self, old: crate::logic::state::State, new: crate::logic::state::State, reason: &str) {
        *lock(&self.state) = new.as_str().to_string();
        self.emit(
            "state",
            json!({ "old": old.as_str(), "new": new.as_str(), "reason": reason }),
        );
        let old_text = if old.as_str().is_empty() { "—" } else { old.as_str() };
        let new_text = if new.as_str().is_empty() { "—" } else { new.as_str() };
        self.emit_log(
            "STATE",
            format!("{old_text} → {new_text}（{reason}）"),
        );
    }

    fn on_metrics(&self, snapshot: &crate::logic::metrics::Snapshot) {
        let value = snapshot.to_value().unwrap_or(Value::Null);
        *lock(&self.metrics) = value.clone();
        self.emit("metrics", value);
    }

    fn on_orientation(&self, facts: &DeviceFacts) {
        self.emit("orientation", serializers::facts_dict(Some(facts)));
        self.emit_log(
            "ORIENT",
            format!("屏幕方向：{}x{}（orientation={}）", facts.width, facts.height, facts.orientation),
        );
    }

    /// 处理一轮系统休眠/恢复事件；返回是否刚刚在休眠前收尾。
    ///
    /// 休眠收尾必须同步做完：系统随时会冻结进程，晚一拍就可能来不及发 adb 命令。
    /// 恢复只负责把 supervisor 从"设备已挂起"里放出来，真正的 start() 由它自己的
    /// 线程去做 —— 那一步可能要等平板上线几十秒，不能卡住每 500ms 一次的事实轮询。
    fn handle_power_events(self: &Arc<Self>) -> bool {
        let Some(power) = self.power.clone() else {
            return false;
        };
        let mut suspended = false;
        if power.take_suspend() {
            let active = self
                .facts
                .lock()
                .map(|facts| facts.is_some())
                .unwrap_or(false)
                || self.state() != "idle";
            if active {
                self.emit_log("POWER", "系统即将休眠：断开平板并还原音频与设置");
                if let Some(router) = self.router.get() {
                    router.suspend_device();
                    self.power_suspended.store(true, Ordering::SeqCst);
                    self.emit_log("POWER", "平板连接已断开，休眠期间平板恢复外放");
                }
            } else {
                self.emit_log("POWER", "系统即将休眠：当前没有活动会话，无需断开");
            }
            suspended = true;
        }
        if power.take_resume() {
            if self.power_suspended.swap(false, Ordering::SeqCst) {
                let serial = self.config_clone().device.serial.trim().to_string();
                self.emit_log("POWER", format!("系统已恢复：重连 {serial}"));
                if let Some(router) = self.router.get() {
                    let target = if serial.is_empty() {
                        None
                    } else {
                        Some(serial.as_str())
                    };
                    router.connect_device(target);
                }
            } else {
                self.emit_log("POWER", "系统已恢复：休眠前没有活动会话，保持断开");
            }
        }
        suspended
    }

    fn spawn_watcher(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let stop = self.stop.clone();
        let spawned = thread::Builder::new()
            .name("padlend-facts".to_string())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(500));
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Some(engine) = weak.upgrade() {
                        // 休眠/恢复通知由回调置位，真正收尾放到这个线程上做：
                        // 回调里不能碰 adb，更不能拿锁。
                        if engine.handle_power_events() {
                            continue;
                        }
                        engine.poll_facts_once();
                        // 无线调试的端口每次重开都会变：连不上时顺手在局域网里找一下，
                        // 别让会话一直重试已经失效的旧地址。
                        engine.maybe_auto_relocate();
                    }
                }
            });
        match spawned {
            Ok(handle) => {
                *lock(&self.watcher) = Some(handle);
            }
            Err(err) => eprintln!("[service] 无法启动事实轮询线程：{err}"),
        }
    }

    /// 轮询一次 `router.facts()`，变化才更新镜像并广播（Python `_facts_loop`）。
    pub fn poll_facts_once(&self) {
        if !self.facts_ready.load(Ordering::SeqCst) {
            return;
        }
        let Some(router) = self.router.get() else {
            return;
        };
        let facts = router.facts();
        let key = facts.clone();
        {
            let mut known = lock(&self.facts_key);
            if *known == key {
                return;
            }
            *known = key;
        }
        *lock(&self.facts) = facts.clone();
        self.emit(
            "facts",
            serializers::facts_dict(facts.as_ref()),
        );
        match facts {
            Some(facts) => {
                self.remember_device(&facts.serial, "", Some(&facts));
                self.apply_layout_for_facts(&facts);
                self.emit_log(
                    "DEVICE",
                    format!("设备事实：{} {}×{}", facts.serial, facts.width, facts.height),
                );
            }
            None => {
                *lock(&self.layout_key) = None;
            }
        }
    }

    /// 同步一次事实（连接成功后立刻调用，保证紧随其后的 `engine.state` 能看到事实）。
    pub fn sync_facts_now(&self) {
        self.poll_facts_once();
    }

    /// 允许事实轮询（首次 devices.connect 时开启；此前 bootstrap 的 facts 保持 null）。
    pub fn enable_facts(&self) {
        self.facts_ready.store(true, Ordering::SeqCst);
    }

    /// 记录当前生效的布局键（layout.save 用；身份/方向为空时清空）。
    pub fn set_layout_key(&self, identity: &str, bucket: &str) {
        if identity.is_empty() || bucket.is_empty() {
            *lock(&self.layout_key) = None;
        } else {
            *lock(&self.layout_key) = Some((identity.to_lowercase(), bucket.to_string()));
        }
    }

    // -- 只读视图 ----------------------------------------------------------

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    pub fn router(&self) -> Option<&Arc<Router>> {
        self.router.get()
    }

    /// 会话端口（配置改动下推用）。
    pub fn session_port(&self) -> Option<Arc<dyn SessionPort>> {
        self.session.get().cloned()
    }

    pub fn adb_api(&self) -> Option<Arc<dyn AdbApi>> {
        self.adb.clone()
    }

    /// 系统 adb 句柄（仅测试用来验证安装路径解析；生产走 [`Self::adb_api`]）。
    #[cfg(test)]
    pub fn system_adb(&self) -> Option<Arc<Adb>> {
        self.system_adb.clone()
    }

    /// 配置快照（克隆）。
    pub fn config_clone(&self) -> Config {
        lock(&self.config).clone()
    }

    /// 在锁内修改配置。
    pub fn with_config<R>(&self, apply: impl FnOnce(&mut Config) -> R) -> R {
        let mut guard = lock(&self.config);
        apply(&mut guard)
    }

    pub fn replace_config(&self, config: Config) {
        *lock(&self.config) = config;
    }

    pub fn issues(&self) -> Vec<String> {
        lock(&self.config).issues().to_vec()
    }

    pub fn config_dict(&self) -> Result<Value, String> {
        let config = self.config_clone();
        serializers::config_dict(&config)
    }

    pub fn save_config(&self) -> Result<(), crate::service::ServiceError> {
        let config = self.config_clone();
        config
            .save(&self.config_path)
            .map_err(|err| crate::service::ServiceError::ConfigSave(err.to_string()))
    }

    pub fn state(&self) -> String {
        lock(&self.state).clone()
    }

    pub fn facts(&self) -> Option<DeviceFacts> {
        lock(&self.facts).clone()
    }

    pub fn placement(&self) -> Option<Placement> {
        lock(&self.placement).clone()
    }

    pub fn manual(&self) -> bool {
        self.router.get().map(|router| router.manual()).unwrap_or(false)
    }

    /// 最后一次推送的指标（`app.bootstrap` 的 `metrics` 字段）。
    ///
    /// 2.8.0 删掉 `engine.metrics` RPC 后，原来配套的 `current_metrics_value()`
    /// （实时算一份）与这里（读缓存）成了两个入口；实时入口没有调用者，已删。
    /// 缓存由 RouterEvent::Metrics 推送更新（见 `push_metrics`）。
    pub fn metrics_value(&self) -> Value {
        lock(&self.metrics).clone()
    }

    pub fn mask_release(&self) {
        self.mask.release();
    }

    // -- 事件与日志 --------------------------------------------------------

    pub fn emit(&self, event: &str, data: Value) {
        (self.emit_fn)(event, data);
    }

    /// 追加一条日志并广播 `log` 事件（Python `emit_log`）。
    pub fn emit_log(&self, event: &str, message: impl Into<String>) {
        let entry = LogEntry {
            timestamp: clockfmt::time_of_day(),
            event: event.to_string(),
            message: message.into(),
        };
        {
            let mut logs = lock(&self.logs);
            if logs.len() >= LOG_CAPACITY {
                logs.pop_front();
            }
            logs.push_back(entry.clone());
        }
        self.emit("log", entry.to_value());
    }

    /// 最近 `limit` 条日志（`logs.recent`）。
    pub fn logs_recent(&self, limit: usize) -> Vec<Value> {
        let logs = lock(&self.logs);
        let limit = limit.clamp(1, LOG_CAPACITY);
        let start = logs.len().saturating_sub(limit);
        logs.iter().skip(start).map(LogEntry::to_value).collect()
    }

    /// `snapshot()` 携带的最后 200 条日志。
    pub fn snapshot_logs(&self) -> Vec<Value> {
        let logs = lock(&self.logs);
        let start = logs.len().saturating_sub(SNAPSHOT_LOGS);
        logs.iter().skip(start).map(LogEntry::to_value).collect()
    }

    /// 日志条数（测试用）。
    #[cfg(test)]
    pub fn log_count(&self) -> usize {
        lock(&self.logs).len()
    }

    // -- 桌面 / 摆位 -------------------------------------------------------

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.desktop.monitors()
    }

    pub fn exterior_segments(&self) -> Vec<EdgeSegment> {
        self.desktop.exterior_segments()
    }

    pub fn bounding_box(&self) -> Rect {
        self.desktop.bounding_box()
    }

    pub fn refresh_desktop(&self) {
        let _ = self.desktop.refresh();
    }

    /// 某个显示器句柄对应的设备名（`\\.\DISPLAY1` 之类的原始名）。
    pub fn monitor_device(&self, handle: i64) -> String {
        self.desktop
            .monitors()
            .into_iter()
            .find(|monitor| monitor.handle == handle)
            .map(|monitor| monitor.device)
            .unwrap_or_default()
    }

    /// 从配置段计算摆位（Python `_placement_from_config`）。
    pub fn placement_from_config(&self, source: &PlacementCfg, strict_monitor: bool) -> Option<Placement> {
        let segments = self.desktop.exterior_segments();
        if segments.is_empty() {
            return None;
        }
        let edge = Edge::try_from(source.edge.as_str()).unwrap_or(Edge::Right);
        let monitor = source.monitor.trim().to_lowercase();
        let mut candidates: Vec<&EdgeSegment> = segments
            .iter()
            .filter(|segment| segment.edge == edge)
            .collect();
        if !monitor.is_empty() {
            let exact: Vec<&EdgeSegment> = candidates
                .iter()
                .copied()
                .filter(|segment| self.monitor_device(segment.monitor_handle).to_lowercase() == monitor)
                .collect();
            if !exact.is_empty() {
                candidates = exact;
            } else if strict_monitor {
                return None;
            }
        }
        if candidates.is_empty() {
            if strict_monitor && !source.edge.trim().is_empty() {
                return None;
            }
            candidates = segments.iter().collect();
        }
        let chosen = candidates
            .into_iter()
            .max_by_key(|segment| segment.length())?
            .clone();
        let scale = clamp_scale(source.scale);
        let corner_priority = if source.corner_priority.trim().is_empty() {
            None
        } else {
            Edge::try_from(source.corner_priority.as_str()).ok()
        };
        Some(Placement {
            segment: chosen,
            offset: source.offset.clamp(0.0, 1.0),
            scale,
            corner_priority,
        })
    }

    /// 把摆位写回配置段（Python `_apply_placement_to_config`）。
    pub fn apply_placement_to_config(&self, placement: &Placement, target: &mut PlacementCfg) {
        target.edge = placement.segment.edge.as_str().to_string();
        target.span_start = i64::from(placement.segment.span_start);
        target.span_end = i64::from(placement.segment.span_end);
        let device = self.monitor_device(placement.segment.monitor_handle);
        if !device.is_empty() {
            target.monitor = device;
        }
        target.offset = placement.offset;
        target.scale = placement.scale;
        target.corner_priority = placement
            .corner_priority
            .map(|edge| edge.as_str().to_string())
            .unwrap_or_default();
    }

    pub fn set_placement_value(&self, placement: Placement) {
        if let Some(router) = self.router.get() {
            router.set_placement(placement.clone());
        }
        *lock(&self.placement) = Some(placement);
    }

    /// 设备身份：硬件序列号优先，否则 serial。
    pub fn layout_identity(&self, facts: Option<&DeviceFacts>) -> String {
        let owned = lock(&self.facts).clone();
        let facts = facts.or(owned.as_ref());
        match facts {
            Some(facts) => {
                let hardware = facts.hardware_serial.trim();
                if hardware.is_empty() {
                    facts.serial.trim().to_string()
                } else {
                    hardware.to_string()
                }
            }
            None => String::new(),
        }
    }

    /// 屏幕方向桶：宽高优先，其次 orientation 位（判定在 serializers，与 facts_dict
    /// 同一份；2.8.0 之前两处逐字重复）。
    pub fn orientation_bucket(&self, facts: Option<&DeviceFacts>) -> String {
        let owned = lock(&self.facts).clone();
        let facts = facts.or(owned.as_ref());
        facts
            .map(|facts| serializers::orientation_bucket(facts).to_string())
            .unwrap_or_default()
    }

    /// 事实变化时切换每设备布局（Python `_apply_layout_for_facts`）。
    pub fn apply_layout_for_facts(&self, facts: &DeviceFacts) {
        let identity = self.layout_identity(Some(facts));
        let bucket = self.orientation_bucket(Some(facts));
        if identity.is_empty() || bucket.is_empty() {
            return;
        }
        let key = (identity.to_lowercase(), bucket.clone());
        if lock(&self.layout_key).as_ref() == Some(&key) {
            return;
        }
        let previous = lock(&self.layout_key).clone();
        let profile = {
            let config = lock(&self.config);
            config.layouts.get(&identity, &bucket).cloned()
        };
        if let Some(profile) = profile {
            let Some(placement) = self.placement_from_config(&profile, true) else {
                self.emit_log(
                    "LAYOUT",
                    format!("设备 {identity} 的{bucket}布局引用的显示器不存在，已跳过"),
                );
                return;
            };
            *lock(&self.layout_key) = Some(key);
            self.publish_placement(placement, "profile");
            self.emit_log("LAYOUT", format!("已切换到该设备的{bucket}布局"));
            return;
        }
        *lock(&self.layout_key) = Some(key);
        if let Some(previous) = previous {
            if previous.0 == identity.to_lowercase() {
                return;
            }
        }
        let global = lock(&self.config).placement.clone();
        if let Some(placement) = self.placement_from_config(&global, false) {
            self.publish_placement(placement, "global");
        }
    }

    fn publish_placement(&self, placement: Placement, reason: &str) {
        self.set_placement_value(placement.clone());
        self.emit(
            "placement",
            json!({
                "placement": serializers::placement_dict(Some(&placement)),
                "dirty": false,
                "reason": reason,
            }),
        );
    }

    // -- 设备注册表 --------------------------------------------------------

    pub fn with_registry<R>(&self, apply: impl FnOnce(&mut registry::Registry) -> R) -> R {
        let mut guard = lock(&self.registry);
        apply(&mut guard)
    }

    pub fn registry_snapshot(&self) -> registry::Registry {
        lock(&self.registry).clone()
    }

    /// 设备连接候选地址（当前设备的主端点优先）。
    /// 记住"用户这次点的是哪台设备"。
    ///
    /// `Router` 里的 `Config` 是只读副本，`connect_device` 只更新它自己的
    /// `requested_serial`；会话的候选列表来自本函数的 `self.config`，
    /// 不同步就会出现"点 44581、会话还在连 44731"的情况。
    pub fn set_requested_serial(&self, serial: &str) {
        lock(&self.config).device.serial = serial.to_string();
    }

    /// 当前请求连接的序列号（config.device.serial）；失败回滚时要用它。
    pub fn requested_serial(&self) -> String {
        lock(&self.config).device.serial.trim().to_string()
    }

    /// 当前连接代次。devices.connect 开始时取一次，轮询中比对。
    pub fn connect_epoch(&self) -> u64 {
        self.connect_epoch.load(Ordering::SeqCst)
    }

    /// 取消正在进行的首连（用户点"取消连接"）。
    ///
    /// 只做两件事：把会话的取消标志置位（阻塞中的 start 会在下一个检查点
    /// 退出），并让 devices.connect 的轮询立刻收尾。绝不动 devices.json——
    /// 用户取消的是这一次连接，不是这台设备的记忆记录。
    pub fn cancel_connect(&self) {
        self.connect_epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(router) = self.router() {
            // 已经正常连接且空闲时，迟到的 devices.cancel 不能把正在使用的会话断开。
            let active_idle = router.state() == crate::logic::state::State::Idle
                && router.facts().is_some();
            if !active_idle {
                router.disconnect_device();
            }
        }
        self.emit_log("DEVICE", "连接已取消");
    }

    /// devices.connect 轮询用的取消判断：代次变了就算取消。
    pub fn connect_cancelled(&self, epoch: u64) -> bool {
        self.connect_epoch() != epoch
    }

    pub fn device_candidates(&self) -> Vec<String> {
        let current = lock(&self.config).device.serial.trim().to_string();
        if current.is_empty() {
            return Vec::new();
        }
        let registry = lock(&self.registry);
        let Some(record) = registry.find_by_serial(&current) else {
            return vec![current];
        };
        let primary = record.primary_serial(&current);
        let mut out: Vec<String> = vec![primary.clone()];
        let mut rest: Vec<&registry::Endpoint> = record
            .endpoints
            .iter()
            .filter(|endpoint| !endpoint.matches(&primary))
            .collect();
        rest.sort_by(|left, right| {
            (right.last_ok.as_str(), right.last_seen.as_str())
                .cmp(&(left.last_ok.as_str(), left.last_seen.as_str()))
        });
        for endpoint in rest {
            out.push(endpoint.serial.clone());
        }
        out.truncate(registry::MAX_ENDPOINTS);
        out
    }

    /// 身份校验：硬件序列号不符就拒绝（Python `_verify_device_facts`）。
    pub fn verify_device_facts(&self, serial: &str, facts: &DeviceFacts) -> bool {
        let record = {
            let registry = lock(&self.registry);
            registry.find_by_serial(serial).cloned()
        };
        let Some(record) = record else {
            self.remember_device(serial, "", Some(facts));
            return true;
        };
        let expected = record.hardware_serial.trim().to_string();
        let actual = registry::canonical_hardware_serial(&facts.hardware_serial, &facts.serial);
        if !expected.is_empty() && !actual.is_empty() && !expected.eq_ignore_ascii_case(&actual) {
            let detail = format!(
                "硬件序列号不符：注册表为 {expected}，实际为 {actual}；该地址可能已被另一台设备占用"
            );
            {
                let mut registry = lock(&self.registry);
                registry.mark_failure(serial, &detail);
                let save_error = registry.save_checked().err();
                drop(registry);
                if let Some(err) = save_error {
                    self.emit_log("DEVICE", format!("保存设备记录失败：{err}"));
                }
            }
            self.emit_log("DEVICE", format!("{serial} 身份校验失败：{detail}"));
            return false;
        }
        if !expected.is_empty() && actual.is_empty() {
            self.emit_log(
                "DEVICE",
                format!("无法读取 {serial} 的硬件序列号，按记录端点接受连接"),
            );
        }
        self.remember_device(serial, "", Some(facts));
        true
    }

    /// 记住一次连接（Python `_remember_device`）：合并记录、迁移布局、写回配置。
    pub fn remember_device(&self, serial: &str, mac: &str, facts: Option<&DeviceFacts>) {
        let text = serial.trim().to_string();
        if text.is_empty() {
            return;
        }
        let (hardware, model) = match facts {
            Some(facts) => (facts.hardware_serial.clone(), facts.model.clone()),
            None => (String::new(), String::new()),
        };
        let before = {
            let registry = lock(&self.registry);
            registry.find_by_serial(&text).cloned()
        };
        let mut candidates: Vec<String> = vec![text.clone()];
        if let Some(record) = &before {
            if !record.hardware_serial.trim().is_empty() {
                candidates.push(record.hardware_serial.clone());
            }
            for endpoint in &record.endpoints {
                candidates.push(endpoint.serial.clone());
            }
        }
        let source = if facts.is_some() { "connect" } else { "" };
        let (new_identity, registry_error) = {
            let mut registry = lock(&self.registry);
            let Some(id) = registry.upsert(&text, &hardware, &model, mac, "", source) else {
                return;
            };
            let identity = registry
                .find_by_id(&id)
                .map(|record| {
                    if record.hardware_serial.trim().is_empty() {
                        text.clone()
                    } else {
                        record.hardware_serial.clone()
                    }
                })
                .unwrap_or_else(|| text.clone());
            let error = registry.save_checked().err();
            (identity, error)
        };
        if let Some(err) = registry_error {
            self.emit_log("DEVICE", format!("保存设备记录失败：{err}"));
        }

        let mut layout_moved = false;
        let mut seen: Vec<String> = Vec::new();
        for old in candidates {
            let trimmed = old.trim().to_string();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(&new_identity) {
                continue;
            }
            if seen.iter().any(|item| item.eq_ignore_ascii_case(&trimmed)) {
                continue;
            }
            seen.push(trimmed.clone());
            if self.move_layout_identity(&trimmed, &new_identity) {
                layout_moved = true;
            }
        }

        let serial_changed = {
            let mut config = lock(&self.config);
            if config.device.serial == text {
                false
            } else {
                config.device.serial = text.clone();
                true
            }
        };
        if serial_changed || layout_moved {
            if let Err(err) = self.save_config() {
                self.emit_log("CONFIG", format!("保存配置失败：{err}"));
            }
            let value = self.config_dict().unwrap_or(Value::Null);
            self.emit(
                "config",
                json!({ "config": value, "issues": Value::Array(Vec::new()) }),
            );
        }
    }

    /// 后台补写 Wi-Fi MAC：只更新仍然存在的设备记录，不切换当前设备、不复活已删除记录。
    pub fn remember_mac(&self, serial: &str, mac: &str) {
        let text = serial.trim();
        let mac = mac.trim();
        if text.is_empty() || mac.is_empty() {
            return;
        }
        let save_error = {
            let mut registry = lock(&self.registry);
            if registry.find_by_serial(text).is_none() {
                return;
            }
            let _ = registry.upsert(text, "", "", mac, "", "");
            registry.save_checked().err()
        };
        if let Some(err) = save_error {
            self.emit_log("DEVICE", format!("保存设备记录失败：{err}"));
        }
    }

    /// 布局键迁移（Python `_move_layout_identity`）。
    pub fn move_layout_identity(&self, old: &str, new: &str) -> bool {
        let old_key = crate::config::normalize_layout_key(old);
        let new_key = crate::config::normalize_layout_key(new);
        if old_key.is_empty() || new_key.is_empty() || old_key == new_key {
            return false;
        }
        let mut config = lock(&self.config);
        let profiles = match config.layouts.devices.remove(&old_key) {
            Some(profiles) => profiles,
            None => return false,
        };
        if let Some(target) = config.layouts.devices.entry_or_insert_default(new_key.clone()) {
            for (bucket, profile) in profiles.iter() {
                if !target.contains_key(bucket) {
                    target.insert(bucket.to_string(), profile.clone());
                }
            }
        }
        drop(config);
        let mut key = lock(&self.layout_key);
        if let Some((known, bucket)) = key.clone() {
            if known == old_key {
                *key = Some((new_key, bucket));
            }
        }
        true
    }

    /// 广播设备列表（Python `_publish_devices`）。
    pub fn publish_devices(&self, entries: &[DeviceEntry], error: &str) -> Vec<Value> {
        let current = lock(&self.config).device.serial.trim().to_string();
        let located_map = lock(&self.located).clone();
        let mut devices: Vec<Value> = Vec::new();
        let mut seen_serials: Vec<String> = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        // 本次扫描里真实在线（state=device）的端点；认领新端口时要排除它们，
        // 免得把"同主机的另一个在线连接"当成换了端口的旧记录。
        let live_serials: Vec<String> = entries
            .iter()
            .filter(|entry| entry.online())
            .map(|entry| entry.serial.trim().to_string())
            .filter(|serial| !serial.is_empty())
            .collect();

        for entry in entries {
            let serial = entry.serial.trim().to_string();
            if serial.is_empty() || seen_serials.iter().any(|item| item == &serial) {
                continue;
            }
            let mut record = {
                let registry = lock(&self.registry);
                registry.find_by_serial(&serial).cloned()
            };
            // 无线调试换端口的常态：adbd 已经在新地址上线，注册表里还是旧地址。
            // 直接认领到旧记录上（改名 + 清 failure），界面就只会剩一行。
            if record.is_none() && entry.online() {
                let adopted = {
                    let mut registry = lock(&self.registry);
                    registry.adopt_live_endpoint(&serial, &entry.model, &live_serials)
                };
                if adopted.is_some() {
                    // 写盘失败不能静默：界面会显示"记录已更新"，重启却回退（P1-26）。
                    if let Err(err) = self.with_registry(|registry| registry.save_checked()) {
                        self.emit_log("DEVICE", format!("保存设备记录失败：{err}"));
                    }
                    self.emit_log(
                        "DEVICE",
                        format!("设备记录已更新：同一台平板的新无线地址 {serial}"),
                    );
                    record = {
                        let registry = lock(&self.registry);
                        registry.find_by_serial(&serial).cloned()
                    };
                }
            }
            let located = record
                .as_ref()
                .and_then(|record| located_for(&located_map, record))
                .or_else(|| located_map.get(&serial).cloned());
            // 别人的 adb server 塞进来的 offline transport（2.7.1）：既不是我们记住的
            // 设备，也不是当前配置的那台，更连不上——留在列表里只会在界面凭空多出几行。
            // 在线 / 未授权 / 连不上但有结论的设备照旧列出，用户要看得到授权提示。
            let ours = record.is_some()
                || current == serial
                || located.is_some()
                || !entry.state.trim().eq_ignore_ascii_case(STATE_OFFLINE);
            if !ours {
                continue;
            }
            // id 直接由序列化层写上（有注册表记录用 record.id，没有时用 ep: 端点形式）；
            // 以前这里先拿 serial 占位、再在下面覆盖，占位值会漏给前端。
            let record_id = record.as_ref().map(|record| record.id.as_str()).unwrap_or("");
            let mut dto = serializers::device_entry_dict(entry, record_id);
            let located_entry = located;
            if let Some(entry) = &located_entry {
                dto["located"] = entry.get("status").cloned().unwrap_or_else(|| json!(""));
                dto["locatedDetail"] = entry.get("detail").cloned().unwrap_or_else(|| json!(""));
            }
            if let Some(record) = &record {
                dto["lastSeen"] = json!(record.last_seen);
                // 注册表认识的设备，界面上才该显示「已记住」（2.7.1 一并修正：
                // 以前 scan 结果带着注册表 id 却写死 remembered=false，离线时显示成灰色 offline）。
                dto["remembered"] = json!(true);
                // 同一台设备可能有多个端点同时出现在 adb 列表里（例如残留的旧
                // offline transport 排在在线无线端点之前）：在线端点应替换掉先前的
                // 离线行，而不是被先到先得地丢掉。
                if let Some(existing) = devices.iter().position(|item| {
                    item.get("id").and_then(Value::as_str) == Some(record.id.as_str())
                }) {
                    let existing_online = devices[existing]
                        .get("online")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let incoming_online = dto
                        .get("online")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !(incoming_online && !existing_online) {
                        continue;
                    }
                    let old_serial = devices[existing]
                        .get("serial")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    seen_serials.retain(|item| item != &old_serial);
                    devices[existing] = dto;
                    seen_serials.push(serial);
                    continue;
                }
                seen_ids.push(record.id.clone());
            }
            seen_serials.push(serial);
            devices.push(dto);
        }

        let known_records = {
            let registry = lock(&self.registry);
            registry.devices.clone()
        };
        for record in &known_records {
            let serial = record.primary_serial(&current);
            if serial.is_empty()
                || seen_serials.iter().any(|item| item == &serial)
                || seen_ids.iter().any(|item| item == &record.id)
            {
                continue;
            }
            let located_entry = located_for(&located_map, record)
                .or_else(|| located_map.get(&serial).cloned());
            let transport = match record.endpoint(&serial) {
                Some(endpoint) if endpoint.transport == "wifi" => "无线",
                _ => "USB",
            };
            let model = if record.model.trim().is_empty() {
                "上次连接的设备".to_string()
            } else {
                record.model.clone()
            };
            let located_status = located_entry
                .as_ref()
                .and_then(|entry| entry.get("status"))
                .cloned()
                .unwrap_or_else(|| json!("offline"));
            let located_detail = located_entry
                .as_ref()
                .and_then(|entry| entry.get("detail"))
                .cloned()
                .unwrap_or_else(|| json!("上次连接，当前未接入"));
            devices.push(json!({
                "serial": serial,
                "id": record.id,
                "state": "offline",
                "model": model,
                "transport": transport,
                "online": false,
                "remembered": true,
                "located": located_status,
                "locatedDetail": located_detail,
                "lastSeen": record.last_seen,
            }));
        }

        *lock(&self.devices) = devices.clone();
        self.emit(
            "devices",
            json!({ "devices": devices, "error": error }),
        );
        devices
    }

    pub fn devices_snapshot(&self) -> Vec<Value> {
        lock(&self.devices).clone()
    }

    /// A3：只刷新「位置」字段，绝不能用空列表覆盖设备列表。
    ///
    /// `devices.locate` 与自动重定位只更新注册表里的无线端点与 located 表，并不会
    /// 重新扫描设备；以前这里调 `publish_devices(&[], "")`，空 entries 让整个列表
    /// 只剩注册表里的历史离线记录，正在连接的平板会直接从设备页消失（只能手动重扫）。
    /// 现在保留已有行与在线状态，只把新的 located 结果写回，并在无线端点改名时
    /// 同步列表里的 serial。
    fn refresh_located_rows(&self, renamed: &[(String, String)]) -> Vec<Value> {
        let rows = self.devices_snapshot();
        // 还没扫过设备：保持空列表，也不广播空快照（会把前端已有列表清空）。
        if rows.is_empty() {
            return rows;
        }
        let located_map = lock(&self.located).clone();
        let mut refreshed: Vec<Value> = Vec::with_capacity(rows.len());
        {
            let registry = lock(&self.registry);
            for mut row in rows {
                let serial = row
                    .get("serial")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let serial = match renamed.iter().find(|(old, _)| old == &serial) {
                    Some((_, new)) => {
                        row["serial"] = json!(new);
                        new.clone()
                    }
                    None => serial,
                };
                let located = registry
                    .find_by_serial(&serial)
                    .and_then(|record| located_for(&located_map, record))
                    .or_else(|| located_map.get(&serial).cloned());
                if let Some(entry) = located {
                    row["located"] = entry.get("status").cloned().unwrap_or_else(|| json!(""));
                    row["locatedDetail"] = entry.get("detail").cloned().unwrap_or_else(|| json!(""));
                }
                refreshed.push(row);
            }
        }
        *lock(&self.devices) = refreshed.clone();
        self.emit("devices", json!({ "devices": refreshed, "error": "" }));
        refreshed
    }

    pub fn located_snapshot(&self) -> BTreeMap<String, Value> {
        lock(&self.located).clone()
    }

    pub fn set_located(&self, serial: &str, located: Value) {
        lock(&self.located).insert(serial.to_string(), located);
    }

    pub fn remove_located(&self, serial: &str) {
        lock(&self.located).remove(serial);
    }

    pub fn report(&self) -> Option<diagnostics::DiagnosticsReport> {
        lock(&self.report).clone()
    }

    pub fn set_report(&self, report: diagnostics::DiagnosticsReport) {
        *lock(&self.report) = Some(report);
    }

    // -- adb 调用面 --------------------------------------------------------

    /// 跑一条 adb 命令；simulate 下返回固定假输出（Python `_run_adb`）。
    pub fn run_adb(&self, args: &[&str]) -> (i32, String, String) {
        if self.simulate {
            return (0, simulated_adb_output(args), String::new());
        }
        let Some(adb) = self.system_adb.as_ref() else {
            return (-1, String::new(), "adb 接口不可用".to_string());
        };
        match adb.run(args, 12.0, AdbErrorCode::Unexpected, false) {
            Ok(output) => (
                output.returncode,
                output.stdout_text(),
                output.stderr_text(),
            ),
            Err(err) => (-1, String::new(), err.detail),
        }
    }

    /// 一次扫描结果（`devices.scan` 用）。
    pub fn scan_devices(&self) -> (Vec<DeviceEntry>, String) {
        let Some(adb) = self.adb.as_ref() else {
            return (Vec::new(), "adb 接口不可用".to_string());
        };
        let mut entries = match adb.devices() {
            Ok(entries) => entries,
            Err(err) => return (Vec::new(), err.detail),
        };
        // adb devices 只列已经建立的连接：adb server 重启、休眠唤醒、网络抖动之后，
        // 平板其实还在网上，列表却是空的。手动刷新顺手把已知无线端点接回来，
        // 用户就不必自己去命令行敲 adb connect。
        if !self.simulate && self.reconnect_wireless_endpoints(adb, &entries) {
            if let Ok(fresh) = adb.devices() {
                entries = fresh;
            }
        }
        (entries, String::new())
    }

    /// 刷新设备时主动重连注册表里的无线端点；返回是否连上了新设备。
    ///
    /// 只重连「已知地址」：端口一般在重新打开无线调试后才会变，那种情况由
    /// [Engine::relocate_wireless] 的发现流程负责。这里解决的是端口没变、
    /// 只是这条 adb 连接丢了的情况。
    fn reconnect_wireless_endpoints(&self, adb: &Arc<dyn AdbApi>, entries: &[DeviceEntry]) -> bool {
        let current = lock(&self.config).device.serial.trim().to_string();
        let candidates = {
            let registry = lock(&self.registry);
            refresh_reconnect_candidates(&registry.devices, &current, entries)
        };
        let mut connected = false;
        for serial in candidates.iter().take(REFRESH_CONNECT_LIMIT) {
            if entries
                .iter()
                .any(|entry| entry.online() && entry.serial.trim().eq_ignore_ascii_case(serial))
            {
                continue;
            }
            if adb.connect(serial, REFRESH_CONNECT_TIMEOUT_S).is_ok() {
                self.emit_log("DEVICE", format!("刷新时重连无线设备：{serial}"));
                connected = true;
            }
        }
        connected
    }

    /// 局域网查找（`devices.locate`）：只覆盖"无线端点 → 新地址"的主路径。
    pub fn locate_devices(&self) -> BTreeMap<String, Value> {
        if self.simulate {
            return self.located_snapshot();
        }
        // 1.5 秒而不是 1 秒：无线调试的握手偶尔慢一拍，一次 TCP 超时就报
        // 「在局域网里找不到这台平板」太武断（用户现场遇到的正是这种情况）。
        let (online, moved) = self.relocate_wireless(2.0, 1.5);
        self.refresh_located_rows(&moved);
        for (old, new) in &moved {
            self.emit_log("DEVICE", format!("无线地址已更新：{old} → {new}"));
        }
        self.emit_log("DEVICE", format!("局域网查找：{online} 台在线"));
        self.located_snapshot()
    }

    /// 在局域网里重定位/发现端点；返回（在线数，当前设备的迁移列表 old → new）。
    fn relocate_wireless(
        &self,
        query_timeout: f64,
        locate_timeout: f64,
    ) -> (usize, Vec<(String, String)>) {
        self.relocate_wireless_with(query_timeout, locate_timeout, true)
    }

    /// [relocate_wireless] 的实现。
    ///
    /// `allow_scan` 控制端口扫描兜底：watcher 在 USB 刚掉线时扫一次，之后按分钟补扫，
    /// 免得平板关机后每 10 秒都扫一遍端口。
    fn relocate_wireless_with(
        &self,
        query_timeout: f64,
        locate_timeout: f64,
        allow_scan: bool,
    ) -> (usize, Vec<(String, String)>) {
        if self.simulate {
            return (0, Vec::new());
        }
        let Some(adb) = self.adb.as_ref() else {
            return (0, Vec::new());
        };
        let arp = locator::arp_table();
        let targets = {
            let registry = lock(&self.registry);
            discovery_targets(&registry, &arp)
        };
        if targets.is_empty() {
            return (0, Vec::new());
        }
        let live = adb_live_serials(adb);
        let services = {
            let query = || adb.mdns_services();
            locator::discovered_mdns(Some(&query), query_timeout)
        };
        let current = lock(&self.config).device.serial.trim().to_string();
        let current_record = {
            let registry = lock(&self.registry);
            registry
                .find_by_serial(&current)
                .map(|record| record.id.clone())
        };
        let mut online = 0usize;
        let mut moved: Vec<(String, String)> = Vec::new();
        for target in targets.iter() {
            // 同一条记录的 USB 端点还在线 ⇒ 保持“USB 优先”，不把配置切到无线。
            let usb_online = !target.usb_serial.is_empty()
                && live
                    .iter()
                    .any(|serial| serial.eq_ignore_ascii_case(&target.usb_serial));
            if !target.wireless && usb_online {
                continue;
            }
            // adb 已经连着这台设备时，它就是最硬的在线证据；不必再做一次 TCP
            // 探测，免得刷新后明明连着却因为一次探测超时显示成「找不到」。
            let adb_online = target.wireless
                && live
                    .iter()
                    .any(|serial| serial.eq_ignore_ascii_case(target.serial.trim()));
            let mut located = if adb_online {
                let (ip, port) = locator::split_address(&target.serial);
                locator::Located {
                    status: Some(locator::LocateStatus::Online),
                    address: target.serial.clone(),
                    ip,
                    port,
                    mac: target.mac.clone(),
                    detail: "adb 已连接（devices 在线）".to_string(),
                }
            } else {
                locate_discovery_target(
                    target,
                    &services,
                    &arp,
                    locate_timeout,
                    &locator::tcp_open,
                )
            };
            if allow_scan && located.address.is_empty() {
                let mut scan_ips = target.known_ips.clone();
                if !located.ip.is_empty() && !scan_ips.contains(&located.ip) {
                    scan_ips.push(located.ip.clone());
                }
                for ip in &scan_ips {
                    let Some(port) = self.scan_wireless_port(adb, ip, &target.known_ports) else {
                        continue;
                    };
                    located = locator::Located {
                        status: Some(locator::LocateStatus::Moved),
                        address: locator::format_address(ip, port),
                        ip: ip.clone(),
                        port,
                        mac: located.mac.clone(),
                        detail: format!("端口扫描在 {ip} 找到无线调试端口 {port}"),
                    };
                    break;
                }
            }
            if located.online() {
                online += 1;
            }
            let found_wireless = !located.address.is_empty()
                && (located.status == Some(locator::LocateStatus::Moved)
                    || (!target.wireless && located.online()));
            if found_wireless {
                let mut registry = lock(&self.registry);
                if target.wireless {
                    let _ = registry.rename_endpoint(
                        &target.serial,
                        &located.address,
                        &located.mac,
                        "locate",
                    );
                } else {
                    // 只有 USB 端点的记录：补一条无线端点，USB 端点保留（插回线还能用）。
                    let _ = registry.upsert(
                        &located.address,
                        &target.hardware_serial,
                        &target.model,
                        &located.mac,
                        "",
                        "locate",
                    );
                }
                let save_error = registry.save_checked().err();
                drop(registry);
                if let Some(err) = save_error {
                    self.emit_log("DEVICE", format!("保存设备记录失败：{err}"));
                }
                let owns_current = !current.is_empty()
                    && (target.record_id == current_record.clone().unwrap_or_default()
                        || target.serial == current);
                if owns_current && !usb_online {
                    let mut config = lock(&self.config);
                    if config.device.serial != located.address {
                        config.device.serial = located.address.clone();
                        drop(config);
                        if let Err(err) = self.save_config() {
                            self.emit_log("CONFIG", format!("保存配置失败：{err}"));
                        }
                        let value = self.config_dict().unwrap_or(Value::Null);
                        self.emit(
                            "config",
                            json!({ "config": value, "issues": Value::Array(Vec::new()) }),
                        );
                    }
                    moved.push((target.serial.clone(), located.address.clone()));
                }
            }
            self.set_located(&target.serial, serializers::located_dict(&located));
        }
        (online, moved)
    }

    /// 端口扫描兜底：只对这台设备已知的 IP 扫，TCP 连上后再做一次 adb 握手确认。
    ///
    /// 只用于“mDNS / ARP 都没给出端口”的情况；连接目标绝不来自网段扫描。
    fn scan_wireless_port(&self, adb: &Arc<dyn AdbApi>, ip: &str, prefer: &[u16]) -> Option<u16> {
        let probe = |ip: &str, port: u16| -> bool {
            let address = locator::format_address(ip, port);
            if address.is_empty() {
                return false;
            }
            if adb.connect(&address, WIRELESS_SCAN_HANDSHAKE_S).is_err() {
                return false;
            }
            let online = adb
                .devices()
                .map(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.online() && entry.serial.trim() == address)
                })
                .unwrap_or(false);
            if !online {
                // 端口开着但不是可用的调试设备：别把它留在 adb server 里。
                let _ = adb.disconnect(Some(&address), 1.0);
            }
            online
        };
        locator::scan_wireless_ports(
            ip,
            prefer,
            WIRELESS_SCAN_BUDGET_S,
            &locator::tcp_open,
            &probe,
        )
    }

    /// 自动重定位节拍：watcher 每 500ms 调一次，方法内部自己限速。
    ///
    /// 无线调试的地址（`host:port`）每次在平板上重新打开都会变，而注册表里只有上一次
    /// 用过的地址；会话于是永远重试一个已经死掉的端口。这里在"断线 + 无线端点"时每
    /// 10 秒探一次 mDNS/ARP，把迁移后的地址写回配置，下一轮重连就能接上。
    fn maybe_auto_relocate(&self) {
        if self.simulate {
            return;
        }
        // 2.0.3：只看 facts 不够——adb 链路断掉时控制通道是本地 socket，
        // 会话不会报错，facts 一直留着，重定位就永远不会触发（无线调试换了
        // 端口之后，自动重连只能一直撞旧地址）。所以 FAULT 也算断线。
        if lock(&self.facts).is_some() && self.state() != "fault" {
            self.relocate_misses.store(0, Ordering::SeqCst);
            *lock(&self.relocate_at) = None;
            return;
        }
        {
            let last = lock(&self.relocate_at);
            if let Some(at) = *last {
                if at.elapsed() < AUTO_RELOCATE_INTERVAL {
                    return;
                }
            }
        }
        let config = self.config_clone();
        let serial = config.device.serial.trim().to_string();
        if serial.is_empty() {
            return;
        }
        *lock(&self.relocate_at) = Some(Instant::now());
        let usb_online = if crate::logic::net::is_wireless_endpoint(&serial) {
            false
        } else {
            match self.adb.as_ref() {
                Some(adb) => adb_live_serials(adb)
                    .iter()
                    .any(|item| item.eq_ignore_ascii_case(&serial)),
                None => false,
            }
        };
        if !should_auto_relocate(&serial, config.device.auto_connect, usb_online) {
            self.relocate_misses.store(0, Ordering::SeqCst);
            return;
        }
        // 端口扫描限流：USB 刚掉线时立刻扫一次，之后每分钟补扫一次
        // （mDNS 被防火墙挡住时，只扫一次会让用户永远发现不了已经打开的无线调试）。
        let allow_scan = allow_wireless_scan(self.relocate_misses.load(Ordering::SeqCst));
        let (online, moved) = self.relocate_wireless_with(1.2, 1.0, allow_scan);
        if !moved.is_empty() {
            self.relocate_misses.store(0, Ordering::SeqCst);
            self.refresh_located_rows(&moved);
            for (old, new) in &moved {
                self.emit_log("DEVICE", format!("平板换了地址：{old} → {new}（已自动更新）"));
            }
            // 2.0.5：光改配置不够。会话是在连接时按 serial 建好的，里面钉着旧端口，
            // 重连只会一直撞那个死地址；这里把新地址交给 Router 重建会话，
            // 用户不用再重启外壳才能接上。
            if let Some(router) = self.router() {
                let new_serial = moved[0].1.clone();
                self.set_requested_serial(&new_serial);
                router.connect_device(Some(new_serial.as_str()));
            }
            return;
        }
        if online > 0 {
            // 局域网里还有别的端点在线：继续按注册表重试，不打扰用户。
            // 必须在计数前返回：否则计数越过 3（提示阈值）后，提示永远等不到。
            return;
        }
        let misses = self.relocate_misses.fetch_add(1, Ordering::SeqCst) + 1;
        if misses == AUTO_RELOCATE_HINTS {
            self.emit_log(
                "DEVICE",
                format!(
                    "连不上平板：{serial} 无响应，局域网里也没有它的 mDNS 广播。请确认平板已开机、和电脑处于同一网络并已开启无线调试；走 USB 时需在平板上允许调试。"
                ),
            );
        }
    }

    /// 断开 PadLend 自己建立的无线 adb 连接（1.7.2）。
    ///
    /// 会话 teardown 只会 pkill 服务端、`adb forward --remove`，adbd 那条 TCP
    /// 连接仍留在 adb server 里，平板会一直出现在 `adb devices`。这里把
    /// `adb connect` 时登记过的地址逐条 `adb disconnect`，只动 PadLend 建的。
    pub fn release_adb_connections(&self) {
        let owned = crate::tablet::adb_links::take_all();
        if owned.is_empty() {
            return;
        }
        let Some(adb) = self.adb_api() else {
            return;
        };
        for serial in owned {
            let text = adb.disconnect(Some(serial.as_str()), ADB_DISCONNECT_TIMEOUT_S);
            let text = text.trim();
            eprintln!(
                "[engine] 断开无线调试连接 {serial}：{}",
                if text.is_empty() { "（adb 无输出）" } else { text }
            );
        }
    }

    /// 停止轮询线程、停 Router、释放遮罩（幂等）。
    pub fn shutdown(&self) {
        // 幂等：重复调用不会产生副作用；这里只清标记，清理照常执行。
        self.started.store(false, Ordering::SeqCst);
        // A14：先把「正常退出」标记删掉，再开始清理。清理中途被外壳强杀时盘上就
        // 没有 marker，下次启动会强制清理孤儿；以前标记的写/删在最后一步，超时
        // 被 taskkill 会留下上一轮的 marker，孤儿清理被直接跳过。
        if !self.simulate {
            let _ = std::fs::remove_file(self.config_path.with_file_name("exit.clean"));
        }
        // 先卸热键与钩子再停 Router：与 Python teardown 的顺序一致，之后的按键不再进 Router。
        if let Some(mut hotkeys) = lock(&self.hotkeys).take() {
            hotkeys.stop();
        }
        if let Some(mut hook) = lock(&self.keyboard).take() {
            hook.uninstall();
        }
        self.stop.store(true, Ordering::SeqCst);
        let handle = lock(&self.watcher).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        // A14：遮罩释放 / ClipCursor 兜底都不依赖 adb，必须排在可能耗时十几秒的
        // 会话与 adb 清理之前。以前它们排在最后，外壳 8s 超时强杀时根本没机会跑，
        // 鼠标会被锁在 1px 边条里（下一批 P1 的 show/hide 时序不受这里影响）。
        self.mask_release();
        if !self.simulate {
            crate::win::mask::unclip_on_exit();
        }
        // Router::stop() 会等待 supervisor 线程；supervisor 可能正卡在 session.start()
        // 的 adb 命令里，所以必须放在上面的遮罩/裁剪兜底之后。
        if let Some(router) = self.router.get() {
            router.stop();
        }
        // 会话 teardown：pkill 服务端、移除 adb forward、还原 pointer_speed / 熄屏超时。
        // 之前退出只停 Router，平板上被改过的设置永远不还原（P0 兜底链空洞）。
        // 设备离线时这些 adb 命令可能各等十几秒；外壳只同步等 1.5s 就把剩余等待交给
        // 后台线程（最多 60s 再强杀，A14），这里最多等 5s；超时按"没清干净"处理
        // （不写 exit.clean，下次启动强制清理）。
        let session_clean = if let Some(session) = self.session.get() {
            let session = session.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = thread::Builder::new()
                .name("padlend-session-teardown".to_string())
                .spawn(move || {
                    session.stop();
                    let _ = tx.send(());
                });
            match spawned {
                Ok(_) => rx.recv_timeout(Duration::from_secs(5)).is_ok(),
                Err(_) => false,
            }
        } else {
            true
        };
        // 最后再关 adb 链路：会话 teardown 已经 pkill 掉服务端、移掉 forward。
        self.release_adb_connections();
        // 关掉 PadLend 自己拉起的 adb server。不关的话 adb.exe 会一直驻留，
        // 下次升级安装替换 vendor/adb/platform-tools 时文件被占用（2.5.2）。
        if let Some(adb) = self.system_adb.as_ref() {
            if adb.kill_server() {
                eprintln!("[engine] adb server 已关闭");
            }
        }
        if !self.simulate {
            // 正常退出标记：全部清理都完成后才写；下次启动看到它才跳过孤儿清理。
            // 被强杀时这里不会执行，marker 已在函数开头删掉，下次启动必然强制清理。
            if session_clean {
                if let Err(err) =
                    std::fs::write(self.config_path.with_file_name("exit.clean"), b"clean\n")
                {
                    eprintln!("[engine] 写正常退出标记失败：{err}");
                }
            } else {
                eprintln!("[engine] 会话清理超时：不写正常退出标记，下次启动将强制清理");
            }
        }
    }

    /// `app.bootstrap` 的完整快照（Python `PadLendService.snapshot`）。
    pub fn snapshot(&self) -> Value {
        let config = self.config_clone();
        let config_value = serializers::config_dict(&config).unwrap_or(Value::Null);
        let facts = self.facts();
        let monitors = self.monitors();
        let segments = self.exterior_segments();
        let bounds = self.bounding_box();
        let placement = self.placement();
        let devices = self.devices_snapshot();
        json!({
            "version": C::VERSION,
            "config": config_value,
            "configIssues": config.issues(),
            "configPath": self.config_path.display().to_string(),
            "firstRun": self.first_run,
            "simulated": self.simulate,
            "theme": config.ui.theme,
            "state": self.state(),
            "connected": facts.is_some(),
            "facts": serializers::facts_dict(facts.as_ref()),
            "metrics": self.metrics_value(),
            "desktop": serializers::desktop_dict(&monitors, &segments, &bounds),
            "placement": serializers::placement_dict(placement.as_ref()),
            "devices": devices,
            "logs": self.snapshot_logs(),
        })
    }
}

/// 手动刷新时要尝试重连的无线端点（当前配置优先、去重、跳过已在线）。
///
/// 抽成自由函数是为了能单独测：候选顺序决定刷新按钮在平板离线时要等几次超时。
fn refresh_reconnect_candidates(
    records: &[registry::DeviceRecord],
    current: &str,
    entries: &[DeviceEntry],
) -> Vec<String> {
    let is_online = |serial: &str| {
        entries
            .iter()
            .any(|entry| entry.online() && entry.serial.trim().eq_ignore_ascii_case(serial))
    };
    // 目标已经在线时刷新没有事可做：别再拿历史端点去 connect，否则每次进设备页
    // 都要白等一个 2.5s 超时。配置为空（自动模式）时只要列表里有在线设备就够用。
    if current.is_empty() {
        if entries.iter().any(DeviceEntry::online) {
            return Vec::new();
        }
    } else if is_online(current) {
        return Vec::new();
    }
    let mut candidates: Vec<String> = Vec::new();
    for record in records {
        for endpoint in &record.endpoints {
            if endpoint.transport != "wifi" {
                continue;
            }
            let serial = endpoint.serial.trim();
            if serial.is_empty()
                || !crate::logic::net::is_wireless_endpoint(serial)
                || is_online(serial)
                || candidates
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(serial))
            {
                continue;
            }
            candidates.push(serial.to_string());
        }
    }
    // 当前配置的设备优先：用户等的就是这一台，别把时间花在历史端点上。
    if !current.is_empty() && crate::logic::net::is_wireless_endpoint(current) {
        candidates.retain(|known| !known.eq_ignore_ascii_case(current));
        candidates.insert(0, current.to_string());
    }
    candidates
}

/// 一次自动发现的目标：注册表里的一台设备（无线端点，或只剩 USB 端点的记录）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscoveryTarget {
    /// 记录 id（判断"是不是当前配置的那台设备"）。
    record_id: String,
    /// 这次要更新的端点地址（无线端点，或 USB 序列号）。
    serial: String,
    /// `serial` 本身是不是无线端点。
    wireless: bool,
    /// 这条记录里的 USB 端点（用来保持"USB 在就用 USB"）。
    usb_serial: String,
    mac: String,
    hardware_serial: String,
    model: String,
    /// 这台设备历史上用过的无线 IP（注册表 + 自己 MAC 的 ARP），绝不来自网段扫描。
    known_ips: Vec<String>,
    /// 这台设备历史上用过的无线端口（优先探测）。
    known_ports: Vec<u16>,
}

/// 从注册表整理出自动发现目标。
///
/// 关键点（2.5.7）：只有 USB 端点的记录也要有目标——用户在平板上关掉 USB 调试
/// 之后，注册表里就只剩 USB 端点；旧实现只遍历无线端点，于是永远不会再去发现
/// 这台设备的无线地址，只能手动 devices.locate / devices.add。
fn discovery_targets(
    registry: &registry::Registry,
    arp: &BTreeMap<String, String>,
) -> Vec<DiscoveryTarget> {
    let mut targets: Vec<DiscoveryTarget> = Vec::new();
    for record in &registry.devices {
        let mac = record.macs.first().cloned().unwrap_or_default();
        let usb_serial = record
            .endpoints
            .iter()
            .find(|endpoint| endpoint.transport == "usb")
            .map(|endpoint| endpoint.serial.clone())
            .unwrap_or_default();
        let mut known_ips: Vec<String> = Vec::new();
        let mut known_ports: Vec<u16> = Vec::new();
        for endpoint in &record.endpoints {
            if endpoint.transport != "wifi" {
                continue;
            }
            if !endpoint.host.is_empty() && !known_ips.contains(&endpoint.host) {
                known_ips.push(endpoint.host.clone());
            }
            if endpoint.port > 0
                && endpoint.port != locator::WIRELESS_LEGACY_PORT
                && !known_ports.contains(&endpoint.port)
            {
                known_ports.push(endpoint.port);
            }
        }
        if !mac.is_empty() {
            let ip = locator::find_ip_by_mac(&mac, arp);
            if !ip.is_empty() && !known_ips.contains(&ip) {
                known_ips.push(ip);
            }
        }
        let wireless_endpoints: Vec<&registry::Endpoint> = record
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.transport == "wifi")
            .collect();
        let mut push = |serial: &str, wireless: bool| {
            targets.push(DiscoveryTarget {
                record_id: record.id.clone(),
                serial: serial.to_string(),
                wireless,
                usb_serial: usb_serial.clone(),
                mac: mac.clone(),
                hardware_serial: record.hardware_serial.clone(),
                model: record.model.clone(),
                known_ips: known_ips.clone(),
                known_ports: known_ports.clone(),
            });
        };
        if wireless_endpoints.is_empty() {
            if !usb_serial.is_empty() {
                push(&usb_serial, false);
            }
        } else {
            for endpoint in wireless_endpoints {
                push(&endpoint.serial, true);
            }
        }
    }
    targets
}

/// 给一个发现目标做定位：无线端点按旧地址找，USB 端点没有地址时按硬件序列号找。
fn locate_discovery_target(
    target: &DiscoveryTarget,
    services: &[MdnsService],
    arp: &BTreeMap<String, String>,
    timeout: f64,
    tcp: &dyn Fn(&str, u16, f64) -> bool,
) -> locator::Located {
    let lookup = || services.to_vec();
    let arp_lookup = || arp.clone();
    if target.wireless {
        return locator::locate_with(
            &target.serial,
            &target.mac,
            &target.hardware_serial,
            None,
            Some(&lookup),
            Some(&arp_lookup),
            timeout,
            tcp,
        );
    }
    if target.known_ips.is_empty() {
        return locator::locate_by_hardware(&target.hardware_serial, Some(&lookup), timeout, tcp);
    }
    // 只有 USB 端点、但有历史无线地址：拿旧地址当锚点，同 IP 换端口 / 同 MAC 换 IP 都能命中。
    let anchor = locator::format_address(
        &target.known_ips[0],
        target
            .known_ports
            .first()
            .copied()
            .unwrap_or(locator::WIRELESS_LEGACY_PORT),
    );
    locator::locate_with(
        &anchor,
        &target.mac,
        &target.hardware_serial,
        None,
        Some(&lookup),
        Some(&arp_lookup),
        timeout,
        tcp,
    )
}

/// adb 当前在线的端点（state=device）。
fn adb_live_serials(adb: &Arc<dyn AdbApi>) -> Vec<String> {
    adb.devices()
        .map(|entries| {
            entries
                .into_iter()
                .filter(|entry| entry.online())
                .map(|entry| entry.serial.trim().to_string())
                .filter(|serial| !serial.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 自动重定位落空到第几轮时值得再做一次端口扫描（每轮 10 秒 ≈ 一分钟一次）。
const AUTO_RELOCATE_SCAN_EVERY: u32 = 6;

/// 落空计数决定这一轮要不要做端口扫描兜底：第一次（USB 刚掉线）必扫，
/// 之后按 [AUTO_RELOCATE_SCAN_EVERY] 节流，避免平板关机后每 10 秒扫一遍。
fn allow_wireless_scan(misses: u32) -> bool {
    misses == 0 || misses % AUTO_RELOCATE_SCAN_EVERY == 0
}

/// 本轮自动重定位是否该执行。
///
/// 无线端点沿用"打开软件自动连接上次的设备"开关；USB 端点不看这个开关——
/// 用户在平板上关掉 USB 调试之后只能靠自动发现无线端点接回去，否则就必须手动
/// devices.locate / devices.add（2.5.7 修的回归）。USB 还在线时当然继续用 USB。
fn should_auto_relocate(serial: &str, auto_connect: bool, usb_online: bool) -> bool {
    let serial = serial.trim();
    if serial.is_empty() {
        return false;
    }
    if crate::logic::net::is_wireless_endpoint(serial) {
        return auto_connect;
    }
    !usb_online
}

/// 在 `located` 表里找某条记录对应的结论（端点 serial/别名）。
fn located_for(
    located: &BTreeMap<String, Value>,
    record: &registry::DeviceRecord,
) -> Option<Value> {
    for endpoint in &record.endpoints {
        if let Some(found) = located.get(&endpoint.serial) {
            return Some(found.clone());
        }
        for alias in &endpoint.aliases {
            if let Some(found) = located.get(alias) {
                return Some(found.clone());
            }
        }
    }
    None
}

/// simulate 下的固定 adb 输出（与 Python `_simulated_adb_output` 逐字一致）。
pub fn simulated_adb_output(args: &[&str]) -> String {
    let joined = args.join(" ");
    if args.first().copied() == Some("devices") {
        return "List of devices attached\nSIMULATEDPAD\tdevice usb:1-1 product:sim model:PadLend_Demo\n"
            .to_string();
    }
    if args == ["shell", "dumpsys", "input"] {
        return "Cursor Input Mapper:\n  XScale: 1.000\n".to_string();
    }
    if joined.contains("pointer_speed") {
        return "-3\n".to_string();
    }
    if args == ["shell", "id"] {
        return "uid=2000(shell) gid=2000(shell) groups=1003,uhid,1000\n".to_string();
    }
    if joined.contains("uhid") {
        return "OPEN_OK\n".to_string();
    }
    if joined.contains("adb_enabled") {
        return "1\n".to_string();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine(name: &str) -> (Arc<Engine>, Arc<Mutex<Vec<(String, Value)>>>) {
        let mut dir = std::env::temp_dir();
        dir.push(format!("padlend-engine-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let config_path = dir.join("config.yaml");
        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let engine = Engine::open(EngineOptions {
            simulate: true,
            no_hooks: true,
            config_path: Some(config_path),
            emit: Some(Arc::new(move |event: &str, data: Value| {
                if let Ok(mut guard) = sink.lock() {
                    guard.push((event.to_string(), data));
                }
            })),
            start_router: Some(false),
        })
        .expect("测试引擎应能构造");
        (engine, events)
    }

    #[test]
    fn input_hooks_and_hotkeys_stay_off_in_simulate_mode() {
        // simulate / --no-hooks 下不能真去挂 LL 钩子或注册全局热键（测试进程也要安全）；
        // 真实服务模式由 install_input_hooks / install_hotkeys 安装，失败只记日志。
        let (engine, _events) = test_engine("hooks");
        engine.install_input_hooks();
        engine.install_hotkeys();
        assert!(lock(&engine.keyboard).is_none(), "simulate 下不应安装键盘钩子");
        assert!(lock(&engine.hotkeys).is_none(), "simulate 下不应注册热键");
        engine.shutdown();
        assert!(lock(&engine.keyboard).is_none(), "shutdown 应可重复调用");
    }

    #[test]
    fn auto_relocate_is_a_noop_in_simulate_mode() {
        // simulate 下不碰 adb、也不该产生重定位状态（后台线程每 500ms 会调一次）。
        let (engine, _events) = test_engine("relocate");
        engine.maybe_auto_relocate();
        assert!(engine.located_snapshot().is_empty());
        assert!(lock(&engine.relocate_at).is_none());
        engine.shutdown();
    }

    #[test]
    fn located_refresh_keeps_online_rows() {
        // A3：查找设备 / 自动重定位只更新位置，不能把在线列表覆盖成只剩历史离线记录。
        let (engine, events) = test_engine("locate-refresh");
        engine.publish_devices(&[DeviceEntry::new("10.0.0.5:5555", "device")], "");
        events.lock().unwrap().clear();
        engine.set_located(
            "10.0.0.5:5555",
            json!({ "status": "ok", "detail": "局域网 192.168.1.9:5555" }),
        );
        let rows = engine.refresh_located_rows(&[]);
        assert_eq!(rows.len(), 1, "位置刷新不能丢行：{rows:?}");
        assert_eq!(rows[0]["state"], "device", "在线状态不能被改写成 offline：{rows:?}");
        assert_eq!(rows[0]["located"], "ok");
        assert_eq!(rows[0]["locatedDetail"], "局域网 192.168.1.9:5555");
        assert_eq!(engine.devices_snapshot().len(), 1, "快照必须同步");
        let emitted: Vec<String> = events
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        assert_eq!(emitted, vec!["devices"], "只广播一次设备列表");
        engine.shutdown();
    }

    #[test]
    fn located_refresh_renames_wireless_endpoint() {
        let (engine, _events) = test_engine("locate-rename");
        engine.publish_devices(&[DeviceEntry::new("10.0.0.5:5555", "device")], "");
        let rows = engine.refresh_located_rows(&[(
            "10.0.0.5:5555".to_string(),
            "10.0.0.9:40000".to_string(),
        )]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["serial"], "10.0.0.9:40000", "无线端点改名要同步：{rows:?}");
        assert_eq!(rows[0]["state"], "device");
        engine.shutdown();
    }

    #[test]
    fn located_refresh_before_first_scan_does_not_broadcast_empty_list() {
        let (engine, events) = test_engine("locate-empty");
        events.lock().unwrap().clear();
        let rows = engine.refresh_located_rows(&[]);
        assert!(rows.is_empty());
        assert!(
            events.lock().unwrap().is_empty(),
            "还没有设备时不能广播空列表去清空前端"
        );
        assert!(engine.devices_snapshot().is_empty());
        engine.shutdown();
    }

    #[test]
    fn snapshot_has_the_contract_keys() {
        let (engine, _events) = test_engine("snapshot");
        let value = engine.snapshot();
        let object = value.as_object().expect("快照应是对象");
        let mut keys: Vec<&String> = object.keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "config",
                "configIssues",
                "configPath",
                "connected",
                "desktop",
                "devices",
                "facts",
                "firstRun",
                "logs",
                "metrics",
                "placement",
                "simulated",
                "state",
                "theme",
                "version",
            ]
        );
        assert_eq!(value["state"], "idle");
        assert_eq!(value["connected"], false);
        assert_eq!(value["facts"], Value::Null);
        assert!(value["logs"].as_array().map(|logs| !logs.is_empty()).unwrap_or(false));
        assert!(value["desktop"]["monitors"].is_array());
        assert!(value["desktop"]["boundingBox"].is_object());
        assert!(value["devices"].is_array());
    }

    #[test]
    fn log_ring_buffer_caps_at_capacity_and_limits_reads() {
        let (engine, _events) = test_engine("logs");
        for index in 0..(LOG_CAPACITY + 50) {
            engine.emit_log("TEST", format!("日志 {index}"));
        }
        assert_eq!(engine.log_count(), LOG_CAPACITY);
        let recent = engine.logs_recent(20);
        assert_eq!(recent.len(), 20);
        assert!(recent[19]["timestamp"].is_string());
        assert_eq!(recent[19]["event"], "TEST");
        // limit 夹取：0 → 1 条，超大 → 全量上限。
        assert_eq!(engine.logs_recent(0).len(), 1);
        assert_eq!(engine.logs_recent(10_000).len(), LOG_CAPACITY);
        // snapshot 只带最后 200 条。
        assert_eq!(engine.snapshot_logs().len(), SNAPSHOT_LOGS);
    }

    #[test]
    fn simulated_adb_output_parses_like_adb() {
        assert!(simulated_adb_output(&["devices"]).contains("SIMULATEDPAD"));
        assert_eq!(
            simulated_adb_output(&["shell", "dumpsys", "input"]),
            "Cursor Input Mapper:\n  XScale: 1.000\n"
        );
        assert_eq!(simulated_adb_output(&["shell", "id"]).contains("uhid"), true);
        assert_eq!(
            simulated_adb_output(&["shell", "exec 3<>/dev/uhid && echo OPEN_OK"]),
            "OPEN_OK\n"
        );
        assert_eq!(simulated_adb_output(&["noop"]), "");
    }

    #[test]
    fn run_adb_uses_simulated_output_without_touching_adb() {
        let (engine, _events) = test_engine("run-adb");
        let (code, stdout, stderr) = engine.run_adb(&["devices", "-l"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("SIMULATEDPAD"));
        assert!(stderr.is_empty());
        assert!(engine.system_adb().is_none(), "simulate 不得创建真 adb");
    }

    #[test]
    fn engine_reports_desktop_enumeration_smoke() {
        let adapter = match DesktopAdapter::with_win32() {
            Ok(adapter) => adapter,
            Err(err) => {
                println!("桌面枚举不可用：{err}");
                return;
            }
        };
        let monitors = adapter.monitors();
        println!("显示器数量：{}", monitors.len());
        let segments = adapter.exterior_segments();
        println!("边段数量：{}", segments.len());
        // 有显示器时边段必为 4 的整数倍（每台 4 条边）。
        if !monitors.is_empty() {
            assert_eq!(segments.len() % 4, 0);
        }
    }

    #[test]
    fn remember_device_updates_config_serial_and_registry() {
        let (engine, _events) = test_engine("remember");
        let facts = DeviceFacts {
            serial: "sim:5555".to_string(),
            model: "Simulated_Tablet".to_string(),
            width: 1707,
            height: 1067,
            orientation: 0,
            xscale: 2.0,
            pointer_speed: -3,
            hardware_serial: "HW-SIM".to_string(),
        };
        engine.remember_device("sim:5555", "", Some(&facts));
        assert_eq!(engine.config_clone().device.serial, "sim:5555");
        let registry = engine.registry_snapshot();
        let record = registry.find_by_hardware("HW-SIM").expect("应记录设备");
        assert_eq!(record.model, "Simulated_Tablet");
        assert!(record.endpoints.iter().any(|endpoint| endpoint.serial == "sim:5555"));
    }

    #[test]
    fn layout_identity_prefers_hardware_serial() {
        let (engine, _events) = test_engine("identity");
        let mut facts = DeviceFacts {
            serial: "sim:5555".to_string(),
            model: "Sim".to_string(),
            width: 1707,
            height: 1067,
            orientation: 0,
            xscale: 2.0,
            pointer_speed: -3,
            hardware_serial: "HW1".to_string(),
        };
        assert_eq!(engine.layout_identity(Some(&facts)), "HW1");
        assert_eq!(engine.orientation_bucket(Some(&facts)), "landscape");
        facts.hardware_serial = String::new();
        assert_eq!(engine.layout_identity(Some(&facts)), "sim:5555");
        facts.width = 1067;
        facts.height = 1707;
        assert_eq!(engine.orientation_bucket(Some(&facts)), "portrait");
    }

    #[test]
    fn move_layout_identity_relocates_profiles() {
        let (engine, _events) = test_engine("move-layout");
        engine.with_config(|config| {
            config.layouts.set(
                "sim:5555",
                "landscape",
                PlacementCfg {
                    edge: "left".to_string(),
                    span_end: 900,
                    ..PlacementCfg::default()
                },
            );
        });
        assert!(engine.move_layout_identity("sim:5555", "HW1"));
        let config = engine.config_clone();
        assert!(config.layouts.get("HW1", "landscape").is_some());
        assert!(config.layouts.get("sim:5555", "landscape").is_none());
        // 第二次迁移同一身份已无 profile → false。
        assert!(!engine.move_layout_identity("sim:5555", "HW1"));
    }

    // ---- 粘性按键位图：丢一次「抬起」就会永久卡死（出口失效 + 平板点不动）----

    /// Raw Input 的按键 flag（`RI_MOUSE_BUTTON_n_DOWN/UP`）。
    const RI_LEFT_DOWN: u16 = 0x0001;
    const RI_LEFT_UP: u16 = 0x0002;
    const RI_RIGHT_DOWN: u16 = 0x0004;

    #[test]
    fn sticky_buttons_follow_down_and_up() {
        let buttons = StickyButtons::new();
        assert_eq!(buttons.value(), 0);
        assert!(buttons.apply(RI_LEFT_DOWN, 7), "按下算变化");
        assert_eq!(buttons.value(), i32::from(C::MOUSE_BTN_LEFT));
        assert!(buttons.apply(RI_LEFT_UP, 7), "抬起算变化");
        assert_eq!(buttons.value(), 0);
        // 纯位移报文（没有按键 flag）不该动位图，也不该报「变了」。
        assert!(!buttons.apply(0, 7));
        assert_eq!(buttons.value(), 0);
        // 同向重复的 DOWN（有的鼠标/虚拟鼠标会重发）不算变化。
        buttons.apply(RI_LEFT_DOWN, 7);
        assert!(!buttons.apply(RI_LEFT_DOWN, 7));
    }

    #[test]
    fn sticky_buttons_stay_stuck_without_the_up_packet() {
        // 现场复现：锁屏 / 休眠 / 虚拟鼠标只发 DOWN 不发 UP，位图就停在按下。
        let buttons = StickyButtons::new();
        buttons.apply(RI_LEFT_DOWN, 1);
        assert_eq!(buttons.value(), i32::from(C::MOUSE_BTN_LEFT));
        // 之后再多纯位移也不会自己清零——这正是「进得去、回不来、平板点不动」的成因。
        for _ in 0..3 {
            buttons.apply(0, 1);
        }
        assert_eq!(buttons.value(), i32::from(C::MOUSE_BTN_LEFT));
    }

    #[test]
    fn heal_clears_only_physically_released_buttons() {
        let buttons = StickyButtons::new();
        buttons.apply(RI_LEFT_DOWN | RI_RIGHT_DOWN, 1);
        assert_eq!(
            buttons.value(),
            i32::from(C::MOUSE_BTN_LEFT | C::MOUSE_BTN_RIGHT)
        );
        // 物理上只剩右键按住 → 卡住的左键清掉，右键保留。
        assert_eq!(
            buttons.heal_with(i32::from(C::MOUSE_BTN_RIGHT)),
            i32::from(C::MOUSE_BTN_RIGHT)
        );
        assert_eq!(buttons.value(), i32::from(C::MOUSE_BTN_RIGHT));
        // 物理上一个都没按住 → 全部清掉，出口判定与平板点击立刻恢复。
        assert_eq!(buttons.heal_with(0), 0);
        assert_eq!(buttons.value(), 0);
    }

    #[test]
    fn heal_keeps_a_real_hold_and_never_invents_presses() {
        let buttons = StickyButtons::new();
        buttons.apply(RI_LEFT_DOWN, 1);
        // 物理上真按着 → 原样保留。
        assert_eq!(
            buttons.heal_with(i32::from(C::MOUSE_BTN_LEFT)),
            i32::from(C::MOUSE_BTN_LEFT)
        );
        buttons.apply(RI_LEFT_UP, 1);
        assert_eq!(buttons.value(), 0);
        // 物理上多出别的键（Raw Input 还没送到）→ 不能凭空造出按下。
        assert_eq!(buttons.heal_with(i32::from(C::MOUSE_BTN_RIGHT)), 0);
        assert_eq!(buttons.value(), 0);
    }

    #[test]
    fn packet_that_carries_a_button_change_is_trusted() {
        // 刚按下的那一包直接信它：这一刻去问系统，可能读到「还没把这一下算进去」的旧状态，
        // 真按下的键就被剪掉了——现场「点一下没反应」的一种成因。
        let buttons = StickyButtons::new();
        buttons.apply(RI_LEFT_DOWN, 1);
        assert_eq!(
            buttons.current_with_physical(true, || 0),
            i32::from(C::MOUSE_BTN_LEFT)
        );
        assert_eq!(buttons.value(), i32::from(C::MOUSE_BTN_LEFT));
    }

    #[test]
    fn plain_movement_packet_heals_a_lost_up() {
        // 报文路径兜底：下一条纯位移报文发现物理上已经松手 → 立刻清位。
        let buttons = StickyButtons::new();
        buttons.apply(RI_LEFT_DOWN, 1);
        assert_eq!(buttons.current_with_physical(false, || 0), 0);
        assert_eq!(buttons.value(), 0);
    }

    #[test]
    fn watchdog_heal_ignores_the_packet_throttle() {
        // 报文路径有 200ms 节流：窗口内不自愈；看门狗走的 heal_with 不受节流限制。
        let buttons = StickyButtons::new();
        buttons.apply(RI_LEFT_DOWN, 1);
        // 第一次：窗口开着，物理上「仍按着」→ 保留，并推开窗口。
        assert_eq!(
            buttons.current_with_physical(false, || i32::from(C::MOUSE_BTN_LEFT)),
            i32::from(C::MOUSE_BTN_LEFT)
        );
        // 窗口内即便物理上已松手也不会清——这就是看门狗存在的理由。
        assert_eq!(
            buttons.current_with_physical(false, || 0),
            i32::from(C::MOUSE_BTN_LEFT)
        );
        // 看门狗不等窗口：立刻清掉。
        assert_eq!(buttons.heal_with(0), 0);
        assert_eq!(buttons.value(), 0);
    }

    // ---- USB 拔掉后按硬件序列号补上无线端点（回归：USB 连过一次就再也不发现） ----

    fn discovery_registry(name: &str) -> registry::Registry {
        let mut path = std::env::temp_dir();
        path.push(format!("padlend-discovery-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&path);
        registry::Registry::new(path.join("devices.json"))
    }

    #[test]
    fn auto_relocate_runs_when_the_usb_endpoint_goes_away() {
        // USB 还在 → 保持 USB 优先，不去找无线。
        assert!(!should_auto_relocate("9YSGY21726000032", false, true));
        // USB 拔掉 → 即使 auto_connect=false 也要补无线端点（回归点）。
        assert!(should_auto_relocate("9YSGY21726000032", false, false));
        // 无线端点沿用启动语义：auto_connect=false 时不主动挪。
        assert!(!should_auto_relocate("192.168.66.73:44835", false, false));
        assert!(should_auto_relocate("192.168.66.73:44835", true, false));
        assert!(!should_auto_relocate("", true, false));
    }

    #[test]
    fn port_scan_is_throttled_to_the_first_and_every_sixth_miss() {
        // USB 刚掉线（misses=0）立刻扫；之后每 6 次（≈1 分钟）补扫一次。
        assert!(allow_wireless_scan(0));
        for misses in 1..6 {
            assert!(!allow_wireless_scan(misses), "misses={misses} 不该扫");
        }
        assert!(allow_wireless_scan(6));
        assert!(!allow_wireless_scan(7));
        assert!(allow_wireless_scan(12));
    }

    #[test]
    fn usb_only_record_still_gets_a_discovery_target() {
        let mut registry = discovery_registry("usb-only");
        registry.upsert(
            "9YSGY21726000032",
            "9YSGY21726000032",
            "LIO-AN00",
            "",
            "",
            "connect",
        );
        let targets = discovery_targets(&registry, &BTreeMap::new());
        assert_eq!(targets.len(), 1, "USB 记录必须也能成为发现目标");
        assert_eq!(targets[0].serial, "9YSGY21726000032");
        assert_eq!(targets[0].usb_serial, "9YSGY21726000032");
        assert_eq!(targets[0].hardware_serial, "9YSGY21726000032");
        assert!(!targets[0].wireless);
        assert!(targets[0].known_ips.is_empty());
    }

    #[test]
    fn usb_record_uses_arp_ip_as_the_scan_anchor() {
        let mut registry = discovery_registry("arp");
        registry.upsert(
            "9YSGY21726000032",
            "9YSGY21726000032",
            "LIO-AN00",
            "88:a4:79:1a:2b:3c",
            "",
            "connect",
        );
        let mut arp = BTreeMap::new();
        arp.insert("88:a4:79:1a:2b:3c".to_string(), "192.168.66.73".to_string());
        let targets = discovery_targets(&registry, &arp);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].known_ips, vec!["192.168.66.73".to_string()]);
        // 没有无线端口历史 → 端口扫描从 5555 开始，但仍会兜底扫区间。
        assert!(targets[0].known_ports.is_empty());
    }

    #[test]
    fn mixed_record_discovers_wireless_but_skips_the_usb_endpoint() {
        let mut registry = discovery_registry("mixed");
        registry.upsert(
            "AM4NBB5C23001691",
            "AM4NBB5C23001691",
            "CGA-W00",
            "88:a4:79:1a:2b:3c",
            "",
            "connect",
        );
        registry.upsert(
            "192.168.66.73:44835",
            "AM4NBB5C23001691",
            "CGA-W00",
            "",
            "",
            "connect",
        );
        let targets = discovery_targets(&registry, &BTreeMap::new());
        assert_eq!(targets.len(), 1, "只该按无线端点生成目标");
        assert!(targets[0].wireless);
        assert_eq!(targets[0].serial, "192.168.66.73:44835");
        assert_eq!(targets[0].hardware_serial, "AM4NBB5C23001691");
        assert!(targets[0].known_ips.contains(&"192.168.66.73".to_string()));
        assert!(targets[0].known_ports.contains(&44835));
        assert!(!targets[0].known_ports.contains(&5555));
        assert_eq!(targets[0].mac, "88:a4:79:1a:2b:3c");
    }

    #[test]
    fn usb_record_matches_the_wireless_service_by_hardware_serial() {
        let mut registry = discovery_registry("mdns");
        registry.upsert(
            "9YSGY21726000032",
            "9YSGY21726000032",
            "LIO-AN00",
            "",
            "",
            "connect",
        );
        let targets = discovery_targets(&registry, &BTreeMap::new());
        let service = MdnsService {
            ip: "192.168.66.73".to_string(),
            port: 44835,
            name: "adb-9YSGY21726000032-xn14x2._adb-tls-connect._tcp".to_string(),
            target: "CGA-W00.local".to_string(),
            serial: "9YSGY21726000032".to_string(),
            model: "LIO-AN00".to_string(),
        };
        let located = locate_discovery_target(
            &targets[0],
            std::slice::from_ref(&service),
            &BTreeMap::new(),
            0.2,
            &|_, _, _| true,
        );
        assert_eq!(located.address, "192.168.66.73:44835");
        assert!(located.reachable(), "按序列号命中要当成已找到");
        // 序列号对不上的广播不能乱连。
        let stranger = MdnsService {
            serial: "OTHER-SERIAL".to_string(),
            name: "adb-OTHER-SERIAL-xn14x2._adb-tls-connect._tcp".to_string(),
            ..service
        };
        let blank = locate_discovery_target(
            &targets[0],
            &[stranger],
            &BTreeMap::new(),
            0.2,
            &|_, _, _| true,
        );
        assert!(blank.address.is_empty());
    }

    #[test]
    fn refresh_reconnect_candidates_prefer_current_and_skip_online() {
        // 刷新按钮的等待时间 = 候选数 × 超时：当前设备必须排第一，
        // 已经在 adb devices 里的端点、USB 序列号都不该再去 connect。
        let records = vec![
            registry::DeviceRecord {
                endpoints: vec![
                    registry::Endpoint::new("10.0.0.2:37000", "scan", ""),
                    registry::Endpoint::new("USB123", "scan", ""),
                ],
                ..Default::default()
            },
            registry::DeviceRecord {
                endpoints: vec![
                    registry::Endpoint::new("10.0.0.9:40000", "scan", ""),
                    registry::Endpoint::new("10.0.0.9:40001", "scan", ""),
                ],
                ..Default::default()
            },
        ];
        let entries = vec![DeviceEntry::new("10.0.0.9:40000", "device")];
        let candidates =
            refresh_reconnect_candidates(&records, "10.0.0.9:40001", &entries);
        assert_eq!(
            candidates,
            vec!["10.0.0.9:40001".to_string(), "10.0.0.2:37000".to_string()]
        );
        // 没有当前配置且列表为空时保持注册表顺序。
        let candidates = refresh_reconnect_candidates(&records, "", &[]);
        assert_eq!(
            candidates,
            vec![
                "10.0.0.2:37000".to_string(),
                "10.0.0.9:40000".to_string(),
                "10.0.0.9:40001".to_string()
            ]
        );
        // 目标（或自动模式下任意设备）已在线时，刷新不该再等 connect 超时。
        assert!(refresh_reconnect_candidates(&records, "10.0.0.9:40000", &entries).is_empty());
        assert!(refresh_reconnect_candidates(&records, "", &entries).is_empty());
    }
}
