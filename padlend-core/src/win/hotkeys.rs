//! 系统级快捷键（对应 `win/hotkeys.py`；设计文档 6.2.3 / 6.7.5）。
//!
//! `RegisterHotKey` 注册配置里的组合键，专用命名线程跑消息循环，`WM_HOTKEY` 按 id 分发到回调。
//! **不依赖键盘钩子**：钩子被系统静默摘掉时保命键仍然可用；窗口不在前台也照样触发。
//!
//! 1.7.7 起不再写死 `Ctrl+Alt+S/Q`：绑定表由配置生成（[`HotkeyAction`]），既支持
//! 「接管 / 交还」「急停」，也支持安卓导航键（后退、主页、最近任务、通知栏、电源、音量）。
//! 设置页改了快捷键后引擎会重装一遍绑定，立即生效。
//!
//! `import` 本模块不注册任何热键；只有 [`HotkeyManager::start`] 有副作用。
//!
//! # 设计约束（PITFALLS 2.1 / 2.5）
//!
//! - 热键回调在**热键线程**上执行，必须非阻塞（PITFALLS 2.5：回调里做 I/O 会连带卡住输入链）。
//!   回调只做「置标志 / 投递到通道」，真正的工作交给路由线程。
//! - 注册失败**不阻断主程序**（Python 只 `log.error`）：被别的程序占用的热键很常见。
//!
//! # 分层（对应 Python 的可注入后端）
//!
//! Python 把 Win32 调用藏在 `_load_user32()/_load_kernel32()` 后面，测试只能 `skipif`。
//! Rust 侧把它们收进 [`HotkeyApi`]：真实实现是 [`Win32HotkeyApi`]，测试注入 `tests::FakeApi`，
//! 于是 start/stop 生命周期与 `WM_HOTKEY` 分发都能默认跑。

use std::collections::HashMap;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW, TranslateMessage, MSG,
    PM_NOREMOVE, WM_QUIT,
};

use crate::config::HotkeyCfg;
use crate::win::join::join_with_timeout;
// 消息泵结果类型与键盘钩子共用一份定义（两处逻辑完全同构，没必要各写一份）。
use crate::win::keyboard_hook::MessageOutcome;

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// `MOD_ALT`。
pub const MOD_ALT: u32 = 0x0001;
/// `MOD_CONTROL`。
pub const MOD_CONTROL: u32 = 0x0002;
/// `MOD_SHIFT`。
pub const MOD_SHIFT: u32 = 0x0004;
/// `MOD_WIN`。
pub const MOD_WIN: u32 = 0x0008;
/// `_CTRL_ALT = MOD_CONTROL | MOD_ALT`（默认热键都带这个修饰位）。
pub const CTRL_ALT: u32 = MOD_CONTROL | MOD_ALT;
/// `WM_HOTKEY`。
pub const WM_HOTKEY: u32 = 0x0312;

/// 接管 / 交还（`Ctrl+Alt+S`）。
pub const HOTKEY_TOGGLE_ID: i32 = 0x1001;
/// 急停（`Ctrl+Alt+Q`）。
pub const HOTKEY_PANIC_ID: i32 = 0x1002;
/// 安卓：后退。
pub const HOTKEY_BACK_ID: i32 = 0x1003;
/// 安卓：主页。
pub const HOTKEY_HOME_ID: i32 = 0x1004;
/// 安卓：最近任务。
pub const HOTKEY_RECENTS_ID: i32 = 0x1005;
/// 安卓：通知栏。
pub const HOTKEY_NOTIFICATIONS_ID: i32 = 0x1006;
/// 安卓：电源键。
pub const HOTKEY_POWER_ID: i32 = 0x1007;
/// 安卓：音量 +。
pub const HOTKEY_VOLUME_UP_ID: i32 = 0x1008;
/// 安卓：音量 -。
pub const HOTKEY_VOLUME_DOWN_ID: i32 = 0x1009;

/// `VK_S`。
pub const VK_S: u32 = 0x53;
/// `VK_Q`。
pub const VK_Q: u32 = 0x51;

/// 热键线程名（Python `padlend-hotkeys`）。
pub const HOTKEY_THREAD_NAME: &str = "padlend-hotkeys";
/// 等热键线程就绪的上限（Python `_START_TIMEOUT_S = 2.0`）。
pub const START_TIMEOUT: Duration = Duration::from_secs(2);
/// 等热键线程退出的上限（Python `_STOP_TIMEOUT_S = 3.0`）。
pub const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// 失败路径上 join 线程的上限（Python `_JOIN_TIMEOUT_S = 1.0`）。
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// 动作表
// ---------------------------------------------------------------------------

/// 一个可绑定快捷键的动作。
///
/// 配置键名、注册 id、界面文案都挂在这里：加一个安卓按键只要改这一处 + 配置字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    /// 手动接管 / 交还。
    Toggle,
    /// 急停。
    Panic,
    /// 安卓：后退。
    Back,
    /// 安卓：主页。
    Home,
    /// 安卓：最近任务。
    Recents,
    /// 安卓：展开通知栏。
    Notifications,
    /// 安卓：电源键（开关屏）。
    Power,
    /// 安卓：音量 +。
    VolumeUp,
    /// 安卓：音量 -。
    VolumeDown,
}

impl HotkeyAction {
    /// 全部动作（顺序即注册顺序、也是设置页顺序）。
    pub const ALL: [HotkeyAction; 9] = [
        HotkeyAction::Toggle,
        HotkeyAction::Panic,
        HotkeyAction::Back,
        HotkeyAction::Home,
        HotkeyAction::Recents,
        HotkeyAction::Notifications,
        HotkeyAction::Power,
        HotkeyAction::VolumeUp,
        HotkeyAction::VolumeDown,
    ];

    /// `RegisterHotKey` 用的 id。
    pub fn id(self) -> i32 {
        match self {
            HotkeyAction::Toggle => HOTKEY_TOGGLE_ID,
            HotkeyAction::Panic => HOTKEY_PANIC_ID,
            HotkeyAction::Back => HOTKEY_BACK_ID,
            HotkeyAction::Home => HOTKEY_HOME_ID,
            HotkeyAction::Recents => HOTKEY_RECENTS_ID,
            HotkeyAction::Notifications => HOTKEY_NOTIFICATIONS_ID,
            HotkeyAction::Power => HOTKEY_POWER_ID,
            HotkeyAction::VolumeUp => HOTKEY_VOLUME_UP_ID,
            HotkeyAction::VolumeDown => HOTKEY_VOLUME_DOWN_ID,
        }
    }

