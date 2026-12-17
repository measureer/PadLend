//! 对应 `core/diagnostics.py`：诊断采集、脱敏、报告文本与导出。
//!
//! 与 Python 的已知差异（见报告）：
//! * `diagnostics.export` 导出的是**不压缩（stored）的 zip**（Python 用 DEFLATE）：
//!   不引第三方依赖也能被资源管理器正常打开。包内只有 `README.txt` 与
//!   `diagnostics.txt`，不含 Python 版的 `logs/` 与 `meta.json`（README 里已写明）。
//! * 报告里 `Python：x.y` 一行换成 `运行时：Rust x.y`。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::constants as C;
use crate::tablet::adb::DeviceEntry;

use super::clockfmt;

/// 一次 adb 调用的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub label: String,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandResult {
    /// 命令是否成功（退出码 0）。
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// 诊断采集步骤（与 Python `DIAGNOSTIC_STEPS` 的顺序一致）。
pub const STEPS: [(&str, &[&str]); 5] = [
    ("adb devices -l", &["devices", "-l"]),
    ("dumpsys input", &["shell", "dumpsys", "input"]),
    ("pointer_speed", &["shell", "settings", "get", "system", "pointer_speed"]),
    ("uhid 组", &["shell", "id"]),
    (
        "uhid 可写",
        &["shell", "exec 3<>/dev/uhid && echo OPEN_OK"],
    ),
];

const DUMPSYS_LIMIT: usize = 20_000;

/// 诊断报告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticsReport {
    pub devices: Vec<DeviceEntry>,
    pub devices_raw: String,
    pub dumpsys_input: String,
    pub pointer_speed: String,
    pub uhid_group: bool,
    pub uhid_open: bool,
    pub server_jar_present: bool,
    pub errors: Vec<String>,
    pub collected_at: String,
}

/// 从 `dumpsys input` 里取 XScale。
pub fn parse_xscale(text: &str) -> Option<f64> {
    let mut rest = text;
    while let Some(index) = rest.find("XScale") {
        let tail = &rest[index + "XScale".len()..];
        let tail = tail.trim_start();
        if let Some(tail) = tail.strip_prefix(':') {
            let value: String = tail
                .trim_start()
                .chars()
                .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
                .collect();
            if let Ok(parsed) = value.parse::<f64>() {
                return Some(parsed);
            }
        }
        rest = &rest[index + "XScale".len()..];
        if rest.is_empty() {
            break;
        }
    }
    None
}

/// `pointer_speed` 的规范化：空 / null / undefined 都视为未设置。
pub fn parse_pointer_speed(text: &str) -> String {
    let value = text.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("null") || value.eq_ignore_ascii_case("undefined") {
        return String::new();
    }
    value.to_string()
}

/// `id` 输出里是否包含 uhid 组。
pub fn parse_uhid_group(text: &str) -> bool {
    text.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|word| word == "uhid")
}

/// UHID 写入探测是否成功。
pub fn parse_uhid_open(text: &str) -> bool {
    text.contains("OPEN_OK")
}

/// 由一次采集的原始结果构造报告。
pub fn build_report(results: &[CommandResult]) -> DiagnosticsReport {
    let mut report = DiagnosticsReport {
        collected_at: clockfmt::iso_seconds(),
        ..DiagnosticsReport::default()
    };
    report.server_jar_present = C::scrcpy_server_jar().exists();
    for result in results {
        match result.label.as_str() {
            "adb devices -l" => {
                report.devices_raw = result.stdout.clone();
                // 与设备页 / 首次向导共用一份解析（product/model/transport_id 一起留下）。
                report.devices = crate::logic::adb_devices::parse(&result.stdout);
            }
            "dumpsys input" => {
                report.dumpsys_input = result.stdout.clone();
            }
            "pointer_speed" => {
                report.pointer_speed = parse_pointer_speed(&result.stdout);
            }
            "uhid 组" => {
                report.uhid_group = parse_uhid_group(&result.stdout);
            }
            "uhid 可写" => {
                report.uhid_open = parse_uhid_open(&result.stdout);
            }
            _ => {}
        }
        if !result.ok() {
            report.errors.push(format!(
                "{} 失败（exit {}）：{}",
                result.label,
                result.code,
                result.stderr.trim()
            ));
        } else if result.label == "pointer_speed"
            && report.pointer_speed.is_empty()
            && !result.stderr.trim().is_empty()
        {
            report.errors.push(format!(
                "pointer_speed 失败：{}",
                result.stderr.trim()
            ));
        }
    }
    report
}

