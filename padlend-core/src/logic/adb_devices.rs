//! `adb devices -l` 输出解析：service 侧的唯一实现。
//!
//! 2.8.0 之前解析抄了两份，行为还不一样：
//! * `service/diagnostics.rs` 只认 7 个状态，product/model/device/transport_id
//!   全丢，诊断包里的设备行因此看不到型号；
//! * `service/api.rs` 用 `split_whitespace` 取前两个 token，mDNS 那种 serial
//!   本身带空格的设备会被截断，"`no permissions`"（两个 token）也当成 `no`。
//!
//! 这里以 `tablet/adb.rs` 的 [`parse_devices`] 行为为准（多 token serial、
//! `no permissions`、属性和 mDNS 重复项清理）。那个函数在 `tablet/` 下，本轮
//! 不动它，下一批直接改调本模块 —— 那时 [`KNOWN_STATES`] 也只剩这一份。

use crate::tablet::adb::{DeviceEntry, STATE_NO_PERMISSIONS};

/// adb devices 可能出现的状态串（`no permissions` 要两个 token 一起看）。
pub const KNOWN_STATES: [&str; 12] = [
    "device",
    "offline",
    "unauthorized",
    "bootloader",
    "recovery",
    "sideload",
    "rescue",
    "host",
    "connecting",
    "authorizing",
    "unknown",
    "no",
];