    /// config.yaml 里的键名。
    pub fn config_key(self) -> &'static str {
        match self {
            HotkeyAction::Toggle => "toggle",
            HotkeyAction::Panic => "panic",
            HotkeyAction::Back => "back",
            HotkeyAction::Home => "home",
            HotkeyAction::Recents => "recents",
            HotkeyAction::Notifications => "notifications",
            HotkeyAction::Power => "power",
            HotkeyAction::VolumeUp => "volume_up",
            HotkeyAction::VolumeDown => "volume_down",
        }
    }

    /// 日志与提示里的中文名
    pub fn label(self) -> &'static str {
        match self {
            HotkeyAction::Toggle => "接管 / 交还",
            HotkeyAction::Panic => "急停",
            HotkeyAction::Back => "平板后退",
            HotkeyAction::Home => "平板主页",
            HotkeyAction::Recents => "平板最近任务",
            HotkeyAction::Notifications => "平板通知栏",
            HotkeyAction::Power => "平板电源键",
            HotkeyAction::VolumeUp => "平板音量 +",
            HotkeyAction::VolumeDown => "平板音量 -",
        }
    }

    /// 是否是「操作平板」类动作（诊断/日志里用）。
    pub fn is_android(self) -> bool {
        !matches!(self, HotkeyAction::Toggle | HotkeyAction::Panic)
    }

    /// 从配置里取这个动作当前的组合键文本。
    pub fn combo(self, cfg: &HotkeyCfg) -> &str {
        match self {
            HotkeyAction::Toggle => &cfg.toggle,
            HotkeyAction::Panic => &cfg.panic,
            HotkeyAction::Back => &cfg.back,
            HotkeyAction::Home => &cfg.home,
            HotkeyAction::Recents => &cfg.recents,
            HotkeyAction::Notifications => &cfg.notifications,
            HotkeyAction::Power => &cfg.power,
            HotkeyAction::VolumeUp => &cfg.volume_up,
            HotkeyAction::VolumeDown => &cfg.volume_down,
        }
    }
}

// ---------------------------------------------------------------------------
// 组合键解析
// ---------------------------------------------------------------------------

/// 把 `Ctrl+Alt+S` 这样的文本解析成 `(modifiers, vk)`。
///
/// 规则与设置页的录制控件一致：
/// - 大小写不敏感；分隔符是 `+`；`Ctrl`/`Control`、`Alt`、`Shift`、`Win`/`Meta`/`Super`；
/// - 最后一段是按键（`A`…`Z`、`0`…`9`、`F1`…`F24` 或具名键）；
/// - 必须带 Ctrl / Alt / Win 之一 —— 只按 Shift 的组合会把正常打字全吞掉，直接判无效。
pub fn parse_combo(text: &str) -> Result<(u32, u32), String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Err("组合键不能为空".to_string());
    }
    let mut modifiers = 0u32;
    let mut key: Option<&str> = None;
    for part in raw.split('+') {
        let token = part.trim();
        if token.is_empty() {
            // "Ctrl++" 这种把 "+" 当按键的写法：Windows 上就是 VK_OEM_PLUS。
            key = Some("+");
            continue;
        }
        if let Some(flag) = modifier_flag(token) {
            modifiers |= flag;
            continue;
        }
        if key.is_some() {
            return Err(format!("组合键里只能有一个主键：{raw}"));
        }
        key = Some(token);
    }
    let Some(key) = key else {
        return Err("缺少主键（比如 S 或 F5）".to_string());
    };
    if modifiers & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
        return Err("至少要有 Ctrl / Alt / Win 之一".to_string());
    }
    let vk = vk_for_key(key).ok_or_else(|| format!("不支持的按键：{key}"))?;
    Ok((modifiers, vk))
}

/// 修饰键名 → 标志位。
fn modifier_flag(token: &str) -> Option<u32> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(MOD_CONTROL),
        "alt" | "menu" => Some(MOD_ALT),
        "shift" => Some(MOD_SHIFT),
        "win" | "meta" | "super" | "cmd" | "command" => Some(MOD_WIN),
        _ => None,
    }
}

/// 按键名 → 虚拟键码（`VK_*`）。
pub fn vk_for_key(key: &str) -> Option<u32> {
    let lower = key.to_ascii_lowercase();
    if lower.len() == 1 {
        let ch = lower.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase() as u32);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u32);
        }
        return punctuation_vk(ch);
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(number) = rest.parse::<u32>() {
            if (1..=24).contains(&number) {
                return Some(0x70 + number - 1);
            }
        }
    }
    Some(match lower.as_str() {
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "pause" => 0x13,
        "capslock" => 0x14,
        "esc" | "escape" => 0x1B,
        "space" => 0x20,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "arrowleft" | "left" => 0x25,
        "arrowup" | "up" => 0x26,
        "arrowright" | "right" => 0x27,
        "arrowdown" | "down" => 0x28,
        "printscreen" => 0x2C,
        "insert" | "ins" => 0x2D,
        "delete" | "del" => 0x2E,
        "numlock" => 0x90,
        "scrolllock" => 0x91,
        "semicolon" => 0xBA,
        "plus" | "equal" => 0xBB,
        "comma" => 0xBC,
        "minus" => 0xBD,
        "period" => 0xBE,
        "slash" => 0xBF,
        "grave" => 0xC0,
        "bracketleft" => 0xDB,
        "backslash" => 0xDC,
        "bracketright" => 0xDD,
        "quote" => 0xDE,
        // 小键盘加/减：与主键盘 OEM + / - 是不同的虚拟键，RegisterHotKey 不会等同。
        "numpadadd" | "add" => 0x6B,
        "numpadsubtract" | "subtract" => 0x6D,
        _ => return None,
    })
}

