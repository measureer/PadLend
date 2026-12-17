//! 全局常量、超时、HID 描述符（对应 `constants.py`；设计文档 7.1 / 9.3 / 9.4 / 附录 A）。
//!
//! 本模块是依赖图的最底层：只依赖标准库与 `crate::VERSION`（唯一版本源）。
//! 魔法数字统一收在这里，业务代码通过名字引用。
//!
//! 路径语义与 Python 版逐条对位：
//! - `PROJECT_ROOT` 在源码里是 `constants.py` 所在目录；Rust sidecar 是单文件
//!   可执行程序，没有 `__file__`，对位物是**可执行文件所在目录**（`app_dir()`）。
//! - PyInstaller 的 `sys.frozen` / `_MEIPASS` 分支在 Rust 里不存在：`app_dir`、
//!   `bundle_dir` 都等于可执行文件目录。
//! - `config_dir()` 的回退顺序与错误文案保持不变：`PADLEND_HOME` →
//!   `APPDATA` → `LOCALAPPDATA` → 项目目录（`.padlend`）。

use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// 应用标识
// ---------------------------------------------------------------------------
/// 应用名；用户目录、互斥体、窗口类名都用它。
pub const APP_NAME: &str = "PadLend";
/// 版本号：唯一版本源是 `Cargo.toml`（对应 Python 的 `padlend/__init__.py`）。
pub const VERSION: &str = crate::VERSION;
/// 许可证标识（关于对话框/诊断包用）。
pub const LICENSE: &str = "Apache-2.0";

// ---------------------------------------------------------------------------
// 路径
// ---------------------------------------------------------------------------
/// 可执行文件所在目录（Python 的 `PROJECT_ROOT` / `APP_DIR` 对位物）。
///
/// 取不到时退化为当前工作目录，绝不 panic —— 路径解析失败也要让上层能继续
/// 走 `config_dir()` 的候选链。
pub fn app_dir() -> PathBuf {
    // 打包后（Tauri 把 resources 放在 exe 同目录）：用 exe 目录，
    // 与 Python 的 frozen 分支语义一致；源码运行时回到仓库根，对应 PROJECT_ROOT。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("THIRD_PARTY_NOTICES.md").is_file() || dir.join("vendor").is_dir() {
                return dir.to_path_buf();
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 源码/资源根目录；单文件 sidecar 下与 `app_dir()` 相同。
pub fn project_root() -> PathBuf {
    app_dir()
}

/// 只读资源根目录（`vendor/` 的父目录）；与 `app_dir()` 相同。
pub fn bundle_dir() -> PathBuf {
    app_dir()
}

/// 随程序分发的二进制资源目录（scrcpy-server、adb 等）。
pub fn vendor_dir() -> PathBuf {
    bundle_dir().join("vendor")
}

/// 路径解析错误；文案与 Python 抛出的 `OSError` 逐字对应，便于界面直接显示。
#[derive(Debug, thiserror::Error)]
pub enum ConstantsError {
    /// 候选目录全部不可写（对应 Python 的 `OSError`）。
    #[error("找不到可写的配置目录（尝试过 PADLEND_HOME/APPDATA/LOCALAPPDATA/项目目录）")]
    NoWritableConfigDir,
    /// `PADLEND_HOME` 指定的目录创建失败（Python 会原样抛出 mkdir 的 OSError）。
    #[error("无法创建配置目录 {path}：{source}")]
    CreateConfigDir {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        source: io::Error,
    },
}

/// 返回可写的 `base/name`；无法创建或写入时返回 `None`。
///
/// 设计要求 `%APPDATA%\PadLend`，但受限环境（沙箱/商店版 Python/
/// 受控文件夹访问）可能拒绝写用户目录，因此用真实探针而不是 `os.access`：
/// 建目录 → 写一个空文件 → 删掉，任一步失败都算不可写。
fn writable_dir(base: &Path, name: &str) -> Option<PathBuf> {
    let target = base.join(name);
    fs::create_dir_all(&target).ok()?;
    let probe = target.join(".write-probe");
    fs::write(&probe, b"").ok()?;
    // Python 用 `probe.unlink(missing_ok=True)`：删除失败同样算不可写。
    fs::remove_file(&probe).ok()?;
    Some(target)
}

/// 取环境变量；空值按“未设置”处理（Python 里 `if appdata:` 也是这个语义）。
fn env_nonempty(name: &str) -> Option<std::ffi::OsString> {
    match std::env::var_os(name) {
        Some(value) if !value.is_empty() => Some(value),
        _ => None,
    }
}

/// 当前用户主目录（`ntpath.expanduser` 的取法：USERPROFILE → HOMEDRIVE+HOMEPATH）。
fn home_dir() -> Option<PathBuf> {
    if let Some(profile) = env_nonempty("USERPROFILE") {
        return Some(PathBuf::from(profile));
    }
    let drive = env_nonempty("HOMEDRIVE");
    let path = env_nonempty("HOMEPATH")?;
    let mut home = PathBuf::from(drive.unwrap_or_default());
    home.push(path);
    Some(home)
}

/// `Path.expanduser()`：只处理 `~` 与 `~/...`；
/// `~user` 在 Windows 上与 Python 一样原样返回。
fn expand_user(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if text == "~" {
        return home_dir().unwrap_or(path);
    }
    let rest = text.strip_prefix("~\\").or_else(|| text.strip_prefix("~/"));
    match (rest, home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path,
    }
}

/// Windows 路径比较不区分大小写、分隔符不敏感；与 `PureWindowsPath.__eq__` 对齐。
fn paths_eq(a: &Path, b: &Path) -> bool {
    fn norm(path: &Path) -> String {
        let mut text = path.to_string_lossy().replace('/', "\\");
        while text.len() > 3 && text.ends_with('\\') {
            text.pop();
        }
        text.to_lowercase()
    }
    norm(a) == norm(b)
}

/// `%APPDATA%\PadLend`（6.9）。
///
/// 找不到时按 `PADLEND_HOME` / `APPDATA` / `LOCALAPPDATA` / 项目目录逐级回退；
/// 项目目录下用隐藏名 `.padlend`，避免污染仓库。
pub fn config_dir() -> Result<PathBuf, ConstantsError> {
    config_dir_with(&|name| env_nonempty(name))
}

/// `config_dir` 的实现；`env` 只为测试时注入环境变量，运行时永远读真实环境。
fn config_dir_with(
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<PathBuf, ConstantsError> {
    config_dir_with_app_dir(env, &app_dir())
}

/// `config_dir_with` 的可注入回退目录版本：测试绝不能让回退链写到真实的仓库根 .padlend。
fn config_dir_with_app_dir(
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    app_dir: &Path,
) -> Result<PathBuf, ConstantsError> {
    if let Some(override_home) = env("PADLEND_HOME") {
        let target = expand_user(PathBuf::from(override_home));
        // Python 在这里不捕获异常：创建失败直接向上抛。
        fs::create_dir_all(&target).map_err(|source| ConstantsError::CreateConfigDir {
            path: target.clone(),
            source,
        })?;
        return Ok(target);
    }

    let app_dir = app_dir.to_path_buf();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(appdata) = env("APPDATA") {
        candidates.push(PathBuf::from(appdata));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local));
    }
    candidates.push(app_dir.clone());

    for base in candidates {
        let name = if paths_eq(&base, &app_dir) {
            ".padlend"
        } else {
            APP_NAME
        };
        if let Some(found) = writable_dir(&base, name) {
            return Ok(found);
        }
    }
    Err(ConstantsError::NoWritableConfigDir)
}