/// 解析一行；不是设备行（表头、daemon 提示、畸形行）返回 `None`。
///
/// serial 允许含空格：mDNS 临时名是 `adb-xxx (2)._adb-tls-connect._tcp` 这种
/// 带空格的写法，状态串之前的所有 token 都属于 serial。
pub fn parse_line(line: &str) -> Option<DeviceEntry> {
    let text = line.trim();
    if text.is_empty() || text.starts_with('*') || text.to_lowercase().contains("list of devices") {
        return None;
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    let mut state_index: Option<usize> = None;
    let mut state = String::new();
    for (index, token) in parts.iter().enumerate() {
        let lowered = token.to_lowercase();
        // 两个 token 的状态优先判断：no permissions 不能被当成 no。
        if lowered == "no"
            && parts
                .get(index + 1)
                .map(|next| next.eq_ignore_ascii_case("permissions"))
                .unwrap_or(false)
        {
            state_index = Some(index);
            state = STATE_NO_PERMISSIONS.to_string();
            break;
        }
        if KNOWN_STATES.contains(&lowered.as_str()) {
            state_index = Some(index);
            state = lowered;
            break;
        }
    }
    let index = state_index?;
    if index == 0 {
        // 状态串之前没有 serial：不是设备行。
        return None;
    }
    let serial = parts[..index].join(" ");
    if serial.is_empty() {
        return None;
    }
    let mut entry = DeviceEntry {
        serial,
        state,
        ..DeviceEntry::default()
    };
    for token in &parts[index + 1..] {
        if let Some((key, value)) = token.split_once(':') {
            match key {
                "product" => entry.product = value.to_string(),
                "model" => entry.model = value.to_string(),
                "device" => entry.device = value.to_string(),
                "transport_id" => entry.transport_id = value.to_string(),
                _ => {}
            }
        }
    }
    Some(entry)
}

/// 解析整段输出：丢畸形行、重复 serial 只留第一条、清掉 mDNS 的带空格重复项。
pub fn parse(output: &str) -> Vec<DeviceEntry> {
    let mut entries: Vec<DeviceEntry> = Vec::new();
    for line in output.lines() {
        let Some(entry) = parse_line(line) else {
            continue;
        };
        if entries.iter().any(|seen| seen.serial == entry.serial) {
            continue;
        }
        entries.push(entry);
    }

    // mDNS 会让同一台设备出现两次：带空格的实例名 + 干净的地址。只要干净的
    // 在线行存在，就丢掉带空格的那条（与 tablet/adb.rs 一致）。
    entries
        .iter()
        .filter(|entry| {
            if !entry.serial.contains(' ') {
                return true;
            }
            !entries.iter().any(|other| {
                other.serial != entry.serial
                    && !other.serial.contains(' ')
                    && other.online()
                    && other.model == entry.model
                    && other.device == entry.device
            })
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_list_line_with_attributes() {
        // adb devices -l 的典型行：serial、state、四个属性。
        let entry = parse_line(
            "192.168.1.5:5555   device product:CGA model:CGA_W00 device:CGA device transport_id:7",
        )
        .expect("应解析成功");
        assert_eq!(entry.serial, "192.168.1.5:5555");
        assert_eq!(entry.state, "device");
        assert_eq!(entry.product, "CGA");
        assert_eq!(entry.model, "CGA_W00");
        assert_eq!(entry.device, "CGA");
        assert_eq!(entry.transport_id, "7");
        assert!(entry.online());
    }

    #[test]
    fn unauthorized_and_offline_are_kept() {
        let unauthorized = parse_line("R58M123ABC\tunauthorized").expect("未授权行要保留");
        assert_eq!(unauthorized.state, "unauthorized");
        assert!(!unauthorized.online());
        let offline = parse_line("emulator-5554   offline").expect("离线行要保留");
        assert_eq!(offline.state, "offline");
        assert!(!offline.online());
    }

    #[test]
    fn no_permissions_needs_two_tokens() {
        let entry = parse_line("0123456789ABCDEF no permissions (user in plugins)").expect("应解析");
        assert_eq!(entry.serial, "0123456789ABCDEF");
        assert_eq!(entry.state, STATE_NO_PERMISSIONS);
        assert_eq!(entry.product, "");
    }

    #[test]
    fn blank_and_daemon_lines_are_skipped() {
        assert!(parse_line("").is_none());
        assert!(parse_line("   ").is_none());
        assert!(parse_line("* daemon started successfully").is_none());
        assert!(parse_line("List of devices attached").is_none());
        assert!(parse("\n\n* daemon not running\nList of devices attached\n").is_empty());
    }

    #[test]
    fn extra_spaces_and_tabs_are_one_separator() {
        let entry = parse_line("  SIMULATEDPAD \t\t device   usb:1-1  ").expect("多空格也要认");
        assert_eq!(entry.serial, "SIMULATEDPAD");
        assert_eq!(entry.state, "device");
    }

    #[test]
    fn bare_serial_without_model_is_parsed() {
        let entry = parse_line("AM4NBB5C230016\tdevice").expect("没有 -l 属性也要认");
        assert_eq!(entry.serial, "AM4NBB5C230016");
        assert_eq!(entry.model, "");
        assert_eq!(entry.state, "device");
    }

    #[test]
    fn unknown_state_line_is_dropped() {
        // 中间那列不是状态串（比如用户把日志贴进来了）时不能当设备。
        assert!(parse_line("hello world this is not adb").is_none());
        assert!(parse_line("device").is_none(), "只有状态没有 serial");
    }

    #[test]
    fn multi_token_mdns_serial_is_kept_whole() {
        let entry = parse_line("adb-AM4NBB5C-xyz (2)._adb-tls-connect._tcp device")
            .expect("带空格的 mDNS serial 要整段保留");
        assert_eq!(entry.serial, "adb-AM4NBB5C-xyz (2)._adb-tls-connect._tcp");
        assert!(entry.is_wireless());
    }

    #[test]
    fn mdns_duplicate_with_spaces_is_dropped() {
        // mDNS 让同一台设备出现两次：带空格的实例名 + 干净地址。干净行在线时留干净行。
        let output = "List of devices attached\n\
adb-AM4NBB5C-xyz (2)._adb-tls-connect._tcp device product:CGA model:CGA_W00 device:CGA\n\
adb-AM4NBB5C-xyz._adb-tls-connect._tcp device product:CGA model:CGA_W00 device:CGA\n";
        let entries = parse(output);
        assert_eq!(entries.len(), 1, "带空格的重复项要丢掉：{entries:?}");
        assert_eq!(entries[0].serial, "adb-AM4NBB5C-xyz._adb-tls-connect._tcp");
    }

    #[test]
    fn duplicate_serials_keep_the_first_line() {
        let entries = parse("ABC device product:a\nABC offline product:b\n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].state, "device");
        assert_eq!(entries[0].product, "a");
    }
}