/// ASCII 标点 → VK（OEM 键）。
fn punctuation_vk(ch: char) -> Option<u32> {
    Some(match ch {
        '+' | '=' => 0xBB,
        ',' | '<' => 0xBC,
        '-' | '_' => 0xBD,
        '.' | '>' => 0xBE,
        '/' | '?' => 0xBF,
        ';' | ':' => 0xBA,
        '[' | '{' => 0xDB,
        '\\' | '|' => 0xDC,
        ']' | '}' => 0xDD,
        '\'' | '"' => 0xDE,
        '`' | '~' => 0xC0,
        _ => return None,
    })
}

/// 一条注册项：id + 修饰位 + 虚拟键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyBinding {
    /// `WM_HOTKEY` 里回传的 id。
    pub id: i32,
    /// `MOD_*` 位组合。
    pub modifiers: u32,
    /// 虚拟键码。
    pub vk: u32,
}

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/// 热键管理器的错误；对应 Python 的 `PadLendError(ErrorCode.UNEXPECTED, …)`。
#[derive(Debug, thiserror::Error)]
pub enum HotkeyError {
    /// 非 Windows 平台（Python 在 `sys.platform != "win32"` 时抛）。
    #[error("RegisterHotKey 仅支持 Windows")]
    Unsupported,
    /// 上一轮 stop() 超时：热键线程被 detach 但仍未退出（thread_id 还没清零）。
    ///
    /// 此时启动新线程会重复注册同一组合（必失败）、并让旧线程收尾时误清线程 id，
    /// 所以宁可拒绝启动，等旧线程真正退出（thread_id 归零）后由调用方重试。
    #[error("热键线程尚未退出，拒绝重复启动")]
    PreviousThreadAlive,
    /// 热键线程创建失败（Rust 独有：Python 由 threading.Thread 抛 RuntimeError）。
    #[error("热键线程创建失败: {source}")]
    Spawn {
        /// `thread::Builder::spawn` 的 I/O 错误。
        #[source]
        source: io::Error,
    },
}

impl HotkeyError {
    /// 对应 Python 的错误码（`core.errors.ErrorCode.UNEXPECTED` = "E900"）。
    pub fn code(&self) -> &'static str {
        "E900"
    }
}

// ---------------------------------------------------------------------------
// 分发（纯逻辑，默认用例直接跑）
// ---------------------------------------------------------------------------

/// 热键回调类型。回调在热键线程上执行，**必须非阻塞**。
pub type HotkeyHandler = Box<dyn Fn() + Send + Sync>;

/// 热键 id → 回调的分发表（Python `_callbacks + _dispatch`）。
///
/// 回调 panic 只计数并记日志，绝不让消息循环退出（Python 用 `except Exception` 兜住）。
pub struct HotkeyRouter {
    handlers: HashMap<i32, HotkeyHandler>,
    fired: Mutex<HashMap<i32, u64>>,
    unknown_ids: AtomicU64,
    callback_errors: AtomicU64,
}

impl HotkeyRouter {
    /// 建立分发表（1.7.7 起由动作表生成，不再固定两条）。
    pub fn new(handlers: Vec<(i32, HotkeyHandler)>) -> Self {
        Self {
            handlers: handlers.into_iter().collect(),
            fired: Mutex::new(HashMap::new()),
            unknown_ids: AtomicU64::new(0),
            callback_errors: AtomicU64::new(0),
        }
    }

    /// 按 id 调回调；未知 id 只记日志（Python `hotkeys.unknown_id`）。
    pub fn dispatch(&self, hotkey_id: i32) {
        let Some(callback) = self.handlers.get(&hotkey_id) else {
            self.unknown_ids.fetch_add(1, Ordering::Relaxed);
            eprintln!("[hotkeys] hotkeys.unknown_id id=0x{hotkey_id:04X}");
            return;
        };
        match catch_unwind(AssertUnwindSafe(callback)) {
            Ok(()) => {
                let mut fired = lock(&self.fired);
                *fired.entry(hotkey_id).or_insert(0) += 1;
            }
            Err(_) => {
                self.callback_errors.fetch_add(1, Ordering::Relaxed);
                eprintln!("[hotkeys] hotkeys.callback_failed id=0x{hotkey_id:04X}");
            }
        }
    }

    /// 某个 id 成功回调的次数（诊断/测试用）。
    pub fn fired(&self, hotkey_id: i32) -> u64 {
        lock(&self.fired).get(&hotkey_id).copied().unwrap_or(0)
    }

    /// 未知 id 的 `WM_HOTKEY` 次数。
    pub fn unknown_ids(&self) -> u64 {
        self.unknown_ids.load(Ordering::Relaxed)
    }

    /// 回调 panic 的次数。
    pub fn callback_errors(&self) -> u64 {
        self.callback_errors.load(Ordering::Relaxed)
    }
}

impl std::fmt::Debug for HotkeyRouter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HotkeyRouter")
            .field("handlers", &self.handlers.len())
            .field("fired", &lock(&self.fired))
            .field("unknown_ids", &self.unknown_ids())
            .field("callback_errors", &self.callback_errors())
            .finish()
    }
}

/// 取锁；中毒时取回内层值（非测试代码不允许 panic）。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 按顺序注册绑定表；单个失败只记日志并继续（Python `_register_all`）。
fn register_all(api: &dyn HotkeyApi, bindings: &[HotkeyBinding]) -> Vec<i32> {
    let mut registered = Vec::new();
    for binding in bindings {
        if api.register(binding.id, binding.modifiers, binding.vk) {
            registered.push(binding.id);
        } else {
            // 失败细节（LastError）由后端实现记日志，这里只标出 id/vk。
            eprintln!(
                "[hotkeys] hotkeys.register_failed id=0x{:04X} mod=0x{:02X} vk=0x{:02X}",
                binding.id, binding.modifiers, binding.vk
            );
        }
    }
    eprintln!(
        "[hotkeys] hotkeys.registered ids={:?}",
        registered
            .iter()
            .map(|id| format!("0x{id:04X}"))
            .collect::<Vec<_>>()
    );
    registered
}

// ---------------------------------------------------------------------------
// Win32 调用面（可注入后端）
// ---------------------------------------------------------------------------

