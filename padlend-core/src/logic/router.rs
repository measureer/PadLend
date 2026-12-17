//! Router：跨越状态机、发送队列与 supervisor（对应 Python 的 core/router.py）。
//!
//! 这是 B2 迁移 M3 阶段的核心模块：把 Python 版 Router（2206 行）逐条移植为 Rust，
//! 行为 1:1——状态迁移原因字符串（golden trace 会逐条比对）、溢出测量、角落裁决、
//! 入口 warp burst、心跳、按键防粘、pointer_speed 轮询、supervisor tick、健康检查与
//! 重连、旋转与桌面拓扑变化、剪贴板注入。
//!
//! # 线程与锁（DESIGN 10）
//!
//! - Router 自身是 Sync：全部可变状态放在 Mutex<Inner>，公开方法一律借 &self。
//!   Python 用 RLock 允许同线程重入，Rust 的 Mutex 不可重入，所以 Python 的每个
//!   _xxx_locked 都变成 fn xxx(&self, inner: &mut Inner, ...)，由最外层方法一次性取锁。
//! - 四个公开回调（state / metrics / orientation / clipboard）在锁外统一派发
//!   （RouterEvent 缓冲），既避免"锁内回调 → 回调再进 Router"的死锁，也让 GUI 可以
//!   安全地在 on_state_changed 里调用 Router::set_placement。
//! - 发送队列是独立的 Mutex<VecDeque<SendMsg>>（对应 Python 的 _send_lock）。锁序固定
//!   为 Inner → Queue，任何路径都不反向加锁。
//! - 两个后台线程（padlend-sender / padlend-supervisor）只按节奏调用
//!   Router::sender_frame 与 Router::tick_supervisor；测试直接调用这两个方法即可，
//!   既不需要线程，也不需要真实时间（时钟由 Clock 注入）。
//!
//! # 性能（PITFALLS 2.5）
//!
//! 鼠标热路径（on_raw → handle_captured → queue_mouse）只改状态、只入队，不碰 socket；
//! 真正的写操作全部在 sender 线程的 Router::sender_frame 里、持锁之外完成。与 Python
//! 一致的两处例外仍然保留：enter_captured 的 mask.show()，以及 begin_return / fault 的
//! "补发全松"（send_keyboard_zero / send_mouse_release）发生在锁内，因为它们的顺序语义
//! 必须与状态迁移严格一致。
//!
//! # 与 Python 的已知差异
//!
//! 1. Config 在 Rust 侧是不可变借用：connect_device 无法再改写 cfg.device.serial。
//!    目标序列号记录在 Router::requested_serial，真正切换设备由 main 层交给会话实现。
//! 2. 回调在锁外派发（Python 在锁内调用，靠 RLock 重入）。transitions 的顺序不变。
//! 3. Python 的 _normalize_report（bytes / tuple / 对象三种形态）收敛成
//!    KeymapPort::on_key 的 Option<(u8, Vec<u8>)> 契约。
//! 4. 会话回调（facts / clipboard）无法在构造函数里注册（拿不到 &Arc<Self>），改为
//!    Router::register_session_callbacks，并由 Router::start 幂等补调。
//! 5. 日志：crate 没有 log 依赖，沿用现有模块的 eprintln!("[router] ...") 风格；debug 级
//!    日志用环境变量 PADLEND_ROUTER_DEBUG 门控，避免 1000Hz 热路径上做格式化。
//! 6. timeBeginPeriod(1)（crate 未启用 Win32_Media feature）改为从 winmm.dll 动态解析，
//!    失败即降级为 no-op。

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::config::Config;
use crate::constants as C;
use crate::win::hotkeys::HotkeyAction;
use crate::logic::events::{KeyEvent, RawDelta};
use crate::logic::geometry::{
    exit_offset_px, segment_contacts_tablet, tablet_entry_point, tablet_exit_point,
    tablet_footprint, Edge, EdgeSegment, MonitorInfo, Placement, Rect, TabletRect, SCALE_DEFAULT,
};
use crate::logic::metrics::{Metrics, NullProcessUsage, Snapshot};
use crate::logic::state::{can_transition, State};
use crate::tablet::keymap::{is_forwardable, Keymap, VK_NAME_TO_CODE};

// 三处"连续失败"阈值目前共用 constants::CONSECUTIVE_WRITE_FAILURES 的数值，
// 但语义各自独立。constants.rs 不在本批次改动范围，故在这里具名区分，
// 避免再把写失败 / 健康检查 / adb 复查混成一个概念（数值不变）。
/// 写报文连续失败多少次判定链路已死。
const WRITE_FAILURE_LIMIT: u32 = C::CONSECUTIVE_WRITE_FAILURES;
/// 健康检查连续失败多少次判定设备掉线。
const HEALTH_FAILURE_LIMIT: u32 = C::CONSECUTIVE_WRITE_FAILURES;
/// adb 链路复查连续失败多少次判定 socket 已断。
const ADB_LINK_FAILURE_LIMIT: u32 = C::CONSECUTIVE_WRITE_FAILURES;

// ---------------------------------------------------------------------------
// 错误码与异常（core/errors.py）
// ---------------------------------------------------------------------------

/// 冻结错误码（core/errors.py，DESIGN 8.4）。
///
/// 码值是契约：日志、诊断包、fault:<码> 状态迁移原因都用它。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// E100：找不到 adb。
    AdbNotFound,
    /// E101：平板离线。
    DeviceOffline,
    /// E102：/dev/uhid 不可写。
    UhidUnavailable,
    /// E103：平板端服务启动失败。
    ServerStartFailed,
    /// E104：adb forward 失败。
    ForwardFailed,
    /// E105：握手失败。
    HandshakeFailed,
    /// E106：数据通道断开。
    SocketBroken,
    /// E200：键盘钩子失败。
    HookFailed,
    /// E201：Raw Input 注册失败。
    RawInputFailed,
    /// E202：ClipCursor 泄漏。
    ClipCursorLeak,
    /// E300：配置非法。
    ConfigInvalid,
    /// E301：摆位失效。
    PlacementInvalid,
    /// E900：未预期的错误。
    Unexpected,
}

impl ErrorCode {
    /// 冻结的对外码值（E101 这类）。
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::AdbNotFound => "E100",
            ErrorCode::DeviceOffline => "E101",
            ErrorCode::UhidUnavailable => "E102",
            ErrorCode::ServerStartFailed => "E103",
            ErrorCode::ForwardFailed => "E104",
            ErrorCode::HandshakeFailed => "E105",
            ErrorCode::SocketBroken => "E106",
            ErrorCode::HookFailed => "E200",
            ErrorCode::RawInputFailed => "E201",
            ErrorCode::ClipCursorLeak => "E202",
            ErrorCode::ConfigInvalid => "E300",
            ErrorCode::PlacementInvalid => "E301",
            ErrorCode::Unexpected => "E900",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Router 会话层错误（对应 Python PadLendError(code, detail)）。
///
/// 状态机只需要"码 + 描述"：码用于 fault:<码> 迁移原因与重连分支，描述用于日志与
/// state.fault 事件。
#[derive(Debug, Clone, Error)]
pub enum RouterError {
    /// 业务错误：带冻结码。
    #[error("{code}: {detail}")]
    Coded {
        /// 冻结错误码。
        code: ErrorCode,
        /// 人类可读的补充说明。
        detail: String,
    },
}

impl RouterError {
    /// 用码与描述构造。
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        RouterError::Coded {
            code,
            detail: detail.into(),
        }
    }

    /// 设备离线（E101）。
    pub fn device_offline(detail: impl Into<String>) -> Self {
        Self::new(ErrorCode::DeviceOffline, detail)
    }

    /// 摆位失效（E301）。
    pub fn placement_invalid(detail: impl Into<String>) -> Self {
        Self::new(ErrorCode::PlacementInvalid, detail)
    }

    /// 握手失败（E105）。
    pub fn handshake_failed(detail: impl Into<String>) -> Self {
        Self::new(ErrorCode::HandshakeFailed, detail)
    }

    /// 未预期的错误（E900）。
    pub fn unexpected(detail: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unexpected, detail)
    }

    /// 冻结错误码。
    pub fn code(&self) -> ErrorCode {
        match self {
            RouterError::Coded { code, .. } => *code,
        }
    }

    /// 补充说明（可能为空串）。
    pub fn detail(&self) -> &str {
        match self {
            RouterError::Coded { detail, .. } => detail.as_str(),
        }
    }
}

// ---------------------------------------------------------------------------
// 设备事实 / 健康快照（tablet/session.py，DESIGN 8.2 冻结字段）
// ---------------------------------------------------------------------------

/// start() 返回的设备事实（字段与 Python DeviceFacts 一一对应）。
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceFacts {
    /// adb 序列号。
    pub serial: String,
    /// 机型名。
    pub model: String,
    /// 逻辑宽（像素）。
    pub width: i32,
    /// 逻辑高（像素）。
    pub height: i32,
    /// 屏幕方向 0..3（Surface.ROTATION_*）。
    pub orientation: i32,
    /// 平板指针的 XScale。
    pub xscale: f64,
    /// 系统指针速度档位（0 = 归零，1 计数 = XScale 像素）。
    pub pointer_speed: i32,
    /// ro.serialno；读不到时为空串。
    pub hardware_serial: String,
}

impl DeviceFacts {
    /// 忽略 hardware_serial 的便捷构造。
    pub fn new(
        serial: impl Into<String>,
        model: impl Into<String>,
        width: i32,
        height: i32,
        orientation: i32,
        xscale: f64,
        pointer_speed: i32,
    ) -> Self {
        Self {
            serial: serial.into(),
            model: model.into(),
            width,
            height,
            orientation,
            xscale,
            pointer_speed,
            hardware_serial: String::new(),
        }
    }

    /// 等价于 Python 的 float(getattr(facts, "xscale", 1.0) or 1.0)。
    ///
    /// 只把 0.0（以及非有限值）换成 1.0；负值原样保留，由 CursorEstimator::new 决定是否
    /// 退化为 1.0（与 Python 相同）。
    pub fn xscale_or_one(&self) -> f64 {
        if self.xscale == 0.0 || !self.xscale.is_finite() {
            1.0
        } else {
            self.xscale
        }
    }
}

/// 会话健康快照（对应 Python HealthReport）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HealthReport {
    /// 服务端进程存活。
    pub alive: bool,
    /// 控制通道可写。
    pub socket_ok: bool,
    /// UHID 设备已创建。
    pub uhid_created: bool,
    /// scrcpy-server 进程存活。
    pub server_alive: bool,
    /// 连续失败次数（会话侧统计）。
    pub consecutive_failures: i32,
    /// 最近一次错误描述。
    pub last_error: String,
    /// 已运行秒数。
    pub uptime_s: f64,
    /// 已发送报文数。
    pub sent: i64,
}

impl HealthReport {
    /// 健康 = 服务端存活且控制通道可写（对应 Python 的 alive and socket_ok）。
    pub fn is_healthy(&self) -> bool {
        self.alive && self.socket_ok
    }
}

// ---------------------------------------------------------------------------
// 时钟与外部端口（trait 化，便于测试注入）
// ---------------------------------------------------------------------------

/// 单调时钟（对应 Python 注入的 clock()，默认 time.perf_counter）。
pub trait Clock: Send + Sync + fmt::Debug {
    /// 当前时刻（秒，单调递增，不要求从 0 开始）。
    fn now(&self) -> f64;
}

/// 默认时钟：进程内单调计时。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> f64 {
        use std::sync::OnceLock;
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
}

/// 桌面绝对光标查询的三态结果。
///
/// Python 用 callable(getattr(desktop, "cursor_pos", None)) 区分三种情况：有 getter 且拿到
/// 坐标 / 有 getter 但返回 None / 根本没有 getter（退回累加 Raw Input 相对位移）。Rust 的
/// trait 方法一定存在，因此用本枚举表达后两种。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorQuery {
    /// 绝对坐标（屏幕物理像素）。
    Position(i32, i32),
    /// 有查询能力但本次读不到（保持上次位置，不累加相对位移）。
    Unavailable,
    /// 桌面层没有绝对光标源（退回累加 Raw Input 相对位移）。
    /// `DesktopPort::cursor_pos` 的默认实现就返回它，不是死代码。
    Unsupported,
}

/// 会话端口（tablet/session.py 的实际调用面）。
///
/// 约定：
/// - 返回 Option<...> 的方法是可扩展点，None 表示"会话没有这个方法"（对应 Python 的
///   callable(getattr(...)) 检查）；
/// - 返回 Result<...> 表示会失败（对应 Python 的 try/except）；
/// - 所有方法都借 &self，实现内部自行加锁——Router 会在 RawInput 线程、键盘钩子线程、
///   sender 线程、supervisor 线程上调用它们。
pub trait SessionPort: Send + Sync + fmt::Debug {
    /// 写一条鼠标 HID 报告（对应 TabletSession.send_mouse）。
    fn send_mouse(&self, buttons: i32, dx: i32, dy: i32, wheel: i32) -> Result<(), RouterError>;

    /// 写一条键盘报告（modifier + 最多 6 个 usage）。
    fn send_key(&self, modifier: u8, usages: &[u8]) -> Result<(), RouterError>;

    /// 当前设备事实；未连接时为 None。
    fn facts(&self) -> Option<DeviceFacts>;

    /// 健康快照。Ok(None) = 会话不提供 health()（视为健康）。
    fn health(&self) -> Result<Option<HealthReport>, RouterError> {
        Ok(None)
    }

    /// 把文本写进平板剪贴板（SET_CLIPBOARD）。
    fn set_clipboard(&self, _text: &str) -> Result<(), RouterError> {
        Ok(())
    }

    /// 停止当前会话（设备切换/断开时调用）。
    fn stop(&self) {}

    /// 建立会话并返回设备事实。
    fn start(&self) -> Result<DeviceFacts, RouterError> {
        Err(RouterError::device_offline(
            "session 没有 DeviceFacts 且不支持 start()",
        ))
    }

    /// 在已有会话上重连；None = 会话不支持 reconnect()。
    fn reconnect(&self) -> Option<Result<Option<DeviceFacts>, RouterError>> {
        None
    }

    /// 请求会话把 pointer_speed 归零；None = 不支持。
    ///
    /// 扩展面：生产 Router 当前不调用（2.0.4 起指针速度复查走会话后台缓存）；
    /// 模拟会话与诊断/测试仍实现并调用它。
    fn ensure_pointer_speed(&self) -> Option<Result<(), RouterError>> {
        None
    }

    /// 链路探针：adb 还通不通；None = 不支持（按健康处理）。
    ///
    /// 控制通道是 adb forward 出来的本地 socket，平板掉线时它不会报错，
    /// 所以心跳只能落在 adb 上。默认不实现，模拟设备/测试照旧。
    fn link_probe(&self) -> Option<Result<(), RouterError>> {
        None
    }

    /// 把系统光标移到绝对坐标；false = 不支持。
    fn set_cursor_pos(&self, _x: i32, _y: i32) -> bool {
        false
    }

    /// 请求取消正在进行的首连（对应 cancel_start() / abort_start()）。
    ///
    /// 返回 true 表示会话支持取消并已收到请求。
    fn cancel_start(&self) -> bool {
        false
    }

    /// 直接发一个 VK（诊断/扩展面；Router 核心路径不调用）。
    fn send_keycode(&self, vk: i32) -> Result<(), RouterError> {
        let usage = vk.clamp(0, 255) as u8;
        self.send_key(0, &[usage])
    }

    /// 注入文本（扩展面；Router 核心路径不调用）。
    fn inject_text(&self, _text: &str) -> Result<(), RouterError> {
        Ok(())
    }

    /// 操作平板：后退 / 主页 / 最近任务 / 通知栏 / 电源 / 音量（扩展面）。
    ///
    /// None = 会话不支持（模拟设备以外的旧实现），Router 会报「不支持」而不是静默丢弃。
    fn android_action(
        &self,
        _action: crate::tablet::protocol::AndroidAction,
    ) -> Option<Result<(), RouterError>> {
        None
    }

    /// 会话是否已启动（扩展面；Router 核心路径不调用）。
    fn started(&self) -> bool {
        false
    }

    /// 注册设备事实回调（可选扩展）；返回 true 表示已接受。
    fn set_facts_callback(&self, _callback: Option<Arc<dyn Fn(DeviceFacts) + Send + Sync>>) -> bool {
        false
    }

    /// 注册剪贴板回调（可选扩展）；返回 true 表示已接受。
    fn set_clipboard_callback(&self, _callback: Option<Arc<dyn Fn(String) + Send + Sync>>) -> bool {
        false
    }

    /// 通知会话「是否正在接管」（可选扩展）。
    ///
    /// 2.0.2：接管期间会话应暂停后台轮询 —— 朝向查询走 dumpsys，会在 system_server
    /// 上排队输入派发，表现就是接管时指针一顿一顿。
    fn set_capturing(&self, _capturing: bool) {}

    /// 叫醒朝向线程补查一次设备朝向（2.5.x：贴边预热用）；返回是否真的排了队。
    ///
    /// 默认什么都不做：模拟会话 / 测试替身没有朝向线程。实现方必须非阻塞 ——
    /// Router 在 1kHz 的鼠标路径上调它。
    fn refresh_orientation(&self) -> bool {
        false
    }

    /// 取一份足够新的设备事实，必要时同步补查一次（2.5.6：入口几何用）。
    ///
    /// 与 refresh_orientation 的区别：那个是异步预热（不阻塞输入路径），这个是
    /// **有界阻塞** —— 只在进入 CAPTURED 之前调一次，拿不到新结果就按旧事实继续。
    /// 默认返回 None：模拟会话与测试替身没有 adb，Router 沿用自己的 facts。
    fn fresh_facts(&self, _max_age_s: f64, _timeout_s: f64) -> Option<DeviceFacts> {
        None
    }

    /// 2.6.2：入口专用的事实刷新 —— facts 和指针真值**任一**过期都要同步补查。
    ///
    /// `fresh_facts` 只看 facts 的年龄：贴边预热刚查过时 facts 很新，直接返回缓存，
    /// 连 dumpsys 都不跑；可入口 warp 要的是指针真值，而真值只要发过一条位移报文
    /// 就被作废（session.rs 的 note_pointer_moved）。两条判据不一致，入口就会退化
    /// 成 230 条归零扫屏。实现方必须在同一次 `dumpsys input` 里把两者都刷新掉。
    /// 扩展面：生产 Router 当前不调用（入口改用 `fresh_facts`）；
    /// 会话实现与测试保留，便于单独验证"facts 与真值一起刷新"的语义。
    fn fresh_entry_facts(&self, max_age_s: f64, timeout_s: f64) -> Option<DeviceFacts> {
        self.fresh_facts(max_age_s, timeout_s)
    }

    /// 2.6.2：交还前取一份真值。缓存被我们自己的位移报文作废就同步补查一次。
    ///
    /// 出口的 `along` 直接决定 PC 光标出现在屏幕边缘的哪一点。接管期间
    /// `sync_pointer_truth` 不再更新模型（state == Captured 直接返回），正常
    /// 移动和纠偏的计数都会让模型与真实指针分叉；交还这一下是最后一个能校正
    /// 的机会。与 `fresh_entry_facts` 一样是**有界阻塞**，只在这一下调用；
    /// 拿不到（没有 adb / 设备不提供真值通道 / 超时）就返回 None，Router 保持
    /// 原模型，行为不比修复前更差。默认只看缓存：测试替身没有 adb 通道。
    /// 扩展面：生产 Router 当前不调用（出口门控读 `pointer_truth` 缓存）；
    /// 会话实现与测试保留。
    fn fresh_exit_truth(&self, _timeout_s: f64) -> Option<(f64, f64)> {
        self.pointer_truth(C::POINTER_FACT_MAX_AGE_S)
    }

    /// 2.6.3：这台设备上次学到的入口 warp 比例（px/计数）。
    ///
    /// 学到的比例只存在 Router 内存里时，重启软件后的第一次入口又得用
    /// `motion.warp_gain` 猜 —— CGA-W00 上配置 1.5×模型 2.0=3.0，实测却是
    /// ~5 px/计数，于是每次启动后的第一次入口都过冲、再被纠偏拉回来。会话
    /// 把它按 serial 落到配置目录，入口在 facts 第一次出现时载入。
    /// 默认 None：测试替身与模拟会话没有持久化。
    fn load_warp_ratio(&self, _serial: &str) -> Option<f64> {
        None
    }

    /// 2.6.3：记住这台设备实测的入口 warp 比例。默认不写。
    fn save_warp_ratio(&self, _serial: &str, _ratio: f64) {}

    /// 2.6.3：发一条 1 计数位移，让 Android 给 UHID 鼠标建立光标 sprite。
    ///
    /// 第一次穿屏时我们还没发过任何带位移的报文，`dumpsys input` 里没有
    /// hoveringPointers —— 入口只能靠 230 条归零扫屏（0.46s，指针先甩到
    /// 左上角再回来）。先发 1 个计数，紧接着的补查就能读到真值，入口从
    /// 真值直接 warp，不再扫屏。默认 false：测试替身没有"指针存在性"。
    /// 扩展面：生产 Router 当前不调用；会话实现与测试保留。
    fn prime_pointer(&self) -> bool {
        false
    }

    /// 请求会话立刻补查一次平板指针真值（2.6.0：入口落点闭环纠偏用）。
    ///
    /// 与 refresh_orientation 共用唤醒旗标，但节流更小（每轮纠偏都要新样本）。
    /// 默认什么都不做：模拟会话 / 测试替身没有 adb 通道。实现方必须非阻塞。
    fn request_pointer_refresh(&self) -> bool {
        false
    }

    /// 设备是否提供指针真值通道（`dumpsys input` 里有没有 CursorStatesByDisplay）。
    ///
    /// 2.6.1：HONOR MagicOS 打印这一节，HarmonyOS（LIO-AN00）整段不打印。
    /// 没有真值的设备上，入口纠偏闭环永远等不到样本，只能空转 —— 调用方据此
    /// 退回 2.5.x 的沿边轴重同步。默认 true：模拟会话/测试替身按"有真值"处理。
    fn pointer_truth_capable(&self) -> bool {
        true
    }

    /// 取一份足够新的平板指针真值（逻辑显示坐标）；None = 不知道或已作废。
    ///
    /// 2.6.0：入口 warp 用它把估计器对齐真值。会话侧的实现来自 `dumpsys input`
    /// 的 hoveringPointers（朝向轮询顺带采集），发过位移报文之后自动失效。
    /// 默认 None：模拟会话与测试替身没有这条通道，Router 退回 2.5.1 的重同步路径。
    fn pointer_truth(&self, _max_age_s: f64) -> Option<(f64, f64)> {
        None
    }

    /// 把最新的应用配置推给会话（可选扩展）。
    ///
    /// Python 里会话持有的是同一个 Config 对象，配置一保存就可见；Rust 的会话用的是
    /// 构造期快照，所以 config.save 之后必须显式推送一次，否则「转发平板声音」这类
    /// 只在连接时读取的开关要重启进程才生效。
    fn sync_config(&self, _config: &crate::config::Config) {}
}

/// 光标遮罩端口（win/mask.py）。
pub trait MaskPort: Send + Sync + fmt::Debug {
    /// 显示遮罩并锁定光标到 clip（1 像素条，None = 不锁）。
    fn show(&self, clip: Option<Rect>) -> Result<(), RouterError>;

    /// 释放遮罩与 ClipCursor；必须可重复调用。
    fn release(&self);

    /// 隐藏遮罩（等价于 release，仅供调用方语义清晰）。
    fn hide(&self) {
        self.release();
    }

    /// 直接设置"光标是否隐藏"（扩展面；Router 用 show / release 表达）。
    fn set_cursor_hidden(&self, _hidden: bool) {}

    /// 诊断字符串（cap.cursor 日志用）。
    fn diagnose(&self) -> String {
        String::new()
    }
}

/// 虚拟桌面端口（win/desktop.py）。
pub trait DesktopPort: Send + Sync + fmt::Debug {
    /// 当前显示器列表。
    fn monitors(&self) -> Vec<MonitorInfo>;

    /// 虚拟桌面并集（可为负原点；空桌面返回空矩形）。
    fn bounding_box(&self) -> Rect;

    /// 系统光标绝对坐标。
    fn cursor_pos(&self) -> CursorQuery {
        CursorQuery::Unsupported
    }

    /// band 像素范围内命中的外轮廓边段。
    fn segments_at(&self, _x: i32, _y: i32, _band: i32) -> Vec<EdgeSegment> {
        Vec::new()
    }

    /// 角落裁决（DESIGN 6.3.6）；None 时 Router 退回"唯一候选"规则。
    fn resolve_corner(
        &self,
        _segments: &[EdgeSegment],
        _delta: (i32, i32),
        _priority: Option<Edge>,
    ) -> Option<EdgeSegment> {
        None
    }

    /// 当前拓扑的全部外轮廓边段。
    fn exterior_segments(&self) -> Vec<EdgeSegment> {
        Vec::new()
    }

    /// 某边段是否仍存在于当前拓扑；None = 桌面层没有该方法。
    fn segment_exists(&self, _segment: &EdgeSegment) -> Option<bool> {
        None
    }

    /// 重新枚举显示器（拓扑变化时调用）。
    fn refresh(&self) -> Result<(), RouterError> {
        Ok(())
    }

    /// 设置系统光标绝对坐标；false = 不支持。
    fn set_cursor_pos(&self, _x: i32, _y: i32) -> bool {
        false
    }
}

/// 键位表端口（tablet/keymap.py）。
///
/// Python 的 _keymap_report 会依次尝试 on_key / feed / handle / translate 并归一化返回值；
/// Rust 侧把这份契约收敛成单个 on_key，None 表示"本次没有可转发报告"。
pub trait KeymapPort: Send + Sync + fmt::Debug {
    /// 喂一个按键事件，返回 (modifier, usages)。
    fn on_key(&self, event: &KeyEvent) -> Option<(u8, Vec<u8>)>;

    /// 该键是否原样透传给 Windows。
    fn is_passthrough(&self, event: &KeyEvent) -> bool;

    /// 该键有没有可转发到平板的映射。
    ///
    /// 默认 true 保持替身与旧契约不变；内置键位表用真实的 usage 表回答。
    /// 返回 false 的键**不会**被 suppress_pc 吞掉（见 `prepare_key_inner`）。
    fn supports(&self, _event: &KeyEvent) -> bool {
        true
    }

    /// 清空按键状态（交还/急停时调用）。
    fn reset(&self);
}

/// 内置键位表适配器：把 tablet::keymap::Keymap（需要 &mut self）包成 KeymapPort（&self），
/// 对应 Python _ensure_keymap_locked 的惰性构造。
struct BuiltinKeymap {
    /// 内部键位表。
    inner: Mutex<Keymap>,
}

impl BuiltinKeymap {
    /// 用透传键名构造（名字解析失败由 Keymap 自己记 warning）。
    fn new(names: Vec<String>) -> Self {
        Self {
            inner: Mutex::new(Keymap::with_passthrough(names)),
        }
    }
}

impl fmt::Debug for BuiltinKeymap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("BuiltinKeymap")
    }
}

impl KeymapPort for BuiltinKeymap {
    fn on_key(&self, event: &KeyEvent) -> Option<(u8, Vec<u8>)> {
        let mut keymap = lock_mutex(&self.inner);
        Some(keymap.on_key(event))
    }

    fn is_passthrough(&self, event: &KeyEvent) -> bool {
        lock_mutex(&self.inner).is_passthrough(event)
    }

    fn supports(&self, event: &KeyEvent) -> bool {
        is_forwardable(event.vk, event.scan, event.is_extended)
    }

    fn reset(&self) {
        lock_mutex(&self.inner).reset();
    }
}

/// 取锁；被毒化时继续用内部状态（清理路径绝不能再 panic）。
fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Python int(x) 的截断语义（NaN/Inf 取 0，避免 panic）。
fn trunc_i32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let truncated = value.trunc();
    if truncated > f64::from(i32::MAX) {
        i32::MAX
    } else if truncated < f64::from(i32::MIN) {
        i32::MIN
    } else {
        truncated as i32
    }
}

/// Python 内建 round()（银行家舍入）后再取整。
fn round_ties_even_i32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let rounded = value.round_ties_even();
    if rounded > f64::from(i32::MAX) {
        i32::MAX
    } else if rounded < f64::from(i32::MIN) {
        i32::MIN
    } else {
        rounded as i32
    }
}

/// 是否打开 debug 级日志（PADLEND_ROUTER_DEBUG 非空即视为开启）。
fn router_debug_enabled() -> bool {
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| match std::env::var("PADLEND_ROUTER_DEBUG") {
        Ok(value) => !value.is_empty() && value != "0",
        Err(_) => false,
    })
}

/// RawInput 诊断行的采样点：首条必打，之后只在 debug 模式下每 5000 条打一次。
fn raw_seen_is_report_point(seen: u64, debug: bool) -> bool {
    seen == 1 || (debug && seen % 5000 == 0)
}

/// 打一行 router debug 日志（门控；热路径不会格式化）。
macro_rules! rdebug {
    ($($arg:tt)*) => {
        if router_debug_enabled() {
            eprintln!("[router] {}", format_args!($($arg)*));
        }
    };
}

/// 后台线程捕获到 panic 后的退避时长（避免 panic 忙循环把 CPU 吃满）。
const THREAD_PANIC_BACKOFF: Duration = Duration::from_millis(150);

/// 同一后台线程记录 panic 日志的最小间隔（1kHz 线程反复 panic 时不得刷屏）。
const THREAD_PANIC_LOG_INTERVAL: Duration = Duration::from_millis(1000);

/// 贴边预热带（像素）：光标离平板所在的外沿这么近、又正朝它推，就先补查一次朝向。
///
/// 2.5.x：朝向轮询是低频的（空闲 5s、接管 60s），用户转屏后立刻把鼠标推向边缘时，
/// 上一次查询很可能还是转屏之前的结果，入口会按旧宽高算、落到错误的那条边上。
/// 在真正压线（edge_band_px = 1）之前 320px 就提前叫醒朝向线程，等 ARMING 累计到
/// arm_px 时结果通常已经回来了。会话侧按 ORIENTATION_REFRESH_MIN_GAP_S 节流。
const ORIENTATION_PREWARM_PX: i32 = 320;

/// 后台线程单轮体的 panic 护栅（P0-4）。
///
/// 返回 `true` 表示本轮正常结束；`false` 表示捕获了 panic（已按
/// [`THREAD_PANIC_LOG_INTERVAL`] 限频记日志），调用方应退避后再继续下一轮。
/// 线程的退出条件仍由 `stop_flag` 决定，panic 绝不改变它。
fn guard_thread_step(label: &str, last_log: &mut Option<Instant>, body: impl FnOnce()) -> bool {
    match std::panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(()) => true,
        Err(payload) => {
            let now = Instant::now();
            let report = last_log
                .map_or(true, |last| now.duration_since(last) >= THREAD_PANIC_LOG_INTERVAL);
            if report {
                *last_log = Some(now);
                eprintln!(
                    "[router] {label}.panic detail={} continue=1",
                    panic_detail(payload.as_ref())
                );
            }
            false
        }
    }
}

/// 从 panic payload 提取可读文本（非字符串 payload 给占位符）。
fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "<non-string panic>".to_string()
    }
}

// ---------------------------------------------------------------------------
// 平板指针位置估计器（tablet/cursor.py，DESIGN 8.2 冻结契约）
// ---------------------------------------------------------------------------

/// 指针校准读数（api 层转成 JSON 给设置页）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibrationState {
    /// 是否仍在累计（交还 PC 后变 false）。
    pub active: bool,
    /// 当前是否处于接管状态。
    pub captured: bool,
    /// 累计发出的 HID 计数（有符号）。
    pub counts_x: i64,
    /// 累计发出的 HID 计数（有符号；校准向下推所以为正）。
    pub counts_y: i64,
    /// 平板宽。
    pub width: i32,
    /// 平板高。
    pub height: i32,
}

impl CalibrationState {
    /// 由「从左上角推到最底部」的计数反推 1 计数对应的像素数。
    ///
    /// 只认**正的**计数：校准规定一路往下推，计数为负说明指针先撞到底边又被推回来
    /// （或者反过来往上推了），这种比例没有意义 —— 返回 0 让界面提示重新校准，
    /// 而不是拿 2136/84 这种数当结果。
    pub fn px_per_count(&self) -> f64 {
        if self.counts_y <= 0 || self.height <= 0 {
            return 0.0;
        }
        f64::from(self.height) / self.counts_y as f64
    }
}

/// 平板指针位置的唯一真相源（只在 Router 锁内访问）。
///
/// 换算链（DESIGN 6.4.1）：PC 物理像素位移 Δp --×gain--> HID 相对计数 c（clamp ±127）
/// --×XScale--> 平板像素位移 Δx。关键不变量 I3：每次 feed 之后立刻 clamp。
///
/// （B2 迁移已结束：本类型留在 Router 内，全仓仅此一份实现，无迁移计划。）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CursorEstimator {
    /// 平板宽（浮点，与 Python 的 self.W 一致）。
    width: f64,
    /// 平板高。
    height: f64,
    /// 1 计数对应的平板像素（xscale，<= 0 时退化为 1.0）。
    scale: f64,
    /// 估计的平板指针 X。
    pub x: f64,
    /// 估计的平板指针 Y。
    pub y: f64,
    /// 小数残差（防慢速拖动丢步）。
    residual: [f64; 2],
    /// 2.6.0：绝对位置是否来自真值（`sync_to` 设、`reset` 清）。
    ///
    /// 只有它为 true 时入口才能跳过"大计数顶边"直接 warp —— 否则模型坐标只是
    /// 一个猜的位置，warp 会把指针搬到屏幕上的任意地方。
    synced: bool,
}

impl CursorEstimator {
    /// 构造；尺寸非法时返回 E105（Python 抛 ValueError）。
    pub fn new(width: i32, height: i32, xscale: f64) -> Result<Self, RouterError> {
        if width <= 0 || height <= 0 {
            return Err(RouterError::handshake_failed(format!(
                "invalid tablet size {width}x{height}"
            )));
        }
        Ok(Self {
            width: f64::from(width),
            height: f64::from(height),
            scale: if xscale > 0.0 { xscale } else { 1.0 },
            x: 0.0,
            y: 0.0,
            residual: [0.0, 0.0],
            synced: false,
        })
    }

    /// 平板宽（int(W)）。
    pub fn width(&self) -> i32 {
        trunc_i32(self.width)
    }

    /// 平板高。
    pub fn height(&self) -> i32 {
        trunc_i32(self.height)
    }

    /// 1 计数对应的平板像素。
    pub fn xscale(&self) -> f64 {
        self.scale
    }

    /// 当前位置。
    pub fn position(&self) -> (f64, f64) {
        (self.x, self.y)
    }

    /// 替换比例（校准后运行期生效）。
    pub fn set_scale(&mut self, scale: f64) {
        self.scale = if scale > 0.0 { scale } else { 1.0 };
    }

    /// 重置位置；缺省归中（旋转/重启后指针位置未知，DESIGN 6.4.3）。
    ///
    /// 2.6.0：`reset` 表达的是"位置只是猜的"，所以顺手把 `synced` 清掉 ——
    /// 入口只有在真值对齐过之后才敢跳过重同步。
    pub fn reset(&mut self, x: Option<f64>, y: Option<f64>) {
        let target_x = x.unwrap_or((self.width - 1.0) / 2.0);
        let target_y = y.unwrap_or((self.height - 1.0) / 2.0);
        self.x = target_x;
        self.y = target_y;
        self.residual = [0.0, 0.0];
        self.synced = false;
        self.clamp();
    }

    /// 用真值对齐绝对位置（2.6.0：`dumpsys input` 的 hoveringPointers）。
    ///
    /// 与 `reset` 的区别只在于它把 `synced` 置真：之后的入口 warp 可以直接
    /// 从这个已知点出发，不必再靠"大计数顶边"把坐标压到已知边。
    pub fn sync_to(&mut self, x: f64, y: f64) {
        self.x = x;
        self.y = y;
        self.residual = [0.0, 0.0];
        self.synced = true;
        self.clamp();
    }

    /// 绝对位置是否已由真值对齐（`reset` 之后为 false）。
    pub fn synced(&self) -> bool {
        self.synced
    }

    /// 与系统行为对齐：PointerController 也会夹紧，我们不夹就会越走越偏。
    pub fn clamp(&mut self) {
        self.x = self.x.clamp(0.0, self.width - 1.0);
        self.y = self.y.clamp(0.0, self.height - 1.0);
    }

    /// 估计指针是否已抵达平板边界；多条边同时命中时按 DESIGN 6.4.2 的优先级。
    pub fn hit(&self) -> Option<Edge> {
        if self.x <= 0.0 {
            return Some(Edge::Left);
        }
        if self.x >= self.width - 1.0 {
            return Some(Edge::Right);
        }
        if self.y <= 0.0 {
            return Some(Edge::Top);
        }
        if self.y >= self.height - 1.0 {
            return Some(Edge::Bottom);
        }
        None
    }

    /// PC 物理像素位移 → 一帧 HID 相对计数（±clamp）。
    pub fn feed(&mut self, dpx: f64, dpy: f64, gain: f64, clamp: i32) -> (i32, i32) {
        let limit = clamp.clamp(1, C::HID_CLAMP);
        self.residual[0] += dpx * gain;
        self.residual[1] += dpy * gain;

        let mut cx = trunc_i32(self.residual[0]);
        let mut cy = trunc_i32(self.residual[1]);
        self.residual[0] -= f64::from(cx);
        self.residual[1] -= f64::from(cy);

        cx = cx.clamp(-limit, limit);
        cy = cy.clamp(-limit, limit);

        self.x += f64::from(cx) * self.scale;
        self.y += f64::from(cy) * self.scale;
        self.clamp();
        (cx, cy)
    }

    /// 相对设备做"绝对定位"：穿屏时把平板指针搬到入口点（DESIGN 6.4.2）。
    ///
    /// 返回需要一次性 flush 的 HID 报告列表（warp 的 26 个报文 ≈ 3ms）。
    /// 旧版 warp：只给手动接管（入口固定）和非入口场景使用，保持既有报文序列。
    pub fn warp_to(&mut self, target_x: f64, target_y: f64) -> Vec<(i32, i32)> {
        let mut out: Vec<(i32, i32)> = Vec::new();
        let tx = target_x.clamp(0.0, self.width - 1.0);
        let ty = target_y.clamp(0.0, self.height - 1.0);
        for _ in 0..64 {
            let dx = tx - self.x;
            let dy = ty - self.y;
            if dx.abs() < self.scale && dy.abs() < self.scale {
                break;
            }
            let cx = trunc_i32(dx / self.scale).clamp(-C::HID_CLAMP, C::HID_CLAMP);
            let cy = trunc_i32(dy / self.scale).clamp(-C::HID_CLAMP, C::HID_CLAMP);
            if cx == 0 && cy == 0 {
                // scale > 1 时残余小于一个整数步长，无法表达；交给 clamp 收敛。
                break;
            }
            self.x += f64::from(cx) * self.scale;
            self.y += f64::from(cy) * self.scale;
            out.push((cx, cy));
        }
        self.clamp();
        out
    }

    /// 自动穿屏的入口 warp：绝对定位，但按安卓 PointerVelocityControl 的饱和
    /// 放大比例折算报文，最后把模型位置直接落到目标。
    ///
    /// 实测（LIO-AN00 1176×2400，xscale=2，4 包/帧）：1 count/包实际只走
    /// 0.71 倍、2 count 约 1.12 倍、3 count 及以上稳定在 1.5 倍；旧的
    /// 127 count 大包会把 68px 的入口打成 452px。这里用 7 count/包保证饱和，
    /// 再按 1.5 倍换算，避免“实际走 1.5 倍、模型只记 1 倍”的累计偏差。
    pub fn warp_to_calibrated(
        &mut self,
        target_x: f64,
        target_y: f64,
        warp_gain: f64,
    ) -> Vec<(i32, i32)> {
        let mut out: Vec<(i32, i32)> = Vec::new();
        let tx = target_x.clamp(0.0, self.width - 1.0);
        let ty = target_y.clamp(0.0, self.height - 1.0);
        // 7 count/包在 LIO-AN00 上已高于加速饱和阈值（稳定 1.5 倍）；
        // CGA-W00 没有 PointerVelocityControlParameters 段，同样这串报文
        // 每帧 4 条挤着发时实测 1.8~2.6 倍，慢发才是 1.0 倍 —— 倍率随发送
        // 模式漂，2.6.4 起由 Router 实测并落盘（warp_ratio），这里只收一个
        // 已经折算好的增益；还没测到时用固定中位数兜底。
        const WARP_STEP_LIMIT: i32 = 7;
        let step_limit = WARP_STEP_LIMIT;
        let warp_gain = if warp_gain.is_finite() && warp_gain >= C::WARP_GAIN_MIN {
            warp_gain
        } else {
            C::WARP_GAIN_DEFAULT
        };
        let effective_scale = self.scale * warp_gain;
        let mut remaining_cx = trunc_i32((tx - self.x) / effective_scale);
        let mut remaining_cy = trunc_i32((ty - self.y) / effective_scale);
        for _ in 0..4096 {
            if remaining_cx == 0 && remaining_cy == 0 {
                break;
            }
            let cx = remaining_cx.clamp(-step_limit, step_limit);
            let cy = remaining_cy.clamp(-step_limit, step_limit);
            remaining_cx -= cx;
            remaining_cy -= cy;
            out.push((cx, cy));
        }
        self.x = tx;
        self.y = ty;
        self.residual = [0.0, 0.0];
        self.clamp();
        out
    }
}

// ---------------------------------------------------------------------------
// 发送报文 / 事件 / 线程基础设施
// ---------------------------------------------------------------------------

/// 一条鼠标 HID 报告（对应 Python 的 _SendMsg）。
///
/// 全零的"真实松键报告"与空闲心跳必须区分：前者走队列、算延迟；后者是保活。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SendMsg {
    /// 按键位图。
    pub buttons: i32,
    /// X 相对位移（HID 计数）。
    pub dx: i32,
    /// Y 相对位移。
    pub dy: i32,
    /// 滚轮 detent。
    pub wheel: i32,
    /// 是否属于 warp/pin 的 burst 批次（可突破单帧 8 条上限）。
    pub burst: bool,
    /// 是否心跳（不记延迟、可被背压丢弃）。
    pub heartbeat: bool,
    /// 入队时刻（clock()）；写出成功后用它算 DESIGN 7.4 的 rtt_ms。
    pub stamp: f64,
}

impl SendMsg {
    /// 普通报告。
    fn report(buttons: i32, dx: i32, dy: i32, wheel: i32, stamp: f64) -> Self {
        Self {
            buttons,
            dx,
            dy,
            wheel,
            burst: false,
            heartbeat: false,
            stamp,
        }
    }

    /// burst 报告（批量 warp / pin，buttons 恒为 0）。
    fn burst(dx: i32, dy: i32, stamp: f64) -> Self {
        Self {
            buttons: 0,
            dx,
            dy,
            wheel: 0,
            burst: true,
            heartbeat: false,
            stamp,
        }
    }

    /// 心跳报告（必须携带当前有效按键位图，PITFALLS 2.2）。
    fn heartbeat(buttons: i32) -> Self {
        Self {
            buttons,
            dx: 0,
            dy: 0,
            wheel: 0,
            burst: false,
            heartbeat: true,
            stamp: 0.0,
        }
    }

    /// 是否心跳。
    fn is_heartbeat(&self) -> bool {
        self.heartbeat
    }
}

/// 锁外派发的事件（回调缓冲）。
#[derive(Debug)]
enum RouterEvent {
    /// 状态迁移 (old, new, reason)。
    State(State, State, String),
    /// 指标快照。
    Metrics(Snapshot),
    /// 朝向/尺寸变化后的设备事实。
    Orientation(DeviceFacts),
    /// 收到的平板剪贴板文本。
    Clipboard(String),
}

/// 回调集合（独立锁；派发时先克隆 Arc 再放开锁，回调里可以安全重入 Router）。
#[derive(Default)]
struct Callbacks {
    /// 状态迁移回调。
    state: Option<Arc<dyn Fn(State, State, &str) + Send + Sync>>,
    /// 指标回调。
    metrics: Option<Arc<dyn Fn(&Snapshot) + Send + Sync>>,
    /// 朝向回调。
    orientation: Option<Arc<dyn Fn(&DeviceFacts) + Send + Sync>>,
    /// 剪贴板回调。
    clipboard: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

/// 线程句柄与线程标识（stop 里 join；从自己线程调用时跳过）。
#[derive(Default)]
struct Threads {
    /// sender 线程。
    sender: Option<JoinHandle<()>>,
    /// sender 线程 id。
    sender_id: Option<ThreadId>,
    /// supervisor 线程。
    supervisor: Option<JoinHandle<()>>,
    /// supervisor 线程 id。
    supervisor_id: Option<ThreadId>,
}

/// 停止信号（对应 Python 的 threading.Event）。
struct StopFlag {
    /// 无锁快速判定。
    flag: AtomicBool,
    /// 与条件变量配对的状态。
    guard: Mutex<bool>,
    /// 唤醒等待者。
    signal: Condvar,
}

impl StopFlag {
    /// 新建（未置位）。
    fn new() -> Self {
        Self {
            flag: AtomicBool::new(false),
            guard: Mutex::new(false),
            signal: Condvar::new(),
        }
    }

    /// 置位并唤醒所有等待者。
    fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
        *lock_mutex(&self.guard) = true;
        self.signal.notify_all();
    }

    /// 清位（start 时对应 Python 的 stop_event.clear()）。
    fn clear(&self) {
        *lock_mutex(&self.guard) = false;
        self.flag.store(false, Ordering::SeqCst);
    }

    /// 是否已置位。
    fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// 等待置位或超时（对应 stop_event.wait(timeout)）。
    fn wait_timeout(&self, timeout: Duration) {
        let guard = lock_mutex(&self.guard);
        if *guard {
            return;
        }
        let _unused = self.signal.wait_timeout(guard, timeout);
    }
}

/// 一次连接失败的快照（给 `devices.connect` 用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectFailure {
    /// 失败序号（单调递增）。
    pub seq: u64,
    /// 错误码（E101 这类）。
    pub code: String,
    /// 面向用户的详情（session 给出的原文）。
    pub detail: String,
}

/// 2.6.0：入口 warp 之后的闭环纠偏状态。
///
/// 平板对鼠标位移有**速度相关的放大**：同一批 7 计数报文，慢速（每帧 2 条）实测
/// 2.68 px/计数，高速（每帧 4 条挤在一起）能放到 5 px/计数以上（HONOR CGA-W00，
/// PITFALLS 40）。所以入口 warp 的开环落点只能到"大概"，最终必须读一次
/// `dumpsys input` 的 hoveringPointers 把残差纠掉 —— 单条小报文在静止后发送
/// 又回到 2.68 px/计数，纠偏量小、不会再次被放大。
#[derive(Debug, Clone)]
struct EntryFix {
    /// 目标落点（逻辑坐标）。
    target: (f64, f64),
    /// 待发的纠偏报文（已按 HID_CLAMP 切片、按 [C::ENTRY_FIX_PACE_S] 排队）。
    pending: Vec<(i32, i32)>,
    /// 下一条报文的发送时刻（clock）。
    next_send_at: f64,
    /// 已排出的纠偏报文条数（上限 [C::ENTRY_FIX_MAX_CHUNKS]）。
    sent: u8,
    /// 这次入口 warp 用的增益（学倍率时要从"实际比例"里除掉它）。
    gain: f64,
    /// 2.6.2：沿边轴是否是 y（左右边）。学入口 warp 比例时只看沿边轴的计数 ——
    /// 归零 pin 只动法线轴，不污染这一轴。
    along_vertical: bool,
    /// 2.6.2：入口之后用户自己贡献的计数（学比例时用来排除污染）。
    user_counts: (i64, i64),
    /// 上一批计数出发前的真值（学倍率 + 判断"这一批走了多远"）。
    anchor_truth: Option<(f64, f64)>,
    /// 自上一份真值以来实际发出的计数（用来反解真实 px/计数）。
    sent_counts: (i64, i64),
    /// 是否已经发过"探针"批（倍率未知时先走三分之一，免得一头冲到对面边）。
    probed: bool,
    /// 最后一条报文发出去的时刻（clock）：真值要等它静下来才算数。
    last_sent_at: f64,
    /// 发起时刻（clock）；超过 [C::ENTRY_FIX_WINDOW_S] 就放弃。
    started_at: f64,
    /// 上次请求补查真值的时刻（clock）。
    requested_at: f64,
    /// 已经请求过几次补查（真值长期拿不到就放弃，别让朝向线程空转）。
    refresh_requests: u8,
}

/// 2.6.3：一次入口 warp 的存档，交给出口用**已静止**的真值反解比例。
///
/// 入口纠偏取样本要等 burst 排空 + 0.25s，而用户穿屏后往往 0.3s 内就动了
/// 鼠标 —— 纠偏被取消，样本也拿不到，比例永远学不到。出口的真值是在用户
/// 已经停止移动、且我们补查一次之后读的，没有时序竞争；出口真值减去入口
/// 起点、再减去用户自己的模型位移，剩下的就是 warp 的实际位移。
#[derive(Debug, Clone, Copy)]
struct EntryWarp {
    /// warp 出发时的真值（只有从真值出发的入口才记录）。
    from: (f64, f64),
    /// 这次 warp 自己发出的计数（不含扫角和 pin）。
    counts: (i64, i64),
    /// 沿边轴是否是 y（左右边）。
    along_vertical: bool,
}

/// 2.6.6：一次出口门控。
///
/// 模型判定到边后不立刻交还：先停发移动，等会话补一份真值。真值仍在屏幕内
/// 说明模型跑快了（真实指针被夹边丢了计数），把模型钉到真值继续接管；真值
/// 确实在入口边上才交还。门控期间用户的位移先累计在 held 里，仅在继续接管
/// （按键取消 / 真值在屏内）时补发；真值确认贴边与超时两个交还出口都丢弃。
#[derive(Debug, Clone, Copy)]
struct ExitGate {
    /// 发起时刻（clock）。
    started_at: f64,
    /// 超过这个时刻还没有真值就退回模型判定。
    deadline: f64,
    /// 发送队列第一次排空的时刻（之后才开始等静置）。
    quiet_since: Option<f64>,
    /// 上次请求补查的时刻。
    last_request_at: f64,
    /// 门控期间累计的用户位移（原始 PC 像素）。
    held: (i64, i64),
}

/// 2.8.1：穿屏进入后短窗内的指针速度上限（令牌桶，单位逻辑像素）。
///
/// 入口 warp 把 Android 的速度估计加热之后，用户进入平板后的前几十毫秒到
/// 半秒内，同样的手速会被放大约 2 倍（PITFALLS 41/51）。这里给"用户自己的
/// 位移"设一个速度上限：按 clock 的时间差补充令牌，越过的部分直接丢弃。
/// 2.8.3 起硬窗口缩到 0.3s，窗口末尾再用 ENTRY_SPEED_RELEASE_S 的 smoothstep
/// 把放行比例抬回 1，避免硬截止那一下的速度台阶。
///
/// 为什么丢弃而不是排队补发：补发会在窗口结束时一次性灌进去，平板看到的是
/// 一次瞬移，比不修还糟（2.6.7 的 40ms 冷却实测更差、2.6.8 整体回退，
/// PITFALLS 37/53）。
#[derive(Debug, Clone, Copy)]
struct EntrySpeedLimit {
    /// 窗口起点（clock）。
    started_at: f64,
    /// 上次补充令牌的时刻（clock）。
    last_at: f64,
    /// 当前可用位移（逻辑像素）。
    tokens: f64,
}

impl EntrySpeedLimit {
    /// 以"满桶"开始：允许第一下正常位移，之后按上限补充。
    fn start(now: f64) -> Self {
        Self {
            started_at: now,
            last_at: now,
            tokens: C::ENTRY_SPEED_BURST_PX,
        }
    }

    /// 2.8.3：平滑回落进度（0 = 硬窗口内，1 = 已完全放开）。
    ///
    /// 用 smoothstep 而不是线性：两端导数为 0，所以"开始放开"和"完全放开"
    /// 这两个时刻都不会出现速度折点。
    fn release_progress(&self, now: f64) -> f64 {
        let over = now - self.started_at - C::ENTRY_SPEED_WINDOW_S;
        if over <= 0.0 {
            return 0.0;
        }
        let t = (over / C::ENTRY_SPEED_RELEASE_S).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// 全部可变状态（对应 Python Router 的实例字段，除发送队列/线程/回调）。
struct Inner {
    /// start 是否调用过。
    started: bool,
    /// 是否已停止。
    stopped: bool,
    /// 当前状态。
    state: State,
    /// 平板摆位。
    placement: Option<Placement>,
    /// 平板指针估计器。
    estimator: Option<CursorEstimator>,
    /// 设备事实。
    facts: Option<DeviceFacts>,
    /// 是否手动接管。
    manual: bool,
    /// 最近一次已知的 PC 绝对光标。
    pc_cursor: Option<(i32, i32)>,
    /// 当前物理按键位图。
    buttons: i32,
    /// 滚轮余数（120 单位/格）。
    wheel_accum: i32,

    /// ARMING 观察窗截止时刻。
    arm_deadline: f64,
    /// ARMING 累计外推像素。
    arm_accum: f64,
    /// 本次接管压住的外轮廓边段。
    arm_segment: Option<EdgeSegment>,
    /// 该边段所属显示器。
    arm_monitor: Option<MonitorInfo>,

    /// 入口边（= 吸附边的对边）。
    entry_edge: Option<Edge>,
    /// 出口溢出累计。
    overflow: f64,
    /// 入口前已按住的键：保持中性直到物理松键。
    neutral_until_release: bool,
    /// 是否已记录 cap.hit。
    hit_logged: bool,
    /// RETURNING 去抖截止时刻。
    return_deadline: f64,

    /// 2.6.0：上一次把指针真值搬进估计器的时刻（sender 线程节流用）。
    truth_checked_at: f64,
    /// 2.6.0：入口落点的闭环纠偏（None = 不在纠偏）。
    entry_fix: Option<EntryFix>,
    /// 2.6.3：这次入口 warp 的起点/目标/计数，出口用它学真实比例。
    entry_warp: Option<EntryWarp>,
    /// 2.6.3：入口之后用户自己贡献的计数（出口学比例时排除）。
    entry_user_counts: (i64, i64),
    /// 2.6.3：入口之后用户移动让模型走的距离（模型坐标；出口学比例时减掉）。
    entry_user_model: (f64, f64),
    /// 2.6.3：入口纠偏是否已经用真值同步过模型。
    ///
    /// 同步之后模型位置不再是"warp 目标 + 用户位移"，出口的误差里混进了
    /// 纠偏量，不能再拿来反解 warp 比例。
    entry_fix_synced: bool,
    /// 2.6.3：这次入口 warp 用的是实测比例（而不是配置猜的）。
    ///
    /// 实测比例下开环落点已经够准，用户一动就直接取消纠偏：不再等 0.3s
    /// 宽限，否则用户在宽限期内移动时纠偏会把指针拉回入口点（"回拽"）。
    entry_fix_trusted: bool,
    /// 2.8.1：入口后短窗限速（None = 不在窗口内）。
    entry_speed: Option<EntrySpeedLimit>,
    /// 2.6.6：出口门控（模型到边后等真值再决定是否交还）。
    exit_gate: Option<ExitGate>,
    /// 2.6.6：本次连接是否成功读到过指针真值。第一次穿屏、还没采到样本时
    /// 门控没有意义（等也等不到），直接走模型判定。断开/换设备/新连接时清零
    /// （P1：否则重连后的首次出口会空等满 0.45s）。
    truth_seen: bool,
    /// 2.6.0：入口 burst 的实测放大倍率（1.0 = 与模型一致）。
    ///
    /// 平板把"挤在一帧里的连续报文"当成一次高速甩动，实际位移是模型的 1.5–2 倍
    /// （HONOR CGA-W00 实测 1.97）。入口纠偏读真值算出这个倍率后缓存下来，
    /// 下一次入口的 warp 直接按它少发计数，落点一次就到、不用再甩出去再拉回来。
    burst_factor: f64,
    /// 2.6.2：入口 warp 在真实平板上实测的 px/计数（沿边轴、入口发送节奏）。
    /// 与 burst_factor 分开存：后者会被纠偏的大计数报文覆盖，不能拿来算下一次
    /// warp；这个只在"从真值出发的第一次读样本"里学。
    warp_ratio: Option<f64>,
    /// warp_ratio 是按哪台设备加载的；换设备/重连时必须按 serial 重新读取。
    warp_ratio_serial: Option<String>,
    /// 最近一次连接失败（devices.connect 用它把真实原因立刻告诉用户，
    /// 而不是干等到 30s 超时再报一句"请确认 USB 调试已授权"）。
    last_connect_failure: Option<ConnectFailure>,
    /// 连接失败序号（单调递增；RPC 只关心"这次请求之后"有没有新失败）。
    connect_failure_seq: u64,
    /// 连续健康检查失败次数。
    health_failures: u32,
    /// 连续写失败次数。
    write_failures: u32,
    /// 重连尝试次数（决定退避档位）。
    reconnect_attempt: u32,
    /// 下次允许重连的时刻。
    next_reconnect_at: f64,
    /// supervisor 是否正在连接。
    connect_in_progress: bool,
    /// 用户主动断开后禁止自动重连。
    device_suspended: bool,
    /// 上次 pointer_speed 复查时刻。
    last_pointer_poll: Option<f64>,
    /// 上次心跳的发送时刻（None = 本次接管还没发过）。
    last_heartbeat: Option<f64>,
    /// 连续 adb 复查失败次数（2.0.3：adb 链路断掉时控制通道不会报错，
    /// 只能靠周期性的 adb 调用失败来判断平板已经不在了）。
    adb_link_failures: u32,
    /// 上次显示器签名。
    desktop_sig: Option<Vec<(i64, Rect)>>,

    /// 键位表（惰性构造；注入时 keymap_loaded 直接为真）。
    keymap: Option<Arc<dyn KeymapPort>>,
    /// 是否已尝试过键位表初始化。
    keymap_loaded: bool,
    /// 键位表是否由测试/调用方注入（注入时配置热更新不覆盖它）。
    keymap_injected: bool,
    /// 透传键的 VK 集合（由配置解析）。
    passthrough_vks: HashSet<i32>,
    /// 按下的 Ctrl 侧（0 左 / 1 右）。
    ctrl_sides: HashSet<i32>,
    /// 按下的 Alt 侧。
    alt_sides: HashSet<i32>,
    /// 按下的 Shift 侧（接管期间识别 Shift 组合的全局快捷键）。
    shift_sides: HashSet<i32>,
    /// CAPTURED 期间已吞掉的 Win 键。
    swallowed_win: HashSet<i32>,
    /// 按下时被**放行**给 Windows 的键：抬起必须同样放行，否则 Windows 会认为它一直按着
    /// （卡键：Alt 被系统当成菜单修饰键，表现为「很多按键失灵/对不上」，PITFALLS 20）。
    passed_keys: HashSet<i32>,
    /// 是否已记录 kbd.suppress.on。
    suppress_logged: bool,
    /// 指针校准：是否正在累计（开始校准后为真，交还 PC 时自动结束）。
    calib_active: bool,
    /// 指针校准：累计发出的 HID 计数（x）。
    calib_dx: i64,
    /// 指针校准：累计发出的 HID 计数（y）。
    calib_dy: i64,
    /// 接管期间被钩子当成快捷键吞掉、正在等抬起的主键（抬起必须跟按下同一个决定）。
    capture_hotkey_vk: Option<i32>,
    /// 钩子刚命中的快捷键动作，由 `on_key_action` 在锁外取走执行（不能在锁内跑动作）。
    pending_hotkey: Option<HotkeyAction>,
}

impl Inner {
    /// 全新状态（与 Python __init__ 的字段初值一致）。
    fn new(config: &Config, keymap: Option<Arc<dyn KeymapPort>>) -> Self {
        let passthrough_vks = resolve_passthrough(config);
        Self {
            started: false,
            stopped: false,
            state: State::Idle,
            placement: None,
            estimator: None,
            facts: None,
            manual: false,
            pc_cursor: None,
            buttons: 0,
            wheel_accum: 0,
            arm_deadline: 0.0,
            arm_accum: 0.0,
            arm_segment: None,
            arm_monitor: None,
            entry_edge: None,
            overflow: 0.0,
            neutral_until_release: false,
            hit_logged: false,
            return_deadline: 0.0,
            truth_checked_at: 0.0,
            entry_fix: None,
            entry_warp: None,
            entry_user_counts: (0, 0),
            entry_user_model: (0.0, 0.0),
            entry_fix_synced: false,
            entry_fix_trusted: false,
            entry_speed: None,
            exit_gate: None,
            truth_seen: false,
            burst_factor: 1.0,
            warp_ratio: None,
            warp_ratio_serial: None,
            last_connect_failure: None,
            connect_failure_seq: 0,
            health_failures: 0,
            write_failures: 0,
            reconnect_attempt: 0,
            next_reconnect_at: 0.0,
            connect_in_progress: false,
            device_suspended: false,
            last_pointer_poll: None,
            last_heartbeat: None,
            adb_link_failures: 0,
            desktop_sig: None,
            keymap_loaded: keymap.is_some(),
            keymap_injected: keymap.is_some(),
            keymap,
            passthrough_vks,
            ctrl_sides: HashSet::new(),
            alt_sides: HashSet::new(),
            shift_sides: HashSet::new(),
            swallowed_win: HashSet::new(),
            passed_keys: HashSet::new(),
            suppress_logged: false,
            calib_active: false,
            calib_dx: 0,
            calib_dy: 0,
            capture_hotkey_vk: None,
            pending_hotkey: None,
        }
    }

    /// 心跳/捕获时用的有效按键位图（中性期强制 0）。
    fn effective_buttons(&self) -> i32 {
        if self.neutral_until_release {
            0
        } else {
            self.buttons
        }
    }

    /// 取滚轮 detent（余数留到下次，PITFALLS 2.3）。
    fn take_wheel(&mut self, units: i32) -> i32 {
        if units != 0 {
            self.wheel_accum += units;
        }
        let detents = self.wheel_accum / C::WHEEL_UNITS_PER_DETENT;
        if detents != 0 {
            self.wheel_accum -= detents * C::WHEEL_UNITS_PER_DETENT;
        }
        detents
    }
}

/// 键位表透传名字解析（对应 Python _resolve_passthrough）。
fn resolve_passthrough(config: &Config) -> HashSet<i32> {
    let mut resolved: HashSet<i32> = HashSet::new();
    for raw_name in &config.keyboard.passthrough_keys {
        let name = raw_name.trim().to_uppercase();
        if name.is_empty() {
            continue;
        }
        match lookup_vk_name(&name) {
            Some(vk) => {
                resolved.insert(vk);
            }
            None => eprintln!("[router] router.passthrough_unknown name={raw_name}"),
        }
    }
    resolved
}

/// 名字 → VK：唯一来源是 [`VK_NAME_TO_CODE`]（含通用修饰名与左右修饰名）。
///
/// 这里曾另存一份 12 条的内置兜底表，与本表逐项重复；两份表一旦漂移，同一个
/// passthrough_keys 会在 router（透传判定）与 keymap（按键转发）得到不同答案，
/// 而「兜底」实际永远走不到 —— 那 12 个名字本来就在 VK_NAMES 里。
fn lookup_vk_name(name: &str) -> Option<i32> {
    VK_NAME_TO_CODE.get(name).copied()
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// PadLend 的核心状态机（对应 Python Router，DESIGN 8.2 冻结接口 + 测试注入点）。
/// 接管期间也要能用的全局快捷键（2.0.0 修复）。
///
/// 为什么不能只靠 `RegisterHotKey`：接管时 `keyboard.suppress_pc=true`，低级键盘钩子会把
/// Ctrl/Alt 的按下吞掉，Windows 自己的修饰键状态因此不会更新，`WM_HOTKEY` 永远不触发——
/// 用户按「交还 / 急停」毫无反应（PITFALLS 22）。所以钩子在 CAPTURED 期间直接比对组合键，
/// 命中就吞掉（既不发给平板，也不指望 Windows 再派发一次），动作交给 `on_key_action`
/// 在锁外执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureHotkey {
    /// 需要按住的 Ctrl。
    pub ctrl: bool,
    /// 需要按住的 Alt。
    pub alt: bool,
    /// 需要按住的 Shift。
    pub shift: bool,
    /// 需要按住的 Win。
    pub win: bool,
    /// 主键虚拟键码。
    pub vk: i32,
    /// 命中后执行的动作。
    pub action: HotkeyAction,
}

pub struct Router {
    /// 配置。
    ///
    /// 1.7.7 起改成 RwLock：设置页保存后由 `Engine::apply_live_config` 原地替换，
    /// 鼠标倍率、上报频率、键盘开关、剪贴板同步这些**立刻生效**，不必重连。
    /// 写法统一为 `self.cfg().field`（读锁只活一条语句，开销可以忽略）。
    cfg: RwLock<Config>,
    /// 会话端口。
    session: Arc<dyn SessionPort>,
    /// 桌面端口。
    desktop: Arc<dyn DesktopPort>,
    /// 显示器快照（2.2.0）：每个 Raw Input 事件不再向桌面端口要整份列表；
    /// 由 start_prepare / check_desktop 刷新。
    monitors_cache: Mutex<Option<Arc<Vec<MonitorInfo>>>>,
    /// 遮罩端口。
    mask: Arc<dyn MaskPort>,
    /// 时���。
    clock: Arc<dyn Clock>,
    /// 指标聚合器（与 Router 共用注入时钟）。
    metrics: Metrics,
    /// 全部可变状态。
    inner: Mutex<Inner>,
    /// 发送队列（独立锁，见模块头）。
    queue: Mutex<VecDeque<SendMsg>>,
    /// 停止信号。
    stop_flag: StopFlag,
    /// 后台线程。
    threads: Mutex<Threads>,
    /// 回调集合。
    callbacks: Mutex<Callbacks>,
    /// 设备切换串行锁（对应 Python _connect_lock）。
    connect_lock: Mutex<()>,
    /// 用户最近一次请求连接的序列号（替代 Python 改写 cfg.device.serial）。
    requested_serial: Mutex<Option<String>>,
    /// 接管期间由键盘钩子识别的全局快捷键（见 [`CaptureHotkey`]）。
    capture_hotkeys: Mutex<Vec<CaptureHotkey>>,
}

impl fmt::Debug for Router {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock_inner();
        formatter
            .debug_struct("Router")
            .field("state", &inner.state)
            .field("manual", &inner.manual)
            .field("connected", &inner.facts.is_some())
            .finish()
    }
}

/// 连接进行中标志的 RAII 守卫（P0·A8）。
///
/// `connect_in_progress` 只由看护线程在发起连接前置位、由 `connect_once` 复位。
/// 连接尝试会跑会话/ADB 调用，异常时 panic 会被 `guard_thread_step` 兜住，
/// 但那样就绕过了所有正常返回路径上的复位 —— 标志永真之后 `connect_due`
/// 永远为假，一次连接期 panic 就把路由器永久钉在 FAULT。用 Drop 兜底：无论
/// 正常返回还是展开，离开 `connect_once` 时都复位。
///
/// Drop 里再取一次 Inner 锁是安全的：panic 一定发生在会话调用期间，此时
/// `connect_once` 没有持 Inner 锁（锁序恒为 Inner → Queue）。
struct ConnectInProgressGuard<'a> {
    router: &'a Router,
}

impl<'a> ConnectInProgressGuard<'a> {
    fn new(router: &'a Router) -> Self {
        Self { router }
    }
}

impl Drop for ConnectInProgressGuard<'_> {
    fn drop(&mut self) {
        self.router.lock_inner().connect_in_progress = false;
    }
}

impl Router {
    /// 读配置（读锁；中毒时取回内层值）。
    fn cfg(&self) -> std::sync::RwLockReadGuard<'_, Config> {
        self.cfg
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 运行期替换配置（设置页保存后立刻生效）。
    pub fn update_config(&self, cfg: Config) {
        *self
            .cfg
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = cfg;
        let passthrough = resolve_passthrough(&self.cfg());
        let mut inner = self.lock_inner();
        // px_per_count 改为 0 时要退回设备真实 xscale，不能拿已被校准值覆盖的
        // estimator.xscale() 当基准，否则永远回不到 xscale。
        let device_xscale = inner
            .facts
            .as_ref()
            .map(|facts| facts.xscale_or_one())
            .or_else(|| self.read_facts().map(|facts| facts.xscale_or_one()))
            .unwrap_or(1.0);
        let new_scale = self.model_scale(device_xscale);
        // 校准值改了就地生效：估计器只换比例，不动当前位置（重置会制造新的分叉）。
        if let Some(estimator) = inner.estimator.as_mut() {
            estimator.set_scale(new_scale);
        }
        inner.passthrough_vks = passthrough;
        if !inner.keymap_injected {
            inner.keymap = None;
            inner.keymap_loaded = false;
        }
        drop(inner);
        rdebug!("router.config_updated");
    }

    /// 接管期间的快捷键绑定表（`Engine::install_hotkeys` 在每次保存配置后刷新）。
    pub fn set_capture_hotkeys(&self, list: Vec<CaptureHotkey>) {
        let mut guard = self
            .capture_hotkeys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = list;
    }

    /// 估计器用的「1 计数 ≈ 多少平板像素」：校准值优先，缺省退回 xscale。
    fn model_scale(&self, xscale: f64) -> f64 {
        let calibrated = self.cfg().motion.px_per_count;
        if calibrated > 0.0 {
            calibrated
        } else if xscale > 0.0 {
            xscale
        } else {
            1.0
        }
    }

    /// 用配置与四个外部端口构造（时钟默认 SystemClock、键位表默认惰性构造）。
    pub fn new(
        cfg: Config,
        session: Arc<dyn SessionPort>,
        desktop: Arc<dyn DesktopPort>,
        mask: Arc<dyn MaskPort>,
    ) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let metrics = Self::build_metrics(&clock);
        let requested_serial = if cfg.device.serial.is_empty() {
            None
        } else {
            Some(cfg.device.serial.clone())
        };
        Self {
            inner: Mutex::new(Inner::new(&cfg, None)),
            cfg: RwLock::new(cfg),
            session,
            desktop,
            monitors_cache: Mutex::new(None),
            mask,
            clock,
            metrics,
            queue: Mutex::new(VecDeque::new()),
            stop_flag: StopFlag::new(),
            threads: Mutex::new(Threads::default()),
            callbacks: Mutex::new(Callbacks::default()),
            connect_lock: Mutex::new(()),
            requested_serial: Mutex::new(requested_serial),
            capture_hotkeys: Mutex::new(Vec::new()),
        }
    }

    /// 注入可推进的时钟（测试用；对应 Python 构造函数的 clock 参数）。
    /// 注入进程 CPU/内存采样器（真实运行时用 win::process::Win32ProcessUsage）。
    pub fn with_process_usage(mut self, usage: Box<dyn crate::logic::metrics::ProcessUsage>) -> Self {
        self.metrics.set_process_usage(usage);
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.metrics = Self::build_metrics(&clock);
        self.clock = clock;
        self
    }

    /// 注入键位表（对应 Python 构造函数的 keymap 参数；注入后不再惰性构造）。
    pub fn with_keymap(self, keymap: Arc<dyn KeymapPort>) -> Self {
        {
            let mut inner = self.lock_inner();
            inner.keymap = Some(keymap);
            inner.keymap_loaded = true;
        }
        self
    }

    /// 构造指标聚合器（窗口 1s、与 Router 共用时钟、无 CPU/内存采样）。
    fn build_metrics(clock: &Arc<dyn Clock>) -> Metrics {
        let handle = Arc::clone(clock);
        match Metrics::with_parts(1.0, move || handle.now(), NullProcessUsage) {
            Ok(metrics) => metrics,
            Err(_) => Metrics::with_defaults(),
        }
    }

    /// 取内部状态锁（被毒化时继续用内部状态）。
    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        lock_mutex(&self.inner)
    }

    /// 取发送队列锁。
    fn lock_queue(&self) -> MutexGuard<'_, VecDeque<SendMsg>> {
        lock_mutex(&self.queue)
    }

    /// 取回调锁。
    fn lock_callbacks(&self) -> MutexGuard<'_, Callbacks> {
        lock_mutex(&self.callbacks)
    }

    /// 取线程锁。
    fn lock_threads(&self) -> MutexGuard<'_, Threads> {
        lock_mutex(&self.threads)
    }

    /// 取连接串行锁。
    fn lock_connect(&self) -> MutexGuard<'_, ()> {
        lock_mutex(&self.connect_lock)
    }

    // -- 只读属性 ----------------------------------------------------------

    /// 当前状态。
    pub fn state(&self) -> State {
        self.lock_inner().state
    }

    /// 平板摆位。
    pub fn placement(&self) -> Option<Placement> {
        self.lock_inner().placement.clone()
    }

    /// 是否手动接管。
    pub fn manual(&self) -> bool {
        self.lock_inner().manual
    }

    /// 平板指针估计器快照。
    pub fn estimator(&self) -> Option<CursorEstimator> {
        self.lock_inner().estimator
    }

    /// 入口纠偏是否还在等真值（测试用）。
    #[cfg(test)]
    fn entry_fix_pending(&self) -> bool {
        self.lock_inner().entry_fix.is_some()
    }

    /// 学到的 burst 放大倍率（测试用）。
    #[cfg(test)]
    fn burst_factor_for_test(&self) -> f64 {
        self.lock_inner().burst_factor
    }

    /// 2.6.2：学到的入口 warp 比例（测试用）。
    #[cfg(test)]
    fn warp_ratio_for_test(&self) -> Option<f64> {
        self.lock_inner().warp_ratio
    }

    /// 2.6.6：出口门控是否还开着（测试用）。
    #[cfg(test)]
    fn exit_gate_for_test(&self) -> bool {
        self.lock_inner().exit_gate.is_some()
    }

    /// 当前设备事实；未连接时为 None。
    pub fn facts(&self) -> Option<DeviceFacts> {
        self.lock_inner().facts.clone()
    }

    /// 当前连接失败序号（`devices.connect` 开始时取一次，之后只看新失败）。
    pub fn connect_failure_seq(&self) -> u64 {
        self.lock_inner().connect_failure_seq
    }

    /// 序号晚于 `seq` 的连接失败；没有新失败时为 None。
    ///
    /// `devices.connect` 靠它把"端口不可达"之类的真实原因立刻返回给界面，
    /// 而不是让按钮空转到 30s 超时后再报一句与本机无关的提示。
    pub fn connect_failure_since(&self, seq: u64) -> Option<ConnectFailure> {
        let inner = self.lock_inner();
        inner
            .last_connect_failure
            .as_ref()
            .filter(|failure| failure.seq > seq)
            .cloned()
    }

    /// 是否已拿到设备事实（GUI 设备页/画布据此显示真实尺寸）。
    pub fn connected(&self) -> bool {
        let inner = self.lock_inner();
        inner.facts.is_some() && inner.state != State::Fault
    }

    /// 用户最近一次请求连接的序列号（对应 Python 里被改写的 cfg.device.serial）。
    pub fn requested_serial(&self) -> Option<String> {
        lock_mutex(&self.requested_serial).clone()
    }

    /// DESIGN 7.4 指标快照（GUI 也可等 supervisor 的 on_metrics 推送）。
    pub fn metrics_snapshot(&self) -> Snapshot {
        self.metrics.snapshot()
    }

    // -- 回调注入（对应 Python 的属性赋值） --------------------------------

    /// 注入状态迁移回调（old, new, reason）。
    pub fn set_on_state_changed<F>(&self, callback: F)
    where
        F: Fn(State, State, &str) + Send + Sync + 'static,
    {
        self.lock_callbacks().state = Some(Arc::new(callback));
    }

    /// 移除状态迁移回调。
    pub fn clear_on_state_changed(&self) {
        self.lock_callbacks().state = None;
    }

    /// 注入指标回调。
    pub fn set_on_metrics<F>(&self, callback: F)
    where
        F: Fn(&Snapshot) + Send + Sync + 'static,
    {
        self.lock_callbacks().metrics = Some(Arc::new(callback));
    }

    /// 注入朝向回调。
    pub fn set_on_orientation_changed<F>(&self, callback: F)
    where
        F: Fn(&DeviceFacts) + Send + Sync + 'static,
    {
        self.lock_callbacks().orientation = Some(Arc::new(callback));
    }

    /// 注入剪贴板回调。
    pub fn set_on_clipboard_received<F>(&self, callback: F)
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        self.lock_callbacks().clipboard = Some(Arc::new(callback));
    }

    /// 统一派发事件（锁外；回调 panic 只记录，不影响状态机）。
    fn dispatch(&self, events: Vec<RouterEvent>) {
        for event in events {
            match event {
                RouterEvent::State(old, new, reason) => {
                    let callback = match &self.lock_callbacks().state {
                        Some(callback) => Arc::clone(callback),
                        None => continue,
                    };
                    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        callback(old, new, reason.as_str());
                    }));
                    if outcome.is_err() {
                        eprintln!("[router] router.state_callback_failed");
                    }
                }
                RouterEvent::Metrics(snapshot) => {
                    let callback = match &self.lock_callbacks().metrics {
                        Some(callback) => Arc::clone(callback),
                        None => continue,
                    };
                    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        callback(&snapshot);
                    }));
                    if outcome.is_err() {
                        eprintln!("[router] router.metrics_callback_failed");
                    }
                }
                RouterEvent::Orientation(facts) => {
                    let callback = match &self.lock_callbacks().orientation {
                        Some(callback) => Arc::clone(callback),
                        None => continue,
                    };
                    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        callback(&facts);
                    }));
                    if outcome.is_err() {
                        eprintln!("[router] router.orientation_callback_failed");
                    }
                }
                RouterEvent::Clipboard(text) => {
                    let callback = match &self.lock_callbacks().clipboard {
                        Some(callback) => Arc::clone(callback),
                        None => continue,
                    };
                    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        callback(text.as_str());
                    }));
                    if outcome.is_err() {
                        eprintln!("[router] router.clipboard_callback_failed");
                    }
                }
            }
        }
    }

    // -- 会话回调注册 ------------------------------------------------------

    /// 把 Router 的 facts / clipboard 入口注册进会话（对应 Python __init__ 的注册）。
    ///
    /// Rust 拿不到构造期的 &Arc<Self>，因此单独暴露；start() 会幂等补调一次。
    /// 用 Weak 打破 Router 与 Session 之间的引用环。
    pub fn register_session_callbacks(self: &Arc<Self>) {
        let weak_facts = Arc::downgrade(self);
        let facts_callback: Arc<dyn Fn(DeviceFacts) + Send + Sync> = Arc::new(move |facts| {
            if let Some(router) = weak_facts.upgrade() {
                router.on_session_facts(facts);
            }
        });
        if !self.session.set_facts_callback(Some(facts_callback)) {
            rdebug!("router.facts_callback_register_skipped");
        }
        let weak_clipboard = Arc::downgrade(self);
        let clipboard_callback: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |text| {
            if let Some(router) = weak_clipboard.upgrade() {
                router.on_session_clipboard(text.as_str());
            }
        });
        if !self.session.set_clipboard_callback(Some(clipboard_callback)) {
            rdebug!("router.clipboard_callback_register_skipped");
        }
    }

    // -- 生命周期 ----------------------------------------------------------

    /// 启动 sender / supervisor 线程；可重复调用（第二次起为空操作）。
    ///
    /// **非阻塞**：设备连接（可能耗时数十秒的 session.start()）交给 supervisor 线程执行。
    /// 这里只读取已有的 DeviceFacts；没有设备时立即 IDLE→FAULT 并让 supervisor 马上发起
    /// 首连，GUI 线程不会被 ADB 卡住。
    pub fn start(self: &Arc<Self>) {
        {
            let mut inner = self.lock_inner();
            if inner.started {
                return;
            }
            inner.started = true;
            inner.stopped = false;
        }
        self.stop_flag.clear();
        self.register_session_callbacks();
        let auto_connect = self.cfg().device.auto_connect;
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if !auto_connect {
                inner.device_suspended = true;
                inner.next_reconnect_at = f64::INFINITY;
                inner.facts = None;
                inner.estimator = None;
                eprintln!("[router] router.start auto_connect=false，等待用户连接设备");
            } else {
                if let Some(facts) = self.read_facts() {
                    inner.facts = Some(facts);
                }
                let outcome = self.start_prepare(&mut inner);
                match outcome {
                    Ok(()) => {}
                    Err(err) => {
                        eprintln!(
                            "[router] router.start_waiting code={} detail={}",
                            err.code(),
                            err.detail()
                        );
                        self.fault(
                            &mut inner,
                            &mut events,
                            err.code(),
                            &format!("启动等待设备: {}", err.detail()),
                        );
                        inner.next_reconnect_at = self.clock.now();
                    }
                }
            }
            rdebug!("router.start state={}", inner.state.as_str());
        }
        self.dispatch(events);
        self.spawn_threads();
    }

    /// start() 的锁内准备：估计器、显示器签名、初始光标。
    fn start_prepare(&self, inner: &mut Inner) -> Result<(), RouterError> {
        self.ensure_estimator(inner)?;
        inner.desktop_sig = Some(self.monitor_signature());
        if inner.pc_cursor.is_none() {
            inner.pc_cursor = Some(self.query_cursor_pos().unwrap_or_else(|| self.default_cursor()));
        }
        Ok(())
    }

    /// 起两个后台线程（对应 Python 的两条 Thread）。
    fn spawn_threads(self: &Arc<Self>) {
        let sender_router = Arc::clone(self);
        match thread::Builder::new()
            .name("padlend-sender".to_string())
            .spawn(move || sender_router.sender_loop())
        {
            Ok(handle) => {
                let id = handle.thread().id();
                let mut threads = self.lock_threads();
                threads.sender = Some(handle);
                threads.sender_id = Some(id);
            }
            Err(err) => eprintln!("[router] sender.spawn_failed err={err}"),
        }
        let supervisor_router = Arc::clone(self);
        match thread::Builder::new()
            .name("padlend-supervisor".to_string())
            .spawn(move || supervisor_router.supervisor_loop())
        {
            Ok(handle) => {
                let id = handle.thread().id();
                let mut threads = self.lock_threads();
                threads.supervisor = Some(handle);
                threads.supervisor_id = Some(id);
            }
            Err(err) => eprintln!("[router] supervisor.spawn_failed err={err}"),
        }
    }

    /// sender 线程主体：1000Hz 出帧（对应 Python _sender_loop）。
    ///
    /// 节奏用真实 Instant（Python 这里也用 perf_counter 而不是注入时钟）。
    /// P0-4：每轮体都过 guard_thread_step，任何 panic 只丢一帧，线程不会静默停摆。
    fn sender_loop(self: Arc<Self>) {
        rdebug!("sender.start hz={}", self.report_hz());
        let timer_active = timer_period_begin(C::TIMER_PERIOD_MS);
        let mut next_at = Instant::now();
        let mut panicked_at: Option<Instant> = None;
        while !self.stop_flag.is_set() {
            // P1-14：每轮重读 report_hz，config.save 后无需重启线程即可生效。
            let period = self.sender_period();
            if !guard_thread_step("sender", &mut panicked_at, || self.sender_frame()) {
                self.stop_flag.wait_timeout(THREAD_PANIC_BACKOFF);
                next_at = Instant::now();
                continue;
            }
            next_at += period;
            let now = Instant::now();
            if next_at + period < now {
                next_at = now;
            } else if next_at > now {
                self.stop_flag.wait_timeout(next_at - now);
            }
        }
        if timer_active {
            timer_period_end(C::TIMER_PERIOD_MS);
        }
        rdebug!("sender.stop");
    }

    /// supervisor 线程主体：每 2s 一次看护（对应 Python _supervisor_loop）。
    ///
    /// P0-4：tick 内部任何 panic（含锁中毒恢复路径）都只丢一次看护，线程继续跑。
    fn supervisor_loop(self: Arc<Self>) {
        let mut panicked_at: Option<Instant> = None;
        while !self.stop_flag.is_set() {
            if !guard_thread_step("supervisor", &mut panicked_at, || self.tick_supervisor()) {
                self.stop_flag.wait_timeout(THREAD_PANIC_BACKOFF);
                continue;
            }
            self.stop_flag
                .wait_timeout(Duration::from_secs_f64(C::HEALTHCHECK_INTERVAL_S));
        }
    }

    /// 停止所有线程并**保证**释放遮罩；幂等，不调用 session.stop()。
    ///
    /// 注意：Rust 没有带超时的 join。若 supervisor 正卡在 session.start()（ADB 最长 40s），
    /// 这里会等到它返回；晚到的结果由 stopped 检查丢弃。
    pub fn stop(&self) {
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            inner.stopped = true;
        }
        self.stop_flag.set();
        self.cancel_connection_best_effort();
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            self.abort_capture(&mut inner, &mut events, "stop");
        }
        self.dispatch(events);
        self.join_threads();
        self.release_mask("stop");
        rdebug!("router.stop");
    }

    /// join 两个后台线程（跳过当前线程，避免自锁）。
    fn join_threads(&self) {
        let (sender, sender_id, supervisor, supervisor_id) = {
            let mut threads = self.lock_threads();
            (
                threads.sender.take(),
                threads.sender_id.take(),
                threads.supervisor.take(),
                threads.supervisor_id.take(),
            )
        };
        let current = thread::current().id();
        if let Some(handle) = sender {
            if sender_id != Some(current) {
                let _joined = handle.join();
            }
        }
        if let Some(handle) = supervisor {
            if supervisor_id != Some(current) {
                let _joined = handle.join();
            }
        }
    }

    /// 请求会话取消正在进行的首连（可选扩展，不阻塞、绝不抛）。
    fn cancel_connection_best_effort(&self) {
        let active = self.lock_inner().connect_in_progress;
        if !active {
            return;
        }
        if self.session.cancel_start() {
            rdebug!("router.connect_cancel");
        }
    }

    /// 串行地停掉当前会话，避免与 supervisor 的连接尝试并发。
    fn stop_session_for_device(&self) {
        self.cancel_connection_best_effort();
        let _guard = self.lock_connect();
        self.session.stop();
    }

    /// 用户从设备页选择一台设备并连接（可重复调用）。
    pub fn connect_device(&self, serial: Option<&str>) {
        let requested = serial.map(str::to_string);
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            // 同一台设备的连接已经在进行（supervisor 自动首连 / 上一次点击）：
            // 直接复用它，**不能**走下面的 stop_session_for_device()——那会
            // cancel_start() 掉正在握手的会话，服务端随即被 teardown 杀掉，
            // 显式连接最终拿到一条死通道（真机日志里的 E105「启动已取消」）。
            // 进行中的目标为空 = supervisor 的自动首连（配置文件里还没有 serial），
            // 它连的就是当前唯一/上次的设备；此时同样必须复用，否则又去掐它的握手。
            let in_flight = lock_mutex(&self.requested_serial).clone();
            let same_or_auto = match in_flight.as_deref() {
                None | Some("") => true,
                Some(other) => Some(other) == requested.as_deref(),
            };
            if inner.connect_in_progress && same_or_auto {
                *lock_mutex(&self.requested_serial) = requested.clone();
                inner.device_suspended = false;
                inner.reconnect_attempt = 0;
                inner.next_reconnect_at = self.clock.now();
                rdebug!(
                    "router.device.connect serial={} (in-flight, reuse)",
                    serial.unwrap_or("")
                );
                return;
            }
            inner.device_suspended = false;
            {
                let mut current = lock_mutex(&self.requested_serial);
                if current.as_deref() != requested.as_deref() {
                    *current = requested;
                }
            }
            inner.reconnect_attempt = 0;
            inner.next_reconnect_at = self.clock.now();
            self.abort_capture(&mut inner, &mut events, "device.connect");
            inner.facts = None;
            inner.estimator = None;
            inner.warp_ratio = None;
            inner.warp_ratio_serial = None;
            // P1：换连接后旧真值不再代表本次会话。
            inner.truth_seen = false;
        }
        self.dispatch(events);
        self.stop_session_for_device();
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            inner.device_suspended = false;
            inner.reconnect_attempt = 0;
            inner.next_reconnect_at = self.clock.now();
            self.change_state(&mut inner, &mut events, State::Fault, "device.connect");
        }
        eprintln!("[router] router.device.connect serial={}", serial.unwrap_or(""));
        self.dispatch(events);
    }

    /// 用户主动断开设备；停止会话并禁止 supervisor 自动重连。
    pub fn disconnect_device(&self) {
        self.disconnect_device_reason("device.disconnect");
    }

    /// 系统休眠前断开：走与用户断开相同的清理路径，但状态原因标成 power.suspend，
    /// 恢复后由 Engine 调 [Router::connect_device] 重新接上。
    ///
    /// 必须让 supervisor 停下来：只清会话的话，健康检查会在系统真正睡下之前
    /// 判定 FAULT 并自动重连，刚杀掉的 scrcpy server 又被拉起来，平板继续静音。
    pub fn suspend_device(&self) {
        self.disconnect_device_reason("power.suspend");
    }

    fn disconnect_device_reason(&self, reason: &str) {
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            inner.device_suspended = true;
            inner.next_reconnect_at = f64::INFINITY;
            inner.reconnect_attempt = 0;
            self.abort_capture(&mut inner, &mut events, reason);
            inner.facts = None;
            inner.estimator = None;
            // P1：真值只对"本次连接"有意义，断开后下次连上要重新等一份。
            inner.truth_seen = false;
        }
        self.dispatch(events);
        self.stop_session_for_device();
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            inner.facts = None;
            inner.estimator = None;
            self.change_state(&mut inner, &mut events, State::Idle, reason);
        }
        eprintln!("[router] router.{reason}");
        self.dispatch(events);
    }

    /// 急停（Ctrl+Alt+Q）：立即交还输入，但保持 Router 线程可用。
    pub fn emergency_stop(&self) {
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            if inner.state == State::Captured {
                self.begin_return(&mut inner, &mut events, "panic", false, None);
            }
            if inner.state != State::Idle {
                self.change_state(&mut inner, &mut events, State::Idle, "panic");
            }
            self.release_mask("panic");
            // P0·A10：急停的最后一组全松必须排在所有旧报文之后。
            self.clear_send_queue();
            self.send_keyboard_zero();
            self.send_mouse_release();
            self.reset_keymap(&mut inner);
            inner.arm_accum = 0.0;
            inner.overflow = 0.0;
        }
        self.dispatch(events);
    }

    /// 更新平板摆位；CAPTURED 期间调用只影响下一次接管。
    pub fn set_placement(&self, placement: Placement) {
        {
            let mut inner = self.lock_inner();
            inner.placement = Some(placement.clone());
            inner.arm_segment = None;
            inner.arm_monitor = None;
        }
        eprintln!(
            "[router] router.placement edge={} span={}..{} offset={:.3}",
            placement.segment.edge.as_str(),
            placement.segment.span_start,
            placement.segment.span_end,
            placement.offset
        );
    }

    /// 手动接管/交还（设置页"立即连接"按钮与托盘菜单共用）。
    pub fn toggle_manual(&self) {
        let mut events: Vec<RouterEvent> = Vec::new();
        let outcome = {
            let mut inner = self.lock_inner();
            self.toggle_manual_locked(&mut inner, &mut events)
        };
        if let Err(err) = outcome {
            eprintln!(
                "[router] router.manual_failed code={} detail={}",
                err.code(),
                err.detail()
            );
            let mut inner = self.lock_inner();
            self.fault(
                &mut inner,
                &mut events,
                err.code(),
                &format!("手动接管失败: {}", err.detail()),
            );
        }
        self.dispatch(events);
    }

    /// toggle_manual 的锁内部分。
    fn toggle_manual_locked(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
    ) -> Result<(), RouterError> {
        if inner.stopped {
            return Ok(());
        }
        match inner.state {
            State::Returning => return Ok(()),
            State::Captured => {
                inner.manual = false;
                self.begin_return(inner, events, "manual", true, None);
                return Ok(());
            }
            State::Fault => {
                self.change_state(inner, events, State::Idle, "manual");
            }
            State::Idle | State::Arming => {}
        }
        let placement = match inner.placement.clone() {
            Some(placement) => placement,
            None => {
                eprintln!("[router] router.manual.no_placement");
                return Ok(());
            }
        };
        let monitor = match self.monitor_for_handle(placement.segment.monitor_handle) {
            Some(monitor) => monitor,
            None => {
                eprintln!("[router] router.manual.no_monitor");
                return Ok(());
            }
        };
        inner.manual = true;
        inner.arm_segment = Some(placement.segment);
        inner.arm_monitor = Some(monitor);
        self.enter_captured(inner, events, "manual")
    }

    /// 把平板指针重新归中（GUI 诊断按钮）；CAPTURED 时用 warp 连发。
    pub fn resync_pointer(&self) {
        let mut events: Vec<RouterEvent> = Vec::new();
        let outcome = {
            let mut inner = self.lock_inner();
            self.resync_pointer_locked(&mut inner)
        };
        if let Err(err) = outcome {
            eprintln!(
                "[router] router.resync_failed code={} detail={}",
                err.code(),
                err.detail()
            );
            let mut inner = self.lock_inner();
            self.fault(
                &mut inner,
                &mut events,
                err.code(),
                &format!("归中失败: {}", err.detail()),
            );
        }
        self.dispatch(events);
    }

    /// resync_pointer 的锁内部分。
    fn resync_pointer_locked(&self, inner: &mut Inner) -> Result<(), RouterError> {
        if inner.stopped {
            return Ok(());
        }
        self.ensure_estimator(inner)?;
        let mut estimator = match inner.estimator {
            Some(estimator) => estimator,
            None => return Ok(()),
        };
        if inner.state == State::Captured {
            let (target_x, target_y) = estimator.center();
            let reports = estimator.warp_to(target_x, target_y);
            // warp 只能发整数步，会留下 <1 的残差；内部坐标对齐精确中心。
            estimator.reset(None, None);
            inner.estimator = Some(estimator);
            self.enqueue_burst(&reports);
            rdebug!("router.resync reports={}", reports.len());
        } else {
            estimator.reset(None, None);
            inner.estimator = Some(estimator);
        }
        Ok(())
    }

    // -- 指针校准 ----------------------------------------------------------

    /// 开始指针校准：把平板指针顶到左上角，清零计数，必要时代为接管。
    ///
    /// 之后用户在平板上**向下**推，我们累计真正发出去的 HID 计数；交还 PC 时
    /// （`begin_return`）计数窗口结束。px/count = 平板高 / 累计计数。
    pub fn calibrate_begin(&self) -> Result<CalibrationState, RouterError> {
        if self.lock_inner().state != State::Captured {
            self.toggle_manual();
            if self.lock_inner().state != State::Captured {
                return Err(RouterError::device_offline(
                    "开始校准需要先接管控件：请先连接平板",
                ));
            }
        }
        {
            let mut inner = self.lock_inner();
            self.ensure_estimator(&mut inner)?;
            let mut estimator = match inner.estimator {
                Some(estimator) => estimator,
                None => return Err(RouterError::unexpected("校准缺少 estimator")),
            };
            // 2.6.0：顶到左上角改用**小计数**报文（每轴 7/条），不再用 14 条 ±127 ——
            // 实测 CGA-W00 会把 127 计数/条的长串截断到六条左右，顶边不成立，
            // 校准量出来的 px/count 就跟着偏（起点根本不是左上角）。
            let reports = Self::home_pin_reports(&estimator);
            // 这一串按构造必然越过左上角，模型可以直接钉在 (0,0)。
            estimator.sync_to(0.0, 0.0);
            inner.estimator = Some(estimator);
            // 校准刚接管时留下的入口限速与纠偏会削掉/污染用户向下推的计数。
            inner.entry_speed = None;
            inner.entry_fix = None;
            inner.entry_warp = None;
            inner.entry_user_counts = (0, 0);
            inner.entry_user_model = (0.0, 0.0);
            inner.entry_fix_synced = false;
            inner.entry_fix_trusted = false;
            self.enqueue_burst(&reports);
            inner.calib_active = true;
            inner.calib_dx = 0;
            inner.calib_dy = 0;
            rdebug!("router.calib.begin reports={}", reports.len());
        }
        Ok(self.calibrate_state())
    }

    /// 读取校准读数（前端轮询；active=false 表示计数窗口已结束）。
    pub fn calibrate_state(&self) -> CalibrationState {
        let inner = self.lock_inner();
        let (width, height) = match inner.estimator.as_ref() {
            Some(estimator) => (estimator.width(), estimator.height()),
            None => (0, 0),
        };
        CalibrationState {
            active: inner.calib_active,
            captured: inner.state == State::Captured,
            counts_x: inner.calib_dx,
            counts_y: inner.calib_dy,
            width,
            height,
        }
    }

    /// 结束（或取消）校准的计数窗口；读数保留。
    pub fn calibrate_end(&self) -> CalibrationState {
        {
            let mut inner = self.lock_inner();
            inner.calib_active = false;
        }
        self.calibrate_state()
    }

    // -- RawInput ----------------------------------------------------------

    /// RawInput 线程入口；绝不向调用方抛异常。
    pub fn on_raw(&self, ev: &RawDelta) {
        // 诊断：首条原始事件打一行，用来判断"接管后平板指针不动"是不是
        // 因为 PC 侧根本没收到 Raw Input（RDP/钩子/注册失败都会是这种表现）。
        // 之后只在 PADLEND_ROUTER_DEBUG 打开时每 5000 条打一次：默认 1kHz 输入
        // 下原来每 500 条一行（2 行/s）会把 service.log 撑大，stderr 变慢时还会
        // 反压输入线程；这里不再在热路径上无条件格式化。
        static RAW_SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seen = RAW_SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if raw_seen_is_report_point(seen, router_debug_enabled()) {
            eprintln!(
                "[router] raw.seen n={seen} dx={} dy={} buttons={:#04x} wheel={} absolute={}",
                ev.dx, ev.dy, ev.buttons, ev.wheel, ev.absolute
            );
        }
        // 2.2.0：GetCursorPos 在拿 Inner 锁之前查完，输入线程持锁期间不再做
        // Win32 调用；锁只保护状态迁移。
        let cursor = self.desktop.cursor_pos();
        let mut events: Vec<RouterEvent> = Vec::new();
        let outcome = {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            self.metrics.record_raw(1);
            self.on_raw_locked(&mut inner, &mut events, ev, cursor)
        };
        if let Err(err) = outcome {
            eprintln!(
                "[router] router.raw_failed code={} detail={}",
                err.code(),
                err.detail()
            );
            let mut inner = self.lock_inner();
            self.fault(
                &mut inner,
                &mut events,
                err.code(),
                &format!("处理鼠标输入失败: {}", err.detail()),
            );
        }
        self.dispatch(events);
    }

    /// on_raw 的锁内部分（对应 Python _on_raw_locked）。
    fn on_raw_locked(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        ev: &RawDelta,
        cursor: CursorQuery,
    ) -> Result<(), RouterError> {
        let previous_buttons = inner.buttons;
        inner.buttons = ev.buttons;
        if inner.buttons != previous_buttons {
            rdebug!("cap.btn buttons=0x{:02x}", inner.buttons);
            if inner.state == State::Captured {
                let diagnosis =
                    std::panic::catch_unwind(AssertUnwindSafe(|| self.mask.diagnose()));
                match diagnosis {
                    Ok(text) => rdebug!("cap.cursor {text}"),
                    Err(_) => rdebug!("cap.cursor failed"),
                }
            }
        }
        self.track_pc_cursor(inner, ev, cursor);
        // 2.5.x：贴边前预热朝向事实（转屏后立刻压线的入口边错位，见 ORIENTATION_POLL_S）。
        if inner.state == State::Idle {
            self.prewarm_orientation(inner, ev);
        }
        match inner.state {
            State::Fault => Ok(()),
            State::Returning => {
                if self.clock.now() >= inner.return_deadline {
                    self.change_state(inner, events, State::Idle, "debounce");
                    if let CursorQuery::Position(x, y) = cursor {
                        inner.pc_cursor = Some((x, y));
                    }
                }
                Ok(())
            }
            State::Idle => self.maybe_arm(inner, events, ev),
            State::Arming => self.update_arm(inner, events, ev),
            State::Captured => self.handle_captured(inner, events, ev),
        }
    }

    /// 跟踪 PC 绝对光标（对应 Python _track_pc_cursor）。
    fn track_pc_cursor(&self, inner: &mut Inner, ev: &RawDelta, cursor: CursorQuery) {
        match cursor {
            CursorQuery::Position(x, y) => {
                inner.pc_cursor = Some((x, y));
                return;
            }
            CursorQuery::Unavailable => {
                if inner.pc_cursor.is_none() {
                    inner.pc_cursor = Some(self.default_cursor());
                }
                return;
            }
            CursorQuery::Unsupported => {}
        }
        if inner.pc_cursor.is_none() {
            inner.pc_cursor = Some(self.default_cursor());
        }
        let (x, y) = inner.pc_cursor.unwrap_or((0, 0));
        inner.pc_cursor = Some(self.clamp_to_desktop(x + ev.dx, y + ev.dy));
    }

    /// 查询 PC 光标绝对坐标；无查询能力时返回 None。
    fn query_cursor_pos(&self) -> Option<(i32, i32)> {
        match self.desktop.cursor_pos() {
            CursorQuery::Position(x, y) => Some((x, y)),
            CursorQuery::Unavailable | CursorQuery::Unsupported => None,
        }
    }

    /// 虚拟桌面中心（Python _default_cursor）。
    fn default_cursor(&self) -> (i32, i32) {
        let rect = self.bounding_box();
        let (center_x, center_y) = rect.center();
        (trunc_i32(center_x), trunc_i32(center_y))
    }

    /// 把坐标夹到虚拟桌面内（Python _clamp_to_desktop）。
    fn clamp_to_desktop(&self, x: i32, y: i32) -> (i32, i32) {
        let rect = self.bounding_box();
        if rect.empty() {
            return (x, y);
        }
        (
            x.clamp(rect.left, rect.right - 1),
            y.clamp(rect.top, rect.bottom - 1),
        )
    }

    /// 桌面并集（Python _bounding_box）。
    fn bounding_box(&self) -> Rect {
        self.desktop.bounding_box()
    }

    // -- 边缘 / ARMING -----------------------------------------------------

    /// 贴边前预热朝向事实（2.5.x）。
    ///
    /// 三个条件同时满足才叫醒朝向线程：有摆位、这次移动是朝贴边那一侧推的
    /// （外法线点积 > 0，沿边滑动不算）、光标已经落在该边线
    /// ORIENTATION_PREWARM_PX 以内。调用方在 1kHz 的鼠标路径上，这里只做几次
    /// 整数比较 + 一次桌面段查询；真正会不会排 dumpsys 由会话按
    /// ORIENTATION_REFRESH_MIN_GAP_S 决定。
    fn prewarm_orientation(&self, inner: &Inner, ev: &RawDelta) {
        let Some(placement) = inner.placement.as_ref() else {
            return;
        };
        let (nx, ny) = placement.segment.edge.outward_normal();
        if ev.dx * nx + ev.dy * ny <= 0 {
            return;
        }
        let Some((x, y)) = inner.pc_cursor else {
            return;
        };
        let near = self.desktop.segments_at(x, y, ORIENTATION_PREWARM_PX);
        let approaching = near.iter().any(|segment| {
            segment.monitor_handle == placement.segment.monitor_handle
                && segment.edge == placement.segment.edge
        });
        if approaching {
            rdebug!("arm.prewarm pc=({x},{y}) d=({},{})", ev.dx, ev.dy);
            let _ = self.session.refresh_orientation();
        }
    }

    /// IDLE 边缘监测（对应 Python _maybe_arm_locked）。
    fn maybe_arm(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        ev: &RawDelta,
    ) -> Result<(), RouterError> {
        let placement = match inner.placement.clone() {
            Some(placement) => placement,
            None => {
                rdebug!("arm.skip placement=none");
                return Ok(());
            }
        };
        let (x, y) = inner.pc_cursor.unwrap_or_else(|| self.default_cursor());
        let segments = self.segments_at(x, y);
        if segments.is_empty() {
            return Ok(());
        }
        if let Err(err) = self.ensure_estimator(inner) {
            rdebug!("arm.skip estimator code={}", err.code());
            return Ok(());
        }
        let estimator = match inner.estimator {
            Some(estimator) => estimator,
            None => return Ok(()),
        };
        let anchor = match self.monitor_for_handle(placement.segment.monitor_handle) {
            Some(monitor) => monitor,
            None => {
                rdebug!("arm.skip anchor");
                return Ok(());
            }
        };
        let tablet = tablet_footprint(
            &placement.segment,
            &anchor,
            placement.offset,
            estimator.width(),
            estimator.height(),
            placement.scale,
        );
        let mut contacts: Vec<EdgeSegment> = Vec::new();
        for segment in &segments {
            let monitor = match self.monitor_for_handle(segment.monitor_handle) {
                Some(monitor) => monitor,
                None => continue,
            };
            let along = if segment.edge.is_vertical() {
                f64::from(y)
            } else {
                f64::from(x)
            };
            if segment_contacts_tablet(segment, &monitor, &tablet, along) {
                contacts.push(*segment);
            }
        }
        if contacts.is_empty() {
            rdebug!(
                "arm.skip contacts=0 pc=({x},{y}) segs={} tablet=({:.0},{:.0},{:.0},{:.0})",
                segments.len(),
                tablet.left,
                tablet.top,
                tablet.right,
                tablet.bottom
            );
            return Ok(());
        }
        let chosen = match self.resolve_corner(inner, &contacts, (ev.dx, ev.dy)) {
            Some(chosen) => chosen,
            None => return Ok(()),
        };
        let (nx, ny) = chosen.edge.outward_normal();
        if ev.dx * nx + ev.dy * ny <= 0 {
            return Ok(());
        }
        let monitor = match self.monitor_for_handle(chosen.monitor_handle) {
            Some(monitor) => monitor,
            None => return Ok(()),
        };
        inner.arm_segment = Some(chosen);
        inner.arm_monitor = Some(monitor);
        inner.arm_deadline = self.clock.now() + self.cfg().motion.arm_window_ms.max(0) as f64 / 1000.0;
        inner.arm_accum = 0.0;
        inner.manual = false;
        if self.change_state(inner, events, State::Arming, "arm") {
            rdebug!(
                "arm.start edge={} pc=({x},{y}) d=({},{})",
                chosen.edge.as_str(),
                ev.dx,
                ev.dy
            );
        }
        Ok(())
    }

    /// ARMING 观察窗（对应 Python _update_arm_locked）。
    fn update_arm(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        ev: &RawDelta,
    ) -> Result<(), RouterError> {
        let placement = match inner.placement.clone() {
            Some(placement) => placement,
            None => {
                self.arm_fail(inner, events, "placement_lost");
                return Ok(());
            }
        };
        let active = match inner.arm_segment {
            Some(segment) => segment,
            None => {
                self.arm_fail(inner, events, "placement_lost");
                return Ok(());
            }
        };
        let now = self.clock.now();
        if let Some(outcome) = self.check_arm_timeout(inner, events, now) {
            return outcome;
        }
        let (x, y) = inner.pc_cursor.unwrap_or_else(|| self.default_cursor());
        let segments = self.segments_at(x, y);
        let mut still_touching = false;
        let monitor = self.monitor_for_handle(active.monitor_handle);
        let anchor = self.monitor_for_handle(placement.segment.monitor_handle);
        if let (Some(monitor), Some(estimator), Some(anchor)) = (monitor, inner.estimator, anchor) {
            let tablet = tablet_footprint(
                &placement.segment,
                &anchor,
                placement.offset,
                estimator.width(),
                estimator.height(),
                placement.scale,
            );
            let along = if active.edge.is_vertical() {
                f64::from(y)
            } else {
                f64::from(x)
            };
            still_touching = segments.iter().any(|segment| {
                !Self::segment_differs(segment, &active)
                    && segment_contacts_tablet(segment, &monitor, &tablet, along)
            });
        }
        if !still_touching {
            self.arm_fail(inner, events, "left_edge");
            return Ok(());
        }
        let (nx, ny) = active.edge.outward_normal();
        if ev.dx * nx + ev.dy * ny < 0 {
            self.arm_fail(inner, events, "reverse");
            return Ok(());
        }
        inner.arm_accum += f64::from(ev.dx.abs() + ev.dy.abs());
        if inner.arm_accum >= self.cfg().motion.arm_px.max(1) as f64 {
            inner.arm_accum = 0.0;
            return self.enter_captured(inner, events, "arm");
        }
        Ok(())
    }

    /// 两个外轮廓边段是否指同一条边（Python _segment_differs 取反）。
    fn segment_differs(left: &EdgeSegment, right: &EdgeSegment) -> bool {
        left.monitor_handle != right.monitor_handle
            || left.span_start != right.span_start
            || left.span_end != right.span_end
    }

    /// ARMING 观察窗超时判定（update_arm 与 supervisor tick 共用，P1-11）。
    ///
    /// 语义与 Python 的 _update_arm_locked 超时分支一致：观察窗已过且仍有慢推累计
    /// （≥ slow_px）视为有意穿边，直接进 CAPTURED；否则判超时回 IDLE
    /// （原因 `arm:timeout`）。
    ///
    /// 返回 `None` 表示尚未超时（或当前不在 ARMING），调用方继续正常流程；
    /// `Some(outcome)` 已经把状态迁移做掉，update_arm 应直接返回该结果。
    fn check_arm_timeout(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        now: f64,
    ) -> Option<Result<(), RouterError>> {
        if inner.state != State::Arming || now <= inner.arm_deadline {
            return None;
        }
        let arm_px = self.cfg().motion.arm_px;
        let slow_px = (C::ARM_SLOW_PX as i64).min((arm_px / 2).max(1));
        if inner.arm_accum >= slow_px as f64 {
            inner.arm_accum = 0.0;
            return Some(self.enter_captured(inner, events, "arm_slow"));
        }
        self.arm_fail(inner, events, "timeout");
        Some(Ok(()))
    }

    /// ARMING 失败：回 IDLE 并带上 arm:<原因>（对应 Python _arm_fail_locked）。
    fn arm_fail(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>, reason: &str) {
        eprintln!(
            "[router] arm.fail reason={reason} accum={:.1}",
            inner.arm_accum
        );
        inner.arm_accum = 0.0;
        inner.arm_segment = None;
        inner.arm_monitor = None;
        self.change_state(inner, events, State::Idle, &format!("arm:{reason}"));
    }

    /// 命中当前光标位置的外轮廓边段（Python _segments_at）。
    fn segments_at(&self, x: i32, y: i32) -> Vec<EdgeSegment> {
        let band = self.cfg().motion.edge_band_px.max(0);
        self.desktop.segments_at(x, y, band as i32)
    }

    /// 角落裁决（对应 Python _resolve_corner_locked）。
    fn resolve_corner(
        &self,
        inner: &Inner,
        segments: &[EdgeSegment],
        delta: (i32, i32),
    ) -> Option<EdgeSegment> {
        if segments.is_empty() {
            return None;
        }
        if let Some(chosen) = self
            .desktop
            .resolve_corner(segments, delta, self.corner_priority(inner))
        {
            return Some(chosen);
        }
        if segments.len() == 1 {
            Some(segments[0])
        } else {
            None
        }
    }

    /// 角落优先边：摆位优先，其次配置（Python _corner_priority）。
    fn corner_priority(&self, inner: &Inner) -> Option<Edge> {
        self.corner_priority_from(inner.placement.as_ref(), true)
    }

    /// 角落优先边的唯一取值来源。
    ///
    /// `placed_falls_back_to_config` 决定"有摆位但没写偏好"时是否退回配置边：
    /// - 角落裁决退回配置边（Python _corner_priority，界面设置照常生效）；
    /// - 重锚定保留 `None`，不把配置边写进新摆位；否则拓扑变化一次，界面上
    ///   原本"无偏好"的 corner_priority 会突然变成具体边。
    fn corner_priority_from(
        &self,
        placement: Option<&Placement>,
        placed_falls_back_to_config: bool,
    ) -> Option<Edge> {
        match placement {
            Some(placement) => match placement.corner_priority {
                Some(edge) => Some(edge),
                None if placed_falls_back_to_config => self.config_edge_opt(),
                None => None,
            },
            None => self.config_edge_opt(),
        }
    }

    /// 配置里的吸附边（解析失败返回 None）。
    fn config_edge_opt(&self) -> Option<Edge> {
        self.cfg().placement.edge.parse::<Edge>().ok()
    }

    /// 配置里的吸附边（解析失败回退 RIGHT，对应 Python _config_edge）。
    fn config_edge_or_right(&self) -> Edge {
        self.config_edge_opt().unwrap_or(Edge::Right)
    }

    // -- 显示器查询 --------------------------------------------------------

    /// 当前显示器快照（Python _monitors）。
    ///
    /// 2.2.0：缓存成 Arc，热路径只克隆指针；刷新点只有 `start_prepare` 和
    /// `check_desktop`（每 2s 的 supervisor tick），不会每个 Raw Input 事件都
    /// 让桌面端口 `to_vec()` 一次（旧实现每个显示器还要克隆 device String）。
    fn monitors(&self) -> Arc<Vec<MonitorInfo>> {
        let cached = lock_mutex(&self.monitors_cache);
        if let Some(monitors) = cached.as_ref() {
            return Arc::clone(monitors);
        }
        drop(cached);
        let monitors = Arc::new(self.desktop.monitors());
        let mut cached = lock_mutex(&self.monitors_cache);
        if let Some(existing) = cached.as_ref() {
            return Arc::clone(existing);
        }
        *cached = Some(Arc::clone(&monitors));
        monitors
    }

    /// 丢弃缓存并重新向桌面端口要一份（拓扑刷新/启动时用）。
    fn reload_monitors(&self) -> Arc<Vec<MonitorInfo>> {
        let monitors = Arc::new(self.desktop.monitors());
        *lock_mutex(&self.monitors_cache) = Some(Arc::clone(&monitors));
        monitors
    }

    /// 按句柄查显示器（Python _monitor_for_handle）。
    fn monitor_for_handle(&self, handle: i64) -> Option<MonitorInfo> {
        self.monitors()
            .iter()
            .find(|monitor| monitor.handle == handle)
            .cloned()
    }

    /// 显示器签名（用于发现拓扑变化；Python _monitor_signature）。
    fn monitor_signature(&self) -> Vec<(i64, Rect)> {
        self.reload_monitors()
            .iter()
            .map(|monitor| (monitor.handle, monitor.rect))
            .collect()
    }

    /// 主显示器；没有标记 primary 时取第一个（Python _primary_monitor）。
    fn primary_monitor(&self) -> Option<MonitorInfo> {
        let monitors = self.monitors();
        if let Some(primary) = monitors.iter().find(|monitor| monitor.primary) {
            return Some(primary.clone());
        }
        monitors.first().cloned()
    }

    /// 读取会话当前设备事实（Python _read_facts）。
    fn read_facts(&self) -> Option<DeviceFacts> {
        self.session.facts()
    }

    /// 惰性创建估计器（对应 Python _ensure_estimator_locked）。
    fn ensure_estimator(&self, inner: &mut Inner) -> Result<(), RouterError> {
        let facts = match inner.facts.clone().or_else(|| self.read_facts()) {
            Some(facts) => facts,
            None => {
                return Err(RouterError::device_offline(
                    "尚无设备信息；连接由 supervisor 线程异步完成",
                ))
            }
        };
        // 无论估计器是否已经存在，都要保证 warp_ratio 对应当前设备（连接成功时
        // inner.facts 通常已被先写入，旧实现因此永远读不到落盘比例）。
        self.ensure_warp_ratio(inner, &facts.serial);
        if inner.estimator.is_some() {
            return Ok(());
        }
        let (width, height) = (facts.width, facts.height);
        if width <= 0 || height <= 0 {
            return Err(RouterError::handshake_failed(format!(
                "非法设备尺寸 {width}x{height}"
            )));
        }
        // 校准值优先：Android 指针速度让真实比例与 xscale 差一倍以上（PITFALLS 19/20）。
        let mut estimator = CursorEstimator::new(width, height, self.model_scale(facts.xscale_or_one()))?;
        estimator.reset(None, None);
        inner.facts = Some(facts);
        inner.estimator = Some(estimator);
        Ok(())
    }

    /// 按设备 serial 懒加载落盘的入口 warp 比例；同一台设备已加载则不重复读盘。
    fn ensure_warp_ratio(&self, inner: &mut Inner, serial: &str) {
        if inner.warp_ratio_serial.as_deref() == Some(serial) {
            return;
        }
        inner.warp_ratio = None;
        inner.warp_ratio_serial = Some(serial.to_string());
        if let Some(ratio) = self.session.load_warp_ratio(serial) {
            inner.warp_ratio = Some(ratio);
            rdebug!("cap.warp_ratio load serial={serial} ratio={ratio:.2}");
        }
    }

    /// 发一行键盘全零报告（交还/急停）。
    fn send_keyboard_zero(&self) {
        if let Err(err) = self.session.send_key(0, &[]) {
            rdebug!("router.keyboard_zero_skipped code={}", err.code());
        }
    }

    /// 补一条"全松"鼠标报告（绕过发送队列，与 Python 一致）。
    fn send_mouse_release(&self) {
        if let Err(err) = self.session.send_mouse(0, 0, 0, 0) {
            rdebug!("router.mouse_release_skipped code={}", err.code());
        }
    }

    /// 释放遮罩（异常只记录，对应 Python _release_mask）。
    fn release_mask(&self, reason: &str) {
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| self.mask.release()));
        if outcome.is_err() {
            eprintln!("[router] router.mask_release_failed reason={reason}");
        }
    }

    /// 清空键位表状态（对应 Python _reset_keymap_locked）。
    fn reset_keymap(&self, inner: &mut Inner) {
        let keymap = match inner.keymap.clone() {
            Some(keymap) => keymap,
            None => return,
        };
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| keymap.reset()));
        if outcome.is_err() {
            eprintln!("[router] keymap.reset 失败");
        }
    }

    /// 设置系统光标绝对坐标（session → desktop → Win32 回退）。
    fn set_pc_cursor(&self, position: (i32, i32)) {
        if self.session.set_cursor_pos(position.0, position.1) {
            return;
        }
        if self.desktop.set_cursor_pos(position.0, position.1) {
            return;
        }
        fallback_set_cursor_pos(position.0, position.1);
    }

    /// 状态迁移的唯一写入口（对应 Python _change_state）。
    fn change_state(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        destination: State,
        reason: &str,
    ) -> bool {
        let old = inner.state;
        if destination == old {
            return false;
        }
        if !can_transition(old, destination) {
            eprintln!(
                "[router] router.illegal_transition {}->{} reason={}",
                old.as_str(),
                destination.as_str(),
                reason
            );
            if destination != State::Fault {
                self.fault(
                    inner,
                    events,
                    ErrorCode::Unexpected,
                    &format!(
                        "非法状态迁移 {}->{} ({})",
                        old.as_str(),
                        destination.as_str(),
                        reason
                    ),
                );
            }
            return false;
        }
        inner.state = destination;
        if old != destination {
            // 2.0.2：接管期间让会话停掉后台的 dumpsys 轮询（它会卡 system_server 的输入派发）。
            self.session.set_capturing(destination == State::Captured);
        }
        if destination != State::Captured {
            inner.arm_accum = 0.0;
        }
        if destination == State::Idle {
            inner.arm_segment = None;
            inner.arm_monitor = None;
        }
        rdebug!(
            "router.state {}->{} reason={}",
            old.as_str(),
            destination.as_str(),
            reason
        );
        events.push(RouterEvent::State(old, destination, reason.to_string()));
        true
    }

    /// 进入 FAULT：释放遮罩、停键盘、保留输入回流（I3）。
    fn fault(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        code: ErrorCode,
        detail: &str,
    ) {
        let was_captured = inner.state == State::Captured;
        if inner.state != State::Fault {
            self.change_state(
                inner,
                events,
                State::Fault,
                &format!("fault:{}", code.as_str()),
            );
        }
        inner.arm_accum = 0.0;
        inner.overflow = 0.0;
        // P0·A10：故障后不再补发任何排队报文（全松之后出现旧按键 = 平板粘键）。
        self.clear_send_queue();
        self.release_mask("fault");
        if was_captured {
            self.send_keyboard_zero();
            self.send_mouse_release();
            self.reset_keymap(inner);
        }
        inner.reconnect_attempt = 0;
        inner.write_failures = 0;
        inner.next_reconnect_at = self.clock.now() + C::RECONNECT_BACKOFF_S[0];
        eprintln!(
            "[router] state.fault code={} detail={detail}",
            code.as_str()
        );
    }

    /// stop()/急停/设备切换的公共清理（对应 Python _abort_capture_locked）。
    fn abort_capture(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>, reason: &str) {
        match inner.state {
            State::Captured => {
                self.begin_return(inner, events, reason, false, None);
            }
            State::Idle => {}
            _ => {
                self.change_state(inner, events, State::Idle, reason);
            }
        }
        // P0·A10：中止（stop/急停/切设备）同样作废队列，全松之后再无旧报文。
        self.clear_send_queue();
        self.release_mask(reason);
        self.send_keyboard_zero();
        self.send_mouse_release();
        self.reset_keymap(inner);
        inner.arm_accum = 0.0;
        inner.overflow = 0.0;
    }

    /// 指标快照入队（锁外派发）。
    fn emit_metrics(&self, events: &mut Vec<RouterEvent>) {
        events.push(RouterEvent::Metrics(self.metrics.snapshot()));
    }

    // -- CAPTURED / RETURNING ----------------------------------------------

    /// 进入 CAPTURED（对应 Python _enter_captured_locked）。
    ///
    /// 顺序不可换：先 warp 到入口点、再 queue 全零松键、最后把 warp + pin 作为 burst 入队
    /// （PITFALLS 2.4：进入前先补发全松）。
    fn enter_captured(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        reason: &str,
    ) -> Result<(), RouterError> {
        if inner.state == State::Captured {
            return Ok(());
        }
        if inner.state == State::Idle {
            self.change_state(inner, events, State::Arming, reason);
        }
        if inner.state != State::Arming {
            return Err(RouterError::unexpected(format!(
                "无法从 {} 进入 CAPTURED",
                inner.state.as_str()
            )));
        }
        let placement = match inner.placement.clone() {
            Some(placement) => placement,
            None => return Err(RouterError::placement_invalid("未设置平板摆位")),
        };
        let segment = inner.arm_segment.unwrap_or(placement.segment);
        let anchor = match self.monitor_for_handle(placement.segment.monitor_handle) {
            Some(monitor) => monitor,
            None => {
                return Err(RouterError::placement_invalid(
                    "摆位引用的显示器已不存在",
                ))
            }
        };
        let monitor = match inner
            .arm_monitor
            .clone()
            .or_else(|| self.monitor_for_handle(segment.monitor_handle))
        {
            Some(monitor) => monitor,
            None => {
                return Err(RouterError::placement_invalid(
                    "摆位引用的显示器已不存在",
                ))
            }
        };
        // 2.5.6：入口几何按 facts 的宽高算，而 facts 只由低频轮询更新（空闲 5s、
        // 接管 60s）。转屏后 1–2s 内就压线时，贴边预热的结果还没回来（它只给
        // 100–200ms 提前量），这里就会按旧宽高算入口、落到错误的那条边上。
        // 所以进入前再按新鲜度判断一次，旧了就同步补查（有界 0.4s，一次性，
        // 不是 PITFALLS 26 那种常态轮询）；够新则直接用缓存，不跑 adb。
        // 2.6.2：新鲜度同时看 facts 和指针真值 —— 入口 warp 的起点是后者，真值
        // 被我们自己的位移报文作废时，facts 再新也换不来可靠的入口起点。
        // 2.6.3：第一次穿屏时 UHID 鼠标还没有移动过，Android 侧没有光标 sprite，
        // dumpsys 里也没有 hoveringPointers —— 入口只能靠 230 条归零扫屏。先发
        // 1 个计数把指针建出来，紧接着的补查就能读到真值，入口从真值直接 warp。
        // 2.6.6：入口不再在 Raw Input 线程上同步跑 adb。
        //
        // 2.5.6–2.6.5 在这里 fresh_entry_facts（有界 0.4s 的 dumpsys）。慢速手速
        // 下贴边预热来得及把结果送回；快速手速下预热还没回来就压线，于是入口在
        // 输入线程上阻塞几十到几百毫秒，Windows 把手的位移排队，恢复后一次性补发
        // —— 用户看到的就是「快速穿屏卡顿 + 指针瞬移」。下面的朝向/真值都有异步
        // 来源：朝向轮询 5s 一次、转屏回调、空闲期的 sync_pointer_truth；入口直接
        // 用缓存，真值缺失时按模型/短重同步处理，不再为它停住输入线程。
        if let Some(facts) = self.session.facts() {
            // 会话侧异步补查故意不回调（这里持着 Inner 锁，回调会重入死锁），
            // 所以朝向事件由这边补发，与 on_session_facts 的处理保持一致。
            if self.apply_facts(inner, events, facts.clone()) {
                events.push(RouterEvent::Orientation(facts));
                rdebug!("cap.entry facts_refreshed");
            }
        }
        self.ensure_estimator(inner)?;
        let mut estimator = match inner.estimator {
            Some(estimator) => estimator,
            None => return Err(RouterError::unexpected("进入 CAPTURED 时缺少 estimator")),
        };
        let tablet = tablet_footprint(
            &placement.segment,
            &anchor,
            placement.offset,
            estimator.width(),
            estimator.height(),
            placement.scale,
        );
        let (mut cursor_x, mut cursor_y) =
            inner.pc_cursor.unwrap_or_else(|| self.default_cursor());
        if reason == "manual" {
            if segment.edge.is_vertical() {
                cursor_x = round_ties_even_i32((tablet.left + tablet.right) / 2.0);
            } else {
                cursor_y = round_ties_even_i32((tablet.top + tablet.bottom) / 2.0);
            }
        }
        let (mut entry_x, mut entry_y) = tablet_entry_point(
            &segment,
            &tablet,
            f64::from(cursor_x),
            f64::from(cursor_y),
            estimator.width(),
            estimator.height(),
        );
        // 2.5.1：入口先把“沿边轴”顶到最近的已知边，再 warp。
        // 法线轴由 warp 后的 pin 顶满；沿边轴此前从不重同步，估计器一旦漂移
        // （旋转复位、校准、丢包、真实 px/count 偏差）就会把入口点送错，
        // 表现为“从屏幕上方穿过去，平板指针却出现在下方”。这里用一个
        // 2 倍屏宽的 burst 把沿边轴压到边上，把模型坐标也设到该边，
        // 之后的 warp 只走已知的短距离，误差不再累积。
        let entry_edge = segment.edge.opposite();
        let mut reports;
        let resync_count;
        // 2.6.3：只统计 warp 自己的计数（不含归零扫角）。home pin 的 230 条如果
        // 算进 anchor (0,0) 的位移里，会把比例学成 1/3 左右，下一次 warp 过冲。
        let warp_counts;
        // 2.6.4：入口比例只来自实测（warp_ratio，按设备落盘）。还没测到之前
        // 用固定中位数兜底即可 —— 2.5.7 的 motion.warp_gain 旋钮只是让用户
        // 手工猜这个值，系统能自己测之后就是多余配置，已删除。
        let warp_measured = matches!(inner.warp_ratio, Some(ratio) if ratio > 0.0);
        let warp_gain = match inner.warp_ratio {
            Some(ratio) if ratio > 0.0 => {
                (ratio / estimator.xscale()).max(C::WARP_GAIN_MIN)
            }
            _ => C::WARP_GAIN_DEFAULT,
        };
        // 入口时的真值（None = 这次是"归零扫屏"进去的，学不了放大倍率）。
        let mut entry_truth: Option<(f64, f64)> = None;
        // 2.7.1：沿边就地锚定是否成立（见下面 S1 分支与 entry_fix_trusted 的赋值）。
        let mut anchored = false;
        if reason == "manual" {
            // 手动接管（Ctrl+Ctrl/托盘）不重同步：入口固定在平板边中点，
            // 估计器刚 reset 到中点，沿边无需长距离搬运；保持 2.5.0 的
            // 报文序列，也避免每次手动接管都让平板指针扫一遍屏幕。
            reports = Self::warp_to_entry(&mut estimator, entry_x, entry_y, false, warp_gain);
            resync_count = 0;
            warp_counts = Self::sum_reports(&reports);
        } else {
            // 2.6.0：真值优先。空闲轮询（`dumpsys input` 顺带采）只要没被我们自己
            // 的报文作废，就给出平板指针的绝对位置；对齐之后直接从那儿 warp 到入口，
            // 不再"大计数顶边"。原因是实测（HONOR CGA-W00）：127 计数/条的长串会被
            // Android 截断到 ~6 条，顶边根本不成立 —— 模型以为指针在边上、真实指针
            // 还在中间，warp 于是落到随机位置，用户看到"先出现在中间、再跳到最下面"。
            let home = if let Some((truth_x, truth_y)) =
                self.session.pointer_truth(C::POINTER_FACT_MAX_AGE_S)
            {
                estimator.sync_to(truth_x, truth_y);
                entry_truth = Some((truth_x, truth_y));
                inner.truth_seen = true;
                // 2.7.0（S1）：指针确实停在入口边上时，沿边轴就地锚定。
                //
                // 入口目标本来由 PC 光标在显示器边上的位置绝对映射得到，平板指针
                // 却停在上一次出口把它顶住的边上，两者沿边可以相差整条宽度。UHID
                // 只能发相对报文，于是入口会把这段差拆成几十条报文沿边扫过去
                // （PITFALLS 51）。有真值且指针就在边上时，沿边轴直接取真值，只走
                // 法线轴：入口没有可见的扫动，也不会把 Android 的速度估计加热成
                // 进入后几百毫秒的加速放大。
                let normal_gap = if entry_edge.is_vertical() {
                    (entry_x - truth_x).abs()
                } else {
                    (entry_y - truth_y).abs()
                };
                if normal_gap <= C::ENTRY_ALONG_SNAP_NORMAL_PX {
                    if entry_edge.is_vertical() {
                        entry_y = truth_y.clamp(0.0, estimator.raw_height() - 1.0);
                    } else {
                        entry_x = truth_x.clamp(0.0, estimator.raw_width() - 1.0);
                    }
                    // 落点 == 真值位置：开环没有搬运误差可纠，纠偏按可信收手
                    // （见下方 entry_fix_trusted 的赋值）。
                    anchored = true;
                    rdebug!(
                        "cap.entry snap along truth=({truth_x:.1},{truth_y:.1}) gap={normal_gap:.1} landing=({entry_x:.1},{entry_y:.1}) warp_gain={warp_gain:.2}"
                    );
                } else {
                    rdebug!(
                        "cap.entry truth=({truth_x:.1},{truth_y:.1}) target=({entry_x},{entry_y}) gap={normal_gap:.1} warp_gain={warp_gain:.2} ratio={:?}",
                        inner.warp_ratio
                    );
                }
                Vec::new()
            } else if estimator.synced {
                // 2.6.6：空闲期 sync_pointer_truth 已经把模型钉在真值上，直接用
                // 它当起点。以前这里会发 230 条 (0,0) 归零扫角；横屏下 panel
                // (0,0) 经 panel_to_logical 正好是平板底部，用户看到的就是入口
                // 边上的指针「瞬间跳到平板底部」。
                rdebug!("cap.entry model-anchor target=({entry_x},{entry_y})");
                Vec::new()
            } else {
                // 没有可用真值、模型也还没对齐过（刚连上或刚 rebuild）：
                // 用短程的沿边轴重同步把模型认为的最近边顶到，剩下的交给 warp。
                // 这条路只有 127 计数/条、约 2 倍轴长，比 230 条对角扫角短一个
                // 数量级，也不会把指针先甩到另一个角。
                let along_target = if entry_edge.is_vertical() {
                    entry_y
                } else {
                    entry_x
                };
                let (resync, along_corner) =
                    Self::resync_along_reports(&estimator, entry_edge, along_target);
                if entry_edge.is_vertical() {
                    estimator.reset(Some(entry_x), Some(along_corner));
                } else {
                    estimator.reset(Some(along_corner), Some(entry_y));
                }
                rdebug!(
                    "cap.entry resync={} corner={along_corner:.0} target=({entry_x},{entry_y})",
                    resync.len()
                );
                resync
            };
            resync_count = home.len();
            reports = home;
            let warp = Self::warp_to_entry(&mut estimator, entry_x, entry_y, true, warp_gain);
            warp_counts = Self::sum_reports(&warp);
            reports.extend(warp);
        }
        let clip = self.clip_rect(&*inner, &segment, &monitor, &tablet);
        inner.estimator = Some(estimator);
        let shown = std::panic::catch_unwind(AssertUnwindSafe(|| self.mask.show(clip)));
        let show_error = match shown {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(format!("{err}")),
            Err(_) => Some("mask.show panic".to_string()),
        };
        if let Some(detail) = show_error {
            self.release_mask("capture_show_failed");
            return Err(RouterError::unexpected(format!("mask.show: {detail}")));
        }
        if !self.change_state(inner, events, State::Captured, reason) {
            self.release_mask("capture_transition_failed");
            return Ok(());
        }
        inner.entry_edge = Some(entry_edge);
        // 上一次接管若丢了抬起事件，旧锁存不能吞掉这一次的普通按键抬起。
        inner.capture_hotkey_vk = None;
        // 2.8.4：从这里开始 0.3s 硬限速，再用 0.5s 平滑回落到不限速。入口
        // warp/pin 已经进了发送队列，不受影响；限速只作用于用户自己在这段
        // 时间里推出来的位移，避免被 Android 已加热的速度估计放成整屏（PITFALLS 41/51）。
        inner.entry_speed = Some(EntrySpeedLimit::start(self.clock.now()));
        inner.overflow = 0.0;
        inner.last_heartbeat = None;
        inner.neutral_until_release = inner.buttons != 0;
        inner.wheel_accum = 0;
        inner.hit_logged = false;
        inner.suppress_logged = false;
        self.queue_mouse(0, 0, 0, 0);
        let pin = Self::pin_to_edge_reports(entry_edge);
        let pin_count = pin.len();
        let report_count = reports.len();
        reports.extend(pin);
        self.enqueue_burst(&reports);
        rdebug!("cap.burst queued={} pin={}", self.lock_queue().len(), pin_count);
        eprintln!(
            "[router] cap.start edge={} manual={} reports={} resync={} pin={} point=({:.0},{:.0}) buttons=0x{:02x}",
            segment.edge.as_str(),
            reason == "manual",
            report_count,
            resync_count,
            pin_count,
            entry_x,
            entry_y,
            inner.buttons
        );
        rdebug!("cap.mask {}", self.mask.diagnose());
        // 2.6.3：存档这次 warp，出口用静止后的真值学比例（用户一进来就动鼠标
        // 也会被学到；入口纠偏那条路在那种情况下会被取消）。
        inner.entry_warp = entry_truth.map(|from| EntryWarp {
            from,
            counts: warp_counts,
            along_vertical: entry_edge.is_vertical(),
        });
        inner.entry_user_counts = (0, 0);
        inner.entry_user_model = (0.0, 0.0);
        inner.entry_fix_synced = false;
        // 2.7.1：就地锚定的入口也按可信收手。锚定落点直接取自真值，没有开环
        // 搬运误差可纠；若只认 warp_ratio，「卸载清数据」把 warp_ratio_state.json
        // 删掉后（或新装机）锚定入口会掉进 0.3s 宽限，快速穿屏的尾巴位移取消
        // 不了纠偏，手一停指针就被拽回登记落点（用户看到「回拽」）。比例只影响
        // 兜底 warp（指针离边 >64px）的增益，学习样本也来自兜底 warp，不该反过来
        // 决定锚定入口的收手时机。
        inner.entry_fix_trusted = warp_measured || anchored;
        // 2.6.0：burst 排空后读真值纠正落点（平板对位移有速度放大，开环到不了准）。
        self.start_entry_fix(
            inner,
            (entry_x, entry_y),
            entry_truth,
            warp_counts,
            warp_gain,
            entry_edge.is_vertical(),
        );
        Ok(())
    }

    /// 入口前"归零"：小计数报文把指针顶到左上角，返回这些报文。
    ///
    /// 必须用 7 计数/条的小步骤：实测（HONOR CGA-W00）127 计数/条的长串会被
    /// Android 截断到六条左右，"顶到最近的边"的前提不成立 —— 模型以为指针在
    /// 边上、真实指针还在中间，warp 于是落到随机位置（PITFALLS 39）。小计数串
    /// 哪怕两百条也完整落地，跨过 (0,0) 后由 PointerController 夹住，起点按构造已知。
    fn home_pin_reports(estimator: &CursorEstimator) -> Vec<(i32, i32)> {
        let scale = if estimator.xscale() > 0.0 {
            estimator.xscale()
        } else {
            1.0
        };
        let step = C::CALIBRATION_PIN_STEP.max(1);
        let need = |axis: i32| -> usize {
            (f64::from(axis) / scale / f64::from(step)).ceil() as usize + 1
        };
        (0..need(estimator.width()).max(need(estimator.height())))
            .map(|_| (-step, -step))
            .collect()
    }

    /// 一批报文的计数合计。
    fn sum_reports(reports: &[(i32, i32)]) -> (i64, i64) {
        reports.iter().fold((0_i64, 0_i64), |acc, (dx, dy)| {
            (acc.0 + i64::from(*dx), acc.1 + i64::from(*dy))
        })
    }

    /// 2.6.1（回归 2.5.1 的语义）：把"沿边轴"顶到最近的已知边。
    ///
    /// 无真值设备（HarmonyOS）的入口只能用开环办法把某个轴变成已知量：发一条
    /// 2 倍轴长的 127 计数串，指针会被 PointerController 夹在边上，模型坐标随之
    /// 设到该边。取"最近边"是为了让串尽量短；夹紧保证多余计数不累积。
    /// 返回 (报文, 顶到的坐标)。
    fn resync_along_reports(
        estimator: &CursorEstimator,
        edge: Edge,
        target_along: f64,
    ) -> (Vec<(i32, i32)>, f64) {
        let raw_along = if edge.is_vertical() {
            estimator.raw_height()
        } else {
            estimator.raw_width()
        };
        if raw_along <= 1.0 {
            return (Vec::new(), target_along);
        }
        let last = raw_along - 1.0;
        let to_max = target_along > last / 2.0;
        let corner = if to_max { last } else { 0.0 };
        let sign = if to_max { 1 } else { -1 };
        let scale = if estimator.xscale() <= 0.0 {
            1.0
        } else {
            estimator.xscale()
        };
        let mut remaining = trunc_i32(raw_along * 2.0 / scale) + 1;
        let mut out: Vec<(i32, i32)> = Vec::new();
        while remaining > 0 {
            let step = C::HID_CLAMP.min(remaining);
            remaining -= step;
            out.push(if edge.is_vertical() {
                (0, step * sign)
            } else {
                (step * sign, 0)
            });
        }
        (out, corner)
    }

    /// warp 到入口点并补一步"贴边"残差（对应 Python _warp_to_entry）。
    fn warp_to_entry(
        estimator: &mut CursorEstimator,
        target_x: f64,
        target_y: f64,
        calibrated: bool,
        warp_gain: f64,
    ) -> Vec<(i32, i32)> {
        let mut reports = if calibrated {
            estimator.warp_to_calibrated(target_x, target_y, warp_gain)
        } else {
            estimator.warp_to(target_x, target_y)
        };
        let dx = Self::edge_settle_delta(estimator.x, target_x, estimator.raw_width());
        let dy = Self::edge_settle_delta(estimator.y, target_y, estimator.raw_height());
        if dx != 0 || dy != 0 {
            reports.push(estimator.feed(f64::from(dx), f64::from(dy), 1.0, C::HID_CLAMP));
        }
        reports
    }

    /// 目标点贴在平板边界上时，返回还要补的 1 个计数（对应 Python _edge_settle_delta）。
    fn edge_settle_delta(current: f64, target: f64, size: f64) -> i32 {
        if size <= 1.0 {
            return 0;
        }
        let last = size - 1.0;
        let on_edge = target.abs() < 1e-9 || (target - last).abs() < 1e-9;
        if !on_edge {
            return 0;
        }
        let gap = target - current;
        if gap.abs() < 1e-9 {
            return 0;
        }
        if gap > 0.0 {
            1
        } else {
            -1
        }
    }

    /// 入口边"顶满"报告（对应 Python _pin_to_edge_reports）。
    ///
    /// 2.6.0：不再发 127 计数/条的长串 —— CGA-W00 会把这种串截断到六条左右
    /// （PITFALLS 39）。warp 已经用小计数走到边上了，这里只要一点点越界量就能
    /// 让 PointerController 把指针夹在边上、让模型的边坐标精确成立。
    fn pin_to_edge_reports(edge: Edge) -> Vec<(i32, i32)> {
        let (nx, ny) = edge.outward_normal();
        let step = C::CALIBRATION_PIN_STEP.max(1);
        vec![(step * nx, step * ny); C::ENTRY_PIN_REPORTS]
    }

    /// 计算 1 像素宽的剪贴条（对应 Python _clip_rect）。
    fn clip_rect(
        &self,
        inner: &Inner,
        segment: &EdgeSegment,
        monitor: &MonitorInfo,
        tablet: &TabletRect,
    ) -> Option<Rect> {
        let (cursor_x, cursor_y) = inner.pc_cursor.unwrap_or((0, 0));
        let vertical = segment.edge.is_vertical();
        let along = if vertical { cursor_y } else { cursor_x };
        let expected_line = Self::edge_line(segment.edge, &monitor.rect);
        let mut target = monitor.clone();
        for candidate in self.monitors().iter() {
            let rect = candidate.rect;
            if Self::edge_line(segment.edge, &rect) != expected_line {
                continue;
            }
            let hit = if vertical {
                rect.top <= along && along < rect.bottom
            } else {
                rect.left <= along && along < rect.right
            };
            if hit {
                target = candidate.clone();
                break;
            }
        }
        let rect = target.rect;
        if vertical {
            let left = if segment.edge == Edge::Right {
                rect.right - 1
            } else {
                rect.left
            };
            if left < rect.left || left >= rect.right {
                return None;
            }
            let top = rect
                .top
                .max(segment.span_start)
                .max(trunc_i32(tablet.top));
            let bottom = rect
                .bottom
                .min(segment.span_end)
                .min(trunc_i32(tablet.bottom));
            if bottom <= top {
                return None;
            }
            return Some(Rect::new(left, top, left + 1, bottom));
        }
        let top = if segment.edge == Edge::Bottom {
            rect.bottom - 1
        } else {
            rect.top
        };
        if top < rect.top || top >= rect.bottom {
            return None;
        }
        let left = rect
            .left
            .max(segment.span_start)
            .max(trunc_i32(tablet.left));
        let right = rect
            .right
            .min(segment.span_end)
            .min(trunc_i32(tablet.right));
        if right <= left {
            return None;
        }
        Some(Rect::new(left, top, right, top + 1))
    }

    /// 某条边在给定矩形上的坐标（对应 Python 里按 edge 取 rect 字段）。
    fn edge_line(edge: Edge, rect: &Rect) -> i32 {
        match edge {
            Edge::Left => rect.left,
            Edge::Right => rect.right,
            Edge::Top => rect.top,
            Edge::Bottom => rect.bottom,
        }
    }

    /// 2.8.1：入口后短窗内的指针速度上限（令牌桶）；2.8.3 起窗口末尾平滑回落，
    /// 2.8.4 把回落时长延长到 0.5s。
    ///
    /// 返回本事件允许进入估计器的原始计数（f64，可以是小数）。路口四条：
    /// 1. 硬窗口 + 回落期都过了 → 原样放行，并把限速状态丢掉；
    /// 2. 按时间差补充令牌（上限 = 冲刺量），位移在预算内 → 全部放行并扣账；
    /// 3. 硬窗口内超出预算 → 按比例缩小计数（保持方向），把预算一次用完；
    /// 4. 回落期内超出预算 → 先按硬比例算出本应放行的部分，再把本应被削掉的
    ///    部分按 smoothstep 进度 s 放行：ratio = r + (1 - r) * s。
    ///
    /// 被削掉的位移**直接丢弃**：平板没收到这段位移，模型也同步少走同样距离，
    /// 两者仍然对齐；补发则会在窗口末尾变成一次瞬移（PITFALLS 37）。
    fn limit_entry_speed(
        &self,
        inner: &mut Inner,
        ev: &RawDelta,
        scale: f64,
        gain: f64,
    ) -> (f64, f64) {
        let dx = f64::from(ev.dx);
        let dy = f64::from(ev.dy);
        let Some(mut limit) = inner.entry_speed else {
            return (dx, dy);
        };
        let now = self.clock.now();
        let elapsed = now - limit.started_at;
        if elapsed >= C::ENTRY_SPEED_WINDOW_S + C::ENTRY_SPEED_RELEASE_S {
            inner.entry_speed = None;
            rdebug!("cap.speed off after={elapsed:.3}s");
            return (dx, dy);
        }
        let dt = (now - limit.last_at).max(0.0);
        limit.last_at = now;
        limit.tokens = (limit.tokens + C::ENTRY_SPEED_MAX_PX_S * dt)
            .clamp(0.0, C::ENTRY_SPEED_BURST_PX);
        // 0 比例（估计器还没对齐）会让"请求量"恒为 0，退化成不限速：按 1 处理。
        let px_per_count = if scale > 0.0 { scale } else { 1.0 };
        let want_x = dx * gain * px_per_count;
        let want_y = dy * gain * px_per_count;
        let want = (want_x * want_x + want_y * want_y).sqrt();
        if want <= limit.tokens || want <= 0.0 {
            limit.tokens = (limit.tokens - want).max(0.0);
            inner.entry_speed = Some(limit);
            return (dx, dy);
        }
        let hard = (limit.tokens / want).clamp(0.0, 1.0);
        limit.tokens = 0.0;
        let soft = limit.release_progress(now);
        inner.entry_speed = Some(limit);
        // 回落期把"本应被削掉"的那部分按 s 放行：s=0 与硬窗口完全一致，
        // s=1 等价于不再限速，所以两端切换都看不到速度台阶。
        let ratio = hard + (1.0 - hard) * soft;
        if soft > 0.0 {
            rdebug!(
                "cap.speed cut d=({dx:.1},{dy:.1}) want={want:.1}px ratio={ratio:.2} hard={hard:.2} soft={soft:.2}"
            );
        } else {
            rdebug!(
                "cap.speed cut d=({dx:.1},{dy:.1}) want={want:.1}px ratio={ratio:.2}"
            );
        }
        (dx * ratio, dy * ratio)
    }

    /// CAPTURED 状态的鼠标事件（对应 Python _handle_captured_locked）。
    fn handle_captured(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        ev: &RawDelta,
    ) -> Result<(), RouterError> {
        // 2.6.6：出口门控期间先不转发位移（门控要等一份不被自己报文作废的真值），
        // 按键/滚轮照常放行。
        if inner.exit_gate.is_some() {
            return self.handle_captured_gated(inner, ev);
        }
        let mut estimator = match inner.estimator {
            Some(estimator) => estimator,
            None => {
                return Err(RouterError::unexpected("CAPTURED 状态缺少 estimator"));
            }
        };
        if inner.buttons == 0 {
            inner.neutral_until_release = false;
        }
        let buttons = inner.effective_buttons();
        let gain = self.cfg().motion.gain;
        let clamp = self
            .cfg()
            .motion
            .hid_clamp
            .clamp(1, i64::from(C::HID_CLAMP)) as i32;
        // 2.8.4：入口后 0.3s 硬限速 + 0.5s 平滑回落。只削这里的"用户位移"：
        // 入口 burst 在进入时整批入队，不经过这里。被削掉的位移直接丢弃，不排队补发。
        let (ev_dx, ev_dy) = self.limit_entry_speed(inner, ev, estimator.xscale(), gain);
        let before_feed = estimator.position();
        let (dx, dy) = estimator.feed(ev_dx, ev_dy, gain, clamp);
        let after_feed = estimator.position();
        // 2.6.3：只累计用户移动让模型走的距离；warp 的位移由 warp_to_entry 直接
        // 写进模型，不经过这条路径，出口减掉它剩下的就是 warp 的真实位移。
        // 即使这一条被夹成 0 计数、模型内部仍有累加器位移，也必须记。
        inner.entry_user_model.0 += after_feed.0 - before_feed.0;
        inner.entry_user_model.1 += after_feed.1 - before_feed.1;
        let wheel = inner.take_wheel(ev.wheel);
        inner.estimator = Some(estimator);
        if inner.calib_active {
            // 校准只累计真正发给平板的计数（有符号，来回移动会互相抵消）。
            inner.calib_dx += i64::from(dx);
            inner.calib_dy += i64::from(dy);
        }
        if dx != 0 || dy != 0 {
            // 2.6.3：出口学比例也要排除用户自己的位移。
            inner.entry_user_counts.0 += i64::from(dx.abs());
            inner.entry_user_counts.1 += i64::from(dy.abs());
            // 2.6.2：先记下用户自己贡献的计数，学入口比例时要把它排除掉
            // （真值位移 = warp + 用户移动，只拿 warp 的计数去除会把比例学高）。
            if let Some(fix) = inner.entry_fix.as_mut() {
                fix.user_counts.0 += i64::from(dx.abs());
                fix.user_counts.1 += i64::from(dy.abs());
            }
            // 用户自己动了鼠标：入口纠偏收手，别把指针往回拽。
            // 但穿屏那一拨位移常常在状态切换后才送到几十毫秒，所以配置猜测
            // 比例的入口留一段宽限。实测比例下开环落点已经够准，用户一动就
            // 立刻收手 —— 否则宽限期内的移动会被纠偏拉回入口点（"回拽"）。
            if let Some(fix) = inner.entry_fix.as_ref() {
                let now = self.clock.now();
                let trusted = inner.entry_fix_trusted;
                if trusted || now - fix.started_at > C::ENTRY_FIX_ARM_GRACE_S {
                    rdebug!(
                        "cap.fix cancel user-move age={:.2}s trusted={trusted} d=({dx},{dy})",
                        now - fix.started_at
                    );
                    inner.entry_fix = None;
                }
            }
        }
        self.queue_mouse(buttons, dx, dy, wheel);
        let entry = match inner.entry_edge {
            Some(edge) => edge,
            None => {
                inner.overflow = 0.0;
                return Ok(());
            }
        };
        if inner.buttons != 0 || !Self::at_edge(&estimator, entry) {
            inner.overflow = 0.0;
            return Ok(());
        }
        let (nx, ny) = entry.outward_normal();
        // 用限速后的计数算溢出：被丢弃的位移平板根本没收到，不能算进出口。
        let push = ev_dx * f64::from(nx) + ev_dy * f64::from(ny);
        if push <= 0.0 {
            inner.overflow = 0.0;
            return Ok(());
        }
        if !inner.hit_logged {
            inner.hit_logged = true;
            rdebug!("cap.hit edge={}", entry.as_str());
        }
        inner.overflow += push;
        let threshold = self.cfg().motion.exit_overflow_px.max(1) as f64;
        if inner.overflow >= threshold {
            rdebug!("cap.exit overflow={:.0}", inner.overflow);
            self.start_exit_gate(inner, events);
        }
        Ok(())
    }

    /// 估计器是否贴在某条边上（对应 Python _at_edge）。
    fn at_edge(estimator: &CursorEstimator, edge: Edge) -> bool {
        match edge {
            Edge::Left => estimator.x <= 0.0,
            Edge::Right => estimator.x >= estimator.raw_width() - 1.0,
            Edge::Top => estimator.y <= 0.0,
            Edge::Bottom => estimator.y >= estimator.raw_height() - 1.0,
        }
    }

    /// 交还控制（对应 Python _begin_return_locked）。
    fn begin_return(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        reason: &str,
        debounce: bool,
        exit_truth: Option<(f64, f64)>,
    ) {
        if inner.state != State::Captured {
            return;
        }
        // P0·A10：交还（含门控出口、手动、故障/看护路径的最外层调用）先把队列
        // 里还没发出去的报文全部作废，再发全松。否则全松之后 drain 还会把旧
        // 报文排出去，平板粘住按键或出现迟到点击。
        self.clear_send_queue();
        inner.exit_gate = None;
        // 交还即结束指针校准的计数窗口（结果保留，前端读得到）。
        inner.calib_active = false;
        // 2.6.6：交还前不再同步跑 dumpsys。正常出口由 sender 线程上的门控
        // 先取到真值再调这里；手动/看护/故障路径用缓存（非阻塞）。缓存没有
        // 或已被自己的位移作废就保持原模型，行为不比 2.6.5 差。
        let exit_truth =
            exit_truth.or_else(|| self.session.pointer_truth(C::POINTER_FACT_MAX_AGE_S));
        if let Some((truth_x, truth_y)) = exit_truth {
            if let Some(estimator) = inner.estimator {
                // 2.6.3：先趁模型还没被真值覆盖，学这次入口 warp 的比例。
                self.learn_warp_ratio_at_exit(inner, (truth_x, truth_y));
                let mut estimator = estimator;
                estimator.sync_to(truth_x, truth_y);
                inner.estimator = Some(estimator);
            }
        }
        // 2.6.3：入口学习窗口到此结束（没读到真值也关，避免下次入口用旧记录）。
        inner.entry_warp = None;
        inner.entry_fix = None;
        inner.entry_user_counts = (0, 0);
        inner.entry_user_model = (0.0, 0.0);
        inner.entry_fix_synced = false;
        inner.entry_fix_trusted = false;
        let mut exit_position: Option<(i32, i32)> = None;
        if let (Some(estimator), Some(placement)) = (inner.estimator, inner.placement.clone()) {
            let segment = inner.arm_segment.unwrap_or(placement.segment);
            let anchor = self.monitor_for_handle(placement.segment.monitor_handle);
            let monitor = inner
                .arm_monitor
                .clone()
                .or_else(|| self.monitor_for_handle(segment.monitor_handle));
            if let (Some(anchor), Some(monitor)) = (anchor, monitor) {
                let tablet = tablet_footprint(
                    &placement.segment,
                    &anchor,
                    placement.offset,
                    estimator.width(),
                    estimator.height(),
                    placement.scale,
                );
                let along = if segment.edge.is_vertical() {
                    estimator.y
                } else {
                    estimator.x
                };
                // P1-14：两个配置项都必须参与落点计算（此前只认常量 ENTRY_MARGIN_PX）。
                let offset_px = {
                    let cfg = self.cfg();
                    exit_offset_px(cfg.motion.entry_margin_px, cfg.motion.boundary_inset_px)
                };
                exit_position = Some(tablet_exit_point(
                    &segment,
                    &monitor,
                    &tablet,
                    along,
                    offset_px,
                    estimator.width(),
                    estimator.height(),
                ));
            }
        }
        if let Some(position) = exit_position {
            self.set_pc_cursor(position);
            inner.pc_cursor = Some(position);
        }
        self.release_mask(reason);
        self.send_keyboard_zero();
        self.reset_keymap(inner);
        inner.overflow = 0.0;
        inner.neutral_until_release = false;
        inner.wheel_accum = 0;
        self.send_mouse_release();
        if !self.change_state(inner, events, State::Returning, reason) {
            return;
        }
        let debounce_ms = if debounce {
            self.cfg().motion.debounce_ms.max(0)
        } else {
            0
        };
        inner.return_deadline = self.clock.now() + debounce_ms as f64 / 1000.0;
        rdebug!(
            "cap.end reason={} debounce={} buttons=0x{:02x}",
            reason,
            debounce_ms,
            inner.buttons
        );
    }

    /// 2.6.6：出口门控期间的鼠标事件。
    ///
    /// 不转发位移：门控要等的那份真值一旦被自己的位移报文作废就永远等不到
    /// （session 的 note_pointer_moved 只看 dx/dy 非零的报文）。位移先按原始
    /// 像素累计（有上限，见 replay_gate_movement），按键/滚轮照常放行 —— 用户
    /// 按下按键说明他要在平板上操作，立即取消门控、把攒下的位移补发出去。
    fn handle_captured_gated(
        &self,
        inner: &mut Inner,
        ev: &RawDelta,
    ) -> Result<(), RouterError> {
        let wheel = inner.take_wheel(ev.wheel);
        if inner.buttons != 0 {
            if let Some(gate) = inner.exit_gate.take() {
                let held = (
                    gate.held.0.saturating_add(i64::from(ev.dx)),
                    gate.held.1.saturating_add(i64::from(ev.dy)),
                );
                inner.overflow = 0.0;
                rdebug!(
                    "cap.exit gate cancel buttons=0x{:02x} held=({},{})",
                    inner.buttons,
                    held.0,
                    held.1
                );
                self.replay_gate_movement(inner, held, 0);
            }
            let buttons = inner.effective_buttons();
            self.queue_mouse(buttons, 0, 0, wheel);
            return Ok(());
        }
        if let Some(gate) = inner.exit_gate.as_mut() {
            gate.held.0 = gate.held.0.saturating_add(i64::from(ev.dx));
            gate.held.1 = gate.held.1.saturating_add(i64::from(ev.dy));
        }
        if wheel != 0 {
            // 滚轮不推进指针、也不作废真值样本，照常转发。
            let buttons = inner.effective_buttons();
            self.queue_mouse(buttons, 0, 0, wheel);
        }
        Ok(())
    }

    /// 2.6.6：把门控期间攒下的位移补发出去（按 HID 上限拆包，经同一估计器记账）。
    ///
    /// 只在**继续接管**的出口调用：门控被按键取消、或真值确认仍在屏内（模型跑快）。
    /// 这两种情况状态还是 CAPTURED，报文会被下一帧 drain 正常发出，模型也跟着走；
    /// 否则用户手已经移动了、模型还停在原处，下一次判定会整段偏掉。
    ///
    /// P0·A11：两个交还出口（真值确认贴边、门控超时）都**不补发** —— begin_return
    /// 立刻切 RETURNING，drain 只发接管期的报文，此刻补发到不了平板，却会把
    /// 没送到的位移记进模型（门控"总位移不丢"的旧注释是假的）。交还后这段位移
    /// 也没有意义：用户已经离开平板。
    fn replay_gate_movement(&self, inner: &mut Inner, held: (i64, i64), buttons: i32) {
        if held.0 == 0 && held.1 == 0 {
            return;
        }
        let Some(mut estimator) = inner.estimator else {
            return;
        };
        let gain = self.cfg().motion.gain;
        let clamp = self.cfg().motion.hid_clamp.clamp(1, i64::from(C::HID_CLAMP)) as i32;
        let limit = i64::from(clamp);
        let before = estimator.position();
        let mut rest_x = held.0;
        let mut rest_y = held.1;
        let mut counts = (0i64, 0i64);
        while rest_x != 0 || rest_y != 0 {
            let cx = rest_x.clamp(-limit, limit) as i32;
            let cy = rest_y.clamp(-limit, limit) as i32;
            let (sx, sy) = estimator.feed(f64::from(cx), f64::from(cy), gain, clamp);
            if sx != 0 || sy != 0 {
                self.queue_mouse(buttons, sx, sy, 0);
            }
            counts.0 += i64::from(cx.abs());
            counts.1 += i64::from(cy.abs());
            rest_x -= i64::from(cx);
            rest_y -= i64::from(cy);
        }
        let after = estimator.position();
        inner.entry_user_model.0 += after.0 - before.0;
        inner.entry_user_model.1 += after.1 - before.1;
        inner.entry_user_counts.0 += counts.0;
        inner.entry_user_counts.1 += counts.1;
        inner.estimator = Some(estimator);
    }

    /// 2.6.6：模型判定到边 —— 先别交还，等一份真值再决定。
    ///
    /// 出口的 at_edge/overflow 全读估计器，而估计器用的是配置的 px/计数。用户
    /// 这台配置 1.0、平板真实约 2.7：真实指针先撞到远边被 PointerController 夹住、
    /// 丢掉的那段计数模型还在累加，回程时模型先回到入口边 —— 用户看到的「还没
    /// 贴到边就回电脑」。门控把「到边」从**模型断言**改成**真值确认**：真值确实
    /// 在入口边上才交还，否则把模型钉到真值继续接管。
    fn start_exit_gate(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>) {
        if inner.exit_gate.is_some() {
            return;
        }
        // 还没采到过真值、或设备不提供真值通道：等也等不到，保持 2.6.5 的行为。
        if !inner.truth_seen || !self.session.pointer_truth_capable() {
            self.begin_return(inner, events, "exit", true, None);
            return;
        }
        let now = self.clock.now();
        inner.entry_fix = None;
        inner.exit_gate = Some(ExitGate {
            started_at: now,
            deadline: now + C::EXIT_GATE_TIMEOUT_S,
            quiet_since: None,
            last_request_at: now - C::EXIT_GATE_RETRY_S,
            held: (0, 0),
        });
        inner.overflow = 0.0;
        rdebug!("cap.exit gate start");
    }

    /// 2.6.6：真值是否真的贴在入口边上。
    fn truth_at_edge(edge: Edge, truth: (f64, f64), width: i32, height: i32, tolerance: f64) -> bool {
        match edge {
            Edge::Left => truth.0 <= tolerance,
            Edge::Right => truth.0 >= f64::from(width) - 1.0 - tolerance,
            Edge::Top => truth.1 <= tolerance,
            Edge::Bottom => truth.1 >= f64::from(height) - 1.0 - tolerance,
        }
    }

    /// 2.6.6：出口门控收口（sender 线程每帧一次）。
    ///
    /// 只读会话缓存、绝不跑 adb；队列排空且静置 EXIT_GATE_SETTLE_S 后才读真值，
    /// 保证样本覆盖门控前最后一条位移报文。等不到真值就按模型交还（deadline
    /// 0.45s），不会让用户卡在「已经推过边了但没反应」。
    fn maybe_finish_exit_gate(&self) {
        if self.lock_inner().exit_gate.is_none() {
            return;
        }
        let now = self.clock.now();
        let queue_empty = self.lock_queue().is_empty();
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.state != State::Captured {
                inner.exit_gate = None;
                return;
            }
            let Some(mut gate) = inner.exit_gate.take() else {
                return;
            };
            if queue_empty {
                if gate.quiet_since.is_none() {
                    gate.quiet_since = Some(now);
                }
            } else {
                gate.quiet_since = None;
            }
            let settled = gate
                .quiet_since
                .map(|since| now - since >= C::EXIT_GATE_SETTLE_S)
                .unwrap_or(false);
            if settled {
                if let Some(truth) = self.session.pointer_truth(C::POINTER_FACT_MAX_AGE_S) {
                    if let Some(estimator) = inner.estimator {
                        let edge = inner
                            .entry_edge
                            .or_else(|| inner.arm_segment.map(|segment| segment.edge.opposite()));
                        let at_edge = edge
                            .map(|edge| {
                                Self::truth_at_edge(
                                    edge,
                                    truth,
                                    estimator.width(),
                                    estimator.height(),
                                    C::EXIT_GATE_EDGE_TOL_PX,
                                )
                            })
                            .unwrap_or(false);
                        if at_edge {
                            rdebug!(
                                "cap.exit gate truth=({:.1},{:.1}) age={:.2}s held=({},{})",
                                truth.0,
                                truth.1,
                                now - gate.started_at,
                                gate.held.0,
                                gate.held.1
                            );
                            self.begin_return(
                                &mut inner,
                                &mut events,
                                "exit",
                                true,
                                Some(truth),
                            );
                            drop(inner);
                            self.dispatch(events);
                            return;
                        }
                        // 真值在屏内：模型跑快了。钉到真值，把攒下的位移补发，继续接管。
                        let mut estimator = estimator;
                        estimator.sync_to(truth.0, truth.1);
                        inner.estimator = Some(estimator);
                        inner.overflow = 0.0;
                        // 模型已经被真值重钉过：入口 warp 的纯结果假设不再成立，
                        // 不能让出口学习按旧锚点算出错误比例并落盘。
                        inner.entry_fix_synced = true;
                        inner.entry_warp = None;
                        rdebug!(
                            "cap.exit gate retry truth=({:.1},{:.1}) held=({},{})",
                            truth.0,
                            truth.1,
                            gate.held.0,
                            gate.held.1
                        );
                        let held = gate.held;
                        self.replay_gate_movement(&mut inner, held, 0);
                        drop(inner);
                        return;
                    }
                }
            }
            if now >= gate.deadline {
                rdebug!(
                    "cap.exit gate timeout age={:.2}s held=({},{})",
                    now - gate.started_at,
                    gate.held.0,
                    gate.held.1
                );
                // P0·A11：超时按模型交还，攒下的位移不补发（与真值确认贴边
                // 分支一致）—— 交还后 drain 只发接管期报文，这里入队只会被作废。
                self.begin_return(&mut inner, &mut events, "exit", true, None);
                drop(inner);
                self.dispatch(events);
                return;
            }
            // P1：0.45s 的窗口按 0.08s 重试只有约 6 次，旧的 `requests < 8`
            // 上限永远达不到；deadline 已是唯一上界，这里只保留节流。
            if now - gate.last_request_at >= C::EXIT_GATE_RETRY_S {
                gate.last_request_at = now;
                inner.exit_gate = Some(gate);
                drop(inner);
                let _ = self.session.request_pointer_refresh();
                return;
            }
            inner.exit_gate = Some(gate);
        }
    }

    // -- 发送队列 ----------------------------------------------------------

    /// 作废队列里所有待发报文（P0·A10：交还/故障/中止路径）。
    ///
    /// 与入队共用同一把 Queue 锁，所以要么某条报文已经入队（随后被清掉），
    /// 要么它排在清空之后 —— 不会出现"清空之后又冒出一条旧报文"。
    /// 必须在 send_keyboard_zero / send_mouse_release 之前调用：这两条全松报文
    /// 绕过队列直写，队列里剩下的按下/移动报文一旦被 drain 排出，平板就会在
    /// 「全松」之后收到旧输入（粘键、迟到点击）。
    fn clear_send_queue(&self) {
        let mut queue = self.lock_queue();
        if !queue.is_empty() {
            let dropped = queue.len();
            queue.clear();
            rdebug!("send.queue_clear dropped={dropped}");
        }
    }

    /// 入队一条普通鼠标报告（对应 Python _queue_mouse_locked）。
    ///
    /// 2.6.6：同向的连续位移合并进队尾同一条报文。
    ///
    /// 1000Hz 鼠标快速移动每秒产生 1000 个 Raw Input，drain 每帧最多给普通移动
    /// 2 条（250Hz 下 500 条/s），队列只增不减，指针越落越后，手一停就开始追赶
    /// —— 用户看到的「快速移动卡顿、乱跳」。合并只延后一帧就把总量带走，总位移
    /// 不丢；合并后仍受 HID_CLAMP 限制，不会把平板的速度加速喂得更凶。
    fn queue_mouse(&self, buttons: i32, dx: i32, dy: i32, wheel: i32) {
        let now = self.clock.now();
        if (dx != 0 || dy != 0) && wheel == 0 {
            let mut queue = self.lock_queue();
            if let Some(tail) = queue.back_mut() {
                if !tail.burst
                    && !tail.is_heartbeat()
                    && tail.wheel == 0
                    && tail.buttons == buttons
                {
                    let merged_x = tail.dx.saturating_add(dx);
                    let merged_y = tail.dy.saturating_add(dy);
                    if merged_x.abs() <= C::HID_CLAMP && merged_y.abs() <= C::HID_CLAMP {
                        tail.dx = merged_x;
                        tail.dy = merged_y;
                        tail.stamp = now;
                        return;
                    }
                }
            }
            let message = SendMsg::report(buttons, dx, dy, wheel, now);
            self.append_send_locked(&mut queue, message);
            return;
        }
        let message = SendMsg::report(buttons, dx, dy, wheel, now);
        self.append_send(message);
    }

    /// 入队一批 burst 报告（对应 Python _enqueue_burst_locked）。
    fn enqueue_burst(&self, reports: &[(i32, i32)]) {
        let stamp = self.clock.now();
        let mut queue = self.lock_queue();
        for (dx, dy) in reports {
            let message = SendMsg::burst(*dx, *dy, stamp);
            self.append_send_locked(&mut queue, message);
        }
    }

    /// 入队并加队列锁。
    fn append_send(&self, message: SendMsg) {
        let mut queue = self.lock_queue();
        self.append_send_locked(&mut queue, message);
    }

    /// 超过软阈值时丢弃心跳；真实报告始终保留且保持原始顺序（对应 Python _append_send_locked）。
    fn append_send_locked(&self, queue: &mut VecDeque<SendMsg>, message: SendMsg) {
        if queue.len() >= C::SEND_QUEUE_MAXLEN {
            if message.is_heartbeat() {
                self.metrics.record_drop(1);
                return;
            }
            if let Some(index) = queue.iter().position(SendMsg::is_heartbeat) {
                queue.remove(index);
            }
        }
        queue.push_back(message);
    }

    /// 取一批待发报文（对应 Python _drain）。
    fn drain(&self) -> Vec<SendMsg> {
        let captured = self.lock_inner().state == State::Captured;
        let mut out: Vec<SendMsg> = Vec::new();
        let mut queue = self.lock_queue();
        // 1.7.10：一帧最多发 PACKETS_PER_FRAME 条 —— burst 也受限。
        //
        // 原来是「burst 一帧全发、普通报文每帧 8 条」。入口 warp+pin 会排 20 条
        // 以上，一口气写完会超过平板上 evdev 的 8 packet 环形缓冲，内核丢最旧的
        // 包，平板指针只走了一小段；估计器却按发出去的条数记账，模型于是比真实
        // 指针超前几百像素，回程在屏幕中上部就判定到顶并交还。
        //
        // 2.0.2：普通移动再单独限流 —— 稳态 1 条/帧，队列里真有积压才给 2 条。
        // 一帧把 4 条积压全发出去，等于把卡顿后的追赶压缩成一次连发，平板的
        // 指针加速会把它当成更快的手势，落点一跳一跳。
        let mut movement = 0usize;
        while out.len() < C::PACKETS_PER_FRAME {
            let head_is_burst = queue.front().map(|message| message.burst).unwrap_or(false);
            if !head_is_burst && movement >= C::MOVEMENT_PER_FRAME {
                break;
            }
            let message = match queue.pop_front() {
                Some(message) => message,
                None => break,
            };
            if head_is_burst {
                // 非接管期的 burst 没有意义，直接丢弃（保持原语义）。
                if captured {
                    out.push(message);
                }
                continue;
            }
            // P0·A10：非接管期一律不发。原来只丢「有位移」的报文，按键报文
            // （dx=dy=0）能穿过去 —— 交还后队列里的按下报告会在全松之后落到
            // 平板，用户松开鼠标了平板上还按着。
            if !captured {
                continue;
            }
            out.push(message);
            movement += 1;
        }
        out
    }

    /// 2.6.0：空闲期把会话缓存的指针真值搬进估计器（每 POINTER_TRUTH_SYNC_S 一次）。
    ///
    /// 只读缓存、不跑 adb（采样是朝向轮询顺带做的）。它保证入口 warp 有一个
    /// 可信起点：入口自己也会再读一次（enter_captured），这里负责让"模型位置"
    /// 在两次入口之间不会因为丢包/夹紧而慢慢脱节。
    fn sync_pointer_truth(&self) {
        let now = self.clock.now();
        {
            let mut inner = self.lock_inner();
            if inner.stopped || inner.state == State::Captured {
                return;
            }
            if now - inner.truth_checked_at < C::POINTER_TRUTH_SYNC_S {
                return;
            }
            inner.truth_checked_at = now;
        }
        let Some((truth_x, truth_y)) = self.session.pointer_truth(C::POINTER_FACT_MAX_AGE_S) else {
            return;
        };
        let mut inner = self.lock_inner();
        if inner.stopped || inner.state == State::Captured {
            return;
        }
        let Some(mut estimator) = inner.estimator else {
            return;
        };
        let was_synced = estimator.synced();
        let (old_x, old_y) = (estimator.x, estimator.y);
        estimator.sync_to(truth_x, truth_y);
        inner.estimator = Some(estimator);
        inner.truth_seen = true;
        if !was_synced || (old_x - truth_x).abs() > 8.0 || (old_y - truth_y).abs() > 8.0 {
            rdebug!(
                "cap.truth synced=({truth_x:.1},{truth_y:.1}) model=({old_x:.1},{old_y:.1}) first={}",
                !was_synced
            );
        }
    }
    /// 2.6.0：登记一次入口落点的闭环纠偏。
    ///
    /// 入口 burst 的开环落点受平板速度放大的影响只能到"大概"（PITFALLS 40），
    /// 这里记下目标点，由 [Self::maybe_fix_entry] 在 burst 排空后读真值纠残差。
    /// 注意：入口路径调用时 Router 的 Inner 锁已经在调用方手里（`enter_captured`
    /// 拿到的是 `&mut Inner`），所以这里只改传入的 Inner，不再自己加锁 ——
    /// std::sync::Mutex 不可重入，重入就是死锁。
    fn start_entry_fix(
        &self,
        inner: &mut Inner,
        target: (f64, f64),
        start_truth: Option<(f64, f64)>,
        burst: (i64, i64),
        gain: f64,
        along_vertical: bool,
    ) {
        let now = self.clock.now();
        if inner.state != State::Captured {
            return;
        }
        inner.entry_fix = Some(EntryFix {
            target,
            pending: Vec::new(),
            next_send_at: now,
            sent: 0,
            gain,
            along_vertical,
            user_counts: (0, 0),
            anchor_truth: start_truth,
            sent_counts: if start_truth.is_some() { burst } else { (0, 0) },
            probed: false,
            last_sent_at: now,
            started_at: now,
            requested_at: now,
            refresh_requests: 0,
        });
        self.session.request_pointer_refresh();
    }

    /// 把一段计数按 HID_CLAMP 切成若干条（每条都在 ±127 以内）。
    ///
    /// 两条轴的条数不同时取较大者，短的那条轴平均分到各条里 —— 这样一组报文
    /// 的合矢量仍指向目标，不会先走 x 再走 y。
    fn split_counts(cx: i64, cy: i64, max_chunks: usize) -> Vec<(i32, i32)> {
        let clamp = i64::from(C::HID_CLAMP);
        let chunks_x = ((cx.abs() + clamp - 1) / clamp) as usize;
        let chunks_y = ((cy.abs() + clamp - 1) / clamp) as usize;
        let total = chunks_x.max(chunks_y).max(1).min(max_chunks.max(1));
        let mut out = Vec::with_capacity(total);
        let (mut prev_x, mut prev_y) = (0_i64, 0_i64);
        for index in 1..=total as i64 {
            let next_x = cx * index / total as i64;
            let next_y = cy * index / total as i64;
            out.push(((next_x - prev_x) as i32, (next_y - prev_y) as i32));
            prev_x = next_x;
            prev_y = next_y;
        }
        out
    }

    /// 入口/出口学 warp 比例共用的守卫 + EMA 平滑（P2#11）。
    ///
    /// `delta` 是本段 warp 的实际沿边位移（用户自己的移动已按模型记账减掉），
    /// `counts` 是 warp 播报的沿边计数，`user` 是用户贡献的计数，`at` 是真值
    /// 沿边坐标，`limit` 是该轴屏幕长度。返回 `(观测比例, 平滑后比例, serial)`
    /// 表示已写进 `inner.warp_ratio`；落盘由调用方负责（入口在锁外落盘）。
    /// `tag` 只用于区分日志（入口 ""，出口 " exit"）。
    fn warp_ratio_sample(
        inner: &mut Inner,
        delta: f64,
        counts: i64,
        user: i64,
        at: f64,
        limit: f64,
        tag: &str,
    ) -> Option<(f64, f64, String)> {
        if counts.abs() < 20 || delta.abs() < 120.0 {
            return None;
        }
        if user.abs() * 5 > counts.abs() {
            rdebug!("cap.warp_ratio{tag} skip user_counts={user} burst={counts}");
            return None;
        }
        // 撞边：真实位移被截断，学出来会偏小。
        if limit > 0.0 && (at <= 1.0 || at >= limit - 2.0) {
            return None;
        }
        let ratio = delta / counts as f64;
        if !ratio.is_finite() || !(0.5..=12.0).contains(&ratio) {
            return None;
        }
        let smoothed = match inner.warp_ratio {
            Some(previous) => previous * 0.5 + ratio * 0.5,
            None => ratio,
        };
        let smoothed = smoothed.clamp(0.5, 12.0);
        inner.warp_ratio = Some(smoothed);
        let serial = inner
            .facts
            .as_ref()
            .map(|facts| facts.serial.clone())
            .unwrap_or_default();
        Some((ratio, smoothed, serial))
    }

    /// 2.6.2：从入口 warp 的实际位移反解真实 px/计数（下一次 warp 直接用）。
    ///
    /// 只在同时满足以下条件时学，避免把噪声当成比例：
    /// 1. 这次入口从真值出发（`anchor_truth`），归零扫屏的起点只是"以为在角上"；
    /// 2. 沿边轴位移够大，且落点没撞到屏幕边（撞边时真实位移被截断）；
    /// 3. 用户自己在入口之后贡献的计数不超过 burst 的 1/5（否则位移里混进了
    ///    用户移动，会把比例学高，下一次 warp 反而欠发）；并按模型记账减掉
    ///    用户移动，剩下的才是 warp 的实际位移。
    fn learn_warp_ratio(&self, fix: &EntryFix, truth: (f64, f64)) {
        let Some((from_x, from_y)) = fix.anchor_truth else {
            return;
        };
        // 2.6.3：用户自己的位移按模型记账减掉，和出口学习用同一套口径。
        // 只靠"用户计数不超过 burst 的 1/5"不够：模型与设备每计数走的距离
        // 不完全相等，留下的偏差会被当成 warp 的误差算进比例。
        let (delta, counts, user, model_user, limit, at) = {
            let inner = self.lock_inner();
            let Some(estimator) = inner.estimator else {
                return;
            };
            if fix.along_vertical {
                let model_user = inner.entry_user_model.1;
                (
                    truth.1 - from_y - model_user,
                    fix.sent_counts.1,
                    fix.user_counts.1,
                    model_user,
                    f64::from(estimator.height()),
                    truth.1,
                )
            } else {
                let model_user = inner.entry_user_model.0;
                (
                    truth.0 - from_x - model_user,
                    fix.sent_counts.0,
                    fix.user_counts.0,
                    model_user,
                    f64::from(estimator.width()),
                    truth.0,
                )
            }
        };
        rdebug!(
            "cap.warp_ratio probe delta={delta:.1} counts={counts} user={user} model_user={model_user:.1} truth=({:.1},{:.1}) from=({from_x:.1},{from_y:.1})",
            truth.0,
            truth.1
        );
        let learned = {
            let mut inner = self.lock_inner();
            Self::warp_ratio_sample(&mut inner, delta, counts, user, at, limit, "")
        };
        let Some((ratio, smoothed, serial)) = learned else {
            return;
        };
        // 2.6.3：学到的比例落盘，下次启动的第一次入口不用再猜。
        self.session.save_warp_ratio(&serial, smoothed);
        rdebug!(
            "cap.warp_ratio observed={ratio:.2} smoothed={smoothed:.2} counts={counts}"
        );
    }

    /// 2.6.3：出口学入口 warp 的真实比例。
    ///
    /// 入口纠偏要等 burst 排空再等 settle，用户穿屏后马上动鼠标时样本会被取消
    /// （handle_captured 里用户一动就清 entry_fix）。出口的真值是用户已经停下、
    /// 又同步补查的一次，没有时序竞争；模型在入口被 warp_to_entry 精确放到
    /// target，之后的位移只有用户自己的 feed（entry_user_model 记着）和 warp
    /// 误差 —— 减掉用户那段，剩下的就是 warp 真实走出的距离。
    fn learn_warp_ratio_at_exit(&self, inner: &mut Inner, truth: (f64, f64)) {
        // 纠偏已经发过报文/用真值钉过模型之后，模型位置里混进了纠偏量，不再是
        // 纯 warp 结果。还没发过任何纠偏报文的 fix 不影响这次学习（用户穿屏后
        // 马上动鼠标时就是这种状态：fix 登记了但还没轮到采样）。
        if inner.entry_fix_synced {
            return;
        }
        if inner.entry_fix.as_ref().is_some_and(|fix| fix.sent > 0) {
            return;
        }
        let Some(warp) = inner.entry_warp else {
            return;
        };
        let height = f64::from(inner.estimator.map_or(0, |estimator| estimator.height()));
        let width = f64::from(inner.estimator.map_or(0, |estimator| estimator.width()));
        let (from, counts, user, model_user, at, limit) = if warp.along_vertical {
            (
                warp.from.1,
                warp.counts.1,
                inner.entry_user_counts.1,
                inner.entry_user_model.1,
                truth.1,
                height,
            )
        } else {
            (
                warp.from.0,
                warp.counts.0,
                inner.entry_user_counts.0,
                inner.entry_user_model.0,
                truth.0,
                width,
            )
        };
        // 出口真值 - 用户自己走的那段 - 入口起点 = warp 实际位移。
        let total = at - model_user - from;
        rdebug!(
            "cap.warp_ratio exit total={total:.1} counts={counts} user={user} model_user={model_user:.1} truth=({:.1},{:.1})",
            truth.0,
            truth.1
        );
        let Some((ratio, smoothed, serial)) =
            Self::warp_ratio_sample(inner, total, counts, user, at, limit, " exit")
        else {
            return;
        };
        // 2.6.3：落盘，下次启动的第一次入口直接用。
        self.session.save_warp_ratio(&serial, smoothed);
        rdebug!(
            "cap.warp_ratio exit observed={ratio:.2} smoothed={smoothed:.2} counts={counts}"
        );
    }

    /// 2.6.0：从"这一批计数实际把指针搬了多远"反解放大倍率。
    ///
    /// CGA-W00 实测：7 计数/条的报文串是 1.0 倍（2.68 px/计数），而 >=100 计数
    /// 的报文哪怕 60ms 一条也会被 PointerController 放大到 ~2 倍（115 计数走
    /// ~1240px）。倍率会存在估计器里给下一次入口用，纠偏自己也按它折算。
    ///
    /// 只在位移够大、且落点没被屏幕边缘夹住时学，避免把夹紧算成 "倍率偏小"。
    fn learn_burst_factor(
        &self,
        fix: &EntryFix,
        moved: (f64, f64),
        scale: f64,
        truth_x: f64,
        truth_y: f64,
    ) {
        if scale <= 0.0 {
            return;
        }
        let (width, height) = {
            let inner = self.lock_inner();
            match inner.estimator {
                Some(est) => (f64::from(est.width()), f64::from(est.height())),
                None => (0.0, 0.0),
            }
        };
        let mut learned: Option<f64> = None;
        for (index, (delta, counts, at, limit)) in [
            (0usize, (moved.0, fix.sent_counts.0, truth_x, width)),
            (1usize, (moved.1, fix.sent_counts.1, truth_y, height)),
        ] {
            let _ = index;
            if counts.abs() < 20 || delta.abs() < 150.0 {
                continue;
            }
            // 撞边（0 或 width-1）：真实位移被截断，学不出倍率。
            if limit > 0.0 && (at <= 1.0 || at >= limit - 2.0) {
                continue;
            }
            let observed = delta / counts as f64;
            // 除掉"模型本来就用上的增益"：burst_factor 是相对入口增益的倍率。
            let factor = observed / (scale * fix.gain.max(0.01));
            if factor.is_finite() && factor > 0.2 {
                learned = Some(match learned {
                    Some(previous) => (previous + factor) / 2.0,
                    None => factor,
                });
            }
        }
        let Some(factor) = learned else {
            return;
        };
        let factor = factor.clamp(1.0, C::BURST_FACTOR_MAX);
        let mut inner = self.lock_inner();
        inner.burst_factor = factor;
        rdebug!("cap.factor burst_factor={factor:.2} scale={scale:.2}");
    }

    /// 2.6.0：推进入口纠偏；sender 每帧调一次，绝不阻塞。
    ///
    /// 两步：burst 排空后读一次真值，按残差切出若干条 ≤127 计数的报文，然后
    /// 每 [C::ENTRY_FIX_PACE_S] 发一条（实测 60ms 一条是线性的，挤在帧里会被
    /// 指针加速放大）。发完再读一次真值，收敛就结束并顺手学出 burst 的放大倍率。
    /// 用户一旦自己动了鼠标就立刻收手（handle_captured 里清掉 entry_fix）。
    fn maybe_fix_entry(&self) {
        let now = self.clock.now();
        // 2.6.1：设备没有光标真值通道（HarmonyOS 不 dump CursorStatesByDisplay）
        // 时，闭环永远等不到样本：实测在 LIO-AN00 上空转 3 秒、每 0.12s 叫醒
        // 朝向线程跑一整份 dumpsys，最后 cap.fix stop sent=0。入口那条路已经
        // 改回沿边轴重同步，这里直接关掉，别让 adb 白跑。
        if !self.session.pointer_truth_capable() {
            let mut inner = self.lock_inner();
            if inner.entry_fix.take().is_some() {
                rdebug!("cap.fix skip no-truth");
            }
            return;
        }
        // 1) 有待发的纠偏报文：一条一条按节奏发。
        let pending = {
            let mut inner = self.lock_inner();
            let state = inner.state;
            let Some(fix) = inner.entry_fix.as_mut() else {
                return;
            };
            if state != State::Captured {
                inner.entry_fix = None;
                return;
            }
            if fix.pending.is_empty() || now < fix.next_send_at {
                None
            } else {
                let report = fix.pending.remove(0);
                fix.next_send_at = now + C::ENTRY_FIX_PACE_S;
                fix.sent += 1;
                fix.sent_counts.0 += i64::from(report.0);
                fix.sent_counts.1 += i64::from(report.1);
                fix.last_sent_at = now;
                fix.requested_at = now;
                Some(report)
            }
        };
        if let Some((cx, cy)) = pending {
            let buttons = self.lock_inner().effective_buttons();
            self.queue_mouse(buttons, cx, cy, 0);
            // 模型跟着纠偏挪过去：之后用户接管移动时不会有系统性偏差。
            {
                let mut inner = self.lock_inner();
                if let Some(mut estimator) = inner.estimator {
                    estimator.feed(f64::from(cx), f64::from(cy), 1.0, C::HID_CLAMP);
                    inner.estimator = Some(estimator);
                }
            }
            let remaining = self
                .lock_inner()
                .entry_fix
                .as_ref()
                .map(|fix| fix.pending.len())
                .unwrap_or(0);
            if remaining == 0 {
                // 这一批发完了：要一份新样本再判断下一步。
                self.session.request_pointer_refresh();
            }
            return;
        }
        // 2) 没有待发报文：要么在等样本，要么该切新的一批。
        let snapshot = {
            let inner = self.lock_inner();
            let Some(fix) = inner.entry_fix.as_ref() else {
                return;
            };
            Some((
                fix.clone(),
                inner
                    .estimator
                    .map(|estimator| estimator.xscale())
                    .unwrap_or(0.0),
            ))
        };
        let Some((fix, scale)) = snapshot else {
            return;
        };
        if now - fix.started_at > C::ENTRY_FIX_WINDOW_S || fix.sent >= C::ENTRY_FIX_MAX_CHUNKS {
            rdebug!(
                "cap.fix stop sent={} age={:.2}s",
                fix.sent,
                now - fix.started_at
            );
            self.lock_inner().entry_fix = None;
            return;
        }
        // burst 还没发完：等它排空。边发边纠会再次被速度放大，等于白纠。
        if !self.lock_queue().is_empty() {
            return;
        }
        // 队列空了不等于平板已经走完：报文还在路上/还在 uhid 里排队。读到半路
        // 的坐标会补出多余的一批（实测出现过 (1519,1519) 的半路真值）。
        if now - fix.last_sent_at < C::ENTRY_FIX_SETTLE_S {
            return;
        }
        let Some((truth_x, truth_y)) = self.session.pointer_truth(C::POINTER_FACT_MAX_AGE_S) else {
            // 没有"比最后一次位移更新"的真值：定期叫醒朝向线程补查一次。
            if now - fix.requested_at >= C::ENTRY_FIX_RESAMPLE_S {
                if fix.refresh_requests >= 4 {
                    // 补查 4 次还没有新样本：别再让朝向线程每 0.12s 跑一遍 dumpsys。
                    rdebug!(
                        "cap.fix stop no-truth age={:.2}s asked={}",
                        now - fix.started_at,
                        fix.refresh_requests
                    );
                    self.lock_inner().entry_fix = None;
                    return;
                }
                let asked = self.session.request_pointer_refresh();
                rdebug!(
                    "cap.fix wait truth age={:.2}s asked={asked}",
                    now - fix.started_at
                );
                if let Some(state) = self.lock_inner().entry_fix.as_mut() {
                    state.requested_at = now;
                    state.refresh_requests = state.refresh_requests.saturating_add(1);
                }
            }
            return;
        };
        // 2.6.2：真值是唯一可信的绝对位置。先把模型钉到真值，纠偏报文再在
        // 这个正确起点上累计；否则模型还停在 warp 的目标，纠偏的 feed 会把
        // 位移记到反方向，出口 along 和下一次入口的相对位移都跟着错。
        {
            let mut inner = self.lock_inner();
            if let Some(estimator) = inner.estimator.as_mut() {
                estimator.sync_to(truth_x, truth_y);
            }
            // 2.6.3：模型被真值钉过，出口误差不再是纯 warp 误差。
            inner.entry_fix_synced = true;
            // 2.6.6：采到过真值，出口门控才有意义。
            inner.truth_seen = true;
        }
        // 2.6.2：学入口 warp 的真实 px/计数（只学没被用户移动污染的那一次）。
        self.learn_warp_ratio(&fix, (truth_x, truth_y));
        // 先拿"上一批计数实际走了多远"校准放大倍率：CGA-W00 上大计数报文
        // （>=100 计数）实测被 PointerController 放大到 ~2 倍，而 7 计数/条
        // 是 1.0 倍。不校准就会像实测那样从底部一头冲到顶部（2.07x 过冲）。
        if let Some((from_x, from_y)) = fix.anchor_truth {
            let moved_x = truth_x - from_x;
            let moved_y = truth_y - from_y;
            self.learn_burst_factor(&fix, (moved_x, moved_y), scale, truth_x, truth_y);
            // 2.6.3：新的学习窗口从这份真值开始，用户位移的记账也一起清零。
            // 否则下一轮 delta 会把"上一窗口里用户走过的路"再减一次，比例学小。
            let mut inner = self.lock_inner();
            if let Some(state) = inner.entry_fix.as_mut() {
                state.anchor_truth = Some((truth_x, truth_y));
                state.sent_counts = (0, 0);
            }
            inner.entry_user_counts = (0, 0);
            inner.entry_user_model = (0.0, 0.0);
        }
        let target_x = fix.target.0;
        let target_y = fix.target.1;
        // 用"校准后的有效比例"折算计数：大计数报文按学到倍率放大，否则会过冲。
        let effective = scale * self.lock_inner().burst_factor.max(1.0);
        let err_x = target_x - truth_x;
        let err_y = target_y - truth_y;
        if err_x.abs() <= C::ENTRY_FIX_TOLERANCE_PX && err_y.abs() <= C::ENTRY_FIX_TOLERANCE_PX {
            rdebug!(
                "cap.fix ok err=({err_x:.1},{err_y:.1}) sent={} truth=({truth_x:.1},{truth_y:.1})",
                fix.sent
            );
            self.lock_inner().entry_fix = None;
            return;
        }
        if effective <= 0.0 {
            self.lock_inner().entry_fix = None;
            return;
        }
        let budget = i64::from(C::HID_CLAMP) * i64::from(C::ENTRY_FIX_MAX_CHUNKS - fix.sent);
        // 倍率还是未知（=1.0）而残差很大：先只走三分之一。实测大计数报文串
        // 会被 PointerController 放大到 ~1.8x，一次补满会直接冲到对面的边，
        // 既看不到真实倍率（撞边数据作废）又白花一批计数。
        let unknown_factor = self.lock_inner().burst_factor <= 1.01;
        let probe = unknown_factor && !fix.probed && err_x.abs().max(err_y.abs()) > 400.0;
        let divisor = if probe { 3.0 } else { 1.0 };
        let cx = (err_x / effective / divisor).trunc() as i64;
        let cy = (err_y / effective / divisor).trunc() as i64;
        let cx = cx.clamp(-budget, budget);
        let cy = cy.clamp(-budget, budget);
        if cx == 0 && cy == 0 {
            // 残差不足一个计数（< 1 px/计数 时可能发生）：到此为止。
            rdebug!("cap.fix sub-count err=({err_x:.1},{err_y:.1})");
            self.lock_inner().entry_fix = None;
            return;
        }
        let chunks = Self::split_counts(cx, cy, C::ENTRY_FIX_MAX_CHUNKS as usize - fix.sent as usize);
        rdebug!(
            "cap.fix plan err=({err_x:.1},{err_y:.1}) counts=({cx},{cy}) chunks={} eff={effective:.2} probe={probe} truth=({truth_x:.1},{truth_y:.1})",
            chunks.len()
        );
        let mut inner = self.lock_inner();
        if let Some(state) = inner.entry_fix.as_mut() {
            state.pending = chunks;
            state.next_send_at = now;
            state.requested_at = now;
            if probe {
                state.probed = true;
            }
        }
    }

    /// 出一帧（对应 Python _sender_frame）；sender 线程与测试共用。
    pub fn sender_frame(&self) {
        let (inactive, captured) = {
            let inner = self.lock_inner();
            (
                inner.stopped || inner.device_suspended,
                inner.state == State::Captured,
            )
        };
        if inactive {
            self.lock_queue().clear();
            self.metrics.set_backlog(0);
            return;
        }
        // 2.6.0：空闲期先把真值搬进估计器（入口 warp 的起点靠它）。
        self.sync_pointer_truth();
        let messages = self.drain();
        // P1：只有 rdebug 真开着才为日志多遍历三趟（正常路径零额外开销）。
        if !messages.is_empty() && router_debug_enabled() {
            let bursts = messages.iter().filter(|message| message.burst).count();
            let dx: i32 = messages.iter().map(|message| message.dx).sum();
            let dy: i32 = messages.iter().map(|message| message.dy).sum();
            rdebug!(
                "send.frame n={} burst={} dx={} dy={}",
                messages.len(),
                bursts,
                dx,
                dy
            );
        }
        if messages.is_empty() {
            // 2.2.0：空闲（IDLE/ARMING/FAULT）不再发心跳，CAPTURED 也限到
            // HEARTBEAT_MIN_INTERVAL_S，避免 1kHz 配置下空转流量。
            if captured {
                self.send_heartbeat();
            }
        } else {
            for message in &messages {
                self.send_mouse_message(message);
            }
        }
        let depth = self.lock_queue().len();
        self.metrics.set_backlog(depth as i64);
        // 2.6.0：入口落点闭环纠偏（只在 burst 排空后推进，最多几轮）。
        self.maybe_fix_entry();
        // 2.6.6：出口门控收口（等真值确认确实贴边了才交还）。
        self.maybe_finish_exit_gate();
    }

    /// 发心跳（必须带当前按键位图，PITFALLS 2.2）。
    ///
    /// 只在 CAPTURED 发；并且两次心跳至少间隔 `HEARTBEAT_MIN_INTERVAL_S`，
    /// 这样 report_hz=1000 时空队列也不会把心跳抬到 1kHz。
    fn send_heartbeat(&self) {
        let message = {
            let mut inner = self.lock_inner();
            if inner.state != State::Captured {
                return;
            }
            let now = self.clock.now();
            if let Some(last) = inner.last_heartbeat {
                if now - last < C::HEARTBEAT_MIN_INTERVAL_S {
                    return;
                }
            }
            inner.last_heartbeat = Some(now);
            SendMsg::heartbeat(inner.effective_buttons())
        };
        self.send_mouse_message(&message);
    }

    /// 写一条报文并记账（对应 Python _send_mouse_message）。
    ///
    /// 位移**原样**发出，不做任何显示旋转换算（2.5.5，PITFALLS 38 重写）。
    ///
    /// 2.5.4 曾在这里按 `orientation` 乘一次 M（"面板位移 = M·逻辑位移"），
    /// 依据是实机上 `dumpsys input` 的 `hoveringPointers` 读数。那个读数是
    /// **面板坐标**，而用户看到的光标是 `(W-1-x, H-1-y)` 的镜像：PointerController
    /// 对相对报文乘 M、绘制光标时又乘 M⁻¹，两者相消。于是在出口再乘一次 M 等于
    /// 把整块指针镜像了一次——180°（CGA-W00）上表现为穿屏入口落到相反的一侧、
    /// 鼠标往右推指针往左跑。
    ///
    /// 2.5.5 的实测（HONOR CGA-W00，orientation=2）：
    /// - `getevent` 抓到的计数与点击落点：发 −1143 计数 → 面板 x 撞到 2136，
    ///   而点击光点出现在屏幕 x≈0，即"看得出"的位置是面板的镜像；
    /// - 驱动读数到面板 (120, 120) 后点击，光点落在屏幕 (2016, 3020) =
    ///   `(2136-120, 3200-121)`；面板 (443, 2900) 的点击落在 (1692, 280)。
    ///
    /// 结论：**用户看到的位移 = 发出的计数**，模型与几何仍然全在逻辑坐标里，
    /// 出口不需要也不允许再转一次。
    fn send_mouse_message(&self, message: &SendMsg) {
        match self
            .session
            .send_mouse(message.buttons, message.dx, message.dy, message.wheel)
        {
            Ok(()) => self.note_write_success(Some(message)),
            Err(err) => self.note_write_failure(&err),
        }
    }

    /// 写成功：清失败计数、记速率与（非心跳的）rtt 样本。
    fn note_write_success(&self, message: Option<&SendMsg>) {
        {
            let mut inner = self.lock_inner();
            inner.write_failures = 0;
        }
        self.metrics.record_send(1);
        if let Some(message) = message {
            if message.stamp != 0.0 && !message.heartbeat {
                let elapsed_ms = (self.clock.now() - message.stamp) * 1000.0;
                self.metrics.record_latency(elapsed_ms.max(0.0));
            }
        }
    }

    /// 写失败：连续 3 次才进 FAULT（对应 Python _note_write_failure）。
    fn note_write_failure(&self, err: &RouterError) {
        let mut events: Vec<RouterEvent> = Vec::new();
        let failures;
        {
            let mut inner = self.lock_inner();
            if inner.state == State::Fault {
                return;
            }
            // 还没有设备信息 = 会话没连上：此刻的写失败只说明"还没起来"，
            // 不该累计成链路故障（真机上启动 1 秒就被打成 E106）。
            if inner.facts.is_none() {
                return;
            }
            inner.write_failures += 1;
            failures = inner.write_failures;
            if failures < WRITE_FAILURE_LIMIT {
                rdebug!("sender.write_failed failures={failures} err={err}");
                return;
            }
            self.fault(
                &mut inner,
                &mut events,
                err.code(),
                &format!("连续 {failures} 次写失败: {err}"),
            );
        }
        eprintln!("[router] sender.write_failed failures={failures} err={err}");
        self.dispatch(events);
    }

    /// 出帧频率（clamp 到 [125, 1000]，对应 Python _report_hz）。
    fn report_hz(&self) -> i32 {
        self.cfg()
            .motion
            .report_hz
            .clamp(i64::from(C::MIN_REPORT_HZ), i64::from(C::MAX_REPORT_HZ)) as i32
    }

    /// sender 线程每轮使用的出帧周期（每轮重读配置，P1-14：保存即生效）。
    fn sender_period(&self) -> Duration {
        Duration::from_secs_f64(1.0 / f64::from(self.report_hz()))
    }

    // -- supervisor --------------------------------------------------------

    /// 一次看护周期（对应 Python _supervisor_tick，注入当前时刻便于测试）。
    pub fn tick_supervisor(&self) {
        self.tick_supervisor_at(None);
    }

    /// 带显式时刻的看护周期。
    pub fn tick_supervisor_at(&self, now: Option<f64>) {
        let current = now.unwrap_or_else(|| self.clock.now());
        let mut events: Vec<RouterEvent> = Vec::new();
        let connect_due = {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            let due = inner.state == State::Fault
                && current >= inner.next_reconnect_at
                && !inner.connect_in_progress
                && !inner.device_suspended;
            if due {
                inner.connect_in_progress = true;
            }
            due
        };
        if connect_due {
            self.connect_once();
            return;
        }
        let mut rotation_facts: Option<DeviceFacts> = None;
        let metrics_due;
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            metrics_due = if inner.device_suspended {
                if inner.state == State::Fault {
                    self.change_state(&mut inner, &mut events, State::Idle, "device.suspended");
                }
                inner.state != State::Fault
            } else {
                if inner.state != State::Fault {
                    self.check_health(&mut inner, &mut events);
                    rotation_facts = self.check_rotation(&mut inner, &mut events);
                    self.check_desktop(&mut inner, &mut events);
                    self.poll_pointer_speed(&mut inner, &mut events, current);
                    // P1-11：停在边缘不动时不会再收到 raw 事件，ARMING 超时必须在
                    // 看护周期里兜底，语义与 update_arm 的超时分支完全一致。
                    if inner.state == State::Arming {
                        if let Some(outcome) =
                            self.check_arm_timeout(&mut inner, &mut events, current)
                        {
                            if let Err(err) = outcome {
                                rdebug!("supervisor.arm_timeout_failed err={err}");
                            }
                        }
                    }
                    if inner.state == State::Returning && current >= inner.return_deadline {
                        self.change_state(&mut inner, &mut events, State::Idle, "debounce");
                    }
                }
                true
            };
        }
        // 2.2.0：指标快照里有进程 CPU/内存采样和 256 条延迟排序，必须在释放
        // Inner 锁之后做，否则每 2s 的 supervisor tick 会阻塞 1kHz 输入线程。
        if metrics_due {
            self.emit_metrics(&mut events);
        }
        if let Some(facts) = rotation_facts {
            events.push(RouterEvent::Orientation(facts));
        }
        self.dispatch(events);
    }

    /// 执行一次（可能阻塞的）连接/重连（对应 Python _connect_once）。
    ///
    /// P0·A8：复位 `connect_in_progress` 不能只写在正常返回路径上 —— 连接期
    /// panic 会被 `guard_thread_step` 吞掉，标志必须由 RAII 守卫兜底复位。
    fn connect_once(&self) {
        let _in_progress = ConnectInProgressGuard::new(self);
        let mut facts: Option<DeviceFacts> = None;
        let mut error: Option<RouterError> = None;
        let mut healthy = false;
        {
            let _guard = self.lock_connect();
            if self.stop_flag.is_set() {
                self.lock_inner().connect_in_progress = false;
                return;
            }
            // tick_supervisor 判定 due 与这里取得连接锁之间，用户可能已经断开/休眠：
            // 不能再把刚被挂起的会话启动起来。
            {
                let inner = self.lock_inner();
                if inner.stopped || inner.device_suspended {
                    return;
                }
            }
            match self.connect_attempt(&mut facts) {
                Ok(value) => healthy = value,
                Err(err) => error = Some(err),
            }
        }
        let mut events: Vec<RouterEvent> = Vec::new();
        let mut stop_late_session = false;
        {
            let mut inner = self.lock_inner();
            inner.connect_in_progress = false;
            if inner.stopped {
                return;
            }
            if inner.device_suspended {
                // 用户在连接过程中点了"断开"：丢弃晚到的 facts，保持 IDLE。
                inner.facts = None;
                inner.estimator = None;
                stop_late_session = true;
                if inner.state != State::Fault {
                    self.change_state(&mut inner, &mut events, State::Idle, "device.suspended");
                }
                self.emit_metrics(&mut events);
            } else if healthy && facts.is_some() {
                // P1：新连接（含自动重连）之前采到的真值不属于本次会话，
                // 不清零会让首次出口门控空等满 0.45s。
                inner.truth_seen = false;
                inner.facts = facts;
                self.recover(&mut inner, &mut events);
                self.emit_metrics(&mut events);
            } else {
                inner.reconnect_attempt += 1;
                let attempt = inner.reconnect_attempt;
                let backoff = C::RECONNECT_BACKOFF_S;
                let index = (attempt as usize).min(backoff.len()) - 1;
                // 用户点了「连接」之后的头几次重试要快：首连的 transient 失败
                // （forward 没释放、平板刚授权）通常一两秒就好，走满阶梯只会让
                // 30s 的连接窗口都耗在等待上（2.5.6 首装真机上就是这样卡住的）。
                let delay = if attempt <= C::FAST_RETRY_ATTEMPTS {
                    backoff[index].min(C::FAST_RETRY_INTERVAL_S)
                } else {
                    backoff[index]
                };
                inner.next_reconnect_at = self.clock.now() + delay;
                let (code, detail) = match &error {
                    Some(err) => {
                        let detail = if err.detail().is_empty() {
                            err.code().as_str().to_string()
                        } else {
                            err.detail().to_string()
                        };
                        (err.code().as_str().to_string(), detail)
                    }
                    None => (
                        ErrorCode::DeviceOffline.as_str().to_string(),
                        "连接后健康检查失败".to_string(),
                    ),
                };
                // 记下真实原因：RPC 层据此提前收尾（否则用户只能看着按钮转 30s）。
                inner.connect_failure_seq += 1;
                inner.last_connect_failure = Some(ConnectFailure {
                    seq: inner.connect_failure_seq,
                    code: code.clone(),
                    detail: detail.clone(),
                });
                eprintln!(
                    "[router] router.connect_failed attempt={attempt} code={code} detail={detail}"
                );
                eprintln!("[router] tablet.reconnect attempt={attempt} result=fail");
                self.emit_metrics(&mut events);
            }
        }
        if stop_late_session {
            // 连接期间晚到的断开：会话可能已经被 connect_attempt 拉起，必须再停掉。
            self.session.stop();
        }
        self.dispatch(events);
    }

    /// 连接尝试本体（持连接串行锁、不持状态锁）。
    fn connect_attempt(&self, facts: &mut Option<DeviceFacts>) -> Result<bool, RouterError> {
        *facts = self.read_facts();
        // 会话没在跑时，残留的事实（上一轮启动失败写下的）不代表能用：
        // 必须真的重新 start，否则后面每一轮都会"健康检查失败"却永远不重连。
        if facts.is_none() || !self.session.started() {
            *facts = Some(self.session.start()?);
        } else {
            match self.session.reconnect() {
                Some(result) => {
                    if let Some(candidate) = result? {
                        *facts = Some(candidate);
                    } else if !self.session.started() {
                        // 重连没拿到事实且会话没启动：只能老老实实重新 start。
                        *facts = Some(self.session.start()?);
                    }
                }
                None => {
                    *facts = Some(self.session.start()?);
                }
            }
        }
        if facts.is_none() {
            return Err(RouterError::device_offline("连接未返回 DeviceFacts"));
        }
        Ok(self.session_healthy())
    }

    /// 健康检查（连续 3 次失败才 FAULT，对应 Python _check_health_locked）。
    fn check_health(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>) {
        if self.session_healthy() {
            inner.health_failures = 0;
            return;
        }
        inner.health_failures += 1;
        if inner.health_failures >= HEALTH_FAILURE_LIMIT {
            let failures = inner.health_failures;
            self.fault(
                inner,
                events,
                ErrorCode::SocketBroken,
                &format!("健康检查连续失败 {failures} 次"),
            );
        }
    }

    /// 会话健康判定（对应 Python _session_healthy）。
    fn session_healthy(&self) -> bool {
        match self.session.health() {
            Ok(None) => true,
            Ok(Some(report)) => report.is_healthy(),
            Err(err) => {
                rdebug!("session.health 失败 err={err}");
                false
            }
        }
    }

    /// 轮询会话缓存的设备事实（对应 Python _check_rotation_locked）。
    fn check_rotation(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
    ) -> Option<DeviceFacts> {
        let facts = self.read_facts()?;
        if self.apply_facts(inner, events, facts.clone()) {
            Some(facts)
        } else {
            None
        }
    }

    /// 用新的设备事实重建估计器；返回尺寸/朝向是否真的变化（对应 Python _apply_facts_locked）。
    fn apply_facts(
        &self,
        inner: &mut Inner,
        events: &mut Vec<RouterEvent>,
        facts: DeviceFacts,
    ) -> bool {
        let old = match inner.facts.clone() {
            Some(old) => old,
            None => {
                // 2.6.2：facts 曾经被清空 = 新一次连接，设备可能已经换了；
                // 入口比例是按设备实测的，不能把上一台的绕过用。
                // 2.6.3：同一台设备重启软件后，优先用上次实测并落盘的比例。
                inner.warp_ratio_serial = None;
                self.ensure_warp_ratio(inner, &facts.serial);
                inner.entry_warp = None;
                inner.entry_fix = None;
                inner.entry_user_counts = (0, 0);
                inner.entry_user_model = (0.0, 0.0);
                inner.entry_fix_synced = false;
                inner.entry_fix_trusted = false;
                // P1：facts 被清空 = 新一次连接，指针真值也要重新采。
                inner.truth_seen = false;
                inner.facts = Some(facts);
                return false;
            }
        };
        // 2.6.3：换了设备（serial 变了）不能沿用上一台实测的入口比例。
        if facts.serial != old.serial {
            inner.warp_ratio_serial = None;
            self.ensure_warp_ratio(inner, &facts.serial);
            // 换设备时这次入口的存档也作废。
            inner.entry_warp = None;
            inner.entry_fix = None;
            inner.entry_user_counts = (0, 0);
            inner.entry_user_model = (0.0, 0.0);
            inner.entry_fix_synced = false;
            inner.entry_fix_trusted = false;
            // P1：换设备后上一台的真值不能算进本次连接。
            inner.truth_seen = false;
        }
        let changed = facts.width != old.width
            || facts.height != old.height
            || facts.orientation != old.orientation;
        if !changed {
            return false;
        }
        // 校准值优先（与 ensure_estimator 一致）：旋转只换宽高，不能把
        // motion.px_per_count 标定出的比例丢掉，否则入口 burst 的距离会整体算错。
        let mut estimator = match CursorEstimator::new(
            facts.width,
            facts.height,
            self.model_scale(facts.xscale_or_one()),
        ) {
            Ok(estimator) => estimator,
            Err(err) => {
                self.fault(
                    inner,
                    events,
                    err.code(),
                    &format!("旋转重建失败: {}", err.detail()),
                );
                return false;
            }
        };
        estimator.reset(None, None);
        inner.estimator = Some(estimator);
        inner.facts = Some(facts.clone());
        inner.overflow = 0.0;
        // 旋转后旧坐标系的入口纠偏/学习状态全部作废。
        inner.entry_fix = None;
        inner.entry_warp = None;
        inner.entry_user_counts = (0, 0);
        inner.entry_user_model = (0.0, 0.0);
        inner.entry_fix_synced = false;
        inner.entry_fix_trusted = false;
        inner.entry_speed = None;
        eprintln!(
            "[router] router.rotation width={} height={} orientation={}",
            facts.width, facts.height, facts.orientation
        );
        true
    }

    /// 会话朝向监听入口（对应 Python _on_session_facts）。
    pub fn on_session_facts(&self, facts: DeviceFacts) {
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = self.lock_inner();
            if inner.stopped {
                return;
            }
            if self.apply_facts(&mut inner, &mut events, facts.clone()) {
                events.push(RouterEvent::Orientation(facts));
            }
        }
        self.dispatch(events);
    }

    /// 显示器拓扑变化检测（对应 Python _check_desktop_locked）。
    fn check_desktop(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>) {
        let signature = self.monitor_signature();
        match inner.desktop_sig.as_ref() {
            None => {
                inner.desktop_sig = Some(signature);
                return;
            }
            Some(previous) if *previous == signature => return,
            Some(_) => {}
        }
        inner.desktop_sig = Some(signature.clone());
        if let Err(err) = self.desktop.refresh() {
            eprintln!("[router] router.desktop_refresh_failed err={err}");
            return;
        }
        self.reload_monitors();
        eprintln!(
            "[router] router.desktop_changed monitors={}",
            signature.len()
        );
        if inner.state == State::Captured {
            self.begin_return(inner, events, "display", true, None);
        }
        self.validate_placement(inner);
    }

    /// 校验摆位是否仍然有效（对应 Python _validate_placement_locked）。
    fn validate_placement(&self, inner: &mut Inner) {
        let placement = match inner.placement.clone() {
            Some(placement) => placement,
            None => return,
        };
        let valid = match self.desktop.segment_exists(&placement.segment) {
            Some(value) => value,
            None => self.segment_in_current_geometry(&placement.segment),
        };
        if !valid {
            self.reanchor_placement(inner);
        }
    }

    /// 边段是否仍在当前拓扑里（对应 Python _segment_in_current_geometry）。
    fn segment_in_current_geometry(&self, segment: &EdgeSegment) -> bool {
        self.desktop
            .exterior_segments()
            .iter()
            .any(|item| item == segment)
    }

    /// 摆位失效后重新锚定到主屏同侧（对应 Python _reanchor_placement_locked）。
    fn reanchor_placement(&self, inner: &mut Inner) {
        let segments = self.desktop.exterior_segments();
        if segments.is_empty() {
            return;
        }
        let old = inner.placement.clone();
        let target_edge = match &old {
            Some(placement) => placement.segment.edge,
            None => self.config_edge_or_right(),
        };
        let mut candidates: Vec<EdgeSegment> = segments
            .iter()
            .filter(|segment| segment.edge == target_edge)
            .copied()
            .collect();
        if let Some(primary) = self.primary_monitor() {
            let same_monitor: Vec<EdgeSegment> = candidates
                .iter()
                .filter(|segment| segment.monitor_handle == primary.handle)
                .copied()
                .collect();
            if !same_monitor.is_empty() {
                candidates = same_monitor;
            }
        }
        if candidates.is_empty() {
            candidates = segments;
        }
        let mut best = match candidates.first() {
            Some(first) => *first,
            None => return,
        };
        for candidate in &candidates {
            if candidate.length() > best.length() {
                best = *candidate;
            }
        }
        let corner_priority = self.corner_priority_from(old.as_ref(), false);
        // 2.5.0：重锚定只换边段，保留用户调过的显示缩放；
        // 新摆位默认 1.0（真实像素）。
        let scale = match &old {
            Some(placement) => placement.scale,
            None => SCALE_DEFAULT,
        };
        match Placement::new(best, 0.5, scale, corner_priority) {
            Ok(placement) => {
                inner.placement = Some(placement);
                eprintln!(
                    "[router] router.placement_reanchored edge={} span={}..{}",
                    best.edge.as_str(),
                    best.span_start,
                    best.span_end
                );
            }
            Err(err) => eprintln!("[router] router.reanchor_failed err={err}"),
        }
    }

    /// 每 10s 复查一次 pointer_speed（对应 Python _poll_pointer_speed_locked）。
    ///
    /// 2.0.4：这里**不再做任何 adb IO**。`link_probe` / `ensure_pointer_speed`
    /// 对真实会话只返回后台线程缓存的最近结果；以前每 10s 在这里同步跑
    /// `adb shell settings get`，碰上平板 system_server 忙就卡满 5s 超时，
    /// 路由线程在这段时间里不 drain 队列，平板上指针冻住、松手后再跳一段。
    ///
    /// 2.0.3：这次复查同时充当 **adb 链路心跳**。控制通道是 adb forward 出来的
    /// 本地 socket，平板的无线调试断掉时这条本地连接不会报错（对端是 adb server，
    /// 它照样 ACK），于是 health() 一直 healthy、状态一直「已连接」，但按键和鼠标
    /// 全被吞掉。只有 adb 调用本身会超时，所以拿它当探针：连续 3 次（约 30s）
    /// 失败就 FAULT，交还键盘鼠标，让界面如实显示断线。
    fn poll_pointer_speed(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>, now: f64) {
        if let Some(last) = inner.last_pointer_poll {
            if now - last < C::POINTER_SPEED_POLL_S {
                return;
            }
        }
        inner.last_pointer_poll = Some(now);
        // 先做一次廉价链路探针：只要 adb 还通就继续做 pointer_speed 复查，
        // 不通就别再发一条注定超时的命令，直接累计失败次数。
        let mut probe_ok = true;
        if let Some(result) = self.session.link_probe() {
            if let Err(err) = result {
                probe_ok = false;
                eprintln!("[router] session.link_probe 失败 err={err}");
            }
        }
        if probe_ok {
            inner.adb_link_failures = 0;
            return;
        }
        inner.adb_link_failures += 1;
        if inner.adb_link_failures >= ADB_LINK_FAILURE_LIMIT {
            let failures = inner.adb_link_failures;
            inner.adb_link_failures = 0;
            self.fault(
                inner,
                events,
                ErrorCode::SocketBroken,
                &format!("adb 链路连续 {failures} 次无响应（平板可能已掉线）"),
            );
        }
    }

    /// 重连成功后的恢复（对应 Python _recover_locked）。
    fn recover(&self, inner: &mut Inner, events: &mut Vec<RouterEvent>) {
        // 状态已经是 Idle（例如连接中按过急停）时 change_state 返回 false，
        // 但计数复位、估计器重建与事实刷新仍然必须执行。
        if inner.state != State::Idle {
            self.change_state(inner, events, State::Idle, "reconnect");
        }
        inner.health_failures = 0;
        inner.write_failures = 0;
        inner.reconnect_attempt = 0;
        inner.next_reconnect_at = 0.0;
        // 连上了：之前那次失败不再代表当前状态（序号保持单调，不回退）。
        inner.last_connect_failure = None;
        self.metrics.set_backlog(0);
        let mut failure: Option<RouterError> = None;
        if let Some(facts) = self.read_facts() {
            inner.facts = Some(facts);
        }
        match self.ensure_estimator(inner) {
            Err(err) => failure = Some(err),
            Ok(()) => {
                if let Some(mut estimator) = inner.estimator {
                    estimator.reset(None, None);
                    inner.estimator = Some(estimator);
                }
                if let Some(candidate) = self.read_facts() {
                    let current = inner.estimator;
                    let (width, height) = match current {
                        Some(estimator) => (estimator.width(), estimator.height()),
                        None => (0, 0),
                    };
                    if candidate.width != width || candidate.height != height {
                        match CursorEstimator::new(
                            candidate.width,
                            candidate.height,
                            self.model_scale(candidate.xscale_or_one()),
                        ) {
                            Ok(mut estimator) => {
                                estimator.reset(None, None);
                                inner.estimator = Some(estimator);
                            }
                            Err(err) => failure = Some(err),
                        }
                    }
                    inner.facts = Some(candidate);
                }
            }
        }
        if let Some(err) = failure {
            self.fault(
                inner,
                events,
                err.code(),
                &format!("重连恢复失败: {}", err.detail()),
            );
            return;
        }
        eprintln!("[router] tablet.reconnect result=ok");
    }

    // -- 剪贴板 ------------------------------------------------------------

    /// 接收线程入口：按开关把平板文本转交给 GUI，绝不直接碰 GUI（对应 Python _on_session_clipboard）。
    pub fn on_session_clipboard(&self, text: &str) {
        if !self.cfg().misc.clipboard_sync {
            return;
        }
        if self.lock_inner().stopped {
            return;
        }
        let mut events: Vec<RouterEvent> = Vec::new();
        events.push(RouterEvent::Clipboard(text.to_string()));
        self.dispatch(events);
        rdebug!(
            "router.clipboard_received chars={}",
            text.chars().count()
        );
    }

    /// 把 PC 剪贴板文本写进平板剪贴板（UTF-8，最多 4KB；对应 Python inject_clipboard）。
    pub fn inject_clipboard(&self, text: &str) -> bool {
        if !self.cfg().misc.clipboard_sync || text.is_empty() {
            return false;
        }
        let payload = truncate_utf8(text, 4096);
        if payload.is_empty() {
            return false;
        }
        match self.session.set_clipboard(&payload) {
            Ok(()) => {
                rdebug!("router.clipboard_sent chars={}", payload.chars().count());
                true
            }
            Err(err) => {
                eprintln!(
                    "[router] router.clipboard_failed code={} detail={}",
                    err.code(),
                    err.detail()
                );
                false
            }
        }
    }

    // -- 安卓导航键 --------------------------------------------------------

    /// 操作平板：后退 / 主页 / 最近任务 / 通知栏 / 电源 / 音量。
    ///
    /// 与快捷键、RPC 共用；不依赖接管状态与键盘转发开关 —— 只要平板连着就能用。
    /// 发送都在 Router 锁外（PITFALLS 2.5）。
    pub fn android_key(
        &self,
        action: crate::tablet::protocol::AndroidAction,
    ) -> Result<(), RouterError> {
        if self.session.facts().is_none() {
            return Err(RouterError::device_offline("平板未连接"));
        }
        match self.session.android_action(action) {
            Some(Ok(())) => {
                self.note_write_success(None);
                Ok(())
            }
            Some(Err(err)) => {
                self.note_write_failure(&err);
                Err(err)
            }
            None => Err(RouterError::device_offline("当前会话不支持安卓按键")),
        }
    }

    // -- 键盘 --------------------------------------------------------------

    /// 键盘入口；返回 true 表示本机应吞掉该键（对应 Python on_key）。
    pub fn on_key(&self, event: &KeyEvent) -> bool {
        self.on_key_action(event).0
    }

    /// 键盘入口（带快捷键动作）：接管期间命中的全局快捷键由调用方在锁外执行。
    ///
    /// 键盘钩子必须用这个版本，否则用户在接管状态下按 Ctrl+Alt+S 交还、Ctrl+Alt+Q 急停
    /// 都没有反应（PITFALLS 22）。
    ///
    /// 关键不变量：**同一个按键的抬起必须跟它的按下用同一个决定**（PITFALLS 20）。
    /// 返回 true 表示钩子吞掉该键、PC 收不到；因此只有报文真的转发成功（或本来就
    /// 不转发）时才允许返回 true —— 发送失败一律放行，并且把 suppress 记账回滚。
    pub fn on_key_action(&self, event: &KeyEvent) -> (bool, Option<HotkeyAction>) {
        if event.down {
            // 键盘操作可能伴随窗口切换；趁 IDLE/RETURNING 时刷新一次绝对光标。
            let refresh = self.lock_inner().state != State::Captured;
            if refresh {
                if let Some(position) = self.query_cursor_pos() {
                    self.lock_inner().pc_cursor = Some(position);
                }
            }
        }
        let (suppress, report, hotkey) = {
            let mut inner = self.lock_inner();
            let (suppress, report) = self.prepare_key(&mut inner, event);
            // 动作在锁外执行：路由回调/DLL 注入都可能回头进 Router（锁序见模块头）。
            let hotkey = inner.pending_hotkey.take();
            (suppress, report, hotkey)
        };
        let Some((modifier, usages)) = report else {
            return (suppress, hotkey);
        };
        // 发送在 Router 锁外：socket 写阻塞绝不能拖住鼠标 Raw Input（PITFALLS 2.5）。
        if let Err(err) = self.session.send_key(modifier, &usages) {
            // P0·A9：报文没发出去，这次按下实际是放行给 PC 的，记账必须跟着回滚。
            // 否则抬起时 `passed_keys` 里已经没有这个键（prepare_key 按"接管中"记账时
            // 会 remove），于是「按下放行、抬起被吞」，Windows 认为该键一直按着
            // （PITFALLS 20：左 Alt 卡住、字母全变菜单快捷键）。
            if event.down {
                self.lock_inner().passed_keys.insert(event.vk);
            }
            self.note_write_failure(&err);
            return (false, hotkey);
        }
        self.note_write_success(None);
        (suppress, hotkey)
    }

    /// 锁内完成状态判定与键位表更新（对应 Python _prepare_key_locked）。
    ///
    /// 关键不变量：**同一个按键的抬起必须跟它的按下用同一个决定**。钩子原先只看
    /// 「此刻的状态」，于是「Idle 时按下放行 → 组合键切到 CAPTURED → 抬起被吞」，
    /// Windows 会认为这个键一直按着（本机表现为左 Alt 卡住、字母全变成菜单快捷键，
    /// 用户看到的是「键盘失灵/对不上」，PITFALLS 20）。
    fn prepare_key(&self, inner: &mut Inner, event: &KeyEvent) -> (bool, Option<(u8, Vec<u8>)>) {
        self.track_safety(inner, event);
        if !event.down && inner.passed_keys.remove(&event.vk) {
            return (false, None);
        }
        let (suppress, report) = self.prepare_key_inner(inner, event);
        if event.down {
            if suppress {
                inner.passed_keys.remove(&event.vk);
            } else {
                inner.passed_keys.insert(event.vk);
            }
        }
        (suppress, report)
    }

    /// prepare_key 的判定主体（只按当前状态决定，不含抬起配对）。
    fn prepare_key_inner(&self, inner: &mut Inner, event: &KeyEvent) -> (bool, Option<(u8, Vec<u8>)>) {
        if let Some(win_vk) = Self::win_vk(event) {
            // Windows 键在接管期间必须整键消失：放行 keydown 会打开开始菜单，
            // 而 topmost 遮罩会拦住它的鼠标交互，用户看到的就是"整屏卡死"。
            if inner.state == State::Captured || inner.swallowed_win.contains(&win_vk) {
                if event.down {
                    inner.swallowed_win.insert(win_vk);
                } else {
                    inner.swallowed_win.remove(&win_vk);
                }
                return (true, None);
            }
            inner.swallowed_win.remove(&win_vk);
            return (false, None);
        }
        if self.is_passthrough(inner, event) {
            return (false, None);
        }
        // 按下被当作接管快捷键吞掉的主键，抬起必须跟着吞掉；即使期间已经交还/切走。
        if !event.down && inner.capture_hotkey_vk == Some(event.vk) {
            inner.capture_hotkey_vk = None;
            return (true, None);
        }
        if inner.state != State::Captured {
            return (false, None);
        }
        // 接管期间也要能按全局快捷键（交还 / 急停 / 平板按键），PITFALLS 22。
        if event.down {
            if let Some(action) = self.match_capture_hotkey(inner, event.vk) {
                inner.capture_hotkey_vk = Some(event.vk);
                inner.pending_hotkey = Some(action);
                rdebug!("router.hotkey.capture vk=0x{:02X}", event.vk);
                return (true, None);
            }
        }
        let cfg = self.cfg();
        let keyboard = &cfg.keyboard;
        if !keyboard.forward {
            return (false, None);
        }
        if is_safety_letter(event.vk) && !inner.ctrl_sides.is_empty() && !inner.alt_sides.is_empty() {
            rdebug!("router.safety_hotkey vk=0x{:02X}", event.vk);
            return (false, None);
        }
        let keymap = match self.ensure_keymap(inner) {
            Some(keymap) => keymap,
            None => return (false, None),
        };
        if !keymap.supports(event) {
            // 键位表没有这个键的可转发映射（音量键、F13+、部分布局的扫描键等）。
            // 绝不能按 suppress_pc 静默吞掉：平板收不到、本机也被吞，用户只看到
            // 「按了没反应」。放行给 PC，至少本机还有反应。
            rdebug!("router.kbd.unmapped vk=0x{:02X}", event.vk);
            return (false, None);
        }
        let report = match self.keymap_report(&keymap, event) {
            Some(report) => report,
            None => return (false, None),
        };
        let suppress = keyboard.suppress_pc;
        if suppress && !inner.suppress_logged {
            inner.suppress_logged = true;
            eprintln!(
                "[router] kbd.suppress.on layout={}",
                keyboard.layout
            );
        }
        (suppress, Some(report))
    }

    /// 维护 Ctrl/Alt 左右侧集合（对应 Python _track_safety）。
    fn track_safety(&self, inner: &mut Inner, event: &KeyEvent) {
        if is_ctrl_vk(event.vk) {
            let side = Self::modifier_side(event, 0xA3, 0x11);
            if event.down {
                inner.ctrl_sides.insert(side);
            } else {
                inner.ctrl_sides.remove(&side);
            }
        } else if is_alt_vk(event.vk) {
            let side = Self::modifier_side(event, 0xA5, 0x12);
            if event.down {
                inner.alt_sides.insert(side);
            } else {
                inner.alt_sides.remove(&side);
            }
        } else if is_shift_vk(event.vk) {
            let side = Self::modifier_side(event, 0xA1, 0x10);
            if event.down {
                inner.shift_sides.insert(side);
            } else {
                inner.shift_sides.remove(&side);
            }
        }
    }

    /// 识别左/右 Win；兼容只给扫描码的事件源（对应 Python _win_vk）。
    fn win_vk(event: &KeyEvent) -> Option<i32> {
        if is_win_vk(event.vk) {
            return Some(event.vk);
        }
        if event.vk == 0 && is_win_vk(event.scan & 0xFF) {
            return Some(event.scan & 0xFF);
        }
        None
    }

    /// 区分修饰键左右侧（对应 Python _modifier_side）。
    fn modifier_side(event: &KeyEvent, right_vk: i32, generic_vk: i32) -> i32 {
        if event.vk == right_vk {
            return 1;
        }
        if event.vk == generic_vk {
            let extended = event.is_extended || (event.scan & 0xE000) != 0;
            return if extended { 1 } else { 0 };
        }
        0
    }

    /// 是否原样透传（对应 Python _is_passthrough：只看已加载的 keymap）。
    fn is_passthrough(&self, inner: &Inner, event: &KeyEvent) -> bool {
        if inner.passthrough_vks.contains(&event.vk) {
            return true;
        }
        let keymap = match inner.keymap.as_ref() {
            Some(keymap) => Arc::clone(keymap),
            None => return false,
        };
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| keymap.is_passthrough(event)));
        match outcome {
            Ok(value) => value,
            Err(_) => {
                rdebug!("keymap.is_passthrough 失败");
                false
            }
        }
    }

    /// 接管期间的快捷键匹配：修饰键状态用我们自己跟踪的左右侧集合（Windows 那边被吞了）。
    fn match_capture_hotkey(&self, inner: &Inner, vk: i32) -> Option<HotkeyAction> {
        let bindings = self
            .capture_hotkeys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if bindings.is_empty() {
            return None;
        }
        let ctrl = !inner.ctrl_sides.is_empty();
        let alt = !inner.alt_sides.is_empty();
        let shift = !inner.shift_sides.is_empty();
        let win = !inner.swallowed_win.is_empty();
        bindings
            .iter()
            .find(|binding| {
                binding.vk == vk
                    && binding.ctrl == ctrl
                    && binding.alt == alt
                    && binding.shift == shift
                    && binding.win == win
            })
            .map(|binding| binding.action)
    }

    /// 惰性构造内置键位表（对应 Python _ensure_keymap_locked）。
    fn ensure_keymap(&self, inner: &mut Inner) -> Option<Arc<dyn KeymapPort>> {
        if inner.keymap_loaded {
            return inner.keymap.clone();
        }
        inner.keymap_loaded = true;
        let names = self.cfg().keyboard.passthrough_keys.clone();
        let keymap: Arc<dyn KeymapPort> = Arc::new(BuiltinKeymap::new(names));
        inner.keymap = Some(Arc::clone(&keymap));
        Some(keymap)
    }

    /// 喂键位表（对应 Python _keymap_report）。
    fn keymap_report(
        &self,
        keymap: &Arc<dyn KeymapPort>,
        event: &KeyEvent,
    ) -> Option<(u8, Vec<u8>)> {
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| keymap.on_key(event)));
        match outcome {
            Ok(report) => report,
            Err(_) => {
                eprintln!("[router] router.keymap_failed");
                None
            }
        }
    }
}

impl CursorEstimator {
    /// 平板宽（浮点原值，对应 Python 的 self.W）。
    pub fn raw_width(&self) -> f64 {
        self.width
    }

    /// 平板高（浮点原值）。
    pub fn raw_height(&self) -> f64 {
        self.height
    }

    /// 精确中心目标 ((W-1)/2, (H-1)/2)（对应 Python 里 (estimator.W - 1) / 2）。
    pub fn center(&self) -> (f64, f64) {
        ((self.width - 1.0) / 2.0, (self.height - 1.0) / 2.0)
    }
}

impl Drop for Router {
    /// 对应 Python __del__：只释放遮罩，异常一律吞掉。
    fn drop(&mut self) {
        let _outcome = std::panic::catch_unwind(AssertUnwindSafe(|| self.mask.release()));
    }
}

/// 把 UTF-8 文本截到最多 max_bytes 字节，且不切断多字节字符（对应 Python bytes[:4096].decode(ignore)）。
fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// 是否 Ctrl 家族的 VK（Python _CTRL_VKS）。
fn is_ctrl_vk(vk: i32) -> bool {
    matches!(vk, 0x11 | 0xA2 | 0xA3)
}

/// 是否 Alt 家族的 VK（Python _ALT_VKS）。
fn is_alt_vk(vk: i32) -> bool {
    matches!(vk, 0x12 | 0xA4 | 0xA5)
}

/// 是否 Shift 家族的 VK（2.0.0：接管期间识别 Shift 组合的全局快捷键）。
fn is_shift_vk(vk: i32) -> bool {
    matches!(vk, 0x10 | 0xA0 | 0xA1)
}

/// 是否左/右 Win（Python _WIN_VKS）。
fn is_win_vk(vk: i32) -> bool {
    matches!(vk, 0x5B | 0x5C)
}

/// 保命热键的字母（Ctrl+Alt+S / Ctrl+Alt+Q，Python _SAFETY_LETTERS）。
fn is_safety_letter(vk: i32) -> bool {
    matches!(vk, 0x53 | 0x51)
}

// ---------------------------------------------------------------------------
// Windows 回退与计时精度（Python 里分别是 ctypes SetCursorPos 与
// winmm.timeBeginPeriod；这里尽量用已启用的 windows feature，缺 feature 时降级为 no-op）
// ---------------------------------------------------------------------------

/// 设置系统光标的最后回退（对应 Python ctypes.windll.user32.SetCursorPos）。
#[cfg(windows)]
fn fallback_set_cursor_pos(x: i32, y: i32) {
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
    let _result = unsafe { SetCursorPos(x, y) };
}

/// 非 Windows 平台的空实现（本 crate 仅支持 Windows，保留以便类型检查）。
#[cfg(not(windows))]
fn fallback_set_cursor_pos(_x: i32, _y: i32) {}

/// 提高系统计时精度（对应 Python _timer_begin）；返回是否成功。
#[cfg(windows)]
fn timer_period_begin(period_ms: u32) -> bool {
    match load_winmm_timer("timeBeginPeriod") {
        Some(function) => (unsafe { function(period_ms) }) == 0,
        None => false,
    }
}

/// 还原系统计时精度（对应 Python _timer_end）。
#[cfg(windows)]
fn timer_period_end(period_ms: u32) {
    if let Some(function) = load_winmm_timer("timeEndPeriod") {
        let _result = unsafe { function(period_ms) };
    }
}

/// 非 Windows 平台的空实现。
#[cfg(not(windows))]
fn timer_period_begin(_period_ms: u32) -> bool {
    false
}

/// 非 Windows 平台的空实现。
#[cfg(not(windows))]
fn timer_period_end(_period_ms: u32) {}

/// winmm 计时函数签名。
#[cfg(windows)]
type WinmmTimerFn = unsafe extern "system" fn(u32) -> u32;

/// 从 winmm.dll 动态解析 timeBeginPeriod / timeEndPeriod。
///
/// crate 没有启用 Win32_Media feature（不允许改 Cargo.toml），因此用 LibraryLoader
/// 动态取地址；winmm 是系统常驻模块，LoadLibraryW 的引用计数不递减也没关系，
/// 但解析只做一次（P1：以前 begin/end 每次进出都 LoadLibraryW+GetProcAddress）。
#[cfg(windows)]
fn load_winmm_timer(name: &str) -> Option<WinmmTimerFn> {
    static BEGIN: OnceLock<Option<WinmmTimerFn>> = OnceLock::new();
    static END: OnceLock<Option<WinmmTimerFn>> = OnceLock::new();
    let slot = match name {
        "timeBeginPeriod" => &BEGIN,
        "timeEndPeriod" => &END,
        _ => return None,
    };
    *slot.get_or_init(|| resolve_winmm_timer(name))
}

/// 真正做一次 LoadLibraryW + GetProcAddress（只由 `load_winmm_timer` 调一次）。
#[cfg(windows)]
fn resolve_winmm_timer(name: &str) -> Option<WinmmTimerFn> {
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    let module_name: Vec<u16> = "winmm.dll\0".encode_utf16().collect();
    let module = unsafe { LoadLibraryW(PCWSTR(module_name.as_ptr())) }.ok()?;
    let symbol: Vec<u8> = name.bytes().chain(std::iter::once(0u8)).collect();
    let address = unsafe { GetProcAddress(module, PCSTR(symbol.as_ptr())) }?;
    let raw: unsafe extern "system" fn() -> isize = address;
    Some(unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, WinmmTimerFn>(raw)
    })
}

/// 测试专用：探测 Router 状态锁是否空闲（用于验证键盘发送在锁外，PITFALLS 2.5）。
#[cfg(test)]
impl Router {
    fn try_lock_inner_for_test(&self) -> bool {
        match self.inner.try_lock() {
            Ok(guard) => {
                drop(guard);
                true
            }
            Err(_) => false,
        }
    }
}

// ===========================================================================
// 测试替身与门槛测试
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;
    use std::sync::Weak;

    use crate::logic::geometry::{Edge, EdgeSegment, MonitorInfo, Placement, Rect};
    use crate::win::desktop::resolve_corner_segments;

    /// GetCursorPos 必须在 Inner 锁外调用（2.2.0 热路径）。
    /// 每个 Raw Input 事件不得再向桌面端口克隆整套显示器列表。
    #[test]
    fn raw_events_reuse_monitor_snapshot() {
        let rig = make_rig(test_config());
        rig.tick(); // 建立 desktop_sig + 显示器快照
        let before = rig.desktop.monitors_calls();
        rig.raw(1, 0);
        rig.raw(1, 0);
        assert_eq!(
            rig.desktop.monitors_calls(),
            before,
            "热路径不应重复调用 DesktopPort::monitors()"
        );
    }

    /// 指标快照（进程采样 + 延迟排序）必须在 Inner 锁外执行。
    #[test]
    fn supervisor_metrics_run_outside_inner_lock() {
        let rig = make_rig(test_config());
        rig.tick();
        assert!(rig.usage.calls() > 0, "看护周期应产生指标快照");
        assert_eq!(
            rig.usage.violations(),
            0,
            "metrics.snapshot 不得在 Inner 锁内执行"
        );
    }

    #[test]
    fn cursor_query_runs_outside_inner_lock() {
        let rig = make_rig(test_config());
        rig.raw(1, 0);
        assert_eq!(
            rig.desktop.lock_violations(),
            0,
            "cursor_pos 不得在 Router Inner 锁内调用"
        );
    }

    #[test]
    fn raw_seen_logs_first_event_and_only_samples_in_debug() {
        assert!(raw_seen_is_report_point(1, false), "首条事件必须留下诊断");
        assert!(!raw_seen_is_report_point(2, false));
        assert!(!raw_seen_is_report_point(500, false));
        assert!(!raw_seen_is_report_point(4999, false));
        assert!(raw_seen_is_report_point(5000, true));
        assert!(!raw_seen_is_report_point(5000, false));
        assert!(raw_seen_is_report_point(10000, true));
    }

    // -----------------------------------------------------------------------
    // 假时钟
    // -----------------------------------------------------------------------

    /// 可精确推进的假时钟（对应 tests/fakes.py::FakeClock）。
    #[derive(Debug, Default)]
    struct FakeClock {
        now: Mutex<f64>,
    }

    impl FakeClock {
        /// 从给定时刻开始（make_rig 用 1000.0）。
        fn new(now: f64) -> Self {
            let clock = Self::default();
            *lock_mutex(&clock.now) = now;
            clock
        }

        /// 当前时刻。
        fn value(&self) -> f64 {
            *lock_mutex(&self.now)
        }

        /// 前进 seconds 秒。
        fn advance(&self, seconds: f64) {
            *lock_mutex(&self.now) += seconds;
        }

        /// 前进 ms 毫秒。
        fn advance_ms(&self, ms: i64) {
            self.advance(ms as f64 / 1000.0);
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> f64 {
            self.value()
        }
    }

    // -----------------------------------------------------------------------
    // 指标采样探针（验证 metrics.snapshot 不在 Inner 锁内执行）
    // -----------------------------------------------------------------------

    #[derive(Debug, Default)]
    struct LockProbeInner {
        router: Mutex<Option<Weak<Router>>>,
        calls: AtomicI32,
        violations: AtomicI32,
    }

    #[derive(Clone, Debug, Default)]
    struct LockProbeUsage(Arc<LockProbeInner>);

    impl LockProbeUsage {
        fn set_router(&self, router: &Arc<Router>) {
            *lock_mutex(&self.0.router) = Some(Arc::downgrade(router));
        }

        fn calls(&self) -> i32 {
            self.0.calls.load(Ordering::SeqCst)
        }

        fn violations(&self) -> i32 {
            self.0.violations.load(Ordering::SeqCst)
        }
    }

    impl crate::logic::metrics::ProcessUsage for LockProbeUsage {
        fn usage(&self) -> (f64, f64) {
            self.0.calls.fetch_add(1, Ordering::SeqCst);
            let probe = lock_mutex(&self.0.router).clone();
            if let Some(router) = probe.and_then(|weak| weak.upgrade()) {
                if !router.try_lock_inner_for_test() {
                    self.0.violations.fetch_add(1, Ordering::SeqCst);
                }
            }
            (0.0, 0.0)
        }
    }

    // -----------------------------------------------------------------------
    // 假会话
    // -----------------------------------------------------------------------

    /// 会话替身（对应 tests/fakes.py::FakeSession）。
    #[derive(Default)]
    struct FakeSession {
        facts: Mutex<Option<DeviceFacts>>,
        alive: Mutex<bool>,
        socket_ok: Mutex<bool>,
        has_facts: AtomicBool,
        start_error: Mutex<Option<ErrorCode>>,
        reconnect_error: Mutex<Option<ErrorCode>>,
        fail_sends: AtomicI32,
        mouse_reports: Mutex<Vec<(i32, i32, i32, i32)>>,
        key_reports: Mutex<Vec<(u8, Vec<u8>)>>,
        cursor_sets: Mutex<Vec<(i32, i32)>>,
        clipboards: Mutex<Vec<String>>,
        start_calls: AtomicI32,
        stop_calls: AtomicI32,
        reconnect_calls: AtomicI32,
        health_calls: AtomicI32,
        ensure_pointer_speed_calls: AtomicI32,
        cancel_calls: AtomicI32,
        facts_callback: Mutex<Option<Arc<dyn Fn(DeviceFacts) + Send + Sync>>>,
        clipboard_callback: Mutex<Option<Arc<dyn Fn(String) + Send + Sync>>>,
        lock_probe: Mutex<Option<Weak<Router>>>,
        /// 链路探针是否通过（默认 true；false 模拟 adb 掉线）。
        link_ok: Mutex<bool>,
        /// 接下来多少次 send_mouse 直接 panic（P0-4 线程护栅注入用）。
        panic_sends: AtomicI32,
        /// 接下来多少次 start 直接 panic（P0·A8 连接期 panic 注入用）。
        start_panics: AtomicI32,
        /// 接下来多少次 send_key 直接失败（P0·A9 键盘下发失败注入用）。
        fail_key_sends: AtomicI32,
        /// 接下来多少次 health 直接 panic（P0-4 线程护栅注入用）。
        health_panics: AtomicI32,
        /// refresh_orientation 被调用次数（2.5.x 贴边预热）。
        refresh_orientation_calls: AtomicI32,
        /// fresh_facts 被调用次数（2.5.6 入口前补查）。
        fresh_facts_calls: AtomicI32,
        /// fresh_facts 的返回值；None 表示“没有更新的事实”（默认，等价于旧行为）。
        fresh_facts_result: Mutex<Option<DeviceFacts>>,
        /// 2.6.0：指针真值（None = 会话不知道，入口走重同步）。
        pointer_truth: Mutex<Option<(f64, f64)>>,
        /// 2.6.1：设备是否提供真值通道（false = HarmonyOS，入口走沿边轴重同步）。
        truth_capable: AtomicBool,
        /// 2.6.3：学到的 warp 比例写了哪些（serial, ratio）。
        saved_warp_ratios: Mutex<Vec<(String, f64)>>,
        /// 2.6.3：模拟落盘后重启：入口能读回的比例。
        stored_warp_ratio: Mutex<Option<(String, f64)>>,
        /// 2.6.3：prime_pointer 是否生效，以及建指针时报告的坐标。
        prime_enabled: AtomicBool,
        prime_truth: Mutex<(f64, f64)>,
        /// 2.6.6：真值样本的时间栅栏，模拟 session.rs 的 note_pointer_moved 语义：
        /// 采样之后只要再发过带位移的报文，这份样本就不再等于真实指针。
        move_fence: Mutex<u64>,
        truth_fence: Mutex<u64>,
        /// 2.6.6：下一次 request_pointer_refresh 会"查到"的新样本。
        refresh_truth: Mutex<Option<(f64, f64)>>,
    }

    impl FakeSession {
        /// 默认连接状态的会话（facts = 1600x2560）。
        fn new() -> Self {
            let session = Self::default();
            *lock_mutex(&session.facts) = Some(default_facts());
            *lock_mutex(&session.alive) = true;
            *lock_mutex(&session.socket_ok) = true;
            session.has_facts.store(true, Ordering::SeqCst);
            *lock_mutex(&session.link_ok) = true;
            session.truth_capable.store(true, Ordering::SeqCst);
            session
        }

        /// 模拟"设备不提供光标真值"（HarmonyOS）。
        fn set_truth_capable(&self, capable: bool) {
            self.truth_capable.store(capable, Ordering::SeqCst);
        }

        /// 已记录的鼠标报文。
        fn reports(&self) -> Vec<(i32, i32, i32, i32)> {
            lock_mutex(&self.mouse_reports).clone()
        }

        /// 清空已记录的鼠标报文。
        fn clear_reports(&self) {
            lock_mutex(&self.mouse_reports).clear();
        }

        /// 已记录的键盘报文。
        fn keys(&self) -> Vec<(u8, Vec<u8>)> {
            lock_mutex(&self.key_reports).clone()
        }

        /// 清空已记录的键盘报文。
        fn clear_keys(&self) {
            lock_mutex(&self.key_reports).clear();
        }

        /// 设置设备事实（None = 未连接）。
        fn set_facts(&self, facts: Option<DeviceFacts>) {
            self.has_facts.store(facts.is_some(), Ordering::SeqCst);
            *lock_mutex(&self.facts) = facts;
        }

        /// 设置指针真值（None = 不知道）。Some 相当于"刚跑完一次 dumpsys"。
        fn set_pointer_truth(&self, truth: Option<(f64, f64)>) {
            if truth.is_some() {
                let fence = *lock_mutex(&self.move_fence);
                *lock_mutex(&self.truth_fence) = fence;
            }
            *lock_mutex(&self.pointer_truth) = truth;
        }

        /// 2.6.6：模拟"下一次补查会拿到这份真值"（相当于朝向线程在门控期间
        /// 跑完一次 dumpsys；真实会话就是 request_pointer_refresh 之后的行为）。
        fn deliver_truth_on_refresh(&self, truth: (f64, f64)) {
            *lock_mutex(&self.refresh_truth) = Some(truth);
        }

        /// 模拟上次运行落盘的比例（重启后入口应读到）。
        fn set_stored_warp_ratio(&self, serial: &str, ratio: f64) {
            *lock_mutex(&self.stored_warp_ratio) = Some((serial.to_string(), ratio));
        }

        /// 让 prime_pointer 成功，并把指针放在给定位置。
        fn set_prime(&self, truth: (f64, f64)) {
            *lock_mutex(&self.prime_truth) = truth;
            self.prime_enabled.store(true, Ordering::SeqCst);
        }

        /// 已写盘的 warp 比例。
        fn saved_warp_ratios(&self) -> Vec<(String, f64)> {
            lock_mutex(&self.saved_warp_ratios).clone()
        }

        /// 模拟写失败次数。
        fn set_fail_sends(&self, count: i32) {
            self.fail_sends.store(count, Ordering::SeqCst);
        }

        /// 模拟健康状态。
        fn set_health(&self, alive: bool, socket_ok: bool) {
            *lock_mutex(&self.alive) = alive;
            *lock_mutex(&self.socket_ok) = socket_ok;
        }

        /// 模拟 adb 链路探针结果（false = 掉线）。
        fn set_link_ok(&self, ok: bool) {
            *lock_mutex(&self.link_ok) = ok;
        }

        /// 注入 count 次 send_mouse panic（验证 sender 线程护栅）。
        fn set_panic_sends(&self, count: i32) {
            self.panic_sends.store(count, Ordering::SeqCst);
        }

        /// 注入 count 次 health panic（验证 supervisor 线程护栅）。
        fn set_health_panics(&self, count: i32) {
            self.health_panics.store(count, Ordering::SeqCst);
        }

        /// 注入 count 次 start panic（验证连接期 panic 之后标志能复位）。
        fn set_start_panics(&self, count: i32) {
            self.start_panics.store(count, Ordering::SeqCst);
        }

        /// 注入 count 次键盘写失败（验证返回值与 suppress 记账一致）。
        fn set_fail_key_sends(&self, count: i32) {
            self.fail_key_sends.store(count, Ordering::SeqCst);
        }

        /// 计数器快照。
        fn count(&self, counter: &AtomicI32) -> i32 {
            counter.load(Ordering::SeqCst)
        }
    }

    impl fmt::Debug for FakeSession {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("FakeSession")
        }
    }

    impl SessionPort for FakeSession {
        /// 与 read_facts 保持一致：有事实就算"在跑"（测试里用 facts 表达会话状态）。
        fn started(&self) -> bool {
            lock_mutex(&self.facts).is_some()
        }

        fn send_mouse(&self, buttons: i32, dx: i32, dy: i32, wheel: i32) -> Result<(), RouterError> {
            let panics = self.panic_sends.load(Ordering::SeqCst);
            if panics > 0 {
                self.panic_sends.store(panics - 1, Ordering::SeqCst);
                panic!("模拟 sender 线程 panic");
            }
            let remaining = self.fail_sends.load(Ordering::SeqCst);
            if remaining > 0 {
                self.fail_sends.store(remaining - 1, Ordering::SeqCst);
                return Err(RouterError::new(ErrorCode::SocketBroken, "模拟写失败"));
            }
            // 真实会话只在"带位移"的报文之后作废真值样本（`note_pointer_moved`），
            // 心跳的零位移报文不作废。测试替身保持同样语义，否则入口纠偏会拿着
            // "入口前"的旧样本反复纠。
            if dx != 0 || dy != 0 {
                // 只推进栅栏，不清掉样本本身：真实会话保留样本、靠时间戳判过期，
                // 下一次 dumpsys 回来后样本重新有效（出口门控就等这一次）。
                *lock_mutex(&self.move_fence) += 1;
            }
            lock_mutex(&self.mouse_reports).push((buttons, dx, dy, wheel));
            Ok(())
        }

        fn send_key(&self, modifier: u8, usages: &[u8]) -> Result<(), RouterError> {
            // 转发路径必须在 Router 锁外（PITFALLS 2.5）；send_keyboard_zero 走空 usages，
            // 按 PITFALLS 2.4 它本来就发生在锁内，因此只检查真正转发按键的调用。
            let probe = lock_mutex(&self.lock_probe).clone();
            if !usages.is_empty() {
                if let Some(weak) = probe {
                if let Some(router) = weak.upgrade() {
                    assert!(
                            router.try_lock_inner_for_test(),
                            "键盘发送发生在 Router 锁内（PITFALLS 2.5）"
                        );
                    }
                }
            }
            let remaining = self.fail_key_sends.load(Ordering::SeqCst);
            if remaining > 0 {
                self.fail_key_sends.store(remaining - 1, Ordering::SeqCst);
                return Err(RouterError::new(ErrorCode::SocketBroken, "模拟键盘写失败"));
            }
            lock_mutex(&self.key_reports).push((modifier, usages.to_vec()));
            Ok(())
        }

        fn facts(&self) -> Option<DeviceFacts> {
            if !self.has_facts.load(Ordering::SeqCst) {
                return None;
            }
            lock_mutex(&self.facts).clone()
        }

        /// 2.6.0：入口 warp 的真值通道（测试里直接给坐标）。
        ///
        /// 2.6.6：采样之后发过位移报文就判过期，与 session.rs 的
        /// `note_pointer_moved` / `last_pointer_move` 一致。
        fn pointer_truth(&self, _max_age_s: f64) -> Option<(f64, f64)> {
            let sample = (*lock_mutex(&self.pointer_truth))?;
            let moved = *lock_mutex(&self.move_fence);
            let sampled = *lock_mutex(&self.truth_fence);
            (sampled >= moved).then_some(sample)
        }

        /// 2.6.6：门控期间请求补查 —— 有排队的样本就当作这次查到了。
        fn request_pointer_refresh(&self) -> bool {
            match lock_mutex(&self.refresh_truth).take() {
                Some(truth) => {
                    self.set_pointer_truth(Some(truth));
                    true
                }
                None => false,
            }
        }

        /// 2.6.1：设备是否有 CursorStatesByDisplay（HarmonyOS 没有）。
        fn pointer_truth_capable(&self) -> bool {
            self.truth_capable.load(Ordering::SeqCst)
        }

        /// 2.6.3：模拟上次运行落盘的比例。
        fn load_warp_ratio(&self, serial: &str) -> Option<f64> {
            let stored = lock_mutex(&self.stored_warp_ratio).clone()?;
            (stored.0 == serial).then_some(stored.1)
        }

        /// 2.6.3：记录写盘调用。
        fn save_warp_ratio(&self, serial: &str, ratio: f64) {
            lock_mutex(&self.saved_warp_ratios).push((serial.to_string(), ratio));
        }

        /// 2.6.3：模拟 nudge 之后 Android 建立了指针（直接给真值）。
        fn prime_pointer(&self) -> bool {
            if !self.prime_enabled.load(Ordering::SeqCst) {
                return false;
            }
            let truth = *lock_mutex(&self.prime_truth);
            *lock_mutex(&self.pointer_truth) = Some(truth);
            true
        }

        fn health(&self) -> Result<Option<HealthReport>, RouterError> {
            self.health_calls.fetch_add(1, Ordering::SeqCst);
            let panics = self.health_panics.load(Ordering::SeqCst);
            if panics > 0 {
                self.health_panics.store(panics - 1, Ordering::SeqCst);
                panic!("模拟 supervisor 线程 panic");
            }
            Ok(Some(HealthReport {
                alive: *lock_mutex(&self.alive),
                socket_ok: *lock_mutex(&self.socket_ok),
                uhid_created: true,
                server_alive: true,
                consecutive_failures: 0,
                last_error: String::new(),
                uptime_s: 1.0,
                sent: 0,
            }))
        }

        fn set_clipboard(&self, text: &str) -> Result<(), RouterError> {
            lock_mutex(&self.clipboards).push(text.to_string());
            Ok(())
        }

        fn stop(&self) {
            self.stop_calls.fetch_add(1, Ordering::SeqCst);
        }

        fn start(&self) -> Result<DeviceFacts, RouterError> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            let panics = self.start_panics.load(Ordering::SeqCst);
            if panics > 0 {
                self.start_panics.store(panics - 1, Ordering::SeqCst);
                panic!("模拟连接期 panic");
            }
            if let Some(code) = *lock_mutex(&self.start_error) {
                return Err(RouterError::new(code, "模拟 start 失败"));
            }
            if !self.has_facts.load(Ordering::SeqCst) {
                return Err(RouterError::device_offline("会话没有 DeviceFacts"));
            }
            let facts = default_facts();
            *lock_mutex(&self.facts) = Some(facts.clone());
            Ok(facts)
        }

        fn reconnect(&self) -> Option<Result<Option<DeviceFacts>, RouterError>> {
            self.reconnect_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(code) = *lock_mutex(&self.reconnect_error) {
                return Some(Err(RouterError::new(code, "模拟 reconnect 失败")));
            }
            Some(Ok(self.facts()))
        }

        fn ensure_pointer_speed(&self) -> Option<Result<(), RouterError>> {
            self.ensure_pointer_speed_calls.fetch_add(1, Ordering::SeqCst);
            Some(Ok(()))
        }

        fn link_probe(&self) -> Option<Result<(), RouterError>> {
            if *lock_mutex(&self.link_ok) {
                Some(Ok(()))
            } else {
                Some(Err(RouterError::new(
                    ErrorCode::SocketBroken,
                    "模拟 adb 链路失败",
                )))
            }
        }

        fn set_cursor_pos(&self, x: i32, y: i32) -> bool {
            lock_mutex(&self.cursor_sets).push((x, y));
            true
        }

        fn refresh_orientation(&self) -> bool {
            self.refresh_orientation_calls.fetch_add(1, Ordering::SeqCst);
            true
        }

        fn fresh_facts(&self, _max_age_s: f64, _timeout_s: f64) -> Option<DeviceFacts> {
            self.fresh_facts_calls.fetch_add(1, Ordering::SeqCst);
            lock_mutex(&self.fresh_facts_result).clone()
        }

        fn cancel_start(&self) -> bool {
            self.cancel_calls.fetch_add(1, Ordering::SeqCst);
            true
        }

        fn set_facts_callback(
            &self,
            callback: Option<Arc<dyn Fn(DeviceFacts) + Send + Sync>>,
        ) -> bool {
            *lock_mutex(&self.facts_callback) = callback;
            true
        }

        fn set_clipboard_callback(
            &self,
            callback: Option<Arc<dyn Fn(String) + Send + Sync>>,
        ) -> bool {
            *lock_mutex(&self.clipboard_callback) = callback;
            true
        }
    }

    /// 默认设备事实（对应 fakes.default_facts）。
    fn default_facts() -> DeviceFacts {
        DeviceFacts::new("FAKE0001", "FAKE", 1600, 2560, 0, 1.0, 0)
    }

    // -----------------------------------------------------------------------
    // 假桌面
    // -----------------------------------------------------------------------

    /// 光标查询状态。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FakeCursor {
        /// 有坐标。
        Position(i32, i32),
        /// 有 getter 但读不到。
        Missing,
    }

    /// 桌面替身（对应 tests/fakes.py::FakeDesktop）。
    #[derive(Debug)]
    struct FakeDesktop {
        monitors: Mutex<Vec<MonitorInfo>>,
        segments: Mutex<Vec<EdgeSegment>>,
        cursor: Mutex<FakeCursor>,
        refresh_calls: AtomicI32,
        monitors_calls: AtomicI32,
        corner_calls: Mutex<Vec<((i32, i32), Option<Edge>)>>,
        /// 2.2.0：cursor_pos 被调用时若 Inner 锁被占，记一次违规。
        lock_probe: Mutex<Option<Weak<Router>>>,
        lock_violations: AtomicI32,
    }

    impl FakeDesktop {
        /// 单显示器 1920x1080 + 右边缘整段（make_rig 默认）。
        fn new() -> Self {
            Self {
                monitors: Mutex::new(vec![monitor_one()]),
                segments: Mutex::new(vec![right_segment()]),
                cursor: Mutex::new(FakeCursor::Position(960, 540)),
                refresh_calls: AtomicI32::new(0),
                monitors_calls: AtomicI32::new(0),
                corner_calls: Mutex::new(Vec::new()),
                lock_probe: Mutex::new(None),
                lock_violations: AtomicI32::new(0),
            }
        }

        /// 替换显示器列表。
        fn set_monitors(&self, monitors: Vec<MonitorInfo>) {
            *lock_mutex(&self.monitors) = monitors;
        }

        /// 替换外轮廓段。
        fn set_segments(&self, segments: Vec<EdgeSegment>) {
            *lock_mutex(&self.segments) = segments;
        }

        /// 设置光标位置。
        fn set_cursor(&self, position: Option<(i32, i32)>) {
            *lock_mutex(&self.cursor) = match position {
                Some((x, y)) => FakeCursor::Position(x, y),
                None => FakeCursor::Missing,
            };
        }

        /// 记录到的角落裁决调用。
        fn corners(&self) -> Vec<((i32, i32), Option<Edge>)> {
            lock_mutex(&self.corner_calls).clone()
        }

        /// 刷新次数。
        fn refreshes(&self) -> i32 {
            self.refresh_calls.load(Ordering::SeqCst)
        }

        /// 桌面端口 monitors() 被调用次数（热路径应只在 tick/启动时增长）。
        fn monitors_calls(&self) -> i32 {
            self.monitors_calls.load(Ordering::SeqCst)
        }

        /// cursor_pos 在 Inner 锁内被调用的次数（必须为 0）。
        fn lock_violations(&self) -> i32 {
            self.lock_violations.load(Ordering::SeqCst)
        }
    }

    impl DesktopPort for FakeDesktop {
        fn monitors(&self) -> Vec<MonitorInfo> {
            self.monitors_calls.fetch_add(1, Ordering::SeqCst);
            lock_mutex(&self.monitors).clone()
        }

        fn bounding_box(&self) -> Rect {
            let monitors = lock_mutex(&self.monitors);
            let mut iter = monitors.iter();
            let mut bounds = match iter.next() {
                Some(first) => first.rect,
                None => return Rect::new(0, 0, 0, 0),
            };
            for monitor in iter {
                bounds = bounds.union(&monitor.rect);
            }
            bounds
        }

        fn cursor_pos(&self) -> CursorQuery {
            if let Some(router) = lock_mutex(&self.lock_probe).as_ref().and_then(Weak::upgrade) {
                if !router.try_lock_inner_for_test() {
                    self.lock_violations.fetch_add(1, Ordering::SeqCst);
                }
            }
            match *lock_mutex(&self.cursor) {
                FakeCursor::Position(x, y) => CursorQuery::Position(x, y),
                FakeCursor::Missing => CursorQuery::Unavailable,
            }
        }

        fn segments_at(&self, x: i32, y: i32, band: i32) -> Vec<EdgeSegment> {
            let monitors = lock_mutex(&self.monitors);
            let mut out = Vec::new();
            for segment in lock_mutex(&self.segments).iter() {
                let monitor = match monitors
                    .iter()
                    .find(|monitor| monitor.handle == segment.monitor_handle)
                {
                    Some(monitor) => monitor,
                    None => continue,
                };
                let rect = monitor.rect;
                let (line, coordinate, along) = match segment.edge {
                    Edge::Right => (rect.right, x, y),
                    Edge::Left => (rect.left - 1, x, y),
                    Edge::Top => (rect.top - 1, y, x),
                    Edge::Bottom => (rect.bottom, y, x),
                };
                if line - band <= coordinate
                    && coordinate <= line + band
                    && segment.contains_along(along)
                {
                    out.push(*segment);
                }
            }
            out
        }

        fn resolve_corner(
            &self,
            segments: &[EdgeSegment],
            delta: (i32, i32),
            priority: Option<Edge>,
        ) -> Option<EdgeSegment> {
            lock_mutex(&self.corner_calls).push((delta, priority));
            // P2#8：测试替身不再自己实现一份打分，直接复用生产裁决。
            resolve_corner_segments(segments, delta, priority)
        }

        fn exterior_segments(&self) -> Vec<EdgeSegment> {
            lock_mutex(&self.segments).clone()
        }

        fn segment_exists(&self, segment: &EdgeSegment) -> Option<bool> {
            Some(
                lock_mutex(&self.segments)
                    .iter()
                    .any(|item| item == segment),
            )
        }

        fn refresh(&self) -> Result<(), RouterError> {
            self.refresh_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn set_cursor_pos(&self, x: i32, y: i32) -> bool {
            *lock_mutex(&self.cursor) = FakeCursor::Position(x, y);
            true
        }
    }

    /// make_rig 的显示器 1：1920x1080 主屏。
    fn monitor_one() -> MonitorInfo {
        MonitorInfo::new(1, "\\\\.\\DISPLAY1", Rect::new(0, 0, 1920, 1080), 96, true)
    }

    /// 右边缘整段。
    fn right_segment() -> EdgeSegment {
        EdgeSegment::new(1, Edge::Right, 0, 1080).expect("右边缘段合法")
    }

    // -----------------------------------------------------------------------
    // 假遮罩
    // -----------------------------------------------------------------------

    /// 遮罩替身（对应 tests/fakes.py::FakeMask）。
    #[derive(Debug, Default)]
    struct FakeMask {
        shown: Mutex<Vec<Option<Rect>>>,
        release_calls: AtomicI32,
        fail_show: AtomicBool,
    }

    impl FakeMask {
        /// 曾经 show 过的 clip。
        fn shown(&self) -> Vec<Option<Rect>> {
            lock_mutex(&self.shown).clone()
        }

        /// release 调用次数。
        fn releases(&self) -> i32 {
            self.release_calls.load(Ordering::SeqCst)
        }
    }

    impl MaskPort for FakeMask {
        fn show(&self, clip: Option<Rect>) -> Result<(), RouterError> {
            if self.fail_show.load(Ordering::SeqCst) {
                return Err(RouterError::new(ErrorCode::ClipCursorLeak, "模拟 show 失败"));
            }
            lock_mutex(&self.shown).push(clip);
            Ok(())
        }

        fn release(&self) {
            self.release_calls.fetch_add(1, Ordering::SeqCst);
        }

        fn diagnose(&self) -> String {
            let shown = lock_mutex(&self.shown);
            let clip = shown.last().copied().flatten();
            format!(
                "visible=False clip={clip:?} windows={}",
                if clip.is_some() { 1 } else { 0 }
            )
        }
    }

    // -----------------------------------------------------------------------
    // 假键位表
    // -----------------------------------------------------------------------

    /// 键位表替身（对应 tests/fakes.py::FakeKeymap：固定报告 (0, [4])）。
    #[derive(Debug)]
    struct FakeKeymap {
        report: Mutex<(u8, Vec<u8>)>,
        events: Mutex<Vec<KeyEvent>>,
        passthrough: HashSet<i32>,
        /// 这些 VK 被当成「键位表映射不出来」；默认全部支持。
        unsupported: Mutex<HashSet<i32>>,
        reset_calls: AtomicI32,
    }

    impl FakeKeymap {
        /// 默认报告 (0, [4])。
        fn new() -> Self {
            Self {
                report: Mutex::new((0, vec![4])),
                events: Mutex::new(Vec::new()),
                passthrough: HashSet::new(),
                unsupported: Mutex::new(HashSet::new()),
                reset_calls: AtomicI32::new(0),
            }
        }

        /// 修改固定报告。
        fn set_report(&self, modifier: u8, usages: Vec<u8>) {
            *lock_mutex(&self.report) = (modifier, usages);
        }

        /// 收到的按键事件数。
        fn event_count(&self) -> usize {
            lock_mutex(&self.events).len()
        }

        /// reset 调用次数。
        fn resets(&self) -> i32 {
            self.reset_calls.load(Ordering::SeqCst)
        }

        /// 把这个 VK 标成「映射不出来」。
        fn mark_unsupported(&self, vk: i32) {
            lock_mutex(&self.unsupported).insert(vk);
        }
    }

    impl KeymapPort for FakeKeymap {
        fn on_key(&self, event: &KeyEvent) -> Option<(u8, Vec<u8>)> {
            lock_mutex(&self.events).push(*event);
            Some(lock_mutex(&self.report).clone())
        }

        fn is_passthrough(&self, event: &KeyEvent) -> bool {
            self.passthrough.contains(&event.vk)
        }

        fn supports(&self, event: &KeyEvent) -> bool {
            !lock_mutex(&self.unsupported).contains(&event.vk)
        }

        fn reset(&self) {
            self.reset_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    // -----------------------------------------------------------------------
    // 测试装置（对应 tests/test_router.py::make_rig）
    // -----------------------------------------------------------------------

    /// 一套测试装置：Router + 全部替身 + 迁移记录。
    struct Rig {
        router: Arc<Router>,
        session: Arc<FakeSession>,
        desktop: Arc<FakeDesktop>,
        mask: Arc<FakeMask>,
        keymap: Arc<FakeKeymap>,
        clock: Arc<FakeClock>,
        usage: LockProbeUsage,
        transitions: Arc<Mutex<Vec<(State, State, String)>>>,
    }

    /// 与 tests/fakes.py::FakeConfig 对齐的配置。
    fn test_config() -> Config {
        let mut cfg = Config::default();
        cfg.motion.arm_px = i64::from(C::ARM_PX);
        cfg.motion.arm_window_ms = i64::from(C::ARM_WINDOW_MS);
        // 穿回阈值与指针比例都和录制 fixture 时的取值一致（默认值 2.0.1 起改了）：
        // 场景回放要逐条对拍，不能被新默认值带偏。
        cfg.motion.exit_overflow_px = 80;
        cfg.motion.px_per_count = 0.0;
        cfg.motion.edge_band_px = i64::from(C::EDGE_BAND_PX);
        cfg.motion.debounce_ms = i64::from(C::DEBOUNCE_MS);
        cfg.motion.entry_margin_px = i64::from(C::ENTRY_MARGIN_PX);
        cfg.motion.gain = 1.0;
        cfg.motion.report_hz = 1000;
        cfg.motion.hid_clamp = i64::from(C::HID_CLAMP);
        cfg.keyboard.forward = true;
        cfg.keyboard.suppress_pc = true;
        cfg.keyboard.passthrough_keys = vec!["VK_LWIN".to_string(), "VK_RWIN".to_string()];
        cfg.misc.clipboard_sync = true;
        cfg.misc.restore_pointer_speed = -3;
        cfg.placement.corner_priority = "right".to_string();
        cfg.device.auto_connect = true;
        cfg
    }

    #[test]
    fn passthrough_names_resolve_through_the_single_keymap_table() {
        // 这 12 个名字曾由 router 的私有兜底表提供（与 tablet::keymap 各存一份）。
        // 兜底已删，全部改走 VK_NAME_TO_CODE，这里钉住它们仍可解析、且没有第二份表。
        let names = [
            ("VK_LWIN", 0x5B),
            ("VK_RWIN", 0x5C),
            ("VK_APPS", 0x5D),
            ("VK_LCONTROL", 0xA2),
            ("VK_RCONTROL", 0xA3),
            ("VK_LSHIFT", 0xA0),
            ("VK_RSHIFT", 0xA1),
            ("VK_LMENU", 0xA4),
            ("VK_RMENU", 0xA5),
            ("VK_CONTROL", 0x11),
            ("VK_SHIFT", 0x10),
            ("VK_MENU", 0x12),
        ];
        let mut cfg = Config::default();
        cfg.keyboard.passthrough_keys = names.iter().map(|(name, _)| name.to_string()).collect();
        let resolved = resolve_passthrough(&cfg);
        for (name, vk) in names {
            assert!(resolved.contains(&vk), "{name} 应解析成 {vk:#04X}");
        }
        assert_eq!(resolved.len(), names.len());
    }

    /// 默认摆位：显示器 1 的右边缘（等价 make_placement）。
    fn default_placement() -> Placement {
        Placement::new(right_segment(), 0.5, 1.0, None).expect("默认摆位合法")
    }

    /// 构造一套装置（不调用 start，避免真起线程）。
    fn make_rig(cfg: Config) -> Rig {
        let clock = Arc::new(FakeClock::new(1000.0));
        let session = Arc::new(FakeSession::new());
        let desktop = Arc::new(FakeDesktop::new());
        let mask = Arc::new(FakeMask::default());
        let keymap = Arc::new(FakeKeymap::new());
        let transitions: Arc<Mutex<Vec<(State, State, String)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let session_port: Arc<dyn SessionPort> = session.clone();
        let desktop_port: Arc<dyn DesktopPort> = desktop.clone();
        let mask_port: Arc<dyn MaskPort> = mask.clone();
        let clock_port: Arc<dyn Clock> = clock.clone();
        let keymap_port: Arc<dyn KeymapPort> = keymap.clone();
        let usage = LockProbeUsage::default();
        let router = Arc::new(
            Router::new(cfg, session_port, desktop_port, mask_port)
                .with_clock(clock_port)
                .with_keymap(keymap_port)
                .with_process_usage(Box::new(usage.clone())),
        );
        usage.set_router(&router);
        *lock_mutex(&session.lock_probe) = Some(Arc::downgrade(&router));
        *lock_mutex(&desktop.lock_probe) = Some(Arc::downgrade(&router));
        {
            let sink = Arc::clone(&transitions);
            router.set_on_state_changed(move |old, new, reason| {
                lock_mutex(&sink).push((old, new, reason.to_string()));
            });
        }
        router.set_placement(default_placement());
        Rig {
            router,
            session,
            desktop,
            mask,
            keymap,
            clock,
            usage,
            transitions,
        }
    }

    impl Rig {
        /// 发一个鼠标事件（无按键、无滚轮）。
        fn raw(&self, dx: i32, dy: i32) {
            self.raw_full(dx, dy, 0, 0);
        }

        /// 发一个带按键位图的鼠标事件。
        fn raw_buttons(&self, dx: i32, dy: i32, buttons: i32) {
            self.raw_full(dx, dy, buttons, 0);
        }

        /// 发一个全字段鼠标事件。
        fn raw_full(&self, dx: i32, dy: i32, buttons: i32, wheel: i32) {
            self.router
                .on_raw(&RawDelta::new(dx, dy, buttons, wheel, false, 0.0));
        }

        /// 出帧。
        fn frame(&self) {
            self.router.sender_frame();
        }

        /// 让假时钟往前走一点再出一帧（真值要等报文静下来才算数）。
        fn frame_after(&self, seconds: f64) {
            self.clock.advance(seconds);
            self.router.sender_frame();
        }

        /// 看护一次。
        fn tick(&self) {
            self.router.tick_supervisor();
        }

        /// 记录的鼠标报文。
        fn reports(&self) -> Vec<(i32, i32, i32, i32)> {
            self.session.reports()
        }

        /// 清空鼠标报文记录。
        fn clear_reports(&self) {
            self.session.clear_reports();
        }

        /// 迁移三元组。
        fn transitions(&self) -> Vec<(State, State, String)> {
            lock_mutex(&self.transitions).clone()
        }

        /// 把光标放到右边缘中点。
        fn at_right_edge(&self) {
            self.desktop.set_cursor(Some((1919, 500)));
        }

        /// 边缘外推一小步，进入 ARMING。
        fn arm(&self) {
            self.at_right_edge();
            self.raw(5, 0);
            assert_eq!(self.router.state(), State::Arming, "应当进入 ARMING");
        }

        /// 手动接管（toggle_manual）。
        fn capture_manually(&self) {
            self.router.toggle_manual();
            assert_eq!(self.router.state(), State::Captured, "手动接管应进入 CAPTURED");
        }

        /// 连续出帧直到队列排空（1.7.10 起每帧最多 4 条，burst 也要跨帧）。
        ///
        /// 归零 burst 最长可达数百条（无真值时先小步归零再 warp），64 帧不够排空。
        fn settle(&self) {
            for _ in 0..1024 {
                if self.router.lock_queue().is_empty() {
                    break;
                }
                self.frame();
            }
        }

        /// 把队列发空并清掉记录。
        fn flush(&self) {
            self.settle();
            self.clear_reports();
        }

        /// 让入口限速窗口完全过去（硬窗口 + 平滑回落，等价于用户穿屏后停手
        /// 半秒才开始动）。
        ///
        /// 出口与按键类用例都用"瞬时大位移"驱动，限速器会把它当成危险甩动削掉；
        /// 真实报文是 1kHz 的小步，这里先把窗口走完再继续。限速器自己的裁剪行为
        /// 由 entry_speed_limit_* 用例覆盖。
        fn skip_entry_speed_window(&self) {
            self.clock
                .advance(C::ENTRY_SPEED_WINDOW_S + C::ENTRY_SPEED_RELEASE_S + 0.01);
        }

        /// 锁内状态访问。
        fn inner<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
            let mut guard = lock_mutex(&self.router.inner);
            f(&mut guard)
        }
    }

    /// 提取 payload 里的整数（缺省 0）。
    fn payload_i32(payload: &serde_json::Value, key: &str) -> i32 {
        payload.get(key).and_then(|value| value.as_i64()).unwrap_or(0) as i32
    }

    /// 逐条回放 fixture 的 script。
    fn apply_step(rig: &Rig, step: &Step) {
        match step.op.as_str() {
            "capture" | "release" => rig.router.toggle_manual(),
            "raw" => rig.raw_full(
                payload_i32(&step.payload, "dx"),
                payload_i32(&step.payload, "dy"),
                payload_i32(&step.payload, "buttons"),
                payload_i32(&step.payload, "wheel"),
            ),
            "key" => {
                let extended = step
                    .payload
                    .get("extended")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                let down = step
                    .payload
                    .get("down")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(true);
                let _suppressed = rig.router.on_key(&KeyEvent::new(
                    payload_i32(&step.payload, "vk"),
                    payload_i32(&step.payload, "scan"),
                    extended,
                    down,
                ));
            }
            "frame" => {
                let times = step
                    .payload
                    .get("times")
                    .and_then(|value| value.as_i64())
                    .unwrap_or(1);
                for _ in 0..times.max(0) {
                    // 1.7.10：每帧最多 4 条，录制的 burst 要跨多帧补发。
                    rig.frame();
                    rig.settle();
                }
            }
            other => panic!("fixture 里有未知 op: {other}"),
        }
    }

    // -----------------------------------------------------------------------
    // 门槛测试：回放 tests/fixtures/router_scenarios.json
    // -----------------------------------------------------------------------

    /// fixture 里的一个场景。
    #[derive(serde::Deserialize)]
    struct Scenario {
        name: String,
        script: Vec<Step>,
        expect: Expect,
    }

    /// fixture 里的一个脚本步骤。
    #[derive(serde::Deserialize)]
    struct Step {
        op: String,
        #[serde(default)]
        payload: serde_json::Value,
    }

    /// fixture 里记录的期望结果。
    #[derive(serde::Deserialize)]
    struct Expect {
        state: String,
        transitions: Vec<(String, String, String)>,
        mouse_reports: Vec<(i32, i32, i32, i32)>,
        key_reports: Vec<(u8, Vec<u8>)>,
        clip: Option<(i32, i32, i32, i32)>,
        estimator: Option<EstimatorExpect>,
    }

    /// fixture 里记录的估计器快照。
    #[derive(serde::Deserialize)]
    struct EstimatorExpect {
        x: f64,
        y: f64,
        width: i32,
        height: i32,
    }

    /// 门槛测试：5 个场景逐条回放，state/transitions/mouse_reports/key_reports/clip/estimator 全比。
    #[test]
    fn fixture_scenarios_replay_identically() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/router_scenarios.json");
        let text = std::fs::read_to_string(path).expect("读取 router_scenarios.json");
        let scenarios: Vec<Scenario> =
            serde_json::from_str(&text).expect("解析 router_scenarios.json");
        assert_eq!(scenarios.len(), 5, "门槛 fixture 应有 5 个场景");
        for scenario in &scenarios {
            let rig = make_rig(test_config());
            for step in &scenario.script {
                apply_step(&rig, step);
            }
            assert_scenario(&rig, scenario);
        }
    }

    /// 比对单个场景的全部期望。
    fn assert_scenario(rig: &Rig, scenario: &Scenario) {
        let name = scenario.name.as_str();
        let expected = &scenario.expect;

        // (1) 状态
        assert_eq!(
            rig.router.state().as_str(),
            expected.state.as_str(),
            "{name}: 最终状态不一致"
        );

        // (2) 迁移三元组（字符串逐条相等）
        let actual_transitions: Vec<(String, String, String)> = rig
            .transitions()
            .into_iter()
            .map(|(old, new, reason)| {
                (
                    old.as_str().to_string(),
                    new.as_str().to_string(),
                    reason,
                )
            })
            .collect();
        assert_eq!(
            actual_transitions, expected.transitions,
            "{name}: 状态迁移不一致"
        );

        // (3) 鼠标报文。fixture 由真线程录制，开头可能多 1 条纯心跳 [0,0,0,0]。
        // 2.2.0 起 IDLE/RETURNING 不再发心跳，所以 manual_release 结尾原有的两条
        // 空帧心跳已从 fixture 删除；这里仍只容忍开头 1 条录制噪声。
        let actual_reports = rig.reports();
        if expected.mouse_reports.len() == actual_reports.len() {
            assert_eq!(
                actual_reports, expected.mouse_reports,
                "{name}: 鼠标报文不一致"
            );
        } else {
            assert_eq!(
                expected.mouse_reports.len(),
                actual_reports.len() + 1,
                "{name}: 鼠标报文数量差 {}（只容忍 fixture 开头多 1 条心跳）",
                expected.mouse_reports.len() as i64 - actual_reports.len() as i64
            );
            assert_eq!(
                expected.mouse_reports[0],
                (0, 0, 0, 0),
                "{name}: 多出的首条必须是心跳"
            );
            assert_eq!(
                actual_reports,
                expected.mouse_reports[1..],
                "{name}: 鼠标报文不一致（已跳过开头心跳）"
            );
        }

        // (4) 键盘报文
        assert_eq!(
            rig.session.keys(),
            expected.key_reports,
            "{name}: 键盘报文不一致"
        );

        // (5) 剪贴条
        let actual_clip = rig.mask.shown().first().copied().flatten();
        let actual_clip = actual_clip.map(|rect| rect.as_tuple());
        assert_eq!(actual_clip, expected.clip, "{name}: clip 不一致");

        // (6) 估计器
        match (&expected.estimator, rig.router.estimator()) {
            (None, None) => {}
            (Some(expected_estimator), Some(estimator)) => {
                assert!(
                    (estimator.x - expected_estimator.x).abs() < 1e-6,
                    "{name}: estimator.x 期望 {} 实际 {}",
                    expected_estimator.x,
                    estimator.x
                );
                assert!(
                    (estimator.y - expected_estimator.y).abs() < 1e-6,
                    "{name}: estimator.y 期望 {} 实际 {}",
                    expected_estimator.y,
                    estimator.y
                );
                assert_eq!(
                    (estimator.width(), estimator.height()),
                    (expected_estimator.width, expected_estimator.height),
                    "{name}: estimator 尺寸不一致"
                );
            }
            (expected_estimator, estimator) => panic!(
                "{name}: estimator 存在性不一致（期望 {:?}，实际 {:?}）",
                expected_estimator.is_some(),
                estimator.map(|value| (value.width(), value.height()))
            ),
        }
    }

    // -----------------------------------------------------------------------
    // 关键单测
    // -----------------------------------------------------------------------

    /// 进入 CAPTURED：先补发全松、再 warp burst（PITFALLS 2.4），并顶满入口边。
    #[test]
    fn manual_entry_queues_all_zero_release_before_warp_burst() {
        let rig = make_rig(test_config());
        rig.capture_manually();

        assert_eq!(rig.mask.shown().len(), 1, "应显示一次遮罩");
        assert_eq!(
            rig.mask.shown()[0].map(|rect| rect.as_tuple()),
            Some((1919, 0, 1920, 1080)),
            "CLIPCURSOR 条应为右边缘 1 像素宽"
        );
        assert!(rig.reports().is_empty(), "出帧前不应有任何报文");
        assert_eq!(
            rig.router.estimator().and_then(|estimator| estimator.hit()),
            Some(Edge::Left),
            "入口应贴在 LEFT 边"
        );

        rig.settle();
        let reports = rig.reports();
        assert_eq!(reports[0], (0, 0, 0, 0), "首条必须是全零松键");
        assert!(reports.iter().all(|report| report.0 == 0), "接管瞬间所有按键位必须为 0");
        let total: i32 = reports.iter().map(|report| report.1).sum();
        assert!(total < 0, "入口 burst 必须把指针推向入口边，实际 {total}");
        // 2.6.0：贴边不再用 127 计数/条（平板会截断长串），改成小计数多几条，
        // 让 Android 真正把指针夹到边缘。
        let tail: Vec<(i32, i32, i32, i32)> = reports
            .iter()
            .rev()
            .take(C::ENTRY_PIN_REPORTS)
            .copied()
            .collect();
        assert_eq!(
            tail,
            vec![(0, -C::CALIBRATION_PIN_STEP, 0, 0); C::ENTRY_PIN_REPORTS],
            "入口末尾应是沿法线的小计数贴边报文"
        );
        assert_eq!(rig.router.estimator().map(|est| est.x), Some(0.0));

        let transitions = rig.transitions();
        assert!(transitions.contains(&(State::Idle, State::Arming, "manual".to_string())));
        assert!(transitions.contains(&(State::Arming, State::Captured, "manual".to_string())));
    }

    /// 2.5.5：出口**不再**按显示旋转换算（PITFALLS 38 重写）。
    ///
    /// 2.5.4 在 `send_mouse_message` 里乘了一次 M，理由是 `hoveringPointers`
    /// 的读数在 180° 上两轴取反。但那是**面板坐标**，用户看到的光标是它的镜像
    /// `(W-1-x, H-1-y)`：平台对相对报文乘 M、绘制光标时又乘 M⁻¹，两者相消。
    /// 再乘一次 M 的结果是：入口 burst 打到相反的一侧、鼠标往右推指针往左跑。
    /// 所以 orientation=0 与 orientation=2 必须发出**逐条相同**的报文。
    #[test]
    fn captured_reports_ignore_display_rotation() {
        let mut cfg = test_config();
        cfg.motion.px_per_count = 2.0;
        let upright = make_rig(cfg.clone());
        let turned = make_rig(cfg);
        upright.session.set_facts(Some(DeviceFacts::new(
            "FAKE0001", "FAKE", 1600, 2560, 0, 1.312, -3,
        )));
        turned.session.set_facts(Some(DeviceFacts::new(
            "FAKE0001", "FAKE", 1600, 2560, 2, 1.312, -3,
        )));

        upright.capture_manually();
        turned.capture_manually();
        upright.settle();
        turned.settle();

        let straight = upright.reports();
        let rotated = turned.reports();
        assert!(
            straight.iter().any(|report| report.1 != 0 || report.2 != 0),
            "入口 burst 不该是空的"
        );
        assert_eq!(
            straight, rotated,
            "显示旋转不该改变任何一条报文（平台自己会对齐）"
        );
    }

    /// 2.5.4：旋转重建估计器时不能丢掉 motion.px_per_count 的校准值。
    ///
    /// 旧实现用 facts.xscale（Android 的 XScale=1.312）直接覆盖，模型比例从
    /// 2.0 掉到 1.312，入口 burst 的距离与落点全偏（实机 resync 26→39、pin 9→13）。
    #[test]
    fn rotation_keeps_calibrated_px_per_count() {
        let mut cfg = test_config();
        cfg.motion.px_per_count = 2.0;
        let rig = make_rig(cfg);
        rig.router.toggle_manual();
        assert_eq!(
            rig.router.estimator().map(|est| est.xscale()),
            Some(2.0),
            "首次建估计器应按校准值"
        );

        rig.router.on_session_facts(DeviceFacts::new(
            "FAKE0001", "FAKE", 2560, 1600, 1, 1.312, 0,
        ));
        let estimator = rig.router.estimator().expect("旋转后应有估计器");
        assert_eq!((estimator.width(), estimator.height()), (2560, 1600));
        assert_eq!(estimator.xscale(), 2.0, "旋转不能覆盖校准比例");
    }

    /// 2.6.6：拿不到指针真值、模型也还没对齐过时，入口用**沿边轴重同步**归位：
    /// 整条 127 计数、约 2 倍轴长，而不是 230 条 7 计数对角扫屏。
    ///
    /// 扫屏在横屏下把 panel (0,0) 经 panel_to_logical 映射到平板底部 —— 用户
    /// 看到的就是入口边上的指针「瞬间跳到平板底部」。重同步只顶一条轴，报文数
    /// 少一个数量级，也不会先把指针甩到另一个角。
    #[test]
    fn entry_without_truth_resyncs_along_the_entry_edge() {
        for (cursor_y, entry_y) in [(500, 1240), (1000, 1740)] {
            let rig = make_rig(test_config());
            rig.desktop.set_cursor(Some((1919, cursor_y)));
            rig.raw(5, 0);
            assert_eq!(rig.router.state(), State::Arming, "应先进入 ARMING");
            rig.raw(200, 0);
            assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
            rig.settle();
            let moves: Vec<(i32, i32)> = rig
                .reports()
                .iter()
                .map(|report| (report.1, report.2))
                .filter(|(dx, dy)| *dx != 0 || *dy != 0)
                .collect();
            let first = moves.first().copied().expect("入口 burst 应有位移");
            assert!(
                first.0 == 0 && first.1.abs() == C::HID_CLAMP,
                "cursor_y={cursor_y} 入口应先走沿边轴满幅重同步: {first:?}"
            );
            assert!(
                moves
                    .iter()
                    .all(|(dx, dy)| dx.abs() <= C::HID_CLAMP && dy.abs() <= C::HID_CLAMP),
                "cursor_y={cursor_y} 入口报文不能超过 HID 上限: {moves:?}"
            );
            let diagonal = moves.iter().filter(|(dx, dy)| *dx != 0 && *dy != 0).count();
            assert_eq!(diagonal, 0, "沿边轴重同步不该同时走两条轴");
            let estimator = rig.router.estimator().expect("应有估计器");
            assert!(
                (estimator.y - f64::from(entry_y)).abs() < 1e-9,
                "cursor_y={cursor_y} 入口 y 应为 {entry_y}，实得 {}",
                estimator.y
            );
        }
    }

    /// 归零 burst 必须能把"模型在上、真实指针在下"的错位压回已知的 (0,0)。
    ///
    /// 用 2.86 px/count 的真实比例模拟 Android 端（模型按 2.0 校准）。旧实现
    /// 发 127 计数/条，被 Android 截断后根本到不了角落；小计数串逐条完整落地。
    #[test]
    fn home_pin_recovers_a_bottom_stuck_pointer() {
        let estimator = CursorEstimator::new(1600, 2560, 2.0).expect("合法尺寸");
        let reports = Router::home_pin_reports(&estimator);
        assert!(
            reports
                .iter()
                .all(|(dx, dy)| *dx == -C::CALIBRATION_PIN_STEP && *dy == -C::CALIBRATION_PIN_STEP),
            "归零必须用小计数报文: {reports:?}"
        );
        let mut real_x = 1400.0_f64;
        let mut real_y = 2559.0_f64;
        for (dx, dy) in &reports {
            real_x = (real_x + f64::from(*dx) * 2.86).clamp(0.0, 1599.0);
            real_y = (real_y + f64::from(*dy) * 2.86).clamp(0.0, 2559.0);
        }
        assert_eq!(
            (real_x, real_y),
            (0.0, 0.0),
            "归零必须把真实指针压到左上角"
        );

        // 归零之后模型知道自己在 (0,0)，warp 只走已知距离。真实/模型比例不同时
        // 由 warp_gain 承担（这里 2.86/2.0 ≈ 1.43），落点应贴近入口。
        let mut model = CursorEstimator::new(1600, 2560, 2.0).expect("合法尺寸");
        model.sync_to(0.0, 0.0);
        let warp = model.warp_to_calibrated(0.0, 500.0, 1.43);
        for (_, dy) in &warp {
            real_y = (real_y + f64::from(*dy) * 2.86).clamp(0.0, 2559.0);
        }
        assert!(
            (real_y - 500.0).abs() <= 21.0,
            "归零后 warp 落点应贴近入口，实得 {real_y}"
        );
    }

    /// 自动入口 warp 必须按 Android 加速饱和后的真实比例落点，而不是按 2px/count。
    ///
    /// 模拟 LIO-AN00：xscale=2，饱和后真实位移是模型换算的 1.5 倍。旧版 127
    /// count/包会把短距离放大得面目全非；这里 7 count/包时真实落点应与目标
    /// 相差不超过一个 chunk（3px * 7）。
    #[test]
    fn calibrated_entry_warp_matches_android_saturated_ratio() {
        let mut estimator = CursorEstimator::new(1176, 2400, 2.0).expect("合法尺寸");
        estimator.reset(Some(600.0), Some(700.0));
        let reports = estimator.warp_to_calibrated(0.0, 1091.0, C::WARP_GAIN_DEFAULT);

        assert!(
            reports.iter().all(|(dx, dy)| dx.abs() <= 7 && dy.abs() <= 7),
            "warp 报文必须限制在饱和 chunk 内: {reports:?}"
        );
        assert_eq!(estimator.x, 0.0, "模型 x 必须直接落到入口");
        assert_eq!(estimator.y, 1091.0, "模型 y 必须直接落到入口");

        // 真实设备按 1.5 倍模型比例移动；clamp 到屏幕边界。
        let mut real_x = 600.0_f64;
        let mut real_y = 700.0_f64;
        for (dx, dy) in &reports {
            real_x = (real_x + f64::from(*dx) * 3.0).clamp(0.0, 1175.0);
            real_y = (real_y + f64::from(*dy) * 3.0).clamp(0.0, 2399.0);
        }
        assert!(
            (real_x - 0.0).abs() <= 21.0 && (real_y - 1091.0).abs() <= 21.0,
            "真实落点应贴近入口，实得 ({real_x}, {real_y})"
        );
    }

    /// CGA-W00：实测完全线性（2.6795 px/count，1/7/70/127 计数、快慢一致，
    /// PITFALLS 39），warp_gain 必须是 1.0。旧的写死 1.5 会让入口 warp 按
    /// 4.02 px/count 折算报文、少走 33%，表现就是「指针停在屏幕底部」。
    #[test]
    fn calibrated_entry_warp_is_exact_on_linear_device() {
        let mut estimator = CursorEstimator::new(2136, 3200, 2.68).expect("合法尺寸");
        // 沿边轴已被 resync 顶到底边，法线轴（x）刚 pin 好在左边。
        estimator.reset(Some(0.0), Some(3199.0));
        let reports = estimator.warp_to_calibrated(0.0, 1629.0, 1.0);
        let mut real = 3199.0_f64;
        for (_, dy) in &reports {
            real = (real + f64::from(*dy) * 2.6795).clamp(0.0, 3199.0);
        }
        assert!(
            (real - 1629.0).abs() <= 21.0,
            "线性设备（无指针加速）落点应贴近入口，实得 {real}"
        );
    }

    /// 2.6.0：有指针真值时，入口直接真值 → warp，不再先"顶边"。
    ///
    /// 实测 CGA-W00 会把 127 计数/条的长串截断到六条左右，顶边的前提不成立；
    /// 旧实现于是把模型送到"以为在边上、真实还在屏幕中间"的状态，warp 落点
    /// 随机（用户看到指针先出现在中间、再跳到最下面）。真值在入口上方时第一段
    /// 沿边位移朝下（走向入口 1740），且模型以真值为起点、不再扫角。
    #[test]
    fn entry_uses_pointer_truth_instead_of_home_pin() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        assert_eq!(rig.router.state(), State::Arming, "应先进入 ARMING");
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let reports = rig.reports();
        let first_dy = reports
            .iter()
            .map(|report| report.2)
            .find(|dy| *dy != 0)
            .expect("入口 burst 应有沿边位移");
        assert!(first_dy > 0, "真值在入口上方，第一段应向下走: {first_dy}");
        let estimator = rig.router.estimator().expect("应有估计器");
        assert!(
            (estimator.y - 1740.0).abs() < 1e-9,
            "入口 y 应为 1740，实得 {}",
            estimator.y
        );
        assert!(estimator.synced(), "从真值出发后模型应标记为已对齐");
    }

    /// 2.7.0（S1）：指针停在入口边上时，入口沿边轴就地锚定。
    ///
    /// 用户从平板左上角穿出、再从 PC 右下角推回来时，PC 侧的绝对映射入口在
    /// (3199, 0)，平板指针却停在 (0,0)。旧实现把 3199px 的沿边差拆成 ~74 条
    /// 7 计数报文在 ~0.15s 内连发（PITFALLS 51）—— 用户看到指针先沿上边沿从
    /// 左扫到右。指针真值就在入口边上（法线 5px）时，沿边目标直接用真值，
    /// 只走法线轴，入口 burst 里不应出现任何沿边位移。
    #[test]
    fn entry_snaps_along_to_pointer_truth_when_pointer_is_on_the_edge() {
        let rig = make_rig(test_config());
        // 入口边是平板左缘（x=0）；真值离边 5px、沿边在 y=200。
        rig.session.set_pointer_truth(Some((5.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        assert_eq!(rig.router.state(), State::Arming, "应先进入 ARMING");
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let estimator = rig.router.estimator().expect("应有估计器");
        assert!(
            (estimator.y - 200.0).abs() < 1e-9,
            "沿边轴应就地锚定在真值 200，实得 {}",
            estimator.y
        );
        let reports = rig.reports();
        assert!(
            reports.iter().all(|report| report.2 == 0),
            "入口 burst 不应有沿边位移（旧实现会从 0 扫到 3199）: {reports:?}"
        );
        // 法线轴只差 5px（不到 1 个计数），余下只有 pin 的负计数。
        assert!(
            reports.iter().map(|report| report.1).sum::<i32>() <= 0,
            "不应沿 +x 搬动: {reports:?}"
        );
        assert!(estimator.synced(), "从真值出发后模型应标记为已对齐");
    }

    /// 2.7.1：锚定入口不需要「比例已学习」也按可信收手。
    ///
    /// 卸载勾「删除所有数据」会连 warp_ratio_state.json 一起删掉
    /// （warp_measured=false）。锚定落点直接取自真值，没有开环搬运误差
    /// 可纠；若 trusted 只认比例，锚定入口会掉进 0.3s 宽限，快速穿屏的
    /// 尾巴位移取消不了纠偏，手一停指针就被拽回落点（「回拽」）。
    #[test]
    fn anchored_entry_yields_to_user_movement_without_learned_ratio() {
        let rig = make_rig(test_config());
        // 比例未学习（warp_ratio_state.json 被清 / 新装机）。
        assert!(
            rig.router.warp_ratio_for_test().is_none(),
            "测试基线不应带已学比例"
        );
        // 入口边是平板左缘（x=0）；真值离边 5px、沿边在 y=200 → 就地锚定。
        rig.session.set_pointer_truth(Some((5.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        assert!(rig.router.entry_fix_pending(), "入口之后应登记纠偏");
        // 用户还在动（快速穿屏的尾巴）：时钟没走完宽限，锚定落点来自真值，
        // 纠偏应立即收手，而不是等 0.3s 宽限过后往回落点拽。
        rig.raw(6, 8);
        rig.settle();
        assert!(
            !rig.router.entry_fix_pending(),
            "无比例时锚定入口也应可信：用户一动纠偏就应收手，不往回落点拽"
        );
    }

    /// 没有真值通道的设备（HarmonyOS）不能走"归零扫屏"：那串 7 计数报文会把
    /// 指针从对角整屏拖到左上角，用户看到的是"每次穿屏都先甩到角落"。
    /// 这类设备必须回到 2.5.x 的沿边轴重同步，并且不再登记纠偏。
    #[test]
    fn entry_without_pointer_truth_uses_along_resync() {
        let rig = make_rig(test_config());
        rig.session.set_truth_capable(false);
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        assert_eq!(rig.router.state(), State::Arming, "应先进入 ARMING");
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let reports = rig.reports();
        // 沿边轴重同步：整条 127 计数（HID_CLAMP），不是 7 计数的小步。
        let first_dy = reports
            .iter()
            .map(|report| report.2)
            .find(|dy| *dy != 0)
            .expect("入口 burst 应有沿边位移");
        assert_eq!(
            first_dy.abs(),
            C::HID_CLAMP,
            "无真值入口应先用满幅重同步报文，实得 dy={first_dy}"
        );
        // 归零扫屏是"对角"的（每条同时带 dx、dy），沿边轴重同步只走一条轴。
        let diagonal = reports
            .iter()
            .filter(|report| report.1 != 0 && report.2 != 0)
            .count();
        assert!(
            diagonal <= 2,
            "无真值入口不该发对角归零扫屏：{diagonal} 条对角报文"
        );
        let estimator = rig.router.estimator().expect("应有估计器");
        assert!(
            !estimator.synced(),
            "沿边轴重同步之后模型位置仍是猜的，不该标成已对齐"
        );
        assert!(
            !rig.router.entry_fix_pending(),
            "没有真值通道就不该登记纠偏（否则每 0.12s 空跑一次 dumpsys）"
        );
    }

    /// 2.8.1：穿屏进入后 0.5s 内限速，甩出来的位移被削到令牌桶上限。
    ///
    /// 入口 warp 把 Android 的速度估计加热到饱和倍率，用户穿过去顺手再推一下
    /// 就会被放大成整屏位移（PITFALLS 41/51）。这里模拟"进入后立刻甩 60 计数"
    /// （测试比例 1px/计数）：只应放出 48px 冲刺量，剩下的 12px 直接丢弃，
    /// 且第二下甩动在没有时间补充令牌时一点也发不出去（不排队补发）。
    #[test]
    fn entry_speed_limit_caps_the_first_sweep_after_crossing() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((5.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.clear_reports();
        // 时钟不动：这一下没有令牌可补，只能用满桶的 48px。
        rig.raw(60, 0);
        rig.settle();
        let swept: i32 = rig.reports().iter().map(|report| report.1).sum();
        assert_eq!(
            swept,
            C::ENTRY_SPEED_BURST_PX as i32,
            "入口后第一段位移应被削到冲刺量 {swept}"
        );
        // 同一时刻再甩一次：预算已经用完，一条位移报文都不该发。
        rig.clear_reports();
        rig.raw(60, 0);
        rig.settle();
        let again: i32 = rig.reports().iter().map(|report| report.1).sum();
        assert_eq!(again, 0, "令牌用尽后不应再放出位移（不排队补发）: {again}");
    }

    /// 2.8.3：硬窗口与回落期都过去之后，限速状态彻底清掉、位移 1:1。
    ///
    /// 用户在平板上的正常移动不能被长期打折：总窗口过后同样的 60 计数应完整
    /// 送达，模型也照样走 60px（测试比例 1px/计数）。
    #[test]
    fn entry_speed_limit_expires_after_the_soft_window() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((5.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.clear_reports();
        rig.clock
            .advance(C::ENTRY_SPEED_WINDOW_S + C::ENTRY_SPEED_RELEASE_S + 0.01);
        rig.raw(60, 0);
        rig.settle();
        let swept: i32 = rig.reports().iter().map(|report| report.1).sum();
        assert_eq!(swept, 60, "总窗口过后不应再限速: {swept}");
        assert!(
            rig.inner(|inner| inner.entry_speed.is_none()),
            "总窗口过后应丢掉限速状态"
        );
    }

    /// 2.8.3：硬窗口结束后不是一刀摘掉，而是用 smoothstep 把放行比例抬回 1。
    /// 2.8.4：回落从 0.2s 延长到 0.5s，放行量摊到更长时间里慢慢爬升。
    ///
    /// 每段之前都等 40ms 以上让令牌桶补满（上限 48），再用同一个 120 计数
    /// （低于 HID 单条上限，避免被 clamp 截断）采样：硬窗口只放 48；随后每
    /// 1/4 回落时长取一点，放行量约 60 → 85 → 110 逐渐逼近 120，到总窗口
    /// 结束时正好 120，没有"突然变快"的台阶。
    #[test]
    fn entry_speed_limit_releases_smoothly_after_the_hard_window() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((5.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();

        let sample = |advance: f64| -> i32 {
            rig.clock.advance(advance);
            rig.clear_reports();
            rig.raw(120, 0);
            rig.settle();
            rig.reports().iter().map(|report| report.1).sum()
        };

        let step = C::ENTRY_SPEED_RELEASE_S / 4.0;
        // 回落刚开始 5ms：比硬窗口的 48 只多不到 1px。
        let at_start = sample(C::ENTRY_SPEED_WINDOW_S + 0.005);
        assert!(
            (48..=49).contains(&at_start),
            "回落起点应与硬窗口无缝衔接: {at_start}"
        );
        // 回落 1/4 处（s ≈ 0.17）：放行比例约 0.50，约 60px。
        let quarter = sample(step);
        assert!(
            (59..=61).contains(&quarter),
            "回落 1/4 处应只松开一点: {quarter}"
        );
        // 回落 1/2 处（s ≈ 0.51）：放行比例约 0.71，约 85px。
        let half = sample(step);
        assert!(
            (84..=86).contains(&half),
            "回落中点应只放出一半余量: {half}"
        );
        // 回落 3/4 处（s ≈ 0.85）：已接近全速，约 110px。
        let late = sample(step);
        assert!(
            (108..=111).contains(&late),
            "回落尾段应接近全速: {late}"
        );
        // 硬窗口 + 回落之后：状态清掉，原样 120。
        let after = sample(step);
        assert_eq!(after, 120, "回落结束后应完全放开: {after}");
        assert!(
            rig.inner(|inner| inner.entry_speed.is_none()),
            "回落结束后应丢掉限速状态"
        );
        assert!(
            at_start < quarter && quarter < half && half < late && late < after,
            "放行量必须单调上升: {at_start} {quarter} {half} {late} {after}"
        );
    }

    /// 2.8.1：窗口内正常手速（125Hz × 5 计数 ≈ 625px/s）完全不受限速影响。
    ///
    /// 限速只该削"甩"，不该把朝目标的小步移动也削掉；每帧补充的令牌足够覆盖
    /// 正常速度，20 帧的 100 计数应一个不少地送达。
    #[test]
    fn entry_speed_limit_keeps_normal_movement_intact() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((5.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.clear_reports();
        for _ in 0..20 {
            rig.clock.advance(0.008);
            rig.raw(5, 0);
        }
        rig.settle();
        let swept: i32 = rig.reports().iter().map(|report| report.1).sum();
        assert_eq!(swept, 100, "正常手速应完整送达: {swept}");
    }

    /// 入口落点闭环纠偏：burst 排空后读到真值，应补一条小报文把落点拉向目标。
    ///
    /// 平板对位移有速度放大（PITFALLS 40），开环 warp 只能到"大概"，纠偏这条
    /// 路径是入口准确性的最后一道保险。
    #[test]
    fn entry_fix_pulls_pointer_toward_truth_after_burst() {
        let rig = make_rig(test_config());
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        assert!(rig.router.entry_fix_pending(), "入口之后应登记纠偏");
        let target = rig.router.estimator().expect("应有估计器").position();
        rig.clear_reports();
        // 真值落在目标的右下（必须仍在平板内，否则 sync_to 会被屏幕边夹住，
        // 测的就不是同步本身了）：接下来应向左、向上纠。
        let truth = (target.0 + 300.0, target.1 + 60.0);
        rig.session.set_pointer_truth(Some(truth));
        // 第一帧：读到真值，先把模型钉到真值；纠偏报文要到下一帧才发。
        // 报文发出去后要静 [C::ENTRY_FIX_SETTLE_S] 才认样本。
        rig.frame_after(0.3);
        let synced = rig.router.estimator().expect("应有估计器").position();
        assert!(
            (synced.0 - truth.0).abs() < 0.5 && (synced.1 - truth.1).abs() < 0.5,
            "模型必须先对齐真值: {synced:?} vs {truth:?}"
        );
        // 后面几帧把纠偏报文发出去，模型按计数从真值回到目标。
        for _ in 0..3 {
            rig.frame_after(0.3);
        }
        let reports = rig.reports();
        let fix = reports
            .iter()
            .copied()
            .filter(|report| report.1 != 0 || report.2 != 0)
            .next_back()
            .expect("应有纠偏报文");
        assert!(fix.1 < 0, "真值在目标右侧应向左纠: {fix:?}");
        assert!(fix.2 < 0, "真值在目标下方应向上纠: {fix:?}");
        assert!(fix.1.abs() <= C::HID_CLAMP && fix.2.abs() <= C::HID_CLAMP);
        let moved = rig.router.estimator().expect("应有估计器").position();
        assert!(
            (moved.0 - target.0).abs() < 2.0 && (moved.1 - target.1).abs() < 2.0,
            "纠偏计数应把模型带回目标: {moved:?} vs {target:?}"
        );
        // 纠偏是有界的：没有更多新样本时它要停下，不能无限补报文。
        for _ in 0..8 {
            rig.frame_after(0.3);
        }
        assert!(
            !rig.router.entry_fix_pending(),
            "纠偏必须在有限批次内结束"
        );
    }

    /// 2.6.2：入口第一次从真值出发时，用 burst 后的真值反解真实 px/计数，
    /// 下一次入口的 warp 直接按它折算（不再用全局 warp_gain 猜）。
    #[test]
    fn entry_learns_warp_ratio_from_truth() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let target = rig.router.estimator().expect("应有估计器").position();
        let dy: i64 = rig
            .reports()
            .iter()
            .filter(|report| report.1 != 0 || report.2 != 0)
            .map(|report| i64::from(report.2))
            .sum();
        assert!(dy.abs() > 20, "y 轴应有入口 burst: dy={dy}");
        // 平板按 4.96 px/计数 执行了这次 burst（CGA-W00 的入口实测比例）。
        let simulated = 1450.0 + dy as f64 * 4.96;
        assert!(
            simulated > 1.0 && simulated < 3198.0,
            "模拟真值必须在屏内: {simulated}"
        );
        rig.session
            .set_pointer_truth(Some((target.0, simulated)));
        for _ in 0..3 {
            rig.frame_after(0.3);
        }
        let ratio = rig.router.warp_ratio_for_test().expect("应学到入口比例");
        assert!((ratio - 4.96).abs() < 0.6, "入口比例应≈4.96，实得 {ratio}");
        // 学到的值直接决定下一次 warp 的折算比例（scale 由设备事实给出）。
        let scale = rig.router.estimator().expect("应有估计器").xscale();
        assert!(
            ratio > scale * 1.5,
            "入口 burst 比例应显著高于普通移动的 scale: {ratio} vs {scale}"
        );
    }

    /// 2.6.3：用户穿屏后马上动鼠标、入口纠偏还没发过报文就退出时，出口的真值
    /// 仍然能反解入口 warp 比例（入口那条路在"用户一动就收手"时学不到）。
    #[test]
    fn exit_learns_warp_ratio_after_quick_move() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let target = rig.router.estimator().expect("应有估计器").position();
        let dy: i64 = rig
            .reports()
            .iter()
            .map(|report| i64::from(report.2))
            .sum();
        assert!(dy.abs() > 20, "y 轴应有入口 burst: dy={dy}");
        // 限速窗口已过：本用例用瞬时大位移驱动出口，不由入口限速参与。
        rig.skip_entry_speed_window();
        // 平板按 4.96 px/计数 执行了这次入口 warp；用户没停，直接推回左边缘。
        let simulated = 1450.0 + dy as f64 * 4.96;
        assert!(simulated > 1.0 && simulated < 3198.0);
        rig.session.set_pointer_truth(Some((target.0, simulated)));
        // 2.6.6：出口先过门控 —— 交还前要一份"覆盖了最后一条位移报文"的真值。
        // 这里模拟朝向线程在门控期间补查回来（request_pointer_refresh 的产物）。
        rig.session.deliver_truth_on_refresh((target.0, simulated));
        rig.raw(-200, 0);
        for _ in 0..6 {
            rig.frame_after(0.05);
        }
        assert_ne!(
            rig.router.state(),
            State::Captured,
            "推出左边缘应结束接管（RETURNING 或 IDLE）"
        );
        let ratio = rig.router.warp_ratio_for_test().expect("出口应学到入口比例");
        assert!(
            (ratio - 4.96).abs() < 0.6,
            "出口学到的比例应≈4.96，实得 {ratio}"
        );
        let saved = rig.session.saved_warp_ratios();
        assert_eq!(saved.last().map(|item| item.1), Some(ratio));
        assert_eq!(saved.last().map(|item| item.0.as_str()), Some("FAKE0001"));
    }

    /// 2.6.3：出口学习要减掉用户自己的位移。用户沿边轴走了 20 个计数
    /// （测试配置 model_scale=1.0，设备也按 1 px/计数），真值里这部分不能被
    /// 算成 warp 的位移，否则比例会被学高、下一次 warp 欠发。
    #[test]
    fn exit_learning_subtracts_user_movement() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let target = rig.router.estimator().expect("应有估计器").position();
        let dy: i64 = rig
            .reports()
            .iter()
            .map(|report| i64::from(report.2))
            .sum();
        assert!(dy.abs() > 20, "y 轴应有入口 burst: dy={dy}");
        // 限速窗口已过：这条 (0, 20) 要完整落到模型上。
        rig.skip_entry_speed_window();
        // 用户沿 y 走 20 计数：模型 +20，设备真值也 +20。
        rig.raw(0, 20);
        let simulated = 1450.0 + dy as f64 * 4.96 + 20.0;
        assert!(simulated > 1.0 && simulated < 3198.0);
        rig.session.set_pointer_truth(Some((target.0, simulated)));
        // 2.6.6：出口先过门控 —— 交还前要一份"覆盖了最后一条位移报文"的真值。
        // 这里模拟朝向线程在门控期间补查回来（request_pointer_refresh 的产物）。
        rig.session.deliver_truth_on_refresh((target.0, simulated));
        rig.raw(-200, 0);
        for _ in 0..6 {
            rig.frame_after(0.05);
        }
        assert_ne!(
            rig.router.state(),
            State::Captured,
            "推出左边缘应结束接管（RETURNING 或 IDLE）"
        );
        let ratio = rig.router.warp_ratio_for_test().expect("出口应学到入口比例");
        assert!(
            (ratio - 4.96).abs() < 0.6,
            "减掉用户位移后比例应≈4.96，实得 {ratio}"
        );
    }

    /// 2.6.6：模型判定到边、真值却还在平板中间 —— 不能交还。
    ///
    /// 这正是用户报的「还没贴到平板的边缘，鼠标就回到电脑了」：配置的
    /// px/计数（1.0）远小于平板真实值（~2.7），模型先撞上入口边并继续累计
    /// overflow，真实指针其实还在屏内。门控用真值否掉这次交还，把模型钉到
    /// 真值、补发攒下的位移，继续接管。
    #[test]
    fn exit_gate_keeps_capture_when_truth_is_inside_the_tablet() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.skip_entry_speed_window();
        // 门控期间补查回来的真值：还在屏内（x=900，离左边缘 900px）。
        rig.session.deliver_truth_on_refresh((900.0, 1500.0));
        rig.raw(-200, 0);
        for _ in 0..6 {
            rig.frame_after(0.05);
        }
        assert_eq!(
            rig.router.state(),
            State::Captured,
            "真值还在屏内时不能交还"
        );
        assert!(!rig.router.exit_gate_for_test(), "门控应当已收口");
        let estimator = rig.router.estimator().expect("应有估计器");
        let (x, _y) = estimator.position();
        assert!(
            (x - 900.0).abs() < 1e-9,
            "模型应钉到真值 900 继续接管，实得 {x}"
        );
    }

    /// 2.6.6：等不到真值时按模型交还，不能让用户卡在"推过边了但没反应"。
    #[test]
    fn exit_gate_times_out_without_truth() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.session.set_pointer_truth(None);
        rig.skip_entry_speed_window();
        rig.raw(-200, 0);
        for _ in 0..12 {
            rig.frame_after(0.05);
        }
        assert_ne!(
            rig.router.state(),
            State::Captured,
            "超时后应按模型交还（RETURNING 或 IDLE）"
        );
        assert!(
            rig.router.warp_ratio_for_test().is_none(),
            "没有真值就不该学比例"
        );
    }

    /// 2.6.6：门控期间按下按键 —— 用户要在平板上操作，立刻取消门控并补发位移。
    #[test]
    fn exit_gate_cancels_on_button_press() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.skip_entry_speed_window();
        rig.raw(-200, 0);
        assert!(rig.router.exit_gate_for_test(), "推过入口边应立即开始门控");
        rig.raw_buttons(0, 0, 1);
        assert_eq!(rig.router.state(), State::Captured, "按键按下应留在平板上");
        assert!(!rig.router.exit_gate_for_test(), "按键按下要取消门控");
    }

    /// 2.6.3：重启后第一次入口直接用上次落盘的比例，不再用配置值猜。
    #[test]
    fn entry_uses_persisted_warp_ratio() {
        let rig = make_rig(test_config());
        rig.session.set_stored_warp_ratio("FAKE0001", 4.96);
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        assert_eq!(
            rig.router.warp_ratio_for_test(),
            Some(4.96),
            "入口应加载上次落盘的比例"
        );
    }

    /// 2.6.3：入口用的是实测比例时，用户一动就取消纠偏 —— 不能等 0.3s
    /// 宽限再把用户拉回入口点（那就是"回拽"）。
    #[test]
    fn trusted_entry_skips_fix_on_user_move() {
        let rig = make_rig(test_config());
        rig.session.set_stored_warp_ratio("FAKE0001", 4.96);
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        assert!(
            rig.router.lock_inner().entry_fix.is_some(),
            "入口应登记纠偏"
        );
        rig.raw(0, 10);
        assert!(
            rig.router.lock_inner().entry_fix.is_none(),
            "实测比例下用户一动应立即取消纠偏"
        );
    }

    /// 2.6.6：入口不再发 230 条 7 计数对角扫屏，也不再等会话的 prime nudge。
    ///
    /// 扫屏在横屏下会把指针先甩到平板底部（panel (0,0) 的映射），而且要在入口同步
    /// 路径上多发两百多条报文。现在只有"真值可用 → 直接 warp"和"无真值 →
    /// 沿边轴重同步"两条路。
    #[test]
    fn entry_never_sends_the_home_pin_sweep() {
        let rig = make_rig(test_config());
        rig.session.set_prime((500.0, 1450.0));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        assert_eq!(rig.router.state(), State::Arming, "应先进入 ARMING");
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let reports = rig.reports();
        let corner = reports
            .iter()
            .filter(|report| {
                report.1.abs() == C::CALIBRATION_PIN_STEP
                    && report.2.abs() == C::CALIBRATION_PIN_STEP
            })
            .count();
        assert_eq!(corner, 0, "不该再有对角小计数扫屏，实得 {corner} 条");
        assert!(
            reports.len() < 200,
            "入口 burst 应只有重同步 + warp，实得 {} 条报文",
            reports.len()
        );
    }

    /// 入口纠偏收敛后用真值反解 burst 放大倍率：模型自洽时应学出 ≈1.0。
    #[test]
    fn entry_fix_learns_burst_factor_from_truth() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 200.0)));
        rig.desktop.set_cursor(Some((1919, 1000)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        let target = rig.router.estimator().expect("应有估计器").position();
        // 假设平板老实执行了 burst：真值正好落在目标上，倍率应学出 1.0。
        rig.session.set_pointer_truth(Some(target));
        for _ in 0..4 {
            rig.frame_after(0.3);
        }
        assert!(!rig.router.entry_fix_pending(), "目标已达成，纠偏应结束");
        let factor = rig.router.burst_factor_for_test();
        assert!(
            (factor - 1.0).abs() < 0.3,
            "自洽模型应学出 ≈1.0，实得 {factor}"
        );
    }

    /// 心跳必须携带当前按键位图，且不能把按住状态冲掉（PITFALLS 2.2）。
    #[test]
    fn heartbeat_keeps_held_buttons() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();

        rig.raw_buttons(0, 0, 1);
        rig.frame();
        let reports = rig.reports();
        assert_eq!(reports.last().copied(), Some((1, 0, 0, 0)), "按住左键应转发");

        rig.clear_reports();
        rig.frame(); // 队列空 → 心跳
        let heartbeat = rig.reports();
        assert_eq!(heartbeat.last().copied(), Some((1, 0, 0, 0)), "心跳必须带按键位");
        assert_eq!((heartbeat[0].1, heartbeat[0].2), (0, 0), "心跳不带位移");

        rig.clear_reports();
        rig.raw_buttons(3, 0, 0);
        rig.frame();
        assert_eq!(
            rig.reports().last().copied(),
            Some((0, 3, 0, 0)),
            "物理松开后新按键事件应正常转发"
        );
    }

    /// 空闲（未接管）出帧不得产生心跳流量。
    #[test]
    fn idle_frames_do_not_send_heartbeats() {
        let rig = make_rig(test_config());
        rig.frame();
        assert!(rig.reports().is_empty(), "IDLE 空帧不应发心跳");
    }

    /// CAPTURED 心跳最高 250Hz：1kHz 出帧也只能每 4ms 发一条。
    #[test]
    fn captured_heartbeats_are_rate_limited() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        rig.frame();
        assert_eq!(rig.reports().len(), 1, "接管后第一条心跳应立即发出");

        rig.clear_reports();
        rig.frame();
        assert!(rig.reports().is_empty(), "4ms 内不得重复发心跳");

        rig.clock.advance(0.003);
        rig.frame();
        assert!(rig.reports().is_empty(), "3ms 仍不足一个心跳周期");

        rig.clock.advance(0.002);
        rig.frame();
        assert_eq!(rig.reports().len(), 1, "超过 4ms 后恢复心跳");
    }

    /// 进入前已按住的键在物理松开前保持中性。
    #[test]
    fn press_before_entry_stays_neutral_until_release() {
        let rig = make_rig(test_config());
        rig.at_right_edge();
        rig.raw_buttons(5, 0, 1); // 按住左键外推 → ARMING
        assert_eq!(rig.router.state(), State::Arming);
        rig.raw_buttons(10, 0, 1);
        rig.raw_buttons(10, 0, 1);
        rig.raw_buttons(10, 0, 1);
        assert_eq!(rig.router.state(), State::Captured);

        rig.flush();
        rig.raw_buttons(5, 0, 1);
        rig.frame();
        assert_eq!(
            rig.reports().last().copied(),
            Some((0, 5, 0, 0)),
            "入口前按住的键必须保持中性"
        );

        rig.clear_reports();
        rig.raw_buttons(2, 0, 0);
        rig.frame();
        assert_eq!(
            rig.reports().last().copied(),
            Some((0, 2, 0, 0)),
            "松键后仍保持中性，直到新按键"
        );

        rig.clear_reports();
        rig.raw_buttons(2, 0, 1);
        rig.frame();
        assert_eq!(
            rig.reports().last().copied(),
            Some((1, 2, 0, 0)),
            "重新按下后应转发按键位"
        );
    }

    /// 滚轮按 120 单位累加/取整，余数留到下次。
    #[test]
    fn wheel_accumulates_120_units_per_detent() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();

        rig.raw_full(0, 0, 0, 120);
        rig.frame();
        assert_eq!(rig.reports().last().copied(), Some((0, 0, 0, 1)));

        rig.clear_reports();
        rig.raw_full(0, 0, 0, 60);
        rig.frame();
        assert_eq!(rig.reports().last().copied(), Some((0, 0, 0, 0)), "60 不足一格");

        rig.clear_reports();
        rig.raw_full(0, 0, 0, 60);
        rig.frame();
        assert_eq!(rig.reports().last().copied(), Some((0, 0, 0, 1)), "余数累加成 1 格");

        rig.clear_reports();
        rig.raw_full(0, 0, 0, -120);
        rig.frame();
        assert_eq!(rig.reports().last().copied(), Some((0, 0, 0, -1)), "反向一格");
    }

    /// Windows 键必须整键吞掉并锁存到 keyup（PITFALLS 2.1）。
    #[test]
    fn win_key_swallowed_and_latched() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.clear_keys();

        assert!(rig.router.on_key(&KeyEvent::new(0x5B, 0, false, true)));
        assert!(rig.router.on_key(&KeyEvent::new(0x5B, 0, false, false)));
        assert!(rig.router.on_key(&KeyEvent::new(0x5C, 0, true, true)));
        assert!(rig.router.on_key(&KeyEvent::new(0, 0x5B, false, true)));
        assert!(rig.session.keys().is_empty(), "Win 键不得转发");
        assert_eq!(rig.keymap.event_count(), 0, "Win 键不得进键位表");

        rig.router.emergency_stop();
        assert!(
            rig.router.on_key(&KeyEvent::new(0x5B, 0, false, false)),
            "急停后迟到的 keyup 仍要吞掉"
        );
        assert!(
            !rig.router.on_key(&KeyEvent::new(0x5B, 0, false, false)),
            "锁存清除后再按应放行"
        );
    }

    /// 键盘报文：CAPTURED 时转发并抑制本机，透传/未接管/关闭转发时放行。
    #[test]
    fn keyboard_reports_and_suppress() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.clear_keys();

        assert!(
            rig.router.on_key(&KeyEvent::new(0x41, 0, false, true)),
            "suppress_pc 时应吞键"
        );
        assert_eq!(rig.session.keys().last().cloned(), Some((0, vec![4])));

        // Ctrl+Alt+S 保命热键不转发
        rig.router.on_key(&KeyEvent::new(0xA2, 0, false, true));
        rig.router.on_key(&KeyEvent::new(0xA4, 0, false, true));
        rig.session.clear_keys();
        assert!(!rig.router.on_key(&KeyEvent::new(0x53, 0, false, true)));
        assert!(rig.session.keys().is_empty(), "保命热键不得转发");

        // 6KRO：最多 6 个 usage 原样转发
        rig.keymap.set_report(2, vec![4, 5, 6, 7, 8, 9]);
        rig.router.on_key(&KeyEvent::new(0x42, 0, false, true));
        assert_eq!(
            rig.session.keys().last().cloned(),
            Some((2, vec![4, 5, 6, 7, 8, 9]))
        );
    }

    /// 键位表映射不出来的键不能静默吞掉（2.8.2：这类键曾在两边同时失灵）。
    #[test]
    fn unmapped_key_is_passed_through_not_swallowed() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.clear_keys();
        rig.keymap.mark_unsupported(0xAD);
        assert!(
            !rig.router.on_key(&KeyEvent::new(0xAD, 0x20, true, true)),
            "映射不出来的键必须放行 PC"
        );
        assert!(rig.session.keys().is_empty(), "放行的键不得转发到平板");
        assert!(!rig.router.on_key(&KeyEvent::new(0xAD, 0x20, true, false)));
        assert_eq!(rig.keymap.event_count(), 0, "映射不出来的键不进键位表");
    }

    /// 内置键位表：标点 / 小键盘 / 系统键算能转发；超 HID 描述符上限的算不能。
    #[test]
    fn builtin_keymap_supports_punctuation_and_system_keys() {
        let keymap = BuiltinKeymap::new(Vec::new());
        for vk in [0xBC, 0xBE, 0xE2, 0x62, 0x2C, 0x90, 0xA2] {
            assert!(
                keymap.supports(&KeyEvent::new(vk, 0, false, true)),
                "vk=0x{vk:02X} 应当能转发"
            );
        }
        for vk in [0xAD, 0xB3, 0x99] {
            assert!(
                !keymap.supports(&KeyEvent::new(vk, 0, true, true)),
                "vk=0x{vk:02X} 不该宣称能转发"
            );
        }
    }

    /// forward=false 时不转发但也不吞键。
    #[test]
    fn keyboard_forward_disabled() {
        let mut cfg = test_config();
        cfg.keyboard.forward = false;
        let rig = make_rig(cfg);
        rig.capture_manually();
        rig.session.clear_keys();
        assert!(!rig.router.on_key(&KeyEvent::new(0x41, 0, false, true)));
        assert!(rig.session.keys().is_empty());
    }

    /// 非 CAPTURED 时不转发键盘。
    #[test]
    fn keyboard_ignored_when_not_captured() {
        let rig = make_rig(test_config());
        assert!(!rig.router.on_key(&KeyEvent::new(0x41, 0, false, true)));
        assert!(rig.session.keys().is_empty());
        assert!(!rig.router.on_key(&KeyEvent::new(0x5B, 0, false, true)));
        assert!(!rig.router.on_key(&KeyEvent::new(0x5B, 0, false, false)));
    }

    /// 抬起必须跟随按下的决定：否则 Windows 认为这个键一直按着。
    ///
    /// 现场故障（PITFALLS 20）：Ctrl+Alt+S 接管时 Ctrl/Alt 的按下发生在 IDLE 被放行，
    /// 抬起发生在 CAPTURED 被吞掉 → 左 Alt 卡在按下状态，字母全变成菜单快捷键，
    /// 用户看到的是「键盘很多按键失灵/对不上」。
    #[test]
    fn key_release_follows_down_decision() {
        let rig = make_rig(test_config());
        rig.session.clear_keys();
        assert!(
            !rig.router.on_key(&KeyEvent::new(0xA2, 0, false, true)),
            "IDLE 时 Ctrl 按下要放行"
        );
        rig.capture_manually();
        rig.session.clear_keys();
        assert!(
            !rig.router.on_key(&KeyEvent::new(0xA2, 0, false, false)),
            "按下被放行的键，抬起也要放行"
        );
        assert_eq!(rig.session.keys().len(), 0, "配对抬起不得转发给平板");

        // 按下被吞的键，抬起同样要吞（保持原有行为）。
        assert!(rig.router.on_key(&KeyEvent::new(0x41, 0, false, true)));
        assert!(rig.router.on_key(&KeyEvent::new(0x41, 0, false, false)));
    }

    /// 负计数（指针先撞边又被推回来）不产出比例。
    #[test]
    fn calibration_rejects_non_positive_counts() {
        let mut state = CalibrationState {
            active: false,
            captured: true,
            counts_x: 0,
            counts_y: -84,
            width: 3200,
            height: 2136,
        };
        assert_eq!(state.px_per_count(), 0.0);
        state.counts_y = 0;
        assert_eq!(state.px_per_count(), 0.0);
        state.counts_y = 756;
        assert!((state.px_per_count() - 2136.0 / 756.0).abs() < 1e-9);
    }

    /// 接管期间全局快捷键仍然可用（PITFALLS 22）。
    ///
    /// 现场故障：接管后按 Ctrl+Alt+S 交还、Ctrl+Alt+Q 急停毫无反应 —— suppress_pc 把
    /// Ctrl/Alt 的按下吞掉了，Windows 的修饰键状态不更新，WM_HOTKEY 永远不会来。
    /// 修法：钩子在 CAPTURED 期间自己比对组合键，命中就吞掉并把动作交给调用方执行。
    #[test]
    fn capture_hotkey_fires_while_captured() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.router.set_capture_hotkeys(vec![CaptureHotkey {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: 0x53,
            action: HotkeyAction::Toggle,
        }]);
        rig.router.on_key(&KeyEvent::new(0xA2, 0, false, true));
        rig.router.on_key(&KeyEvent::new(0xA4, 0, false, true));
        rig.session.clear_keys();

        let (suppress, action) = rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, true));
        assert!(suppress, "快捷键按下必须吞掉，不能发给平板");
        assert_eq!(action, Some(HotkeyAction::Toggle));
        assert!(rig.session.keys().is_empty(), "快捷键不得转发到平板");

        let (suppress, action) = rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, false));
        assert!(suppress, "抬起跟着按下的决定走");
        assert_eq!(action, None, "抬起不应再触发一次");

        // 松开修饰键后，S 是普通按键：转发给平板、不触发快捷键。
        rig.router.on_key(&KeyEvent::new(0xA2, 0, false, false));
        rig.router.on_key(&KeyEvent::new(0xA4, 0, false, false));
        rig.session.clear_keys();
        let (suppress, action) = rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, true));
        assert!(suppress);
        assert_eq!(action, None);
        assert_eq!(rig.session.keys().len(), 1, "普通 S 仍要转发");
    }

    /// 校准比例：平板高 ÷ 累计计数。
    #[test]
    fn calibration_ratio_uses_height_over_counts() {
        let state = CalibrationState {
            active: false,
            captured: true,
            counts_x: 0,
            counts_y: 688,
            width: 3200,
            height: 2136,
        };
        assert!((state.px_per_count() - 3.1047).abs() < 0.001);
        // 没测到向下位移时不给比例，避免除零/魔数。
        let empty = CalibrationState {
            counts_y: 0,
            ..state
        };
        assert_eq!(empty.px_per_count(), 0.0);
    }

    /// 校准流程：钉到左上角、清零计数、交还后自动结束窗口。
    #[test]
    fn calibration_pins_and_ends_on_return() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        let first = rig.router.calibrate_begin().expect("校准应当能开始");
        assert!(first.active, "开始后应处于累计状态");
        assert_eq!((first.counts_x, first.counts_y), (0, 0));
        assert!(first.height > 0);
        // 2.6.0：钉角用小计数报文（7/条），发完模型直接钉在 (0,0)。
        let at_corner = rig.router.estimator().expect("应有估计器");
        assert_eq!((at_corner.x, at_corner.y), (0.0, 0.0), "钉角后模型应在左上角");
        assert!(at_corner.synced(), "钉角后应标记为已对齐");
        rig.session.clear_reports();

        // 向下推 400 px（×gain 后超过 ±127，会被 clamp）。
        rig.router.on_raw(&RawDelta::new(0, 400, 0, 0, false, 0.0));
        // 一次 settle 最多 64 帧（256 条）；测试机 scale=1 时钉角 burst 更长。
        for _ in 0..4 {
            rig.settle();
        }
        let moved = rig.router.calibrate_state();
        assert!(moved.counts_y > 0, "向下推应累计正计数");
        let pins = rig
            .session
            .reports()
            .iter()
            .filter(|report| report.1 == -C::CALIBRATION_PIN_STEP && report.2 == -C::CALIBRATION_PIN_STEP)
            .count();
        let span = at_corner.height().max(at_corner.width()) as f64;
        assert!(
            pins as f64 * f64::from(C::CALIBRATION_PIN_STEP) * at_corner.xscale() >= span,
            "钉角报文必须够跨过整屏：{pins} 条"
        );

        // 交还 PC 后计数窗口关闭，读数保留。
        rig.router.toggle_manual();
        let ended = rig.router.calibrate_state();
        assert!(!ended.active, "交还后应停止累计");
        assert_eq!(ended.counts_y, moved.counts_y, "读数要保留给前端");
    }

    /// 按键会刷新 PC 绝对光标（防止接管瞬间从旧位置 warp）。
    #[test]
    fn keyboard_refreshes_pc_cursor() {
        let rig = make_rig(test_config());
        rig.desktop.set_cursor(Some((432, 123)));
        rig.router.on_key(&KeyEvent::new(0x41, 0, false, true));
        assert_eq!(rig.inner(|inner| inner.pc_cursor), Some((432, 123)));
    }

    /// ARMING 三种失败原因与慢推兜底。
    #[test]
    fn arm_timeout_reverse_and_left_edge() {
        // timeout：过了观察窗但累计不足 slow_px
        let rig = make_rig(test_config());
        rig.at_right_edge();
        rig.raw(2, 0);
        rig.clock.advance_ms(90);
        rig.raw(2, 0);
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.transitions().contains(&(
            State::Arming,
            State::Idle,
            "arm:timeout".to_string()
        )));

        // arm_slow：过了观察窗但从入口累计已够 slow_px
        let rig = make_rig(test_config());
        rig.arm();
        rig.raw(3, 0); // 累计 3
        rig.raw(3, 0); // 累计 6（< arm_px，未触发）
        rig.clock.advance_ms(90);
        rig.raw(3, 0); // 观察窗已过，按 slow_px=5 兜底
        assert_eq!(rig.router.state(), State::Captured);
        assert!(rig.transitions().contains(&(
            State::Arming,
            State::Captured,
            "arm_slow".to_string()
        )));

        // reverse：反向推回
        let rig = make_rig(test_config());
        rig.arm();
        rig.raw(-5, 0);
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig
            .transitions()
            .contains(&(State::Arming, State::Idle, "arm:reverse".to_string())));

        // left_edge：光标离开边缘带
        let rig = make_rig(test_config());
        rig.arm();
        rig.desktop.set_cursor(Some((1700, 500)));
        rig.raw(5, 0);
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.transitions().contains(&(
            State::Arming,
            State::Idle,
            "arm:left_edge".to_string()
        )));
    }

    /// 2.5.x：朝贴边方向推、光标已进入预热带时，先叫醒会话补查朝向。
    ///
    /// 转屏后立刻压线时 facts 可能还是转屏前的（空闲 5s / 接管 60s 轮询），入口
    /// 会按旧宽高算、指针落到错误的那条边上 —— 2.5.0 实测的入口错位就是这么来的。
    #[test]
    fn prewarm_orientation_fires_when_approaching_the_tablet_edge() {
        let rig = make_rig(test_config());
        rig.desktop.set_cursor(Some((1700, 500))); // 右边缘 x=1920，还差 220px
        rig.raw(8, 0);
        assert_eq!(
            rig.session.refresh_orientation_calls.load(Ordering::SeqCst),
            1,
            "朝贴边推、且进入预热带时要补查朝向"
        );
    }

    /// 远离边缘、沿边滑动、以及在屏幕中部移动都不该排 dumpsys。
    #[test]
    fn prewarm_orientation_ignores_sideways_awayward_and_far_moves() {
        let rig = make_rig(test_config());
        let calls = || rig.session.refresh_orientation_calls.load(Ordering::SeqCst);
        rig.desktop.set_cursor(Some((1700, 500)));
        rig.raw(-8, 0); // 远离边缘
        rig.raw(0, 40); // 沿边滑动（法线方向位移 0）
        rig.desktop.set_cursor(Some((900, 500)));
        rig.raw(8, 0); // 屏幕中部，远未到预热带
        assert_eq!(calls(), 0, "无关移动不该叫醒朝向线程");
    }

    /// 2.6.6：进入 CAPTURED 不再同步跑 dumpsys —— 设备事实直接用会话缓存。
    ///
    /// 旧实现在这里 fresh_entry_facts（最多 0.4s 的阻塞补查）。慢速手速下贴边预热
    /// 来得及把结果送回；快速手速下预热还没回来就压线，入口于是卡在 Raw Input
    /// 线程上几十到几百毫秒，Windows 把手的位移排队、恢复后一次性补发 —— 用户
    /// 看到的「快速穿屏卡顿 + 指针瞬移」。转屏仍由异步来源更新：朝向轮询、转屏
    /// 回调、以及贴边预热。
    #[test]
    fn entering_capture_uses_cached_facts_without_adb() {
        let rig = make_rig(test_config());
        *lock_mutex(&rig.session.fresh_facts_result) = Some(DeviceFacts::new(
            "FAKE0001", "FAKE", 2560, 1600, 1, 1.312, 0,
        ));
        rig.capture_manually();
        rig.settle();
        assert_eq!(
            rig.session.fresh_facts_calls.load(Ordering::SeqCst),
            0,
            "入口不能再同步跑 dumpsys"
        );
        let estimator = rig.router.estimator().expect("应当有估计器");
        assert_eq!(
            (estimator.width(), estimator.height()),
            (1600, 2560),
            "入口使用会话缓存的宽高，不再等阻塞补查的新事实"
        );
    }

    /// P1-11：推到边缘后停手（不再有 raw 事件）也必须由 supervisor tick 结束 ARMING。
    #[test]
    fn supervisor_tick_ends_stuck_arming_with_timeout() {
        let rig = make_rig(test_config());
        rig.arm();
        rig.clock.advance_ms(i64::from(C::ARM_WINDOW_MS) + 10);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig
            .transitions()
            .contains(&(State::Arming, State::Idle, "arm:timeout".to_string())));
    }

    /// P1-11：tick 的超时判定与 update_arm 同语义——慢推累计够 slow_px 仍可接管。
    #[test]
    fn supervisor_tick_arm_timeout_keeps_slow_capture() {
        let rig = make_rig(test_config());
        rig.arm();
        rig.inner(|inner| inner.arm_accum = f64::from(C::ARM_SLOW_PX));
        rig.clock.advance_ms(i64::from(C::ARM_WINDOW_MS) + 10);
        rig.tick();
        assert_eq!(rig.router.state(), State::Captured);
        assert!(rig
            .transitions()
            .contains(&(State::Arming, State::Captured, "arm_slow".to_string())));
    }

    /// P1-14：sender 周期每轮都从配置读，config.save 后无需重启线程。
    #[test]
    fn sender_period_tracks_report_hz_config() {
        let rig = make_rig(test_config());
        let millis = |period: std::time::Duration| period.as_secs_f64() * 1000.0;
        assert!((millis(rig.router.sender_period()) - 1.0).abs() < 1e-6);

        let mut cfg = test_config();
        cfg.motion.report_hz = 125;
        rig.router.update_config(cfg);
        assert!((millis(rig.router.sender_period()) - 8.0).abs() < 1e-6);

        // 越界值按 [125, 1000] clamp（与 report_hz 同语义）。
        let mut cfg = test_config();
        cfg.motion.report_hz = 5;
        rig.router.update_config(cfg);
        assert!((millis(rig.router.sender_period()) - 8.0).abs() < 1e-6);
    }

    /// P0-4：护栅本身必须吞掉 panic 并允许下一轮继续。
    #[test]
    fn thread_step_guard_swallows_panic() {
        let mut last_log = None;
        assert!(!guard_thread_step("test", &mut last_log, || panic!("boom")));
        assert!(last_log.is_some(), "首次 panic 应记录日志");
        assert!(guard_thread_step("test", &mut last_log, || {}), "正常轮次返回 true");
    }

    /// P0-4：sender 线程被注入 panic 后仍继续出帧（不会永久静默停摆）。
    ///
    /// P0·A10 起非接管期不再转发任何队列报文（交还后旧报文一律作废），所以存活
    /// 探针必须先接管，再靠真实报文判断 sender 还在出帧。
    #[test]
    fn sender_loop_survives_injected_panics() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.set_panic_sends(3);
        let worker = Arc::clone(&rig.router);
        let handle = std::thread::spawn(move || worker.sender_loop());

        // 2.2.0 起 IDLE 不再发心跳，所以不能靠空队列心跳判断 sender 还活着：
        // 持续投递真实报文，前 3 条会 panic，第 4 条必须成功写出。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while rig.session.reports().is_empty() && std::time::Instant::now() < deadline {
            rig.router.queue_mouse(0, 0, 0, 0);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !rig.session.reports().is_empty(),
            "3 次 panic 之后 sender 线程仍应继续出帧"
        );

        rig.router.stop_flag.set();
        handle.join().expect("sender 线程应正常退出");
    }

    /// P0-4：supervisor 线程被注入 panic（inner 锁同时被毒化）后仍继续看护。
    #[test]
    fn supervisor_loop_survives_injected_panics() {
        let rig = make_rig(test_config());
        rig.session.set_health_panics(2);
        let worker = Arc::clone(&rig.router);
        let handle = std::thread::spawn(move || worker.supervisor_loop());

        // 2 次 panic 之后还要再成功看护一轮：health_calls 至少 3 次。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while rig.session.count(&rig.session.health_calls) < 3 && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            rig.session.count(&rig.session.health_calls) >= 3,
            "supervisor 在 panic 之后应继续 tick"
        );

        rig.router.stop_flag.set();
        handle.join().expect("supervisor 线程应正常退出");
    }

    /// 角落裁决：方向明确时按方向，方向打平时按 corner_priority。
    #[test]
    fn corner_resolution_prefers_direction_then_priority() {
        let rig = make_rig(test_config());
        rig.desktop.set_segments(vec![
            right_segment(),
            EdgeSegment::new(1, Edge::Top, 0, 1921).expect("顶边段合法"),
        ]);
        rig.desktop.set_cursor(Some((1920, 0)));
        rig.raw(2, -6);
        assert_eq!(rig.router.state(), State::Arming, "角落应能触发 ARMING");
        assert!(!rig.desktop.corners().is_empty(), "应调用 desktop.resolve_corner");
        assert_eq!(
            rig.inner(|inner| inner.arm_segment.map(|segment| segment.edge)),
            Some(Edge::Top),
            "方向更明确的一侧（TOP）应胜出"
        );

        let rig = make_rig(test_config());
        rig.desktop.set_segments(vec![
            right_segment(),
            EdgeSegment::new(1, Edge::Top, 0, 1921).expect("顶边段合法"),
        ]);
        rig.desktop.set_cursor(Some((1920, 0)));
        rig.raw(5, -5);
        assert_eq!(rig.router.state(), State::Arming);
        assert_eq!(
            rig.inner(|inner| inner.arm_segment.map(|segment| segment.edge)),
            Some(Edge::Right),
            "方向打平时按 corner_priority=right"
        );
        assert_eq!(
            rig.router.placement().map(|placement| placement.segment.edge),
            Some(Edge::Right),
            "角落裁决不得改写已保存的摆位"
        );
    }

    /// P2#8：测试替身与生产 `DesktopMap` 共用同一份角落打分/裁决。
    /// 同一组输入（段集合 × 位移 × 优先边）必须逐位同输出，防止两处再次漂移。
    #[test]
    fn fake_desktop_corner_rules_match_production() {
        let map = crate::win::desktop::DesktopMap::from_monitors(vec![monitor_one()]);
        let rig = make_rig(test_config());
        let right = right_segment();
        let top = EdgeSegment::new(1, Edge::Top, 0, 1921).expect("顶边段合法");
        let left = EdgeSegment::new(1, Edge::Left, 0, 1080).expect("左边段合法");
        let bottom = EdgeSegment::new(1, Edge::Bottom, 0, 1921).expect("底边段合法");
        let segment_sets = [
            Vec::new(),
            vec![right],
            vec![right, top],
            vec![right, top, left, bottom],
        ];
        let deltas = [
            (0, 0),
            (1, 1),
            (-1, 0),
            (0, -1),
            (-1, -1),
            (-10, -9),
            (-100, -1),
            (10, 9),
            (5, -5),
            (100, 1),
        ];
        let priorities = [
            None,
            Some(Edge::Left),
            Some(Edge::Top),
            Some(Edge::Right),
            Some(Edge::Bottom),
        ];
        for segments in &segment_sets {
            for delta in deltas {
                for priority in priorities {
                    assert_eq!(
                        rig.desktop.resolve_corner(segments, delta, priority),
                        map.resolve_corner(segments, delta, priority),
                        "segments={segments:?} delta={delta:?} priority={priority:?}"
                    );
                }
            }
        }
    }

    /// 溢出出口：只有贴入口边向外推才累计，达到阈值后交还并去抖。
    #[test]
    fn overflow_exits_after_hit_and_debounces() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();

        rig.skip_entry_speed_window();
        rig.raw(30, 0); // 反向（向内）
        assert_eq!(rig.inner(|inner| inner.overflow), 0.0, "向内推不累计");
        assert_eq!(rig.router.state(), State::Captured);

        rig.raw(-30, 0); // 回到入口边并外推
        assert_eq!(rig.inner(|inner| inner.overflow), 30.0);
        assert_eq!(rig.router.state(), State::Captured);

        rig.raw(-50, 0);
        assert_eq!(rig.router.state(), State::Returning);
        assert!(rig.transitions().contains(&(
            State::Captured,
            State::Returning,
            "exit".to_string()
        )));
        assert!(rig.mask.releases() >= 1);

        rig.clock.advance_ms(200);
        rig.tick();
        assert_eq!(rig.router.state(), State::Returning, "去抖未到不得回 IDLE");
        rig.clock.advance_ms(60);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
    }

    /// 平板摆在显示器下方（`edge: bottom`）时，穿回方向是平板**顶边**：
    /// 向上推到估算器 y=0 并继续外推才累计溢出。
    ///
    /// 出口用例长期只有右边缘那四条（右边缘是 `is_vertical()` 的一侧，走的是
    /// `along = estimator.y` 分支）；上下边属水平侧，走的是另一条分支与另一组
    /// 法线/落点，过去零覆盖。「怎么推都回不来」的现网摆位正好落在这一侧。
    #[test]
    fn top_edge_exit_works_when_tablet_hangs_below_the_monitor() {
        let rig = make_rig(test_config());
        let bottom = EdgeSegment::new(1, Edge::Bottom, 0, 1921).expect("底边段合法");
        rig.desktop.set_segments(vec![bottom]);
        rig.router
            .set_placement(Placement::new(bottom, 0.5, 1.0, None).expect("底边摆位合法"));

        rig.capture_manually();
        rig.flush();
        assert_eq!(
            rig.inner(|inner| inner.entry_edge),
            Some(Edge::Top),
            "平板在显示器下方时，平板侧入口边就是顶边（出口也在这条边）"
        );

        rig.skip_entry_speed_window();
        rig.raw(0, 30); // 向下：远离顶边
        assert_eq!(rig.inner(|inner| inner.overflow), 0.0, "离开出口方向不累计");
        assert_eq!(rig.router.state(), State::Captured);

        rig.raw(0, -30); // 推回顶边并外推
        assert_eq!(
            rig.inner(|inner| inner.overflow),
            30.0,
            "贴住顶边继续外推才累计"
        );
        assert_eq!(rig.router.state(), State::Captured);

        rig.raw(0, -60);
        assert_eq!(rig.router.state(), State::Returning);
        assert!(rig.transitions().contains(&(
            State::Captured,
            State::Returning,
            "exit".to_string()
        )));
    }

    /// 按住键时不得因溢出退出。
    #[test]
    fn held_button_blocks_exit() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        rig.skip_entry_speed_window();
        rig.raw_buttons(-300, 0, 1);
        assert_eq!(rig.router.state(), State::Captured, "按住期间不得交还");
        rig.raw_buttons(-90, 0, 0);
        assert_eq!(rig.router.state(), State::Returning);
    }

    /// 交还：补发全松、清键位表、恢复光标，并在去抖后回 IDLE。
    #[test]
    fn manual_release_sends_all_zeros_and_restores_cursor() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        rig.raw_buttons(6, 0, 1);
        rig.frame();
        rig.clear_reports();

        rig.router.toggle_manual();
        assert_eq!(rig.router.state(), State::Returning);
        assert_eq!(
            rig.reports().last().copied(),
            Some((0, 0, 0, 0)),
            "交还必须补发全松"
        );
        assert_eq!(rig.session.keys().last().cloned(), Some((0, Vec::new())));
        assert_eq!(rig.keymap.resets(), 1, "交还应重置键位表");
        assert!(rig.mask.releases() >= 1);
        let cursor = lock_mutex(&rig.session.cursor_sets)
            .last()
            .copied()
            .expect("应恢复 PC 光标");
        assert!(
            (0..1920).contains(&cursor.0) && (0..1080).contains(&cursor.1),
            "恢复的光标必须在主屏内，实际 {cursor:?}"
        );

        rig.clock.advance_ms(200);
        rig.tick();
        assert_eq!(rig.router.state(), State::Returning);
        rig.clock.advance_ms(60);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
    }

    /// P1-14：交还落点读 motion.entry_margin_px + motion.boundary_inset_px，
    /// 不再固定传常量 ENTRY_MARGIN_PX。
    #[test]
    fn exit_landing_uses_configured_margins() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        lock_mutex(&rig.session.cursor_sets).clear();
        rig.router.toggle_manual();
        assert_eq!(rig.router.state(), State::Returning);
        assert_eq!(
            lock_mutex(&rig.session.cursor_sets).last().copied(),
            Some((1918, 540)),
            "默认 margin=2 应落在 x=right-2"
        );

        // 改配置后无需重启：entry_margin 4 + boundary_inset 8 → 内缩 12px。
        rig.clock.advance_ms(i64::from(C::DEBOUNCE_MS) + 1);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        rig.capture_manually();
        rig.flush();
        lock_mutex(&rig.session.cursor_sets).clear();
        let mut cfg = test_config();
        cfg.motion.entry_margin_px = 4;
        cfg.motion.boundary_inset_px = 8;
        rig.router.update_config(cfg);
        rig.router.toggle_manual();
        assert_eq!(rig.router.state(), State::Returning);
        assert_eq!(
            lock_mutex(&rig.session.cursor_sets).last().copied(),
            Some((1908, 540)),
            "4+8=12px 内缩应落在 x=right-12"
        );
    }

    /// 2.6.2：出口落点读真值 —— 接管期间模型会分叉，交还这一下必须先把模型
    /// 钉到真实指针，再算沿边坐标；否则光标会出现在屏幕边缘的错误高度。
    #[test]
    fn exit_landing_uses_pointer_truth_when_available() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        lock_mutex(&rig.session.cursor_sets).clear();
        // 真值在屏幕下半部；模型此时还在中心 y=1280。
        rig.session.set_pointer_truth(Some((800.0, 2000.0)));
        rig.router.toggle_manual();
        assert_eq!(rig.router.state(), State::Returning);
        let (x, y) = lock_mutex(&rig.session.cursor_sets)
            .last()
            .copied()
            .expect("交还应当落一次光标");
        assert_eq!(x, 1918, "落点仍在显示器右边缘");
        assert!(
            y > 700,
            "出口 along 应跟随真值 y=2000，而不是模型里的中心 y=1280（实际 y={y}）"
        );
    }

    /// 急停：立即交还、补发全松、清键位表，之后仍可再次接管。
    #[test]
    fn emergency_stop_releases_and_allows_reentry() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.clear_keys();
        rig.router.emergency_stop();
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.mask.releases() >= 1);
        assert_eq!(rig.session.keys().last().cloned(), Some((0, Vec::new())));
        assert!(rig.keymap.resets() >= 1);
        assert_eq!(
            rig.transitions().last().cloned(),
            Some((State::Returning, State::Idle, "panic".to_string()))
        );

        rig.capture_manually();
        assert_eq!(rig.router.state(), State::Captured);
    }

    /// 没有摆位时手动接管必须安全空操作。
    #[test]
    fn manual_without_placement_is_safe() {
        let clock = Arc::new(FakeClock::new(1000.0));
        let session = Arc::new(FakeSession::new());
        let desktop = Arc::new(FakeDesktop::new());
        let mask = Arc::new(FakeMask::default());
        let sessions: Arc<dyn SessionPort> = session.clone();
        let desktops: Arc<dyn DesktopPort> = desktop.clone();
        let masks: Arc<dyn MaskPort> = mask.clone();
        let clocks: Arc<dyn Clock> = clock.clone();
        let router = Arc::new(Router::new(test_config(), sessions, desktops, masks).with_clock(clocks));
        router.toggle_manual();
        assert_eq!(router.state(), State::Idle);
        assert!(mask.shown().is_empty());
    }

    /// 2.6.6：连续同向位移合并进队尾一条，drain 仍然限流。
    ///
    /// 1000Hz 鼠标快移每秒 1000 个 Raw Input，drain 每帧最多发 2 条普通移动
    /// （250Hz 下 500 条/s）：不合并时队列只增不减，指针越落越后、手停后追赶
    /// —— 用户看到的「快速移动卡顿、乱跳」。合并只延后一帧，总位移不丢。
    #[test]
    fn queue_mouse_coalesces_and_drain_limits_movement() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        for _ in 0..10 {
            rig.router.queue_mouse(0, 1, 0, 0);
        }
        assert_eq!(
            rig.router.lock_queue().len(),
            1,
            "同一帧内的连续同向位移应合并成一条"
        );
        rig.frame();
        let batch = rig.reports();
        assert_eq!(batch.len(), 1, "合并后一条报文带走整段位移");
        assert_eq!((batch[0].1, batch[0].2), (10, 0));

        // 超过单条 HID 上限就另起一条：总量不丢，单帧仍最多 2 条移动。
        rig.clear_reports();
        for _ in 0..300 {
            rig.router.queue_mouse(0, 1, 0, 0);
        }
        assert!(rig.router.lock_queue().len() > 1, "300px 必须拆成多条");
        let mut total = 0i32;
        let mut frames = 0;
        while !rig.router.lock_queue().is_empty() {
            rig.clear_reports();
            rig.frame();
            let batch = rig.reports();
            assert!(
                batch.len() <= C::PACKETS_PER_FRAME,
                "单帧报文数不能超过上限"
            );
            assert!(
                batch.iter().all(|report| report.1.abs() <= C::HID_CLAMP),
                "单条位移必须限制在 HID 上限内"
            );
            total += batch.iter().map(|report| report.1).sum::<i32>();
            frames += 1;
        }
        assert_eq!(total, 300, "合并/拆包都不能丢总位移");
        assert!(frames >= 2, "300px 超过单条上限，必须跨帧发完");
    }

    /// 2.0.2：burst（入口 warp+pin）不受移动限流影响，仍按 PACKETS_PER_FRAME 出帧。
    #[test]
    fn drain_keeps_burst_budget_per_frame() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        rig.router.enqueue_burst(&[(9, 9); 10]);
        rig.frame();
        assert_eq!(rig.reports().len(), C::PACKETS_PER_FRAME, "burst 单帧仍是 4 条");
    }

    /// 队列饱和时丢弃心跳、保留真实报文。
    #[test]
    fn saturated_queue_drops_heartbeats_keeps_reports() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        for _ in 0..C::SEND_QUEUE_MAXLEN {
            rig.router.queue_mouse(1, 0, 0, 0);
        }
        rig.router.queue_mouse(0, 0, 0, 0);
        rig.router.append_send(SendMsg::heartbeat(1));

        let mut all: Vec<(i32, i32, i32, i32)> = Vec::new();
        while all.len() < C::SEND_QUEUE_MAXLEN + 1 {
            rig.clear_reports();
            rig.frame();
            all.extend(rig.reports());
        }
        assert_eq!(all.len(), C::SEND_QUEUE_MAXLEN + 1, "真实报文一条都不能丢");
        assert_eq!(
            all.last().copied(),
            Some((0, 0, 0, 0)),
            "最后一条应是全零松键而不是心跳"
        );
    }

    /// 模拟写失败连续 3 次进入 FAULT。
    #[test]
    fn write_failures_fault_after_three() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.set_fail_sends(3);
        rig.frame();
        assert_eq!(rig.router.state(), State::Fault);
        assert!(rig.mask.releases() >= 1);
        assert!(rig.transitions().contains(&(
            State::Captured,
            State::Fault,
            "fault:E106".to_string()
        )));
    }

    /// mask.show 失败 → 包裹成 E900 并进 FAULT。
    #[test]
    fn mask_show_failure_faults() {
        let rig = make_rig(test_config());
        rig.mask.fail_show.store(true, Ordering::SeqCst);
        rig.router.toggle_manual();
        assert_eq!(rig.router.state(), State::Fault);
        assert!(rig.mask.releases() >= 1);
        assert!(rig
            .transitions()
            .contains(&(State::Arming, State::Fault, "fault:E900".to_string())));
    }

    /// 非法迁移不得改状态，并把自己送进 FAULT(E900)。
    #[test]
    fn illegal_transition_faults() {
        let rig = make_rig(test_config());
        let mut events: Vec<RouterEvent> = Vec::new();
        let changed = {
            let mut inner = lock_mutex(&rig.router.inner);
            let changed =
                rig.router
                    .change_state(&mut inner, &mut events, State::Returning, "bogus");
            assert_eq!(inner.state, State::Fault);
            changed
        };
        assert!(!changed);
        rig.router.dispatch(events);
        assert_eq!(
            rig.transitions().last().cloned(),
            Some((State::Idle, State::Fault, "fault:E900".to_string()))
        );
    }

    /// 健康检查连续 3 次失败才降级；恢复后自动重连。
    #[test]
    fn health_degrades_then_reconnects() {
        let rig = make_rig(test_config());
        rig.session.set_health(false, false);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle, "第 1 次失败不降级");
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle, "第 2 次失败不降级");
        rig.tick();
        assert_eq!(rig.router.state(), State::Fault, "第 3 次失败降级");
        assert!(rig
            .transitions()
            .contains(&(State::Idle, State::Fault, "fault:E106".to_string())));

        rig.session.set_health(true, true);
        rig.clock.advance_ms(1010);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle, "退避到点后应重连回 IDLE");
        assert!(rig.session.count(&rig.session.reconnect_calls) >= 1);
        assert!(rig.router.estimator().is_some());
        assert!(rig.router.facts().is_some());
    }

    /// 2.0.3：adb 链路断掉但会话自检仍然健康时（控制通道是 adb forward 出来的
    /// 本地 socket，不会报错），三次链路探针失败也必须降级——否则界面一直
    /// 显示「已连接」，键鼠却全被吞掉。
    #[test]
    fn adb_link_death_faults_even_when_socket_looks_fine() {
        let rig = make_rig(test_config());
        rig.session.set_link_ok(false);
        for round in 1..=2 {
            rig.clock.advance_ms(10_100);
            rig.tick();
            assert_eq!(rig.router.state(), State::Idle, "第 {round} 次探针失败不降级");
        }
        rig.clock.advance_ms(10_100);
        rig.tick();
        assert_eq!(rig.router.state(), State::Fault, "第 3 次探针失败必须降级");

        rig.session.set_link_ok(true);
        rig.clock.advance_ms(1010);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle, "链路恢复后自动重连回 IDLE");
        assert!(rig.session.count(&rig.session.reconnect_calls) >= 1);
    }

    /// 首连失败 → FAULT，退避到点后 supervisor 自动连上。
    #[test]
    fn initial_connect_failure_then_supervisor_recovers() {
        let rig = make_rig(test_config());
        rig.session.set_facts(None);
        *lock_mutex(&rig.session.start_error) = Some(ErrorCode::DeviceOffline);
        rig.router.start();
        assert_eq!(rig.router.state(), State::Fault);
        assert!(rig.router.estimator().is_none());

        rig.session.set_facts(Some(default_facts()));
        rig.session.start_calls.store(0, Ordering::SeqCst);
        rig.clock.advance_ms(1010);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.router.estimator().is_some());
        rig.router.stop();
    }

    /// 旋转：会话事实变化后重建估计器并复位到中心，同时通知 GUI。
    #[test]
    fn rotation_rebuilds_estimator_and_notifies() {
        let rig = make_rig(test_config());
        let seen: Arc<Mutex<Vec<DeviceFacts>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let sink = Arc::clone(&seen);
            rig.router.set_on_orientation_changed(move |facts| {
                lock_mutex(&sink).push(facts.clone());
            });
        }
        rig.capture_manually();
        let mut rotated = default_facts();
        rotated.width = 2560;
        rotated.height = 1600;
        rotated.orientation = 1;
        rig.session.set_facts(Some(rotated.clone()));

        rig.tick();
        let estimator = rig.router.estimator().expect("旋转后应有估计器");
        assert_eq!((estimator.width(), estimator.height()), (2560, 1600));
        assert_eq!(estimator.position(), (1279.5, 799.5));
        assert_eq!(
            lock_mutex(&seen).last().cloned(),
            Some(rotated),
            "GUI 应收到朝向通知"
        );
    }

    /// 显示器拓扑变化：refresh 一次并按主屏同侧重新锚定。
    #[test]
    fn desktop_change_refreshes_and_reanchors() {
        let rig = make_rig(test_config());
        rig.tick(); // 先建立 desktop_sig
        let second = MonitorInfo::new(
            2,
            "\\\\.\\DISPLAY2",
            Rect::new(1920, 0, 3840, 1080),
            96,
            true,
        );
        // 用户先前调过缩放（0.75）；重锚定只换边段，不能重置这个值。
        rig.router.set_placement(
            Placement::new(right_segment(), 0.5, 0.75, None).expect("缩放摆位合法"),
        );
        rig.desktop.set_monitors(vec![second]);
        rig.desktop.set_segments(vec![
            EdgeSegment::new(2, Edge::Top, 0, 1920).expect("顶边段合法"),
        ]);

        rig.tick();
        assert_eq!(rig.desktop.refreshes(), 1, "拓扑变化应 refresh 一次");
        let placement = rig.router.placement().expect("应保留摆位");
        assert_eq!(placement.segment.monitor_handle, 2);
        assert_eq!(placement.segment.edge, Edge::Top);
        assert!((placement.offset - 0.5).abs() < 1e-9);
        // 已有摆位保留了用户调过的缩放，不被重锚定重置。
        assert_eq!(placement.scale, 0.75);
        // P2#8：重锚定沿用旧摆位自己的角落偏好；旧摆位没写偏好时保持 None，
        // 不得退回配置边（否则界面上的 corner_priority 会从空变成 right）。
        assert_eq!(
            placement.corner_priority, None,
            "重锚定不得凭空写入配置的角落优先边"
        );
    }

    /// CAPTURED 期间拓扑变化 → 先交还再校验摆位。
    #[test]
    fn desktop_change_while_captured_returns() {
        let rig = make_rig(test_config());
        rig.tick();
        rig.capture_manually();
        rig.desktop.set_monitors(vec![MonitorInfo::new(
            2,
            "\\\\.\\DISPLAY2",
            Rect::new(0, 0, 1280, 720),
            96,
            true,
        )]);
        rig.desktop.set_segments(vec![
            EdgeSegment::new(2, Edge::Right, 0, 720).expect("右边缘段合法"),
        ]);
        rig.tick();
        assert_eq!(rig.router.state(), State::Returning);
        assert!(rig.transitions().contains(&(
            State::Captured,
            State::Returning,
            "display".to_string()
        )));
    }

    /// resync_pointer：回到平板中心。
    #[test]
    fn resync_pointer_recentres_estimator() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.router.resync_pointer();
        let estimator = rig.router.estimator().expect("应有估计器");
        assert_eq!(estimator.position(), (799.5, 1279.5));
    }

    /// 断开设备：不发送、不重连，状态保持 IDLE。
    #[test]
    fn disconnect_stops_sending_and_reconnecting() {
        let rig = make_rig(test_config());
        rig.router.disconnect_device();
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.router.facts().is_none());
        assert!(!rig.router.connected());
        assert!(rig.session.count(&rig.session.stop_calls) >= 1);

        rig.clear_reports();
        rig.frame();
        assert!(rig.reports().is_empty(), "断开后不得再发送");
        rig.clock.advance(120.0);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        assert_eq!(
            rig.session.count(&rig.session.start_calls),
            0,
            "用户断开后不得自动重连"
        );
    }

    /// 系统休眠：同样停掉 supervisor，恢复后 connect_device 能重新接上。
    ///
    /// 只清会话是不够的：健康检查会在系统真正睡下之前判 FAULT 并自动重连，
    /// 刚被杀掉的 scrcpy server 又会被拉起来，平板继续静音。
    #[test]
    fn suspend_stops_reconnecting_until_connect_device() {
        let rig = make_rig(test_config());
        rig.router.suspend_device();
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.router.facts().is_none());
        assert!(rig.session.count(&rig.session.stop_calls) >= 1);

        rig.clock.advance(120.0);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        assert_eq!(
            rig.session.count(&rig.session.start_calls),
            0,
            "休眠期间不得自动重连"
        );

        // 唤醒后由 Engine 调 connect_device 放行 supervisor。
        rig.router.connect_device(Some("serial-2"));
        rig.tick();
        assert!(rig.router.facts().is_some(), "唤醒后应能重新连上");
    }

    /// P1：truth_seen 只对"本次连接"有效 —— 新连接、断开、换设备都要清零，
    /// 否则重连后的首次出口门控会空等满 0.45s。
    #[test]
    fn truth_seen_resets_on_disconnect_and_new_connection() {
        let rig = make_rig(test_config());
        rig.router.connect_device(Some("serial-2"));
        rig.inner(|inner| inner.truth_seen = true);

        // 新连接（connect_once 成功分支）：不得沿用发起连接前的标记。
        rig.tick();
        assert!(rig.router.facts().is_some(), "应已连上");
        assert!(!rig.inner(|inner| inner.truth_seen), "新连接后必须清零");

        // 断开：下次连上之前不可能再有真值。
        rig.inner(|inner| inner.truth_seen = true);
        rig.router.disconnect_device();
        assert!(!rig.inner(|inner| inner.truth_seen), "断开后必须清零");

        // 换设备（serial 变化）：apply_facts 也要清零。
        rig.inner(|inner| {
            inner.facts = Some(default_facts());
            inner.truth_seen = true;
        });
        let mut other = default_facts();
        other.serial = "serial-3".to_string();
        rig.router.on_session_facts(other);
        assert!(!rig.inner(|inner| inner.truth_seen), "换设备后必须清零");
    }

    /// 切换设备：先 FAULT，supervisor 再连上新设备。
    #[test]
    fn connect_device_reuses_an_in_flight_start_for_the_same_serial() {
        let rig = make_rig(test_config());
        *lock_mutex(&rig.router.requested_serial) = Some("S1".to_string());
        {
            let mut inner = rig.router.lock_inner();
            inner.connect_in_progress = true;
        }
        let stop_before = rig.session.count(&rig.session.stop_calls);
        let cancel_before = rig.session.count(&rig.session.cancel_calls);

        rig.router.connect_device(Some("S1"));

        assert_eq!(
            rig.session.count(&rig.session.stop_calls),
            stop_before,
            "同一台设备的 in-flight start 不能被 stop 掉"
        );
        assert_eq!(
            rig.session.count(&rig.session.cancel_calls),
            cancel_before,
            "同一台设备的 in-flight start 不能被 cancel_start 掉"
        );
    }

    #[test]
    fn connect_device_still_switches_when_another_serial_is_in_flight() {
        let rig = make_rig(test_config());
        *lock_mutex(&rig.router.requested_serial) = Some("S1".to_string());
        {
            let mut inner = rig.router.lock_inner();
            inner.connect_in_progress = true;
        }
        let stop_before = rig.session.count(&rig.session.stop_calls);

        rig.router.connect_device(Some("S2"));

        assert!(
            rig.session.count(&rig.session.stop_calls) > stop_before,
            "切换设备必须停掉旧会话"
        );
        assert_eq!(
            lock_mutex(&rig.router.requested_serial).as_deref(),
            Some("S2")
        );
    }

    #[test]
    fn write_failures_before_any_device_facts_do_not_fault() {
        let rig = make_rig(test_config());
        {
            let mut inner = rig.router.lock_inner();
            inner.facts = None;
        }
        for _ in 0..5 {
            rig.router.note_write_failure(&RouterError::new(
                ErrorCode::SocketBroken,
                "socket not ready",
            ));
        }
        assert_ne!(
            rig.router.state(),
            State::Fault,
            "会话未连上时写失败不能把状态打成 FAULT"
        );
    }

    #[test]
    fn connect_device_faults_then_recovers() {
        let rig = make_rig(test_config());
        rig.router.connect_device(Some("serial-2"));
        assert_eq!(rig.router.state(), State::Fault);
        assert!(rig.router.facts().is_none());
        assert_eq!(rig.router.requested_serial().as_deref(), Some("serial-2"));
        assert!(rig.session.count(&rig.session.stop_calls) >= 1);

        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        assert!(rig.router.facts().is_some());
        assert!(rig.router.connected());
    }

    /// 连接失败必须被记录下来，连上之后清空（`devices.connect` 靠它提前收尾）。
    #[test]
    fn connect_failure_is_recorded_and_cleared() {
        let rig = make_rig(test_config());
        // 模拟"平板还没连上"：没有现成 facts，start 会直接失败。
        rig.session.has_facts.store(false, Ordering::SeqCst);
        *lock_mutex(&rig.session.alive) = false;
        *lock_mutex(&rig.session.start_error) = Some(ErrorCode::DeviceOffline);
        rig.router.connect_device(Some("serial-2"));
        assert!(
            rig.router.connect_failure_since(0).is_none(),
            "还没尝试就不该有失败记录"
        );
        rig.tick();
        let failure = rig
            .router
            .connect_failure_since(0)
            .expect("失败要能被 RPC 看到");
        assert_eq!(failure.code, "E101");
        assert_eq!(rig.router.connect_failure_seq(), failure.seq);
        assert!(
            rig.router.connect_failure_since(failure.seq).is_none(),
            "只关心序号之后的新失败"
        );

        *lock_mutex(&rig.session.start_error) = None;
        *lock_mutex(&rig.session.alive) = true;
        rig.session.has_facts.store(true, Ordering::SeqCst);
        rig.clock.advance(60.0);
        rig.tick();
        assert!(rig.router.facts().is_some(), "恢复后应连上");
        assert!(
            rig.router.connect_failure_since(0).is_none(),
            "连上之后旧失败不再代表当前状态"
        );
    }

    /// 用户点「连接」后的头几次重试要走快速窗口（最长 2s），不能按 1/2/4/8 阶梯慢慢等。
    #[test]
    fn early_retries_after_user_connect_are_fast() {
        let rig = make_rig(test_config());
        rig.session.has_facts.store(false, Ordering::SeqCst);
        *lock_mutex(&rig.session.alive) = false;
        *lock_mutex(&rig.session.start_error) = Some(ErrorCode::DeviceOffline);
        rig.router.connect_device(Some("serial-2"));
        for _ in 0..5 {
            rig.clock.advance(2.0);
            rig.tick();
        }
        assert_eq!(
            rig.session.count(&rig.session.start_calls),
            5,
            "每 2s 推进一次就应该发生一次尝试（阶梯退避会让第 4、5 次等到 4s/8s）"
        );
    }

    /// auto_connect=false：start 视为挂起，不调 session.start。
    #[test]
    fn auto_connect_disabled_waits_for_user() {
        let mut cfg = test_config();
        cfg.device.auto_connect = false;
        let rig = make_rig(cfg);
        rig.router.start();
        assert_eq!(rig.router.state(), State::Idle);
        assert_eq!(rig.session.count(&rig.session.start_calls), 0);
        assert!(rig.router.facts().is_none());
        rig.clock.advance(120.0);
        rig.tick();
        assert_eq!(rig.session.count(&rig.session.start_calls), 0);
        rig.router.stop();
    }

    /// 光标查询不可用时绝不累加 Raw Input 相对计数。
    #[test]
    fn unavailable_cursor_does_not_accumulate() {
        let rig = make_rig(test_config());
        rig.desktop.set_cursor(Some((300, 300)));
        rig.raw(1, 0); // 一次正常采样，建立 pc_cursor
        assert_eq!(rig.inner(|inner| inner.pc_cursor), Some((300, 300)));
        *lock_mutex(&rig.desktop.cursor) = FakeCursor::Missing;
        rig.raw(5, 5);
        assert_eq!(
            rig.inner(|inner| inner.pc_cursor),
            Some((300, 300)),
            "有 getter 但读不到时必须保持绝对位置"
        );
    }

    /// stop 幂等，且不调用 session.stop()。
    #[test]
    fn stop_is_idempotent() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.router.stop();
        let releases = rig.mask.releases();
        assert!(releases >= 1);
        assert_eq!(rig.session.count(&rig.session.stop_calls), 0);
        rig.router.stop();
        assert_eq!(rig.mask.releases(), releases, "重复 stop 不得重复释放");
    }

    /// 剪贴板：接收回调、注入（UTF-8 截断到 4KB）。
    #[test]
    fn clipboard_roundtrip_and_truncation() {
        let rig = make_rig(test_config());
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let sink = Arc::clone(&seen);
            rig.router
                .set_on_clipboard_received(move |text| lock_mutex(&sink).push(text.to_string()));
        }
        rig.router.on_session_clipboard("你好");
        assert_eq!(lock_mutex(&seen).last().cloned(), Some("你好".to_string()));

        assert!(rig.router.inject_clipboard("hello"));
        assert_eq!(
            lock_mutex(&rig.session.clipboards).last().cloned(),
            Some("hello".to_string())
        );
        assert!(!rig.router.inject_clipboard(""), "空文本不注入");

        let long = "a".repeat(5000);
        assert!(rig.router.inject_clipboard(&long));
        let payload = lock_mutex(&rig.session.clipboards)
            .last()
            .cloned()
            .expect("应有注入");
        assert!(payload.len() <= 4096, "剪贴板负载不得超过 4KB");
    }

    /// clipboard_sync=false 时既不接收也不注入。
    #[test]
    fn clipboard_disabled() {
        let mut cfg = test_config();
        cfg.misc.clipboard_sync = false;
        let rig = make_rig(cfg);
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let sink = Arc::clone(&seen);
            rig.router
                .set_on_clipboard_received(move |text| lock_mutex(&sink).push(text.to_string()));
        }
        rig.router.on_session_clipboard("hello");
        assert!(lock_mutex(&seen).is_empty());
        assert!(!rig.router.inject_clipboard("hello"));
        assert!(lock_mutex(&rig.session.clipboards).is_empty());
    }

    /// set_placement 只改摆位，不影响已接管状态。
    #[test]
    fn set_placement_updates_but_keeps_state() {
        let rig = make_rig(test_config());
        let placement = Placement::new(
            EdgeSegment::new(1, Edge::Right, 100, 900).expect("段合法"),
            0.25,
            1.25,
            Some(Edge::Right),
        )
        .expect("摆位合法");
        rig.router.set_placement(placement.clone());
        assert_eq!(rig.router.placement().map(|item| item.segment.span_start), Some(100));
        assert_eq!(rig.router.state(), State::Idle);
        assert!(!rig.router.manual());
    }

    // -- P0 修复回归（A8 / A9 / A10 / A11） --------------------------------

    /// P0·A8：连接期 panic 也必须复位 connect_in_progress。
    ///
    /// connect_once 原来只在正常返回路径上清零标志；panic 被 guard_thread_step
    /// 吞掉之后标志永真，connect_due 永远是假 —— 一次连接期崩溃就把路由器永久
    /// 钉在 FAULT，自动重连彻底失效。
    #[test]
    fn connect_panic_resets_in_progress_and_reconnects() {
        let rig = make_rig(test_config());
        rig.session.set_facts(None);
        rig.router.connect_device(Some("FAKE0001"));
        assert_eq!(rig.router.state(), State::Fault);
        rig.session.set_start_panics(1);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rig.router.tick_supervisor()
        }));
        assert!(outcome.is_err(), "连接期 panic 应从 tick_supervisor 冒泡");
        assert!(
            !rig.inner(|inner| inner.connect_in_progress),
            "panic 之后连接标志必须复位"
        );
        // 会话恢复：下一次看护周期必须还能再发起连接，而不是被标志卡住。
        rig.session.set_facts(Some(default_facts()));
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle, "panic 之后必须能重新连上");
    }

    /// P0·A9：键盘下发失败时返回值必须与 suppress 记账一致。
    ///
    /// 按下按 suppress=true 记账（放行会 remove 该键），发送却失败并返回 false
    /// （放行给 PC）：若不同步回滚记账，抬起时 passed_keys 里没有这个键，会被
    /// 当成"接管中"吞掉 —— 「按下放行、抬起被吞」，Windows 认为键一直按着
    /// （PITFALLS 20）。
    #[test]
    fn send_key_failure_leaves_no_stuck_key() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.session.clear_keys();
        rig.session.set_fail_key_sends(1);
        assert!(
            !rig.router.on_key(&KeyEvent::new(0x41, 0, false, true)),
            "下发失败的按下必须放行"
        );
        assert!(rig.session.keys().is_empty(), "失败的报文不得记成已发送");
        assert!(
            !rig.router.on_key(&KeyEvent::new(0x41, 0, false, false)),
            "按下被放行的键，抬起也必须放行（否则 PC 侧卡键）"
        );
        assert!(rig.session.keys().is_empty(), "配对的抬起不得转发给平板");

        // 成功路径保持原语义：按下被吞、抬起也吞。
        rig.session.clear_keys();
        assert!(rig.router.on_key(&KeyEvent::new(0x42, 0, false, true)));
        assert_eq!(rig.session.keys().len(), 1, "成功的按下要转发给平板");
        assert!(rig.router.on_key(&KeyEvent::new(0x42, 0, false, false)));
    }

    /// P0·A10：交还时队列必须清空，全松之后不得再冒出旧报文。
    #[test]
    fn return_clears_pending_send_queue() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        // 排一条"按下"报文（dx=dy=0，原来 drain 不会丢它）。
        rig.raw_buttons(0, 0, 1);
        assert!(!rig.router.lock_queue().is_empty(), "应已排队一条按下报文");
        rig.clear_reports();
        rig.router.toggle_manual();
        assert_eq!(rig.router.state(), State::Returning);
        assert!(rig.router.lock_queue().is_empty(), "交还后发送队列必须清空");
        rig.frame();
        assert_eq!(
            rig.reports(),
            vec![(0, 0, 0, 0)],
            "交还后只能出现全松报文，排队旧报文不得补发"
        );
    }

    /// P0·A10：非接管期 drain 一条报文都不发（原来只丢"有位移"的）。
    #[test]
    fn drain_drops_all_messages_outside_capture() {
        let rig = make_rig(test_config());
        assert_eq!(rig.router.state(), State::Idle);
        rig.router.queue_mouse(1, 0, 0, 0);
        assert!(!rig.router.lock_queue().is_empty());
        assert!(
            rig.router.drain().is_empty(),
            "非接管期不得排出按键报文（全松之后出现按下 = 平板粘键）"
        );
    }

    /// P0·A10：故障路径同样作废队列（全松之前先清掉排队报文）。
    #[test]
    fn fault_clears_pending_send_queue() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.flush();
        rig.raw_buttons(0, 0, 1);
        assert!(!rig.router.lock_queue().is_empty());
        let mut events: Vec<RouterEvent> = Vec::new();
        {
            let mut inner = rig.router.lock_inner();
            rig.router
                .fault(&mut inner, &mut events, ErrorCode::SocketBroken, "测试故障");
        }
        rig.router.dispatch(events);
        assert_eq!(rig.router.state(), State::Fault);
        assert!(rig.router.lock_queue().is_empty(), "故障后队列必须清空");
    }

    /// P0·A11：门控超时交还时，攒下的位移不补发。
    ///
    /// 补发发生在 begin_return 之前，紧接着状态就切到 RETURNING，而 drain 只发
    /// 接管期报文 —— 这些位移根本到不了平板，却会把没送到的位移记进模型。所以
    /// 两个交还出口一致地不补发（旧注释"总位移不丢"不成立）。
    #[test]
    fn exit_gate_timeout_discards_held_movement() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.session.set_pointer_truth(None);
        rig.skip_entry_speed_window();
        // 从入口边推出去，开始门控；先把这条位移报文发出去，门控才进入静置等待。
        rig.raw(-200, 0);
        assert!(rig.router.exit_gate_for_test(), "推过入口边应立即开始门控");
        rig.frame();
        // 门控期间用户又往回挪：这段位移只累计、不补发。
        rig.raw(50, 0);
        let before = rig.router.estimator().expect("应有估计器").position();
        for _ in 0..12 {
            rig.frame_after(0.05);
        }
        assert_ne!(rig.router.state(), State::Captured, "超时后应按模型交还");
        let after = rig.router.estimator().expect("应有估计器").position();
        assert_eq!(after, before, "没送到平板的位移不得计入模型");
        assert!(rig.router.lock_queue().is_empty(), "交还时队列必须清空");
        rig.clear_reports();
        rig.frame();
        assert!(rig.reports().is_empty(), "交还后不得再补发旧位移");
    }

    /// P0·A11：门控被按键取消（继续接管）时，攒下的位移必须真的补发到平板。
    #[test]
    fn exit_gate_cancel_replays_held_movement_to_tablet() {
        let rig = make_rig(test_config());
        rig.session.set_pointer_truth(Some((500.0, 1450.0)));
        rig.desktop.set_cursor(Some((1919, 500)));
        rig.raw(5, 0);
        rig.raw(200, 0);
        assert_eq!(rig.router.state(), State::Captured, "应进入 CAPTURED");
        rig.settle();
        rig.skip_entry_speed_window();
        rig.raw(-200, 0);
        assert!(rig.router.exit_gate_for_test(), "推过入口边应立即开始门控");
        rig.frame();
        rig.raw(50, 0);
        rig.clear_reports();
        rig.raw_buttons(0, 0, 1);
        assert_eq!(rig.router.state(), State::Captured, "按键按下应留在平板上");
        rig.settle();
        let reports = rig.reports();
        let dx: i32 = reports.iter().map(|report| report.1).sum();
        assert_eq!(dx, 50, "取消门控后攒下的位移必须补发，实得 {reports:?}");
        assert!(
            reports.iter().any(|report| report.0 == 1),
            "取消门控时按下的按键也要发出去，实得 {reports:?}"
        );
    }

    #[test]
    fn update_config_zero_px_per_count_falls_back_to_device_xscale() {
        let mut cfg = test_config();
        cfg.motion.px_per_count = 2.0;
        let rig = make_rig(cfg);
        rig.inner(|inner| {
            inner.facts = Some(DeviceFacts::new("S1", "Pad", 2136, 3200, 0, 1.312, 0));
            inner.estimator = Some(CursorEstimator::new(2136, 3200, 2.0).expect("estimator"));
        });
        assert!((rig.router.estimator().expect("estimator").xscale() - 2.0).abs() < 1e-9);
        let mut cfg = test_config();
        cfg.motion.px_per_count = 0.0;
        rig.router.update_config(cfg);
        assert!(
            (rig.router.estimator().expect("estimator").xscale() - 1.312).abs() < 1e-9,
            "改为 0 后必须退回设备真实 xscale，而不是停在旧校准值"
        );
    }

    #[test]
    fn capture_hotkey_keyup_across_return_does_not_stick_the_next_capture() {
        let rig = make_rig(test_config());
        rig.router.set_capture_hotkeys(vec![CaptureHotkey {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: 0x53,
            action: HotkeyAction::Toggle,
        }]);
        rig.capture_manually();
        rig.router.on_key(&KeyEvent::new(0xA2, 0, false, true));
        rig.router.on_key(&KeyEvent::new(0xA4, 0, false, true));
        rig.session.clear_keys();
        let (suppress, action) = rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, true));
        assert!(suppress);
        assert_eq!(action, Some(HotkeyAction::Toggle));
        // 引擎在锁外执行动作：Toggle 让状态离开 Captured。
        rig.router.toggle_manual();
        assert_ne!(rig.router.state(), State::Captured);
        rig.session.clear_keys();
        let (suppress, action) = rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, false));
        assert!(suppress, "被吞掉的按下，抬起也必须吞掉");
        assert_eq!(action, None);
        assert!(rig.session.keys().is_empty(), "抬起不能漏到平板");

        rig.router.on_key(&KeyEvent::new(0xA2, 0, false, false));
        rig.router.on_key(&KeyEvent::new(0xA4, 0, false, false));
        rig.clock.advance_ms(i64::from(C::DEBOUNCE_MS) + 1);
        rig.tick();
        assert_eq!(rig.router.state(), State::Idle);
        rig.capture_manually();
        rig.session.clear_keys();
        let before = rig.session.keys().len();
        rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, true));
        assert_eq!(rig.session.keys().len(), before + 1, "普通 S 按下要转发");
        rig.router.on_key_action(&KeyEvent::new(0x53, 0, false, false));
        assert_eq!(
            rig.session.keys().len(),
            before + 2,
            "下一次接管的 S 抬起不能被旧锁存吞掉"
        );
    }

    #[test]
    fn calibrate_begin_clears_entry_limit_and_fix() {
        let rig = make_rig(test_config());
        rig.capture_manually();
        rig.router.calibrate_begin().expect("校准应当能开始");
        assert!(rig.inner(|inner| inner.entry_speed.is_none()));
        assert!(rig.inner(|inner| inner.entry_fix.is_none()));
    }
}