/// `%APPDATA%\PadLend\config.yaml`。
pub fn config_path() -> Result<PathBuf, ConstantsError> {
    Ok(config_dir()?.join("config.yaml"))
}

/// 日志目录（`config_dir()/logs`）。
pub fn log_dir() -> Result<PathBuf, ConstantsError> {
    Ok(config_dir()?.join("logs"))
}

// ---------------------------------------------------------------------------
// scrcpy-server（6.1.2 / 9.5）
// ---------------------------------------------------------------------------
/// 服务端版本；必须与 `vendor/` 里的 jar 一致（设计文档 9.5）。
pub const SCRCPY_VERSION: &str = "5.0.1";
/// 本地 jar 文件名（Python 里由 `f"scrcpy-server-v{SCRCPY_VERSION}.jar"` 拼出）。
pub const SCRCPY_SERVER_JAR_NAME: &str = "scrcpy-server-v5.0.1.jar";
/// 远端文件名与设计一致，`pkill -f` 依赖它，改名会使 F7 清理失效。
pub const SCRCPY_REMOTE_JAR: &str = "/data/local/tmp/scrcpy-server-manual.jar";
/// 服务端主类名。
pub const SCRCPY_SERVER_CLASS: &str = "com.genymobile.scrcpy.Server";

/// `vendor/scrcpy-server-v5.0.1.jar` 的完整路径。
pub fn scrcpy_server_jar() -> PathBuf {
    vendor_dir().join(SCRCPY_SERVER_JAR_NAME)
}

/// 默认服务端端口（E104 换端口范围 1234–1244，默认取第一个）。
pub const DEFAULT_SERVER_PORT: u16 = 1234;
/// 端口候选范围 `tuple(range(1234, 1245))`，即 1234..=1244。
pub const SERVER_PORT_RANGE: Range<u16> = 1234..1245;

/// 服务端启动参数（6.1.2 实测可用，勿改参数名）。
///
/// `audio = true` 时服务端按 audio → control 的顺序 accept 两个 socket。
/// 音频 socket 上必须是裸 PCM：scrcpy 5.0.1 的**默认音频 codec 是 opus**，
/// 只传 `raw_stream=true`（那是视频侧的旧开关，5.0.1 已忽略）拿到的是一段
/// `OggS…OpusHead` 的 Ogg Opus 流，播放器把它当 48 kHz/2ch/16bit PCM 播就是
/// 连续爆音（1.7.2 实测：字节头 4f 70 75 73 48 65 61 64 = "OpusHead"）。
/// 因此 audio 打开时必须同时传 `audio_codec=raw`（服务端才会走 AudioRecord
/// 裸流分支、不写 codec 头）。
///
/// `port` 与 Python 版一样**不参与参数**（`tunnel_forward=true` 时端口由
/// adb forward 侧决定）；保留该参数只为让调用点与 Python 一一对应。
pub fn scrcpy_server_args(port: u16, audio: bool) -> Vec<String> {
    let _ = port;
    let mut args = vec![
        format!("CLASSPATH={SCRCPY_REMOTE_JAR}"),
        "app_process".to_string(),
        "/".to_string(),
        SCRCPY_SERVER_CLASS.to_string(),
        SCRCPY_VERSION.to_string(),
        "tunnel_forward=true".to_string(),
        "video=false".to_string(),
        format!("audio={}", if audio { "true" } else { "false" }),
        "control=true".to_string(),
        "cleanup=true".to_string(),
        "raw_stream=true".to_string(),
        "send_dummy_byte=true".to_string(),
        "max_size=4096".to_string(),
    ];
    if audio {
        // 见函数注释：不显式指定就会被服务端编成 Ogg Opus。
        args.push("audio_codec=raw".to_string());
    }
    args
}

/// 握手字节：scrcpy 5.0.1 在 `tunnel_forward` 且只开 control 通道时，
/// `DesktopConnection` 只 accept 一次并写 **1 个** 0 字节。
pub const HANDSHAKE_DUMMY: &[u8] = b"\x00";

// ---------------------------------------------------------------------------
// adb
// ---------------------------------------------------------------------------
/// adb 可执行文件名（在 PATH 或 `vendor/` 里查找）。
pub const ADB_EXE: &str = "adb.exe";
/// 普通 shell 命令超时（秒）。
pub const ADB_SHELL_TIMEOUT: f64 = 5.0;
/// 推送 jar 的超时（秒）。
pub const ADB_PUSH_TIMEOUT: f64 = 120.0;
/// `adb forward` 超时（秒）。
pub const ADB_FORWARD_TIMEOUT: f64 = 10.0;
/// 无线调试：connect/pair 要做 TCP 探测，比普通 adb 命令慢得多。
pub const ADB_CONNECT_TIMEOUT: f64 = 20.0;
/// 配对超时（秒）；配对码输入慢，留足余量。
pub const ADB_PAIR_TIMEOUT: f64 = 30.0;
/// adb server 启动/重启超时（秒）。
pub const ADB_SERVER_TIMEOUT: f64 = 8.0;