impl DiagnosticsReport {
    /// 主设备（第一台）。
    pub fn primary_device(&self) -> Option<&DeviceEntry> {
        self.devices.first()
    }

    /// XScale（未采集到为 None）。
    pub fn xscale(&self) -> Option<f64> {
        parse_xscale(&self.dumpsys_input)
    }

    /// 概要六行（GUI 与报告共用）。
    pub fn summary(&self) -> Vec<String> {
        let device = match self.primary_device() {
            Some(entry) => format!("{}（{}）", entry.serial, entry.state),
            None => "未检测到设备".to_string(),
        };
        vec![
            format!("设备：{device}"),
            format!(
                "XScale：{}",
                match self.xscale() {
                    Some(value) => format!("{value}"),
                    None => "未读取到".to_string(),
                }
            ),
            format!(
                "pointer_speed：{}",
                if self.pointer_speed.is_empty() {
                    "未设置".to_string()
                } else {
                    self.pointer_speed.clone()
                }
            ),
            format!("UHID 组：{}", if self.uhid_group { "有" } else { "无" }),
            format!("UHID 可打开：{}", if self.uhid_open { "是" } else { "否" }),
            format!(
                "server jar：{}",
                if self.server_jar_present { "已就绪" } else { "缺失" }
            ),
        ]
    }

    /// 概要行（已脱敏）：RPC 返回值与 GUI 共用，不能只给正文脱敏而把概要原样漏出去（A4）。
    pub fn redacted_summary(&self) -> Vec<String> {
        let serials = self.device_serials();
        self.summary()
            .iter()
            .map(|line| redact(line, &serials))
            .collect()
    }

    /// 错误行（已脱敏）：adb stderr 里可能带序列号、IP 或用户目录。
    pub fn redacted_errors(&self) -> Vec<String> {
        let serials = self.device_serials();
        self.errors
            .iter()
            .map(|line| redact(line, &serials))
            .collect()
    }