/// 热键管理器的 Win32 调用面。
///
/// 对应 Python `_load_user32() / _load_kernel32()` 拿到的那几个函数；真实实现是
/// [`Win32HotkeyApi`]，测试用 `tests::FakeApi` 注入。
pub trait HotkeyApi: Send + Sync + 'static {
    /// 建立线程消息队列并返回当前线程 id（Python 在 `_run` 里做同样两件事）。
    fn prepare_message_queue(&self) -> u32;
    /// `RegisterHotKey(None, id, modifiers, vk)`；失败返回 `false`。
    fn register(&self, hotkey_id: i32, modifiers: u32, vk: u32) -> bool;
    /// `UnregisterHotKey(None, id)`；失败只记日志。
    fn unregister(&self, hotkey_id: i32);
    /// 向热键线程投递消息；失败返回 `false`。
    fn post_thread_message(&self, thread_id: u32, msg: u32) -> bool;
    /// 取下一条消息（`GetMessageW`）。
    fn next_message(&self) -> MessageOutcome;
    /// `TranslateMessage` + `DispatchMessageW`。
    fn dispatch(&self, msg: &MSG);
}

/// Win32 的 MOD_NOREPEAT：按住热键只发一次 WM_HOTKEY。
/// windows crate 没把这个常量暴露在 HOT_KEY_MODIFIERS 的 feature 里，直接写值。
const MOD_NOREPEAT: u32 = 0x4000;

/// 真实的 Win32 实现（对应 Python 的 `_load_user32()/_load_kernel32()` 惰性加载）。
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32HotkeyApi;

impl HotkeyApi for Win32HotkeyApi {
    fn prepare_message_queue(&self) -> u32 {
        let mut msg = MSG::default();
        // 只关心副作用：给本线程建立消息队列（PostThreadMessage 依赖它）。
        let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
        unsafe { GetCurrentThreadId() }
    }

    fn register(&self, hotkey_id: i32, modifiers: u32, vk: u32) -> bool {
        // 2.8.0：必须带 MOD_NOREPEAT。不加时按住接管/交还键，系统会按键盘
        // 重复率连发 WM_HOTKEY，dispatch 没有节流，于是一次按住能触发
        // takeover→release→takeover 连续多次（遮罩闪烁、会话反复建立）。
        // 0x4000 = MOD_NOREPEAT（Win7+；本程序不支持更早的系统）。
        match unsafe {
            RegisterHotKey(None, hotkey_id, HOT_KEY_MODIFIERS(modifiers | MOD_NOREPEAT), vk)
        } {
            Ok(()) => true,
            Err(err) => {
                eprintln!(
                    "[hotkeys] hotkeys.register_failed id=0x{hotkey_id:04X} vk=0x{vk:02X} err={err}"
                );
                false
            }
        }
    }

    fn unregister(&self, hotkey_id: i32) {
        if let Err(err) = unsafe { UnregisterHotKey(None, hotkey_id) } {
            eprintln!("[hotkeys] hotkeys.unregister_failed id=0x{hotkey_id:04X} err={err}");
        }
    }

    fn post_thread_message(&self, thread_id: u32, msg: u32) -> bool {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        unsafe { PostThreadMessageW(thread_id, msg, WPARAM(0), LPARAM(0)) }.is_ok()
    }

    fn next_message(&self) -> MessageOutcome {
        let mut msg = MSG::default();
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        match ret {
            0 => MessageOutcome::Quit,
            -1 => MessageOutcome::Failed(unsafe { windows::Win32::Foundation::GetLastError() }.0 as i32),
            _ => MessageOutcome::Message(msg),
        }
    }

    fn dispatch(&self, msg: &MSG) {
        unsafe {
            let _ = TranslateMessage(msg);
            let _ = DispatchMessageW(msg);
        }
    }
}

// ---------------------------------------------------------------------------
// 管理器
// ---------------------------------------------------------------------------

/// 退出时的注销守卫（对应 Python `_run` 的 finally 里 `_unregister_all`）。
///
/// 用 Drop 保证消息循环 panic 退出时也会注销热键，避免把系统热键永久占住。
struct HotkeyCleanup {
    api: Arc<dyn HotkeyApi>,
    /// 本线程自己的注册表（每个热键线程一份，绝不与后来线程共享）。
    registered: Arc<Mutex<Vec<i32>>>,
    thread_id: Arc<AtomicU32>,
    /// 本线程 id：只清自己写进去的值。
    own_id: u32,
}