/// 无线调试端口提示：Android 11+ 的「无线调试」默认 5555，配对端口随机。
pub const WIRELESS_DEFAULT_PORT: u16 = 5555;
/// 建连超时（秒）。
pub const SOCKET_CONNECT_TIMEOUT: f64 = 5.0;
/// 握手超时（秒）。
pub const SOCKET_HANDSHAKE_TIMEOUT: f64 = 3.0;
/// app_process 起来后到开始在 abstract socket 上监听有几百毫秒延迟；
/// adb forward 会先接受本地连接再因远端未就绪而立即关闭，所以握手必须重试。
pub const HANDSHAKE_RETRY_TIMEOUT_S: f64 = 8.0;
/// 握手重试间隔（秒）。
pub const HANDSHAKE_RETRY_INTERVAL_S: f64 = 0.1;
/// 发送超时（秒）。
pub const SOCKET_SEND_TIMEOUT: f64 = 2.0;

/// 6.1.4 健康检查间隔（秒）。
pub const HEALTHCHECK_INTERVAL_S: f64 = 2.0;
/// 重连退避序列（秒）。
pub const RECONNECT_BACKOFF_S: [f64; 5] = [1.0, 2.0, 4.0, 8.0, 16.0];
/// 连续写失败多少次判定链路已死。
pub const CONSECUTIVE_WRITE_FAILURES: u32 = 3;

/// 6.1.1 首连重试：20s 内每 2s 一次，然后指数退避。
pub const INITIAL_RETRY_WINDOW_S: f64 = 20.0;
/// 首连重试间隔（秒）。
pub const INITIAL_RETRY_INTERVAL_S: f64 = 2.0;
/// 用户主动连接后的"快速重试"次数：期间失败的最长等待压到 FAST_RETRY_INTERVAL_S。
///
/// 首次连接常见的失败都是一两秒就过去的（旧的 forward 还没释放、平板刚授权、
/// 服务端刚被杀掉），按 1/2/4/8/16s 的阶梯退避会把 30s 的连接窗口全耗在等待上，
/// 用户看到的就是"一直转圈"。
pub const FAST_RETRY_ATTEMPTS: u32 = 8;
/// 快速重试的等待上限（秒）。
pub const FAST_RETRY_INTERVAL_S: f64 = 2.0;

/// 12.1 `pointer_speed` 复查间隔（秒）。
pub const POINTER_SPEED_POLL_S: f64 = 10.0;

// ---------------------------------------------------------------------------
// UHID / HID（9.3 / 9.4 / 附录 A）
// ---------------------------------------------------------------------------
/// UHID 设备标识：鼠标。
pub const UHID_MOUSE_ID: u16 = 0x0001;
/// UHID 设备标识：键盘。
pub const UHID_KEYBOARD_ID: u16 = 0x0002;

/// USB 厂商号（Linux Foundation）。
pub const HID_VENDOR_ID: u16 = 0x1D6B;
/// 鼠标产品号。
pub const HID_MOUSE_PRODUCT_ID: u16 = 0x0001;
/// 键盘产品号。
pub const HID_KEYBOARD_PRODUCT_ID: u16 = 0x0002;

/// 鼠标设备名（UHID `name` 字段要求定长字节串）。
///
/// 字面量只在 [`HID_MOUSE_DEVICE_NAME`] 里写一次，这里由它派生：两份手写字面量
/// 只要有一份改了，注册名和 `dumpsys` 校验就会各说各话。
pub const HID_MOUSE_NAME: &[u8] = HID_MOUSE_DEVICE_NAME.as_bytes();

/// 设备名的唯一来源：注册 `UHID_CREATE`、在 `dumpsys input` 文本里认设备
/// （`Device <id>: PadLend Mouse`）、服务端清理校验的 grep 模式都取它。
/// 2.6.0 起入口 warp 用它的 hoveringPointers。
pub const HID_MOUSE_DEVICE_NAME: &str = "PadLend Mouse";
/// 键盘设备名（字节串形式，由 [`HID_KEYBOARD_DEVICE_NAME`] 派生）。
pub const HID_KEYBOARD_NAME: &[u8] = HID_KEYBOARD_DEVICE_NAME.as_bytes();
/// 键盘设备名的唯一来源（含义同 [`HID_MOUSE_DEVICE_NAME`]）：
/// 与原生命令的 grep 模式共用同一个字符串，避免校验和注册漂移。
pub const HID_KEYBOARD_DEVICE_NAME: &str = "PadLend Keyboard";

/// 5 键 + 相对 X/Y + 滚轮（附录 A.2）。长度以实际字节为准，不写死 0x34。
pub const HID_MOUSE_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
    0x95, 0x05, 0x75, 0x01, 0x81, 0x02,
    0x95, 0x01, 0x75, 0x03, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7F,
    0x75, 0x08, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01,
    0x81, 0x06,
    0xC0, 0xC0,
];

/// 6KRO 键盘（附录 A.3）。
pub const HID_KEYBOARD_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01,
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
    0x95, 0x01, 0x75, 0x08, 0x81, 0x01,
    0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0x65,
    0x05, 0x07, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00,
    0xC0,
];

/// 描述符 Logical Max = 127，单报文位移上限。
pub const HID_CLAMP: i32 = 127;

/// Windows 原始滚轮一格是 120 单位（WHEEL_DELTA）；HID 滚轮一格是 1。
/// Router 按 120 累计换算成 HID detent，余数留到下一次事件。
pub const WHEEL_UNITS_PER_DETENT: i32 = 120;