    /// 报告正文（行序与 Python `to_text` 一致）。
    pub fn to_text(&self) -> String {
        let serials = self.device_serials();
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!("{} {} 诊断报告", C::APP_NAME, C::VERSION));
        lines.push("（设备序列号、IP/MAC、用户名与用户目录路径已自动打码）".to_string());
        lines.push(format!("生成时间：{}", self.collected_at));
        lines.push(format!("运行时：Rust {}", C::VERSION));
        lines.push("平台：win32".to_string());
        lines.push("配置：config.yaml（位于应用配置目录）".to_string());
        lines.push(String::new());
        lines.push("== 概要 ==".to_string());
        // 概要第一行带 entry.serial（"设备：<serial>（state）"）；与 RPC 返回值共用
        // 同一份脱敏结果，避免两条路径的规则漂移（P1-12、A4）。
        for line in self.redacted_summary() {
            lines.push(line);
        }
        if !self.errors.is_empty() {
            lines.push(String::new());
            lines.push("== 错误 ==".to_string());
            lines.push(self.redacted_errors().join("\n"));
        }
        lines.push(String::new());
        lines.push("== adb devices -l ==".to_string());
        let devices = redact(&self.devices_raw, &serials).trim().to_string();
        lines.push(if devices.is_empty() {
            "（空）".to_string()
        } else {
            devices
        });
        lines.push(String::new());
        lines.push("== UHID 原始输出 ==".to_string());
        lines.push(format!(
            "组：{}",
            if self.uhid_group { "uhid" } else { "（未包含 uhid）" }
        ));
        lines.push(format!(
            "打开：{}",
            if self.uhid_open { "OPEN_OK" } else { "（未成功）" }
        ));
        lines.push(String::new());
        lines.push("== dumpsys input（节选，已脱敏） ==".to_string());
        let dumpsys = redact(&self.dumpsys_input, &serials);
        let dumpsys = if dumpsys.chars().count() > DUMPSYS_LIMIT {
            let mut truncated: String = dumpsys.chars().take(DUMPSYS_LIMIT).collect();
            truncated.push_str("\n…（已截断）");
            truncated
        } else {
            dumpsys
        };
        lines.push(if dumpsys.trim().is_empty() {
            "（空）".to_string()
        } else {
            dumpsys
        });
        lines.join("\n")
    }

    /// 采集到的设备序列号（脱敏用）。
    ///
    /// 不再丢弃短序列号（A5）：短串走 [redact_serials] 的 token 边界匹配，
    /// 既不会漏掉 `ABC` 这种真序列号，也不会把 `OFFLINE` 拆坏。
    fn device_serials(&self) -> Vec<String> {
        let mut serials: Vec<String> = self
            .devices
            .iter()
            .map(|entry| entry.serial.trim().to_string())
            .filter(|serial| !serial.is_empty())
            .collect();
        serials.sort_by(|left, right| right.len().cmp(&left.len()));
        serials.dedup();
        serials
    }

    /// 导出为 zip（与 Python 的 `export_report` 同扩展名、同目录约定），返回文件路径。
    pub fn export(&self, directory: Option<&Path>) -> Result<PathBuf, String> {
        let target_dir = match directory {
            Some(path) => path.to_path_buf(),
            None => default_export_dir(),
        };
        fs::create_dir_all(&target_dir).map_err(|err| format!("创建导出目录失败：{err}"))?;
        let stamp = clockfmt::Stamp::now().compact();
        let base = format!("padlend-diagnostics-{stamp}");

        // 文案必须和实际写进去的文件一致：这里只放 README.txt 与 diagnostics.txt，
        // 不包含系统日志 / 崩溃日志 / 配置（Python 版才带 logs/ 与 meta.json）。
        let readme = "PadLend 诊断包\n\
包内文件：README.txt（本说明）、diagnostics.txt（脱敏后的诊断报告正文）。\n\
未包含内容：系统日志、崩溃日志、config.yaml。需要时请另行提供。\n\
已自动隐藏：设备序列号、IP（IPv4/IPv6）/MAC 地址、Windows 用户名与用户目录路径。\n\
如仍看到隐私内容，请先自行删除再分享。\n";
        let report = self.to_text();
        let archive = zip_store(&[
            ("README.txt", readme.as_bytes()),
            ("diagnostics.txt", report.as_bytes()),
        ]);
        // 同一秒内重复导出不能静默覆盖上一个文件：create_new 抢到哪个名字就用哪个。
        let mut suffix = 1u32;
        loop {
            let name = if suffix == 1 {
                format!("{base}.zip")
            } else {
                format!("{base}-{suffix}.zip")
            };
            let candidate = target_dir.join(name);
            match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
                Ok(mut file) => {
                    file.write_all(&archive)
                        .map_err(|err| format!("写诊断包失败：{err}"))?;
                    return Ok(candidate);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    suffix += 1;
                }
                Err(err) => return Err(format!("写诊断包失败：{err}")),
            }
        }
    }
}

/// 生成一个**不压缩**（stored）的 zip 归档。
///
/// 不引第三方依赖：诊断包只需要"能被解压打开"，stored 方式完全合法；
/// Python 版用 DEFLATE 只是体积更小。
fn zip_store(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();

    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes()); // local header
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x21u16.to_le_bytes()); // mod date (1980-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes()); // central header
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method
        central.extend_from_slice(&0u16.to_le_bytes()); // time
        central.extend_from_slice(&0x21u16.to_le_bytes()); // date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }

    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    let central_size = central.len() as u32;

    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes()); // EOCD
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// CRC-32（IEEE，反射多项式 0xEDB88320）。
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// 仅静态摘要（不跑 adb）：只填 server jar 与一条错误。
pub fn static_summary() -> String {
    let mut report = DiagnosticsReport {
        collected_at: clockfmt::iso_seconds(),
        ..DiagnosticsReport::default()
    };
    report.server_jar_present = C::scrcpy_server_jar().exists();
    report
        .errors
        .push("未运行 adb 采集（仅静态摘要）".to_string());
    report.to_text()
}

/// 默认导出目录：优先 `%USERPROFILE%\Downloads`，其次 `Desktop`，最后临时目录。
///
/// 不直接放桌面：诊断包每次一坨，桌面是用户自己的地盘。
pub fn default_export_dir() -> PathBuf {
    if let Ok(home) = std::env::var("USERPROFILE") {
        let home = PathBuf::from(home);
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
        let desktop = home.join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
    }
    std::env::temp_dir()
}

/// 脱敏：序列号 / MAC / IPv4 / IPv6 / 用户名目录。
pub fn redact(text: &str, serials: &[String]) -> String {
    let mut out = redact_serials(text, serials);
    out = redact_mac(&out);
    out = redact_ipv4(&out);
    out = redact_ipv6(&out);
    redact_user_path(&out)
}