impl Drop for HotkeyCleanup {
    fn drop(&mut self) {
        // 只注销本线程注册的 id：旧线程 join 超时被 detach 后，新线程可能已经起步；
        // 旧实现共享一份 Vec，这里 mem::take 会把新线程的 id 一起偷走并全部注销，
        // 新线程的 `registered` 也随之变空 → 热键静默失效（B5-1）。
        let ids: Vec<i32> = std::mem::take(&mut *lock(&self.registered));
        for hotkey_id in ids {
            self.api.unregister(hotkey_id);
        }
        // 只清自己的 thread_id：旧线程收尾时它可能已被新线程覆盖。
        let _ = self.thread_id.compare_exchange(
            self.own_id,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// 全局快捷键管理器（6.2.3 / 6.7.5）。
///
/// 回调在热键线程执行，**必须非阻塞**。对应 Python `HotkeyManager`。
pub struct HotkeyManager {
    api: Arc<dyn HotkeyApi>,
    router: Arc<HotkeyRouter>,
    bindings: Vec<HotkeyBinding>,
    thread: Option<JoinHandle<()>>,
    thread_id: Arc<AtomicU32>,
    registered: Arc<Mutex<Vec<i32>>>,
}

impl HotkeyManager {
    /// 用真实 Win32 后端创建管理器（不注册任何热键；start() 才有副作用）。
    pub fn new(bindings: Vec<HotkeyBinding>, handlers: Vec<(i32, HotkeyHandler)>) -> Self {
        Self::with_api(Arc::new(Win32HotkeyApi), bindings, handlers)
    }

    /// 注入自定义后端（测试替身用）。
    pub fn with_api(
        api: Arc<dyn HotkeyApi>,
        bindings: Vec<HotkeyBinding>,
        handlers: Vec<(i32, HotkeyHandler)>,
    ) -> Self {
        Self {
            api,
            router: Arc::new(HotkeyRouter::new(handlers)),
            bindings,
            thread: None,
            thread_id: Arc::new(AtomicU32::new(0)),
            registered: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// 启动热键线程并尽力注册；注册失败只记日志，不阻断主程序（Python `start`）。
    ///
    /// 幂等：线程还活着时直接返回 `Ok(())`。
    pub fn start(&mut self) -> Result<(), HotkeyError> {
        if !cfg!(windows) {
            return Err(HotkeyError::Unsupported);
        }
        if self.active() {
            return Ok(());
        }
        // stop() join 超时会 detach 线程，但它可能还活着、热键还注册着。此时若直接
        // 起新线程并清零 thread_id，旧线程收尾会用 mem::take 拿走新线程的 id 全部
        // 注销（B5-1），同一组合也会重复注册失败。thread_id 只由线程自己在确认是
        // 自己的 id 后清零，所以非 0 就说明旧线程还没走完，拒绝启动。
        if self.thread_id.load(Ordering::Acquire) != 0 {
            eprintln!("[hotkeys] hotkeys.start_refused previous_thread_alive");
            return Err(HotkeyError::PreviousThreadAlive);
        }

        // 每次启动一份新的注册表，旧线程只拿得到旧的那份。
        let registered = Arc::new(Mutex::new(Vec::new()));
        self.registered = Arc::clone(&registered);

        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let api = Arc::clone(&self.api);
        let router = Arc::clone(&self.router);
        let thread_id = Arc::clone(&self.thread_id);
        let bindings = self.bindings.clone();

        let handle = std::thread::Builder::new()
            .name(HOTKEY_THREAD_NAME.to_string())
            .spawn(move || {
                hotkey_thread_main(api, router, bindings, thread_id, registered, ready_tx)
            })
            .map_err(|source| HotkeyError::Spawn { source })?;
        self.thread = Some(handle);

        // Python: ready.wait(2s) 超时只 log.warning；startup_error 只 log.error。
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => eprintln!("[hotkeys] hotkeys.start_timeout"),
            Err(RecvTimeoutError::Disconnected) => {
                eprintln!("[hotkeys] hotkeys.start_failed err=热键线程在就绪前退出")
            }
        }
        Ok(())
    }

    /// 退出消息循环并注销热键；幂等（Python `stop`）。
    pub fn stop(&mut self) {
        let Some(handle) = self.thread.take() else {
            return;
        };

        if !handle.is_finished() {
            let thread_id = self.thread_id.load(Ordering::Acquire);
            if thread_id != 0 && !self.api.post_thread_message(thread_id, WM_QUIT) {
                eprintln!("[hotkeys] hotkeys.post_quit_failed");
            }
        }
        if !join_with_timeout(handle, STOP_TIMEOUT) {
            eprintln!("[hotkeys] hotkeys.stop_timeout");
        }
    }

    /// 热键线程仍存活（Python `active`）。
    pub fn active(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// 当前成功注册的热键 id（Python `registered`；诊断/测试用）。
    pub fn registered(&self) -> Vec<i32> {
        lock(&self.registered).clone()
    }

    /// 本次注册的绑定表（诊断用）。
    pub fn bindings(&self) -> &[HotkeyBinding] {
        &self.bindings
    }

    /// 分发表（测试与诊断用；生产代码通过 `WM_HOTKEY` 触发）。
    pub fn router(&self) -> &HotkeyRouter {
        self.router.as_ref()
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 热键线程主体（Python `_run`）：建队列 → 注册 → 就绪 → 消息循环；退出时必注销。
fn hotkey_thread_main(
    api: Arc<dyn HotkeyApi>,
    router: Arc<HotkeyRouter>,
    bindings: Vec<HotkeyBinding>,
    thread_id: Arc<AtomicU32>,
    registered: Arc<Mutex<Vec<i32>>>,
    ready: mpsc::Sender<()>,
) {
    let current = api.prepare_message_queue();
    thread_id.store(current, Ordering::Release);
    // 清理守卫要在拿到自己的 id 之后建：Drop 里只注销本线程注册的 id、只清自己的
    // thread_id（旧实现共享注册表，detach 的旧线程会偷走新线程的 id）。
    let _cleanup = HotkeyCleanup {
        api: Arc::clone(&api),
        registered: Arc::clone(&registered),
        thread_id: Arc::clone(&thread_id),
        own_id: current,
    };

    let ids = register_all(api.as_ref(), &bindings);
    *lock(&registered) = ids;
    let _ = ready.send(());

    message_loop(api.as_ref(), router.as_ref());
}

/// 消息循环（Python `_message_loop`）：`WM_QUIT` 退出，`WM_HOTKEY` 分发，其余走默认派发。
fn message_loop(api: &dyn HotkeyApi, router: &HotkeyRouter) {
    loop {
        match api.next_message() {
            MessageOutcome::Quit => return,
            MessageOutcome::Failed(code) => {
                eprintln!("[hotkeys] hotkeys.get_message_failed err={code}");
                return;
            }
            MessageOutcome::Message(msg) => {
                if msg.message == WM_HOTKEY {
                    router.dispatch(msg.wParam.0 as i32);
                    continue;
                }
                api.dispatch(&msg);
            }
        }
    }
}
// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::collections::VecDeque;
    use std::sync::Condvar;
    use std::time::Instant;

    /// 轮询等待条件成立（替身后端的异步回调没有别的同步手段）。
    fn wait_until<F>(mut predicate: F, timeout: Duration) -> bool
    where
        F: FnMut() -> bool,
    {
        let started = Instant::now();
        while !predicate() {
            if started.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    // ---- 组合键解析 --------------------------------------------------------

    #[test]
    fn parses_common_combos() {
        assert_eq!(parse_combo("Ctrl+Alt+S"), Ok((CTRL_ALT, VK_S)));
        // 大小写与顺序都不敏感
        assert_eq!(parse_combo("alt+ctrl+q"), Ok((CTRL_ALT, VK_Q)));
        assert_eq!(
            parse_combo("Ctrl+Shift+F5"),
            Ok((MOD_CONTROL | MOD_SHIFT, 0x74))
        );
        assert_eq!(parse_combo("Win+Space"), Ok((MOD_WIN, 0x20)));
        assert_eq!(parse_combo("Ctrl+Alt+PageUp"), Ok((CTRL_ALT, 0x21)));
        assert_eq!(parse_combo("Ctrl+Alt+,"), Ok((CTRL_ALT, 0xBC)));
    }

    #[test]
    fn rejects_bad_combos() {
        assert!(parse_combo("").is_err(), "空串必须报错");
        assert!(parse_combo("S").is_err(), "没有修饰键的组合会把打字全吞掉");
        assert!(parse_combo("Shift+S").is_err(), "只按 Shift 不算修饰键");
        assert!(parse_combo("Ctrl+Alt+Foo").is_err(), "未知按键");
        assert!(parse_combo("Ctrl+Alt+S+T").is_err(), "只能有一个主键");
        assert!(parse_combo("Ctrl+Alt+").is_ok(), "尾部的 + 视作加号键");
    }

    #[test]
    fn maps_key_names_to_vk() {
        assert_eq!(vk_for_key("A"), Some(0x41));
        assert_eq!(vk_for_key("z"), Some(0x5A));
        assert_eq!(vk_for_key("0"), Some(0x30));
        assert_eq!(vk_for_key("F1"), Some(0x70));
        assert_eq!(vk_for_key("F12"), Some(0x7B));
        assert_eq!(vk_for_key("f24"), Some(0x87));
        assert_eq!(vk_for_key("Backspace"), Some(0x08));
        assert_eq!(vk_for_key("ArrowLeft"), Some(0x25));
        assert_eq!(vk_for_key("Escape"), Some(0x1B));
        assert_eq!(vk_for_key("NumpadAdd"), Some(0x6B));
        assert_eq!(vk_for_key("numpadsubtract"), Some(0x6D));
        assert_eq!(vk_for_key("Plus"), Some(0xBB), "主键盘 + 仍是 OEM 键");
        assert_eq!(vk_for_key("F25"), None, "F 键只到 F24");
    }

    // ---- 动作表 ------------------------------------------------------------

    #[test]
    fn action_ids_and_keys_are_unique() {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        for action in HotkeyAction::ALL {
            assert!(ids.insert(action.id()), "{:?} 的 id 重复", action);
            assert!(keys.insert(action.config_key()), "{:?} 的配置键重复", action);
        }
    }

    #[test]
    fn default_combos_are_parseable() {
        let cfg = HotkeyCfg::default();
        for action in HotkeyAction::ALL {
            let combo = action.combo(&cfg);
            assert!(
                parse_combo(combo).is_ok(),
                "{} 的默认组合键 {combo} 解析失败",
                action.label()
            );
        }
    }

    #[test]
    fn android_actions_are_flagged() {
        assert!(!HotkeyAction::Toggle.is_android());
        assert!(!HotkeyAction::Panic.is_android());
        assert!(HotkeyAction::Back.is_android());
        assert!(HotkeyAction::VolumeDown.is_android());
    }

    // ---- 纯逻辑：分发 ------------------------------------------------------

    fn counting(handler: HotkeyHandler) -> HotkeyHandler {
        handler
    }

    #[test]
    fn dispatch_routes_by_id() {
        let toggle = Arc::new(AtomicU64::new(0));
        let panic_counter = Arc::new(AtomicU64::new(0));
        let router = HotkeyRouter::new(vec![
            (
                HOTKEY_TOGGLE_ID,
                counting(Box::new({
                    let counter = Arc::clone(&toggle);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                })),
            ),
            (
                HOTKEY_PANIC_ID,
                counting(Box::new({
                    let counter = Arc::clone(&panic_counter);
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                })),
            ),
        ]);

        router.dispatch(HOTKEY_TOGGLE_ID);
        router.dispatch(HOTKEY_TOGGLE_ID);
        router.dispatch(HOTKEY_PANIC_ID);

        assert_eq!(router.fired(HOTKEY_TOGGLE_ID), 2);
        assert_eq!(router.fired(HOTKEY_PANIC_ID), 1);
        assert_eq!(router.fired(HOTKEY_BACK_ID), 0);
        assert_eq!(toggle.load(Ordering::SeqCst), 2);
        assert_eq!(panic_counter.load(Ordering::SeqCst), 1);
        assert_eq!(router.unknown_ids(), 0);
        assert_eq!(router.callback_errors(), 0);
    }

    #[test]
    fn unknown_hotkey_id_is_ignored() {
        let router = HotkeyRouter::new(vec![]);
        router.dispatch(0x9999);

        assert_eq!(router.unknown_ids(), 1);
        assert_eq!(router.callback_errors(), 0);
    }

    #[test]
    fn panicking_callback_is_counted_and_does_not_propagate() {
        let router = HotkeyRouter::new(vec![
            (HOTKEY_TOGGLE_ID, Box::new(|| panic!("急停回调炸了"))),
            (HOTKEY_PANIC_ID, Box::new(|| {})),
        ]);
        router.dispatch(HOTKEY_TOGGLE_ID);

        assert_eq!(router.callback_errors(), 1);
        assert_eq!(router.fired(HOTKEY_TOGGLE_ID), 0, "panic 的回调不该算成功");

        // 之后仍然能正常分发别的热键。
        router.dispatch(HOTKEY_PANIC_ID);
        assert_eq!(router.fired(HOTKEY_PANIC_ID), 1);
    }

    #[test]
    fn legacy_ids_are_stable() {
        assert_eq!(HOTKEY_TOGGLE_ID, 0x1001);
        assert_eq!(HOTKEY_PANIC_ID, 0x1002);
        assert_eq!(CTRL_ALT, MOD_CONTROL | MOD_ALT);
        assert_eq!(WM_HOTKEY, 0x0312);
        assert_eq!(VK_S, 0x53);
        assert_eq!(VK_Q, 0x51);
    }

    // ---- 替身驱动：注册 / 生命周期 -----------------------------------------

    /// 替身队列里的消息。
    ///
    /// 不能直接存 [`MessageOutcome`]：里面的 [`MSG`] 含 `HWND(*mut c_void)`，不是 `Send`，
    /// 会让替身不满足 trait 的 `Sync` 约束。
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum FakeMessage {
        Quit,
        Hotkey(i32),
        Other(u32),
    }

    /// 测试替身：脚本化消息泵 + 注册记录，完全不碰 Win32。
    #[derive(Debug, Default)]
    struct FakeApi {
        messages: Mutex<VecDeque<FakeMessage>>,
        cv: Condvar,
        thread_id: AtomicU32,
        fail_ids: Mutex<Vec<i32>>,
        register_calls: AtomicU32,
        unregister_calls: AtomicU32,
        registered_ids: Mutex<Vec<i32>>,
        unregistered_ids: Mutex<Vec<i32>>,
        dispatched: AtomicU32,
    }

    impl FakeApi {
        fn fail(&self, hotkey_id: i32) {
            lock(&self.fail_ids).push(hotkey_id);
        }

        fn push(&self, message: FakeMessage) {
            lock(&self.messages).push_back(message);
            self.cv.notify_all();
        }

        fn register_calls(&self) -> u32 {
            self.register_calls.load(Ordering::SeqCst)
        }

        fn unregister_calls(&self) -> u32 {
            self.unregister_calls.load(Ordering::SeqCst)
        }

        fn registered_ids(&self) -> Vec<i32> {
            lock(&self.registered_ids).clone()
        }

        fn unregistered_ids(&self) -> Vec<i32> {
            lock(&self.unregistered_ids).clone()
        }

        fn dispatched(&self) -> u32 {
            self.dispatched.load(Ordering::SeqCst)
        }
    }

    impl HotkeyApi for FakeApi {
        fn prepare_message_queue(&self) -> u32 {
            self.thread_id.store(0x7777, Ordering::SeqCst);
            0x7777
        }

        fn register(&self, hotkey_id: i32, _modifiers: u32, _vk: u32) -> bool {
            self.register_calls.fetch_add(1, Ordering::SeqCst);
            if lock(&self.fail_ids).contains(&hotkey_id) {
                return false;
            }
            lock(&self.registered_ids).push(hotkey_id);
            true
        }

        fn unregister(&self, hotkey_id: i32) {
            self.unregister_calls.fetch_add(1, Ordering::SeqCst);
            lock(&self.unregistered_ids).push(hotkey_id);
        }

        fn post_thread_message(&self, _thread_id: u32, msg: u32) -> bool {
            if msg == WM_QUIT {
                self.push(FakeMessage::Quit);
            } else {
                self.push(FakeMessage::Other(msg));
            }
            true
        }

        fn next_message(&self) -> MessageOutcome {
            let mut queue = lock(&self.messages);
            loop {
                if let Some(message) = queue.pop_front() {
                    return match message {
                        FakeMessage::Quit => MessageOutcome::Quit,
                        FakeMessage::Hotkey(hotkey_id) => MessageOutcome::Message(MSG {
                            message: WM_HOTKEY,
                            wParam: windows::Win32::Foundation::WPARAM(hotkey_id as usize),
                            ..Default::default()
                        }),
                        FakeMessage::Other(message) => MessageOutcome::Message(MSG {
                            message,
                            ..Default::default()
                        }),
                    };
                }
                queue = self
                    .cv
                    .wait(queue)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }

        fn dispatch(&self, _msg: &MSG) {
            self.dispatched.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// 两条默认绑定：接管 + 急停。
    fn default_bindings() -> Vec<HotkeyBinding> {
        vec![
            HotkeyBinding {
                id: HOTKEY_TOGGLE_ID,
                modifiers: CTRL_ALT,
                vk: VK_S,
            },
            HotkeyBinding {
                id: HOTKEY_PANIC_ID,
                modifiers: CTRL_ALT,
                vk: VK_Q,
            },
        ]
    }

    fn fake_manager(api: &Arc<FakeApi>) -> HotkeyManager {
        let concrete: Arc<FakeApi> = Arc::clone(api);
        let backend: Arc<dyn HotkeyApi> = concrete;
        HotkeyManager::with_api(backend, default_bindings(), vec![])
    }

    #[test]
    fn register_all_keeps_going_after_failure() {
        // 对应 Python _register_all：单个失败只 log.error，继续注册下一条。
        let api = Arc::new(FakeApi::default());
        api.fail(HOTKEY_PANIC_ID);
        let backend: Arc<dyn HotkeyApi> = Arc::clone(&api) as Arc<dyn HotkeyApi>;

        let registered = register_all(backend.as_ref(), &default_bindings());

        assert_eq!(registered, vec![HOTKEY_TOGGLE_ID], "急停键失败不影响切换键");
        assert_eq!(api.register_calls(), 2, "两条热键都必须尝试注册");
        assert_eq!(api.registered_ids(), vec![HOTKEY_TOGGLE_ID], "失败的 id 不该进成功列表");
    }

    #[test]
    fn start_then_stop_registers_and_unregisters() {
        let api = Arc::new(FakeApi::default());
        let mut manager = fake_manager(&api);

        manager.start().expect("替身后端不该失败");
        assert!(manager.active(), "start 之后线程必须存活");
        assert_eq!(manager.registered(), vec![HOTKEY_TOGGLE_ID, HOTKEY_PANIC_ID]);

        manager.stop();
        assert!(!manager.active(), "stop 之后线程必须结束");
        assert!(manager.registered().is_empty(), "退出时必须清空 registered");
        assert_eq!(api.unregister_calls(), 2, "退出时必须注销全部热键");
        assert_eq!(
            api.unregistered_ids(),
            vec![HOTKEY_TOGGLE_ID, HOTKEY_PANIC_ID],
            "注销顺序与注册顺序一致"
        );
    }

    #[test]
    fn stop_is_idempotent() {
        let api = Arc::new(FakeApi::default());
        let mut manager = fake_manager(&api);

        manager.stop();
        manager.stop();

        assert!(!manager.active());
        assert_eq!(api.register_calls(), 0, "没启动就不该注册");
        assert_eq!(api.unregister_calls(), 0);
    }

    #[test]
    fn start_twice_registers_once() {
        let api = Arc::new(FakeApi::default());
        let mut manager = fake_manager(&api);

        manager.start().expect("第一次启动");
        manager.start().expect("重复启动必须是空操作");
        assert_eq!(api.register_calls(), 2, "只有第一次启动注册了两条热键");

        manager.stop();
    }

    #[test]
    fn cleanup_only_unregisters_its_own_generation() {
        // B5-1 回归：旧线程 join 超时被 detach 后才收尾，此时新线程可能已经起步。
        // 旧实现两代共享一份 registered，旧线程 mem::take 会把新线程的 id 偷走并注销，
        // 同时把 manager 的 registered 清空 → 新热键静默失效。
        let api = Arc::new(FakeApi::default());
        let backend: Arc<dyn HotkeyApi> = Arc::clone(&api) as Arc<dyn HotkeyApi>;
        let thread_id = Arc::new(AtomicU32::new(0x7777));
        let old_registered = Arc::new(Mutex::new(vec![HOTKEY_TOGGLE_ID, HOTKEY_PANIC_ID]));
        let new_registered = Arc::new(Mutex::new(vec![HOTKEY_BACK_ID]));
        let cleanup = HotkeyCleanup {
            api: backend,
            registered: Arc::clone(&old_registered),
            thread_id: Arc::clone(&thread_id),
            own_id: 0x7777,
        };

        // 新线程已经把自己的 id 写进共享槽位。
        thread_id.store(0x8888, Ordering::SeqCst);
        drop(cleanup);

        assert_eq!(
            api.unregistered_ids(),
            vec![HOTKEY_TOGGLE_ID, HOTKEY_PANIC_ID],
            "旧线程只该注销自己注册的 id"
        );
        assert_eq!(
            *lock(&new_registered),
            vec![HOTKEY_BACK_ID],
            "旧线程不得偷走新线程的注册表"
        );
        assert_eq!(
            thread_id.load(Ordering::SeqCst),
            0x8888,
            "旧线程不得清掉新线程的 thread_id"
        );
    }

    #[test]
    fn cleanup_clears_own_thread_id() {
        let api = Arc::new(FakeApi::default());
        let backend: Arc<dyn HotkeyApi> = Arc::clone(&api) as Arc<dyn HotkeyApi>;
        let thread_id = Arc::new(AtomicU32::new(0x7777));
        let cleanup = HotkeyCleanup {
            api: backend,
            registered: Arc::new(Mutex::new(Vec::new())),
            thread_id: Arc::clone(&thread_id),
            own_id: 0x7777,
        };
        drop(cleanup);

        assert_eq!(thread_id.load(Ordering::SeqCst), 0, "线程退出后自己的 id 必须清零");
    }

    #[test]
    fn start_refuses_after_detached_thread_is_still_alive() {
        let api = Arc::new(FakeApi::default());
        let mut manager = fake_manager(&api);
        // 模拟上一轮 stop() join 超时：句柄被 detach，但线程还没收尾（thread_id 非 0）。
        manager.thread_id.store(0x7777, Ordering::SeqCst);

        let err = manager.start().expect_err("旧线程还活着时必须拒绝启动");
        assert!(matches!(err, HotkeyError::PreviousThreadAlive), "实际：{err}");
        assert_eq!(api.register_calls(), 0, "拒绝启动时不能注册任何热键");

        // 旧线程真正退出后（thread_id 归零）可以正常重启。
        manager.thread_id.store(0, Ordering::SeqCst);
        manager.start().expect("旧线程退出后应允许重启");
        manager.stop();
    }

    #[test]
    fn wm_hotkey_message_reaches_callback() {
        let api = Arc::new(FakeApi::default());
        let toggle = Arc::new(AtomicU64::new(0));
        {
            let counter = Arc::clone(&toggle);
            let concrete: Arc<FakeApi> = Arc::clone(&api);
            let backend: Arc<dyn HotkeyApi> = concrete;
            let mut manager = HotkeyManager::with_api(
                backend,
                default_bindings(),
                vec![(
                    HOTKEY_TOGGLE_ID,
                    Box::new(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }),
                )],
            );
            manager.start().expect("启动");

            api.push(FakeMessage::Hotkey(HOTKEY_TOGGLE_ID));
            assert!(
                wait_until(|| toggle.load(Ordering::SeqCst) == 1, Duration::from_secs(1)),
                "WM_HOTKEY 没有分发到切换回调"
            );

            api.push(FakeMessage::Hotkey(0x9999));
            assert!(
                wait_until(|| manager.router().unknown_ids() == 1, Duration::from_secs(1)),
                "未知 id 必须被计数"
            );

            api.push(FakeMessage::Other(0x0200));
            assert!(
                wait_until(|| api.dispatched() == 1, Duration::from_secs(1)),
                "非热键消息要交给 TranslateMessage/DispatchMessageW"
            );

            manager.stop();
        }
        assert_eq!(api.register_calls(), 2);
    }

    #[test]
    fn drop_stops_the_thread() {
        let api = Arc::new(FakeApi::default());
        {
            let mut manager = fake_manager(&api);
            manager.start().expect("启动");
            assert!(manager.active());
        }
        assert_eq!(api.unregister_calls(), 2, "Drop 必须注销热键");
    }

    // ---- 真实 Win32：只碰线程队列，不建窗口（默认跑）------------------------

    #[test]
    fn real_prepare_message_queue_returns_thread_id() {
        // 只建本线程的消息队列，不建窗口、不动光标，锁屏下也安全。
        let thread_id = Win32HotkeyApi.prepare_message_queue();
        assert!(thread_id > 0, "GetCurrentThreadId 必须返回非 0 值");
    }

    // ---- 真实热键注册：默认不跑 ---------------------------------------------

    #[test]
    #[ignore = "会真实 RegisterHotKey 抢占 Ctrl+Alt+S/Q 系统热键：需要交互式桌面，手工执行 cargo test -- --ignored"]
    fn real_start_and_stop_registers_hotkeys() {
        let mut manager = HotkeyManager::new(default_bindings(), vec![]);
        manager.start().expect("启动热键线程失败");
        assert!(manager.active());
        assert_eq!(
            manager.registered(),
            vec![HOTKEY_TOGGLE_ID, HOTKEY_PANIC_ID],
            "锁屏/被占用时可能只注册成功一个，此时手工放行 Ctrl+Alt+S/Q"
        );
        manager.stop();
        assert!(!manager.active());
        assert!(manager.registered().is_empty());
    }
}