/// 鼠标按键位图（9.3 报告字节 0）：左键。
pub const MOUSE_BTN_LEFT: u8 = 0x01;
/// 右键位。
pub const MOUSE_BTN_RIGHT: u8 = 0x02;
/// 中键位。
pub const MOUSE_BTN_MIDDLE: u8 = 0x04;
/// 侧键 1（后退）位。
pub const MOUSE_BTN_SIDE1: u8 = 0x08;
/// 侧键 2（前进）位。
pub const MOUSE_BTN_SIDE2: u8 = 0x10;

/// Raw Input `usButtonFlags` → HID 按键位图（6.2.1）。
///
/// 对应 Python 的 `RAW_BUTTON_FLAGS` 字典（down/up 用同一个位图位，置位/清位
/// 由调用方决定）。
pub fn raw_button_flag(flag: u16) -> Option<u8> {
    match flag {
        // RI_MOUSE_LEFT_BUTTON_DOWN / UP
        0x0001 | 0x0002 => Some(MOUSE_BTN_LEFT),
        // RI_MOUSE_RIGHT_BUTTON_DOWN / UP
        0x0004 | 0x0008 => Some(MOUSE_BTN_RIGHT),
        // RI_MOUSE_MIDDLE_BUTTON_DOWN / UP
        0x0010 | 0x0020 => Some(MOUSE_BTN_MIDDLE),
        // RI_MOUSE_BUTTON_4_DOWN / UP
        0x0040 | 0x0080 => Some(MOUSE_BTN_SIDE1),
        // RI_MOUSE_BUTTON_5_DOWN / UP
        0x0100 | 0x0200 => Some(MOUSE_BTN_SIDE2),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 输入 / 状态机默认阈值（6.5 / 6.9）
// ---------------------------------------------------------------------------
/// 判定期望位移（像素）。
pub const ARM_PX: i32 = 10;
/// 判定窗口（毫秒）。
pub const ARM_WINDOW_MS: i32 = 80;
/// 慢推兜底：没在 80ms 内攒够 `arm_px`，但已经明显向外推了这么多，
/// 仍视为有意接管。轻推/慢推的用户不该被 500px/s 的速度门槛挡住。
pub const ARM_SLOW_PX: i32 = 12;
/// 在平板边缘反向拖回多少像素才交还 PC。0.3.16 起 120（原来 24），1.2.1 短暂用过 80。
///
/// 2.0.1 起回到 120：指针比例（px_per_count）越保守，「模型到顶」的判定就越晚，
/// 这里再给一点余量，边缘点按时的轻微抖动才不至于误判成交还。
pub const EXIT_OVERFLOW_PX: i32 = 120;

/// 边缘捕获带宽度（像素）。
pub const EDGE_BAND_PX: i32 = 1;
/// 进入平板区域前的安全边距（像素）。
pub const ENTRY_MARGIN_PX: i32 = 2;
/// 边缘事件去抖窗口（毫秒）。
pub const DEBOUNCE_MS: i32 = 250;
/// 桌面边界内缩（像素）；H3 规避手势时 8~16。
pub const BOUNDARY_INSET_PX: i32 = 0;
/// 6.3.6 角落裁决：首选方向得分须领先次选的比例。
pub const CORNER_DIRECTION_RATIO: f64 = 0.15;

/// 默认增益。
pub const DEFAULT_GAIN: f64 = 1.0;

/// 入口 warp 还没测到真实比例时的固定兜底增益。
///
/// 2.6.4 起不再作为配置项暴露：比例由入口纠偏/出口真值实测，并按设备 serial
/// 落盘（warp_ratio_state.json）；只有「这台设备还没学到过」的第一次入口才用
/// 这个中位数，精确落点由入口闭环（ENTRY_FIX_*）纠正。
///
/// 这个系数不是设备常数，而是「发送模式」的函数：LIO-AN00 有明确的加速曲线，
/// ≥3 计数/条饱和在 1.5 倍（PITFALLS 37）；CGA-W00 慢发是精确 2.6795 px/计数，
/// 但入口 warp 每帧 4 条挤着发会放大到 1.8~2.6 倍（PITFALLS 41）。
pub const WARP_GAIN_DEFAULT: f64 = 1.5;
/// 入口增益的下限（不加速设备）。
pub const WARP_GAIN_MIN: f64 = 1.0;
/// 入口纠偏用的 burst 放大倍率上限（learn_burst_factor）。
pub const BURST_FACTOR_MAX: f64 = 3.0;
/// 默认上报频率（Hz）。
///
/// 2.0.1 起 125：无线链路下 125 Hz 已经够跟手，报文少一半还更省电；
/// 想更跟手可以在设置页选 250/500/1000。
pub const DEFAULT_REPORT_HZ: i32 = 125;
/// 最小上报频率（Hz）。
pub const MIN_REPORT_HZ: i32 = 125;
/// 最大上报频率（Hz）。
pub const MAX_REPORT_HZ: i32 = 1000;
/// 0.3.16：上报频率只给四个固定档（设置页是下拉框，不再是滑条）。
pub const REPORT_HZ_CHOICES: [i32; 4] = [125, 250, 500, 1000];
/// 空闲心跳的最高频率（2.2.0）：sender 在队列空时最多每 4ms 发一条心跳，
/// 即使 report_hz=1000 也不会把心跳也拉到 1kHz；非 CAPTURED 状态不发心跳。
pub const HEARTBEAT_MIN_INTERVAL_S: f64 = 0.004;
/// 单次 socket 写入最多带几条报文（2.5.7 起固定 1）。
///
/// 一次 write 里塞 N 条，服务端会背靠背把 N 条 UHID 报文写进 `/dev/uhid`；
/// 平板 evdev 的每设备环形缓冲只有 8 个 packet（`EVDEV_BUF_PACKETS`），
/// 每条鼠标报文占 2 个（REL_X/REL_Y + SYN_REPORT），也就是 4 条一灌就满。
/// 实测 CGA-W00：一条一条发（间隔 ≈2ms）时 90 条的入口 burst 完整落地；
/// 一口气灌 8~10 条会丢掉大半 —— 而发送端仍按"已发"记账，入口 warp 于是
/// 只生效一部分，指针停在屏幕底部（用户看到"先出现在中间、再跳到最下面"）。
pub const MAX_BATCH: usize = 1;

/// 两条报文之间的最小间隔（秒）。
///
/// 约等于 InputReader 的 2ms 轮询周期，保证内核环在下一条到达前已被排空。
/// 与 `PACKETS_PER_FRAME=4 / 8ms` 的稳态节奏对齐，不额外拖慢入口：
/// 90 条的入口 burst ≈ 180ms，和改之前一样。
pub const SEND_PACE_S: f64 = 0.002;

/// 平板指针真值（`dumpsys input` 里 PadLend Mouse 的 `hoveringPointers`）最长可用年龄（秒）。
///
/// 2.6.0：入口 warp 的起点不再靠"大计数顶边"（CGA-W00 会把 127 计数/条的长串
/// 截断到 ~6 条，clamp 的前提不成立），改成用这个真值把估计器对齐。
/// 采样由朝向轮询顺带做（空闲 5s 一轮、接管 60s 一轮）；但只要我们发过一条
/// 真正带位移的报文，样本就算作废（见 `SessionCore::send_mouse` 的记账），
/// 所以它描述的是"多久以前量的还能用"，不是刷新周期。
///
/// 2.6.0 实测：3s 太短 —— 空闲轮询 5s 一轮，落在 3s 之外的样本占大半，
/// 入口于是频繁退回旧重同步（日志 `resync=19` 而不是 0）。空闲期本应用
/// 只累计不发送（不 forward），指针只会在我们发过报文后才动，而那种情况
/// 已经由 `last_pointer_move` 判废，所以这里给到 8s（> 5s 轮询 + 抖动）。
pub const POINTER_FACT_MAX_AGE_S: f64 = 8.0;

/// 空闲期把真值搬进估计器的检查间隔（秒）。
///
/// 只读会话里缓存的样本（不加 adb 查询），所以可以很密；它决定"入口之前
/// 模型最多落后真值多久"。0.25s ≈ 两个上报周期。
pub const POINTER_TRUTH_SYNC_S: f64 = 0.25;

/// 校准起始"顶到左上角"的每轴步长（计数）。
///
/// 必须用**小计数**报文：实测 CGA-W00 上 127 计数/条的长串会被 Android 截断到
/// 六条左右，顶边不成立，校准的起点与模型脱节、量出来的 px/count 跟着偏。
/// 7 计数/条的串哪怕 170 条也能完整落地（PITFALLS 37/39）。
pub const CALIBRATION_PIN_STEP: i32 = 7;

/// 入口 warp 之后沿法线方向"越界"的小报文条数（每条 CALIBRATION_PIN_STEP 计数）。
///
/// 作用只是让 PointerController 把指针夹在边上（模型据此认为边坐标精确成立），
/// 4 条 × 7 计数 ≈ 75px 的越界量足够，不必像旧版那样再扫一遍整屏。
pub const ENTRY_PIN_REPORTS: usize = 4;

/// 2.7.0：入口"沿边轴就地锚定"的法线轴门限（逻辑像素）。
///
/// 入口目标点本来由 PC 光标在显示器边上的位置绝对映射得到；平板指针却停在
/// 上一次出口把它顶在边上的位置，两者沿边可以相差整条宽度。UHID 只能发相对
/// 报文，于是入口会看得见地沿边扫过去（3199px ≈ 515 计数 = 74 条、约 0.15s，
/// 还会把 Android 的速度估计加热；见 PITFALLS 51）。
///
/// 有指针真值、且指针确实就停在入口边上（到这个门限以内）时，沿边目标改用
/// 真值，只走法线轴。指针不在边上（触屏动过/急停/丢包）时不锚定，保持旧的
/// 绝对映射 —— 那种情况下本来就欠一次"回到边"的搬运，不能伪装成就地锚定。
pub const ENTRY_ALONG_SNAP_NORMAL_PX: f64 = 64.0;

/// 2.6.0：入口落点闭环纠偏的容差（逻辑像素）。
///
/// 平板的鼠标指针有速度相关的放大：同一批 7 计数报文，慢速时 2.68 px/计数、
/// 高速时可以放到 5 px/计数以上（实测 CGA-W00）。所以入口 warp 的开环落点只能
/// 到"大概"，最终必须靠 dumpsys 的 hoveringPointers 读回来纠一次；误差在
/// 这个量级以内就当落地成功（低于肉眼可见的抖动）。
pub const ENTRY_FIX_TOLERANCE_PX: f64 = 8.0;

/// 2.6.0：入口纠偏最多发几条报文（每条 ≤ HID_CLAMP 计数）。
///
/// 纠偏量和入口 warp 的过冲是同一个量级（实测平板上整整多走一倍，≈1500px
/// ≈ 570 计数），只发 3 条根本纠不完；8 × 127 计数 ≈ 2700px 的量程够用。
pub const ENTRY_FIX_MAX_CHUNKS: u8 = 8;

/// 2.6.0：入口纠偏的时间窗（秒）。超过就放弃，免得用户已经开始用鼠标了
/// 还把它往回拽。
pub const ENTRY_FIX_WINDOW_S: f64 = 3.0;

/// 2.6.0：入口纠偏相邻两条报文的间隔（秒）。
///
/// 实测 127 计数/条、间隔 ≥60ms 时完全线性（2.68 px/计数）；挤在一帧里
/// （2ms 一条）会被指针加速放大到 5 px/计数以上。纠偏要的是准，所以按 60ms
/// 排队发，一条一条来。
pub const ENTRY_FIX_PACE_S: f64 = 0.06;

/// 2.6.0：入口纠偏期间两次采样之间的等待（秒）。
pub const ENTRY_FIX_RESAMPLE_S: f64 = 0.12;

/// 最后一条报文发出去之后要静这么久，才把 hoveringPointers 当真值。
///
/// 平板侧处理报文有延迟：burst 还没走完就去读，读到的是"半路"的坐标，
/// 按它算残差会补出一次多余的抖动（实测抓到过 (1519,1519) 这种半路值）。
pub const ENTRY_FIX_SETTLE_S: f64 = 0.25;

/// 入口刚被接管的这段窗口内，来自 PC 的残余位移算"穿屏那一拨"，
/// 不当作"用户现在要用鼠标"，别因此取消纠偏（实测 4 条 -12 的触发位移
/// 会晚于状态切换几十毫秒才送到，把纠偏当场清掉）。
pub const ENTRY_FIX_ARM_GRACE_S: f64 = 0.30;

/// 2.8.3：穿屏进入后限制指针速度的硬窗口（秒）。
///
/// 现象（PITFALLS 41/49/51）：入口 warp 是一串挤在同一帧里的 7 计数小报文，
/// Android 的 PointerVelocityControl 把它当成一次高速甩动，同一批计数的有效
/// 比例从慢速的 1.0 倍涨到 1.8–2.6 倍，而且这个"加热状态"会延续到进入平板之后
/// 40–100ms。用户穿过去顺手再推一下，指针就被放大成整屏的位移、一直甩到贴边
/// 那一侧的尽头，然后被 PointerController 夹住（表现为"一过去就飞到边上"）。
///
/// 硬窗口取 0.3s：实测放大倍率在最后一条 warp 报文之后 ~100ms 内回落，0.3s
/// 已经把"穿屏这一拨"整段盖住；再长就会明显吃掉用户正常使用时的位移。窗口结束
/// 后不是直接摘掉限速，而是接 ENTRY_SPEED_RELEASE_S 的平滑回落（2.8.3）。只
/// 限制 **用户自己的位移**，入口 warp/pin 报文不经过这条路（它们本来就要一次发完）。
pub const ENTRY_SPEED_WINDOW_S: f64 = 0.3;

/// 2.8.3：硬窗口结束后的平滑回落时长（秒）。
///
/// 2.8.1 是硬截止：到点那一帧限速直接消失，用户正以 2000+ px/s 甩动时，指针
/// 会在相邻两帧之间从 1600 px/s 跳到实际手速，反馈就是"一下子就变快了"。这里
/// 在硬窗口后接一段 smoothstep 回落，把本应被削掉的位移按比例逐帧放行：起点
/// 与硬窗口无缝衔接、终点导数为 0，不会在结束处再顿一下。
///
/// 2.8.4：回落从 0.2s 延长到 0.5s。0.2s 时余量集中在前 0.1s 放完，快速甩动
/// 仍会觉得"很快就追上手速"；0.5s 把余量摊开，每帧只多放一点，观感是速度慢慢
/// 爬回正常。总限速时长因此变为 0.3 + 0.5 = 0.8s。
pub const ENTRY_SPEED_RELEASE_S: f64 = 0.5;

/// 2.8.1：入口后窗口内的指针速度上限（逻辑像素/秒）。
///
/// 按 264dpi 平板换算：Android VelocityControl 的加速区间下限约 0.2 in/s
/// （≈53 px/s）、上限约 8 in/s（≈2100 px/s），超过上限就吃满放大倍率。1600 px/s
/// 落在区间上部，普通朝向目标的移动（~300–900 px/s）完全不受影响，只有明显更快
/// 的甩动（>1600 px/s）才会被压住；压住之后速度估计回落到区间中段，放大倍率也
/// 随之变回接近线性。硬窗口内最多走 1600×0.3 = 480px，加上起手 48px 也不到
/// 530px；之后 0.5s 内按回落曲线逐步放开，速度不会一帧跳回手速。
pub const ENTRY_SPEED_MAX_PX_S: f64 = 1600.0;

/// 2.8.1：入口后窗口内允许的瞬时冲刺量（逻辑像素）。
///
/// 令牌桶初值，≈ 60Hz 下两帧的正常位移。给一点余量是为了不把"刚穿过去、
/// 手还在动"的起始那一下削得太硬；给太多又等于没限速（首帧就能甩出去）。
pub const ENTRY_SPEED_BURST_PX: f64 = 48.0;

/// 2.6.2：交还前补查真值的超时（秒）。
///
/// 出口的 along 用估计器算，而接管期间估计器读不到真值：用户把鼠标推出边的
/// 那一帧刚发过位移报文，session 缓存的真值必然被自己的报文作废。交还这一下
/// 同步补一次 `dumpsys input`，把模型钉到真实指针再算落点。只在出口调用一次
/// （不是常态轮询），dumpsys 实测 65–150ms，超时给 0.25s。
pub const EXIT_TRUTH_SYNC_S: f64 = 0.25;

/// 2.6.6：出口门控 —— 模型判定到边后先停住，等一份真值再决定是否交还。
///
/// 出口的 at_edge/overflow 全读估计器，而估计器用的是配置的 px/计数（用户这台
/// 实测 1.0，平板真实比例约 2.7）。真实指针先撞到远边被 PointerController 夹住、
/// 丢掉的那段计数模型还在累加，回程时模型先回到入口边 —— 用户看到的就是
/// 「还没贴到边就回电脑」。门控在到边时暂停转发，等朝向线程补一份真值：
/// 真值确实在入口边上才交还，否则把模型钉到真值继续接管。超时或设备不提供
/// 真值通道时退回原行为，不比修复前更差。
pub const EXIT_GATE_TIMEOUT_S: f64 = 0.45;

/// 发送队列排空后再静这么久才去读真值（覆盖会话 flusher 的 2ms/条）。
pub const EXIT_GATE_SETTLE_S: f64 = 0.12;

/// 真值离入口边多少像素以内算「确实贴边了」。
pub const EXIT_GATE_EDGE_TOL_PX: f64 = 2.0;

/// 门控期间两次补查请求的最小间隔。
pub const EXIT_GATE_RETRY_S: f64 = 0.08;

/// 2.6.0：请求朝向线程补查真值的最小间隔（秒）。
///
/// 朝向补查本身有 2.5s 节流（贴边预热用），纠偏每轮 ~350ms 就要一个新样本，
/// 所以单独用一个更小的节流值。
pub const POINTER_REFRESH_MIN_GAP_S: f64 = 0.15;
/// 1.7.10：单帧真正发往平板的报文上限（burst 也受这个限制）。
///
/// Linux evdev 的每设备环形缓冲只有 8 个 packet（`EVDEV_BUF_PACKETS`）；写满后
/// 内核丢最旧的 packet，并给读端一个 SYN_DROPPED。入口的 warp+pin 一次会排 20 条
/// 以上，全挤在同一帧里发就会丢包 —— 而估计器照样按发出去的条数记账，于是模型
/// 比真实指针跑得快，回程就会在「模型到顶、真实指针还在中上部」时提前交还。
/// 留一半余量，让内核和 InputReader 有空把队列排空。
pub const PACKETS_PER_FRAME: usize = 4;

/// 2.0.2：普通移动报文每帧的上限（burst 仍按 PACKETS_PER_FRAME 走）。
///
/// 1.7.10 允许一帧把积压的 4 条一口气发完 —— 卡顿后的「追赶」于是变成一小串
/// 连发，Android 的指针加速（ATTR_* / 速度估计）会把它算成更快的手速，指针在
/// 平板上一跳就是十几像素。改成稳态 1 条/帧、有积压时最多 2 条/帧：
/// 队列只在真正堆积时才用两倍速追，落点明显更连续。
pub const MOVEMENT_PER_FRAME: usize = 2;

/// 发送队列背压软阈值（不是硬上限）。
pub const SEND_QUEUE_MAXLEN: usize = 64;

/// 10.3 `timeBeginPeriod(1)`。
pub const TIMER_PERIOD_MS: u32 = 1;

/// 12.1 看门狗超时（秒）。
pub const HOOK_WATCHDOG_S: f64 = 30.0;

// ---------------------------------------------------------------------------
// Windows DPI（6.3.1）
// ---------------------------------------------------------------------------
/// `SetThreadDpiAwarenessContext` 的 PER_MONITOR_AWARE_V2 句柄值。
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: i32 = -4;

// ---------------------------------------------------------------------------
// 事件词表（7.4，测试据此断言，勿改）
// ---------------------------------------------------------------------------
/// 平板连接。
pub const EVENT_TABLET_CONNECT: &str = "tablet.connect";
/// 平板重连。
pub const EVENT_TABLET_RECONNECT: &str = "tablet.reconnect";
/// 清理幽灵设备。
pub const EVENT_TABLET_CLEANUP_GHOST: &str = "tablet.cleanup.ghost";

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEED: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = TEMP_SEED.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "padlend-const-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("建临时目录");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn scrcpy_server_args_matches_python() {
        let expected_without_audio = [
            "CLASSPATH=/data/local/tmp/scrcpy-server-manual.jar",
            "app_process",
            "/",
            "com.genymobile.scrcpy.Server",
            "5.0.1",
            "tunnel_forward=true",
            "video=false",
            "audio=false",
            "control=true",
            "cleanup=true",
            "raw_stream=true",
            "send_dummy_byte=true",
            "max_size=4096",
        ];
        assert_eq!(scrcpy_server_args(DEFAULT_SERVER_PORT, false), expected_without_audio);
        let with_audio = scrcpy_server_args(DEFAULT_SERVER_PORT, true);
        assert_eq!(with_audio[7], "audio=true");
        // scrcpy 5.0.1 的默认音频 codec 是 opus，必须显式要 raw PCM。
        assert_eq!(
            with_audio.last().map(String::as_str),
            Some("audio_codec=raw")
        );
        assert_eq!(with_audio.len(), expected_without_audio.len() + 1);
        // Python 版从不使用 port 参数（端口由 adb forward 决定），这里也保持一致。
        assert_eq!(
            scrcpy_server_args(1244, false),
            scrcpy_server_args(DEFAULT_SERVER_PORT, false)
        );
    }

    #[test]
    fn raw_button_mapping_matches_python() {
        let cases = [
            (0x0001, MOUSE_BTN_LEFT),
            (0x0002, MOUSE_BTN_LEFT),
            (0x0004, MOUSE_BTN_RIGHT),
            (0x0008, MOUSE_BTN_RIGHT),
            (0x0010, MOUSE_BTN_MIDDLE),
            (0x0020, MOUSE_BTN_MIDDLE),
            (0x0040, MOUSE_BTN_SIDE1),
            (0x0080, MOUSE_BTN_SIDE1),
            (0x0100, MOUSE_BTN_SIDE2),
            (0x0200, MOUSE_BTN_SIDE2),
        ];
        for (flag, expected) in cases {
            assert_eq!(raw_button_flag(flag), Some(expected), "flag={flag:#06x}");
        }
        // 滚轮没有对应的按键位
        assert_eq!(raw_button_flag(0x0400), None);
        assert_eq!(raw_button_flag(0x0800), None);
        assert_eq!(raw_button_flag(0x0000), None);
    }

    #[test]
    fn hid_report_geometry_matches_python() {
        // 报告尺寸/槽数常量在 tablet::uhid（本模块的重复副本已删，值由 uhid 测试钉死）。
        assert_eq!(HID_CLAMP, 127);
        assert_eq!(WHEEL_UNITS_PER_DETENT, 120);
        assert_eq!(HID_VENDOR_ID, 0x1D6B);
        assert_eq!(UHID_MOUSE_ID, 0x0001);
        assert_eq!(UHID_KEYBOARD_ID, 0x0002);

        assert!(HID_MOUSE_DESCRIPTOR.starts_with(&[0x05, 0x01, 0x09, 0x02, 0xA1, 0x01]));
        assert_eq!(HID_MOUSE_DESCRIPTOR.last().copied(), Some(0xC0));
        assert_eq!(HID_KEYBOARD_DESCRIPTOR.starts_with(&[0x05, 0x01, 0x09, 0x06, 0xA1, 0x01]), true);
        assert_eq!(HID_KEYBOARD_DESCRIPTOR.last().copied(), Some(0xC0));
        assert_eq!(HID_MOUSE_NAME, b"PadLend Mouse");
        assert_eq!(HID_KEYBOARD_NAME, b"PadLend Keyboard");
    }

    #[test]
    fn hid_device_names_have_a_single_source() {
        // 2.8.0：设备名只在 *_DEVICE_NAME 里写一次，UHID_CREATE 的字节串由它派生；
        // 注册 UHID、dumpsys 认设备、服务端校验三处共用同一个字符串。
        assert_eq!(HID_MOUSE_NAME, HID_MOUSE_DEVICE_NAME.as_bytes());
        assert_eq!(HID_KEYBOARD_NAME, HID_KEYBOARD_DEVICE_NAME.as_bytes());
    }

    #[test]
    fn mouse_button_bits_are_distinct() {
        let bits = [
            MOUSE_BTN_LEFT,
            MOUSE_BTN_RIGHT,
            MOUSE_BTN_MIDDLE,
            MOUSE_BTN_SIDE1,
            MOUSE_BTN_SIDE2,
        ];
        let mut mask = 0u8;
        for bit in bits {
            assert_eq!(bit.count_ones(), 1, "位图必须是单比特：{bit:#04x}");
            assert_eq!(mask & bit, 0, "位图重复：{bit:#04x}");
            mask |= bit;
        }
        assert_eq!(mask, 0b1_1111);
    }

    #[test]
    fn port_range_matches_python() {
        assert_eq!(DEFAULT_SERVER_PORT, 1234);
        assert!(SERVER_PORT_RANGE.contains(&DEFAULT_SERVER_PORT));
        assert_eq!(SERVER_PORT_RANGE.start, 1234);
        assert_eq!(SERVER_PORT_RANGE.end, 1245);
        assert_eq!(SERVER_PORT_RANGE.count(), 11);
        assert_eq!(REPORT_HZ_CHOICES, [125, 250, 500, 1000]);
        assert_eq!(MIN_REPORT_HZ, 125);
        assert_eq!(MAX_REPORT_HZ, 1000);
        assert_eq!(DEFAULT_REPORT_HZ, 125);
        assert_eq!(WIRELESS_DEFAULT_PORT, 5555);
        assert_eq!(HANDSHAKE_DUMMY, b"\x00");
    }

    #[test]
    fn app_dirs_are_children_of_app_dir() {
        let root = app_dir();
        assert_eq!(project_root(), root);
        assert_eq!(bundle_dir(), root);
        assert_eq!(vendor_dir(), root.join("vendor"));
        let jar = scrcpy_server_jar();
        assert_eq!(jar.parent().map(Path::to_path_buf), Some(vendor_dir()));
        assert_eq!(
            jar.file_name().map(|name| name.to_string_lossy().into_owned()),
            Some(SCRCPY_SERVER_JAR_NAME.to_string())
        );
        assert_eq!(SCRCPY_SERVER_JAR_NAME, "scrcpy-server-v5.0.1.jar");
    }

    #[test]
    fn config_paths_live_under_config_dir() {
        let base = config_dir().expect("默认配置目录应可写");
        assert_eq!(config_path().expect("config.yaml"), base.join("config.yaml"));
        assert_eq!(log_dir().expect("logs"), base.join("logs"));
    }

    #[test]
    fn padlend_home_override_is_honoured() {
        let temp = TempDir::new("home");
        // 带一截不存在的子目录：config_dir 必须自己 create_dir_all 出来。
        let target = temp.path.join("nested").join("padlend-home");
        let resolved = config_dir_with(&|name| match name {
            "PADLEND_HOME" => Some(target.clone().into_os_string()),
            _ => None,
        })
        .expect("PADLEND_HOME 应被采纳");
        assert_eq!(resolved, target);
        assert!(resolved.is_dir());
        assert_eq!(resolved.join("config.yaml"), target.join("config.yaml"));
    }

    #[test]
    fn blank_home_override_fails_like_python() {
        // Python: os.environ.get 返回 "   " 是真值，Path("   ").mkdir() 抛 OSError，
        // 不会继续走后面的回退链；Rust 必须同样直接报错而不是悄悄忽略。
        let resolved = config_dir_with(&|name| match name {
            "PADLEND_HOME" => Some(std::ffi::OsString::from("   ")),
            _ => None,
        });
        assert!(
            matches!(resolved, Err(ConstantsError::CreateConfigDir { .. })),
            "空白 PADLEND_HOME 应与 Python 一样报错：{resolved:?}"
        );
    }

    #[test]
    fn appdata_fallback_chain_matches_python() {
        let temp = TempDir::new("chain");
        // APPDATA 可写 → 用它
        let appdata = temp.path.join("roaming");
        fs::create_dir_all(&appdata).expect("建 APPDATA");
        let local = temp.path.join("local");
        fs::create_dir_all(&local).expect("建 LOCALAPPDATA");
        let not_a_dir = temp.path.join("a-file");
        fs::write(&not_a_dir, b"x").expect("写文件");

        let resolved = config_dir_with(&|name| match name {
            "APPDATA" => Some(appdata.clone().into_os_string()),
            "LOCALAPPDATA" => Some(local.clone().into_os_string()),
            _ => None,
        })
        .expect("APPDATA 可用");
        assert_eq!(resolved, appdata.join(APP_NAME));
        assert!(resolved.is_dir());

        // APPDATA 指向文件 → 不可写，回退 %LOCALAPPDATA%\PadLend
        let resolved = config_dir_with(&|name| match name {
            "APPDATA" => Some(not_a_dir.clone().into_os_string()),
            "LOCALAPPDATA" => Some(local.clone().into_os_string()),
            _ => None,
        })
        .expect("回退到 LOCALAPPDATA");
        assert_eq!(resolved, local.join(APP_NAME));

        // 两者都不可写 → 程序目录下的隐藏目录 .padlend
        let fallback_app_dir = temp.path.join("app");
        let resolved = config_dir_with_app_dir(&|name| match name {
            "APPDATA" => Some(not_a_dir.clone().into_os_string()),
            "LOCALAPPDATA" => Some(not_a_dir.clone().into_os_string()),
            _ => None,
        }, &fallback_app_dir)
        .expect("回退到项目目录");
        assert_eq!(resolved, fallback_app_dir.join(".padlend"));
        assert!(resolved.is_dir());
    }
}