/// 序列号：4 个字符以上整串替换；更短的只在独立 token 处替换。
///
/// 短串不能直接 `replace`：`ABC` 会在 `OFFLINE`、`usb:1-1` 里命中，整份报告
/// 会被改得不可读；而 2.8.0 之前干脆跳过短序列号，等于不脱敏（A5）。
fn redact_serials(text: &str, serials: &[String]) -> String {
    let mut out = text.to_string();
    for serial in serials {
        let serial = serial.trim();
        if serial.is_empty() {
            continue;
        }
        if serial.chars().count() >= 4 {
            out = out.replace(serial, "<serial>");
        } else {
            out = replace_token(&out, serial, "<serial>");
        }
    }
    out
}

/// 只在 needle 两侧都是 token 边界时替换（短序列号专用）。
fn replace_token(text: &str, needle: &str, replacement: &str) -> String {
    fn boundary(ch: Option<char>) -> bool {
        ch.map(|value| {
            !(value.is_alphanumeric() || matches!(value, ':' | '-' | '_' | '.' | '/' | '\\'))
        })
        .unwrap_or(true)
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(needle) {
        let before = rest[..index].chars().next_back();
        let after = rest[index + needle.len()..].chars().next();
        out.push_str(&rest[..index]);
        if boundary(before) && boundary(after) {
            out.push_str(replacement);
        } else {
            out.push_str(needle);
        }
        rest = &rest[index + needle.len()..];
    }
    out.push_str(rest);
    out
}

/// MAC：`AA:BB:CC:DD:EE:FF` 与 `AA-BB-CC-DD-EE-FF` 都要认（A5：以前只认冒号）。
fn redact_mac(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if index + 17 <= bytes.len() {
            let window = &bytes[index..index + 17];
            let separator = window[2];
            let looks_like_mac = (separator == b':' || separator == b'-')
                && window.iter().enumerate().all(|(offset, byte)| {
                    if offset % 3 == 2 {
                        *byte == separator
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                });
            if looks_like_mac {
                out.push_str("<MAC>");
                index += 17;
                continue;
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn redact_ipv4(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        // 尝试匹配 a.b.c.d，每段 1..3 位数字。
        let mut cursor = index;
        let mut groups = 0;
        loop {
            let start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && cursor - start < 3 {
                cursor += 1;
            }
            if cursor == start {
                break;
            }
            groups += 1;
            if groups == 4 {
                break;
            }
            if cursor < bytes.len() && bytes[cursor] == b'.' {
                cursor += 1;
            } else {
                groups = 0;
                break;
            }
        }
        if groups == 4 {
            // 数字段必须落在边界上（前面不是数字/点，后面不是数字）。
            // 句末的 `.`（如 "ip 192.168.1.5."）只是标点，不属于地址；但如果点后还跟着
            // 数字，那仍是更长的点分串，不能把其中一段当成 IPv4 打码。
            let before_ok = index == 0 || {
                let prev = bytes[index - 1];
                !prev.is_ascii_digit()
                    && (prev != b'.' || index < 2 || !bytes[index - 2].is_ascii_digit())
            };
            let after_ok = cursor >= bytes.len() || {
                let next = bytes[cursor];
                !next.is_ascii_digit()
                    && (next != b'.'
                        || cursor + 1 >= bytes.len()
                        || !bytes[cursor + 1].is_ascii_digit())
            };
            if before_ok && after_ok {
                out.push_str("<IP>");
                index = cursor;
                continue;
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// IPv6（含 `::` 压缩写法与 IPv4 映射地址）。
///
/// 只认「含 `::`」或「正好 8 组」的形态：`00:52:32` 这类时间戳、`host:5555`
/// 这类端口号组数不足，不会被误伤成 `<IP>`（A5）。
fn redact_ipv6(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let starts_here = byte.is_ascii_hexdigit() || byte == b':';
        let left_boundary = index == 0
            || !(bytes[index - 1].is_ascii_alphanumeric()
                || matches!(bytes[index - 1], b':' | b'.'));
        // 单个冒号开头不可能是地址（`:1234` 是端口写法）；`::` 开头才是压缩写法。
        let lone_colon = byte == b':' && bytes.get(index + 1) != Some(&b':');
        if starts_here && left_boundary && !lone_colon {
            if let Some(len) = ipv6_len(&bytes[index..]) {
                let end = index + len;
                let right_ok = end >= bytes.len()
                    || !(bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b':' | b'.'));
                if right_ok {
                    out.push_str("<IP>");
                    index = end;
                    continue;
                }
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// 从 `bytes` 开头起匹配一个 IPv6 字面量，返回占用字节数。
fn ipv6_len(bytes: &[u8]) -> Option<usize> {
    let mut end = 0;
    while end < bytes.len()
        && (bytes[end].is_ascii_hexdigit() || bytes[end] == b':' || bytes[end] == b'.')
    {
        end += 1;
    }
    // 句末的 `.` / 端口前后的 `:` 不属于地址本身；`::` 结尾是合法写法。
    while end > 0 && (bytes[end - 1] == b'.' || bytes[end - 1] == b':') {
        if end >= 2 && bytes[end - 1] == b':' && bytes[end - 2] == b':' {
            break;
        }
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let run = std::str::from_utf8(&bytes[..end]).ok()?;
    ipv6_literal(run).then_some(end)
}

fn ipv6_literal(run: &str) -> bool {
    if run.matches(':').count() < 2 {
        return false;
    }
    match run.split_once("::") {
        Some((left, right)) => {
            if right.contains("::") {
                return false;
            }
            let Some(left_groups) = count_ipv6_groups(left, false) else {
                return false;
            };
            let Some(right_groups) = count_ipv6_groups(right, true) else {
                return false;
            };
            let total = left_groups + right_groups;
            // `::` 至少压缩掉一组 0，所以显式组数必须小于 8。
            total > 0 && total < 8
        }
        // 没有压缩写法时必须正好 8 组（IPv4 结尾算两组）。
        None => count_ipv6_groups(run, true) == Some(8),
    }
}

/// 数冒号分隔的 IPv6 组；`allow_v4_tail` 允许最后一段是 `192.168.1.1`（映射地址）。
fn count_ipv6_groups(text: &str, allow_v4_tail: bool) -> Option<usize> {
    if text.is_empty() {
        return Some(0);
    }
    let mut parts: Vec<&str> = text.split(':').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let mut count = 0;
    if allow_v4_tail {
        if let Some(last) = parts.last() {
            if last.contains('.') {
                if !ipv4_tail(last) {
                    return None;
                }
                parts.pop();
                count += 2;
            }
        }
    }
    for part in parts {
        if part.is_empty() || part.len() > 4 || !part.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        count += 1;
    }
    Some(count)
}

/// 点分十进制的四段（每段 0..=255）。
fn ipv4_tail(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 3
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u16>().map(|value| value <= 255).unwrap_or(false)
        })
}

/// 用户目录：`C:\Users\alice`、`C:/users/alice`、`\\Users\bob` 都打码
/// （A5：以前只认小写 `\Users\` 的反斜杠写法）。
fn redact_user_path(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let separator = bytes[index];
        if (separator == b'\\' || separator == b'/')
            && index + 7 <= bytes.len()
            && bytes[index + 1..index + 6].eq_ignore_ascii_case(b"Users")
            && (bytes[index + 6] == b'\\' || bytes[index + 6] == b'/')
        {
            out.push(separator as char);
            out.push_str("Users");
            out.push(bytes[index + 6] as char);
            out.push_str("<user>");
            // 用户名到下一个分隔符 / 空白为止，后续路径原样保留。
            let mut cursor = index + 7;
            while cursor < bytes.len() {
                let ch = text[cursor..].chars().next().unwrap_or(' ');
                if ch == '\\' || ch == '/' || ch.is_whitespace() {
                    break;
                }
                cursor += ch.len_utf8();
            }
            index = cursor;
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn results() -> Vec<CommandResult> {
        vec![
            CommandResult {
                label: "adb devices -l".to_string(),
                code: 0,
                stdout: "List of devices attached\nSIMULATEDPAD\tdevice usb:1-1\n".to_string(),
                stderr: String::new(),
            },
            CommandResult {
                label: "dumpsys input".to_string(),
                code: 0,
                stdout: "Cursor Input Mapper:\n  XScale: 1.000\n".to_string(),
                stderr: String::new(),
            },
            CommandResult {
                label: "pointer_speed".to_string(),
                code: 0,
                stdout: "-3\n".to_string(),
                stderr: String::new(),
            },
            CommandResult {
                label: "uhid 组".to_string(),
                code: 0,
                stdout: "uid=2000(shell) gid=2000(shell) groups=1003,uhid,1000\n".to_string(),
                stderr: String::new(),
            },
            CommandResult {
                label: "uhid 可写".to_string(),
                code: 0,
                stdout: "OPEN_OK\n".to_string(),
                stderr: String::new(),
            },
        ]
    }

    #[test]
    fn parse_xscale_reads_numeric_value() {
        assert_eq!(parse_xscale("Cursor Input Mapper:\n  XScale: 2.5\n"), Some(2.5));
        assert_eq!(parse_xscale("no scale here"), None);
    }

    #[test]
    fn parse_pointer_speed_normalizes_empty_values() {
        assert_eq!(parse_pointer_speed("null\n"), "");
        assert_eq!(parse_pointer_speed("  "), "");
        assert_eq!(parse_pointer_speed("-3\n"), "-3");
    }

    #[test]
    fn parse_uhid_flags_work() {
        assert!(parse_uhid_group("groups=1003,uhid,1000"));
        assert!(!parse_uhid_group("groups=1003,other"));
        assert!(parse_uhid_open("OPEN_OK\n"));
        assert!(!parse_uhid_open("permission denied"));
    }

    #[test]
    fn build_report_fills_fields_and_summary() {
        let report = build_report(&results());
        assert_eq!(report.devices.len(), 1);
        assert_eq!(report.pointer_speed, "-3");
        assert!(report.uhid_group);
        assert!(report.uhid_open);
        assert_eq!(report.xscale(), Some(1.0));
        let summary = report.summary();
        assert_eq!(summary.len(), 6);
        assert!(summary[0].starts_with("设备：SIMULATEDPAD"));
        assert!(summary[3].ends_with("有"));
    }

    #[test]
    fn failed_step_lands_in_errors() {
        let mut items = results();
        items.push(CommandResult {
            label: "extra".to_string(),
            code: 1,
            stdout: String::new(),
            stderr: "boom\n".to_string(),
        });
        let report = build_report(&items);
        assert!(report.errors.iter().any(|line| line.contains("extra 失败")));
    }

    #[test]
    fn to_text_has_fixed_sections_and_redacts_serial() {
        let report = build_report(&results());
        let text = report.to_text();
        assert!(text.contains("== 概要 =="));
        assert!(text.contains("== adb devices -l =="));
        assert!(text.contains("== UHID 原始输出 =="));
        assert!(text.contains("<serial>"), "序列号应被打码：{text}");
        assert!(
            text.contains("<serial>\tdevice"),
            "adb devices 段应打码：{text}"
        );
        // P1-12：概要行（"设备：<serial>（state）"）以前没走脱敏。
        assert!(
            text.contains("设备：<serial>（device）"),
            "概要行也应打码：{text}"
        );
        assert!(
            !text.contains("SIMULATEDPAD"),
            "报告正文不得出现原始序列号：{text}"
        );
    }

    #[test]
    fn redact_masks_mac_and_ip() {
        let text = redact(
            "mac 88:a4:79:1a:2b:3c ip 192.168.1.5 path C:\\Users\\alice\\x",
            &[],
        );
        assert!(text.contains("<MAC>"), "{text}");
        assert!(text.contains("<IP>"), "{text}");
        assert!(text.contains("<user>"), "{text}");
        assert!(!text.contains("alice"));
    }

    #[test]
    fn export_writes_a_zip_archive() {
        let dir = std::env::temp_dir().join(format!("padlend-diag-{}", std::process::id()));
        let report = build_report(&results());
        let path = report.export(Some(&dir)).expect("应能导出");
        assert!(path.exists());
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("zip"));
        let bytes = fs::read(&path).expect("可读");
        assert_eq!(&bytes[0..4], b"PK\x03\x04", "本地文件头签名");
        assert_eq!(&bytes[bytes.len() - 22..bytes.len() - 18], b"PK\x05\x06", "EOCD 在末尾");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("diagnostics.txt"));
        assert!(text.contains("README.txt"));
        // README 文案必须与实际写入的文件一致（以前含糊其辞，用户以为有日志）。
        assert!(text.contains("包内文件"), "README 必须列出实际文件：{text}");
        assert!(text.contains("未包含内容"), "README 必须说明缺什么：{text}");
        // 打包内容里同样不能有原始序列号。
        assert!(!text.contains("SIMULATEDPAD"), "zip 内不得出现原始序列号");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_masks_hyphen_mac_and_ipv6() {
        let text = redact(
            "mac aa-bb-cc-dd-ee-ff v6 fe80::1a2b:3c4d full 2001:0db8:0000:0000:0000:0000:0000:0001 bracket [2001:db8::1]:5037",
            &[],
        );
        assert!(text.contains("<MAC>"), "连字符 MAC 也要打码：{text}");
        assert!(!text.contains("aa-bb"), "{text}");
        assert_eq!(
            text.matches("<IP>").count(),
            3,
            "压缩 / 完整 / 方括号三种 IPv6 形态都要打码：{text}"
        );
        assert!(text.contains(":5037"), "地址后的端口可以保留：{text}");
    }

    #[test]
    fn redact_keeps_ports_and_timestamps() {
        let text = redact(
            "at 2026-12-09T00:52:32 adb host 192.168.1.5:5555 port 5555",
            &[],
        );
        assert!(
            text.contains("2026-12-09T00:52:32"),
            "时间戳不能被当成 IPv6：{text}"
        );
        assert!(text.contains("<IP>:5555"), "IPv4 打码但端口保留：{text}");
        assert!(text.contains("port 5555"), "{text}");
    }

    #[test]
    fn redact_masks_ipv4_followed_by_sentence_punctuation() {
        let text = redact("ip 192.168.1.5. next IP.10.0.0.7 and not 1.2.3.4.5", &[]);
        assert!(text.contains("<IP>."), "句末点应保留：{text}");
        assert!(!text.contains("192.168.1.5"), "{text}");
        assert!(!text.contains("10.0.0.7"), "{text}");
        assert!(text.contains("1.2.3.4.5"), "更长的点分串不应被部分打码：{text}");
    }

    #[test]
    fn export_does_not_overwrite_same_second_file() {
        let dir = std::env::temp_dir().join(format!("padlend-diag-dup-{}", std::process::id()));
        let report = build_report(&results());
        let first = report.export(Some(&dir)).expect("第一次导出");
        let second = report.export(Some(&dir)).expect("第二次导出");
        assert_ne!(first, second);
        assert!(first.exists() && second.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_masks_user_dir_in_any_case_and_slash() {
        let text = redact(
            "a C:\\Users\\Alice\\AppData b c:/users/bob/x c \\\\Users\\carol\\y d /USERS/dave/z",
            &[],
        );
        for name in ["Alice", "bob", "carol", "dave"] {
            assert!(!text.contains(name), "用户名 {name} 应被打码：{text}");
        }
        assert_eq!(text.matches("<user>").count(), 4, "{text}");
    }

    #[test]
    fn redact_masks_short_serial_only_as_token() {
        let serials = vec!["ABC".to_string(), "1".to_string()];
        let text = redact("ABC\tdevice OFFLINE usb:1-1 -> ABC", &serials);
        assert_eq!(text.matches("<serial>").count(), 2, "{text}");
        assert!(
            text.contains("OFFLINE"),
            "短序列号不能把普通单词拆坏：{text}"
        );
        assert!(
            text.contains("usb:1-1"),
            "短序列号不能命中总线号：{text}"
        );
    }

    #[test]
    fn rpc_summary_and_errors_are_redacted() {
        let mut items = results();
        items.push(CommandResult {
            label: "connect 192.168.1.5:5555".to_string(),
            code: 1,
            stdout: String::new(),
            stderr: "failed 192.168.1.5:5555 at C:\\Users\\alice\\x\n".to_string(),
        });
        let report = build_report(&items);
        let summary = report.redacted_summary();
        assert!(
            summary.iter().all(|line| !line.contains("SIMULATEDPAD")),
            "diagnostics.run 的 summary 必须脱敏：{summary:?}"
        );
        assert!(summary[0].contains("<serial>"), "{summary:?}");
        let errors = report.redacted_errors();
        assert!(
            !errors.iter().any(|line| line.contains("192.168.1.5")),
            "{errors:?}"
        );
        assert!(!errors.iter().any(|line| line.contains("alice")), "{errors:?}");
        // 内部 summary 仍保留真序列号，脱敏只发生在 RPC 出口。
        assert!(report.summary()[0].contains("SIMULATEDPAD"));
    }

    #[test]
    fn crc32_matches_known_vector() {
        // CRC-32/ISO-HDLC("123456789") = 0xCBF43926
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
