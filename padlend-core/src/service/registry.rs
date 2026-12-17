//! 对应 `service/device_registry.py`：设备身份（硬件序列号）、端点合并与
//! `devices.json` 持久化。
//!
//! 目标不是"行为完全一致"的学术复刻，而是让 GUI 的"上次连接的设备"列表、去重规则
//! 与布局迁移的输入（身份、主端点、MAC）和 Python 版一致。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::clockfmt;

/// 设备记录文件格式版本。
pub const SCHEMA_VERSION: i64 = 1;
/// 最多保留的设备记录数。
pub const MAX_DEVICES: usize = 32;
/// 单台设备最多保留的端点（USB + 若干无线地址）。
pub const MAX_ENDPOINTS: usize = 8;
/// 单台设备最多信任的 MAC。
pub const MAX_MACS: usize = 8;

/// 明显不是硬件序列号的占位值（Python `_INVALID_IDS`）。
const INVALID_IDS: [&str; 6] = ["", "unknown", "null", "0", "none", "n/a"];
// 2.8.0：mDNS 后缀判定搬进 logic::net（端点判定只剩一份），见 is_wireless_serial。

/// 去空白（Python `normalize_serial` 只做 strip）。
pub fn normalize_serial(serial: &str) -> String {
    serial.trim().to_string()
}

/// 统一成小写冒号分隔；非法 MAC 返回空串。
pub fn normalize_mac(value: &str) -> String {
    let lowered = value.trim().to_lowercase().replace('-', ":");
    let bytes = lowered.as_bytes();
    if bytes.len() != 17 {
        return String::new();
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = if index % 3 == 2 {
            *byte == b':'
        } else {
            byte.is_ascii_hexdigit()
        };
        if !ok {
            return String::new();
        }
    }
    lowered
}

/// 是否是无线 adb 地址。
///
/// 2.8.0 起判定只有 [`crate::logic::net::is_wireless_endpoint`] 一份：这里原本
/// 只认「冒号 / mDNS 后缀」，裸 IP（`adb connect 192.168.1.5`）算 USB，与引擎
/// 相反 —— 同一个端点因此能得到两种结论。
pub fn is_wireless_serial(serial: &str) -> bool {
    crate::logic::net::is_wireless_endpoint(serial)
}

/// 硬件序列号归一化：无效值、无线地址、与无线端点相同的值都不能当身份。
pub fn canonical_hardware_serial(hardware_serial: &str, endpoint: &str) -> String {
    let text = hardware_serial.trim();
    if text.is_empty() || INVALID_IDS.contains(&text.to_lowercase().as_str()) {
        return String::new();
    }
    if is_wireless_serial(text) {
        return String::new();
    }
    if text.eq_ignore_ascii_case(endpoint.trim()) && is_wireless_serial(endpoint) {
        return String::new();
    }
    text.to_string()
}

/// 型号归一化：去掉空格/连字符/下划线并转小写。
///
/// 同一个平板在 mDNS 名字里是 "CGA W00"，在 `adb devices -l` 的 model 里是
/// "CGA-W00"，不归一化就会被当成两台设备（2026-11-14 用户截图里的两行）。
pub fn normalize_model(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// 两条记录的型号是否指向同一台设备：任意一侧为空则只按主机判断。
fn model_compatible(left: &str, right: &str) -> bool {
    let left = normalize_model(left);
    let right = normalize_model(right);
    left.is_empty() || right.is_empty() || left == right
}

/// 拆 `serial` → (host, port, transport)。transport 是 "usb" / "wifi"。
pub fn split_endpoint(serial: &str) -> (String, u16, String) {
    let text = serial.trim();
    if text.is_empty() {
        return (String::new(), 0, "usb".to_string());
    }
    if let Some(rest) = text.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            let host = rest[..close].to_string();
            let tail = rest[close + 1..].trim();
            if let Some(port_text) = tail.strip_prefix(':') {
                if let Ok(port) = port_text.trim().parse::<u32>() {
                    if port > 0 && port < 65_536 {
                        return (host, port as u16, "wifi".to_string());
                    }
                }
            }
            return (host, 0, "wifi".to_string());
        }
    }
    let colons = text.matches(':').count();
    if colons == 1 {
        let mut parts = text.splitn(2, ':');
        let host = parts.next().unwrap_or_default().trim().to_string();
        let port_text = parts.next().unwrap_or_default().trim();
        if let Ok(port) = port_text.parse::<u32>() {
            if port > 0 && port < 65_536 {
                return (host, port as u16, "wifi".to_string());
            }
        }
        return (text.to_string(), 0, "wifi".to_string());
    }
    if colons >= 2 {
        return (text.to_string(), 0, "wifi".to_string());
    }
    (text.to_string(), 0, "usb".to_string())
}

/// 端点显示名："USB" 或 `host:port`。
pub fn endpoint_label(serial: &str) -> String {
    let (host, port, transport) = split_endpoint(serial);
    if transport == "usb" {
        return "USB".to_string();
    }
    if port == 0 {
        host
    } else {
        format!("{host}:{port}")
    }
}

fn record_id(hardware_serial: &str, serial: &str) -> String {
    if !hardware_serial.is_empty() {
        format!("hw:{}", hardware_serial.to_lowercase())
    } else {
        format!("ep:{}", serial.to_lowercase())
    }
}

/// 一个 adb 端点（USB 序列号或无线地址）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Endpoint {
    pub serial: String,
    pub host: String,
    pub port: u16,
    pub transport: String,
    pub source: String,
    pub label: String,
    pub aliases: Vec<String>,
    pub last_ok: String,
    pub last_seen: String,
    pub fail_count: i64,
    pub last_error: String,
}

impl Endpoint {
    /// 新端点（插入记录头部时用）。
    pub fn new(serial: &str, source: &str, stamp: &str) -> Self {
        let (host, port, transport) = split_endpoint(serial);
        Self {
            serial: serial.to_string(),
            host,
            port,
            transport,
            source: source.to_string(),
            label: endpoint_label(serial),
            aliases: Vec::new(),
            last_ok: stamp.to_string(),
            last_seen: stamp.to_string(),
            fail_count: 0,
            last_error: String::new(),
        }
    }

    /// 是否对应某个 serial（serial 或历史别名，忽略大小写）。
    pub fn matches(&self, serial: &str) -> bool {
        let needle = normalize_serial(serial);
        if needle.is_empty() {
            return false;
        }
        self.serial.eq_ignore_ascii_case(&needle)
            || self.aliases.iter().any(|item| item.eq_ignore_ascii_case(&needle))
    }

    /// snake_case 字典（与 Python `to_dict` 逐键一致）。
    pub fn to_dict(&self) -> Value {
        json!({
            "serial": self.serial,
            "host": self.host,
            "port": self.port,
            "transport": self.transport,
            "source": self.source,
            "label": self.label,
            "aliases": self.aliases,
            "last_ok": self.last_ok,
            "last_seen": self.last_seen,
            "fail_count": self.fail_count,
            "last_error": self.last_error,
        })
    }

    /// 从字典恢复（缺字段按空值）。
    pub fn from_dict(data: &Value) -> Self {
        let text = |key: &str| -> String {
            data.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let serial = text("serial");
        let (host_default, port_default, transport_default) = split_endpoint(&serial);
        let mut aliases: Vec<String> = Vec::new();
        if let Some(items) = data.get("aliases").and_then(Value::as_array) {
            for item in items {
                if let Some(alias) = item.as_str() {
                    let alias = normalize_serial(alias);
                    if !alias.is_empty() && !aliases.iter().any(|item| item.eq_ignore_ascii_case(&alias)) {
                        aliases.push(alias);
                    }
                }
            }
        }
        aliases.truncate(MAX_ENDPOINTS);
        let mut endpoint = Self {
            serial: serial.clone(),
            host: text("host"),
            port: data
                .get("port")
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok())
                .filter(|value| *value > 0)
                .unwrap_or(0),
            transport: text("transport"),
            source: text("source"),
            label: text("label"),
            aliases,
            last_ok: text("last_ok"),
            last_seen: text("last_seen"),
            fail_count: data.get("fail_count").and_then(Value::as_i64).unwrap_or(0),
            last_error: text("last_error"),
        };
        if endpoint.host.is_empty() {
            endpoint.host = host_default;
        }
        if endpoint.port == 0 {
            endpoint.port = port_default;
        }
        if endpoint.transport.is_empty() {
            endpoint.transport = transport_default;
        }
        if endpoint.label.is_empty() {
            endpoint.label = endpoint_label(&serial);
        }
        endpoint
    }
}

/// 一台设备的记录（可能含多个端点）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: String,
    pub hardware_serial: String,
    pub model: String,
    pub android_id: String,
    pub macs: Vec<String>,
    pub endpoints: Vec<Endpoint>,
    pub first_seen: String,
    pub last_seen: String,
}

impl DeviceRecord {
    /// 某个 serial（或别名）对应的端点。
    pub fn endpoint(&self, serial: &str) -> Option<&Endpoint> {
        self.endpoints.iter().find(|endpoint| endpoint.matches(serial))
    }

    /// 当前应使用的端点地址：current 优先，其次最近成功、最近出现，最后第一个。
    pub fn primary_serial(&self, current: &str) -> String {
        let current = normalize_serial(current);
        if !current.is_empty() && self.endpoint(&current).is_some() {
            return current;
        }
        let mut best: Option<&Endpoint> = None;
        for endpoint in &self.endpoints {
            let better = match best {
                None => true,
                Some(best) => {
                    (endpoint.last_ok.as_str(), endpoint.last_seen.as_str())
                        > (best.last_ok.as_str(), best.last_seen.as_str())
                }
            };
            if better {
                best = Some(endpoint);
            }
        }
        match best.or_else(|| self.endpoints.first()) {
            Some(endpoint) => endpoint.serial.clone(),
            None => String::new(),
        }
    }

    /// snake_case 字典。
    pub fn to_dict(&self) -> Value {
        json!({
            "id": self.id,
            "hardware_serial": self.hardware_serial,
            "model": self.model,
            "android_id": self.android_id,
            "macs": self.macs,
            "endpoints": self.endpoints.iter().map(Endpoint::to_dict).collect::<Vec<_>>(),
            "first_seen": self.first_seen,
            "last_seen": self.last_seen,
        })
    }

    /// 从字典恢复。
    pub fn from_dict(data: &Value) -> Option<Self> {
        let text = |key: &str| -> String {
            data.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let mut endpoints: Vec<Endpoint> = Vec::new();
        if let Some(items) = data.get("endpoints").and_then(Value::as_array) {
            for item in items {
                let endpoint = Endpoint::from_dict(item);
                if endpoint.serial.is_empty() {
                    continue;
                }
                if endpoints.iter().any(|known| known.matches(&endpoint.serial)) {
                    continue;
                }
                endpoints.push(endpoint);
            }
        }
        if endpoints.is_empty() {
            return None;
        }
        let hardware_serial = text("hardware_serial");
        let mut id = text("id");
        if id.is_empty() {
            id = record_id(&hardware_serial, &endpoints[0].serial);
        }
        let mut macs: Vec<String> = Vec::new();
        if let Some(items) = data.get("macs").and_then(Value::as_array) {
            for item in items {
                if let Some(mac) = item.as_str().map(normalize_mac) {
                    if !mac.is_empty() && !macs.contains(&mac) {
                        macs.push(mac);
                    }
                }
            }
        }
        macs.truncate(MAX_MACS);
        Some(Self {
            id,
            hardware_serial,
            model: text("model"),
            android_id: text("android_id"),
            macs,
            endpoints,
            first_seen: text("first_seen"),
            last_seen: text("last_seen"),
        })
    }
}

fn merge_record(target: &mut DeviceRecord, other: DeviceRecord) {
    // 主记录没有硬件身份而另一条有时，把身份提升过来：否则合并后只剩
    // ep: 临时 id，下次按硬件序列号查找会再建一条记录。
    if target.hardware_serial.is_empty() && !other.hardware_serial.is_empty() {
        target.hardware_serial = other.hardware_serial.clone();
        target.id = record_id(&target.hardware_serial, "");
    }
    if target.model.is_empty() {
        target.model = other.model;
    }
    if target.android_id.is_empty() {
        target.android_id = other.android_id;
    }
    for mac in other.macs {
        if !target.macs.contains(&mac) && target.macs.len() < MAX_MACS {
            target.macs.push(mac);
        }
    }
    for endpoint in other.endpoints {
        if !target.endpoints.iter().any(|known| known.matches(&endpoint.serial)) {
            target.endpoints.push(endpoint);
        }
    }
    target.endpoints.truncate(MAX_ENDPOINTS);
    if target.first_seen.is_empty() || (!other.first_seen.is_empty() && other.first_seen < target.first_seen) {
        target.first_seen = other.first_seen;
    }
    if other.last_seen > target.last_seen {
        target.last_seen = other.last_seen;
    }
}

/// 设备注册表（内存 + 落盘）。
#[derive(Debug, Clone)]
pub struct Registry {
    path: PathBuf,
    pub devices: Vec<DeviceRecord>,
    pub issues: Vec<String>,
    pub existed: bool,
    pub needs_rebuild: bool,
}

impl Registry {
    /// 空表（不读文件）。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            devices: Vec::new(),
            issues: Vec::new(),
            existed: false,
            needs_rebuild: false,
        }
    }

    /// 从 `devices.json` 读取；损坏时备份并从空表重建（记录一条 issue）。
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut registry = Self::new(path.clone());
        if !path.exists() {
            return registry;
        }
        registry.existed = true;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                registry
                    .issues
                    .push(format!("设备记录读取失败：{err}"));
                return registry;
            }
        };
        let parsed: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                let backup = backup(&path);
                registry.needs_rebuild = true;
                registry.issues.push(match backup {
                    Some(name) => format!("设备记录损坏，已从空表重建（备份为 {name}）"),
                    None => "设备记录损坏，已从空表重建".to_string(),
                });
                return registry;
            }
        };
        let Some(object) = parsed.as_object() else {
            registry
                .issues
                .push("设备记录格式不正确，已从空表重建".to_string());
            registry.needs_rebuild = true;
            return registry;
        };
        let version = object
            .get("version")
            .and_then(Value::as_i64)
            .unwrap_or(SCHEMA_VERSION);
        if version > SCHEMA_VERSION {
            let backup = backup(&path);
            registry.needs_rebuild = true;
            registry.issues.push(match backup {
                Some(name) => format!("设备记录版本 {version} 高于当前程序（备份为 {name}）"),
                None => format!("设备记录版本 {version} 高于当前程序"),
            });
            return registry;
        }
        match object.get("devices") {
            Some(Value::Array(items)) => {
                for item in items {
                    let Some(record) = DeviceRecord::from_dict(item) else {
                        continue;
                    };
                    if registry.devices.iter().any(|known| known.id == record.id) {
                        continue;
                    }
                    registry.devices.push(record);
                    if registry.devices.len() >= MAX_DEVICES {
                        break;
                    }
                }
            }
            Some(Value::Null) | None => {}
            Some(_) => {
                registry.needs_rebuild = true;
                registry
                    .issues
                    .push("设备记录格式不正确，已从空表重建".to_string());
                return registry;
            }
        }
        // 1.5.x 及更早版本会把"同一台平板换了无线端口"存成两条记录，读入时
        // 顺手合并，用户升级后旧数据也能自愈（不需要手动删记录）。
        if registry.merge_duplicates() > 0 {
            registry
                .issues
                .push("设备记录里有同一台平板的重复条目，已自动合并".to_string());
            registry.needs_rebuild = true;
        }
        registry
    }

    /// 原子写回 `devices.json`；失败时返回可展示的中文原因。
    pub fn save_checked(&mut self) -> Result<(), String> {
        let payload = json!({
            "version": SCHEMA_VERSION,
            "devices": self.devices.iter().map(DeviceRecord::to_dict).collect::<Vec<_>>(),
        });
        let text = serde_json::to_string_pretty(&payload)
            .map(|text| format!("{text}\n"))
            .map_err(|err| format!("设备记录序列化失败：{err}"))?;
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("创建设备记录目录 {} 失败：{err}", parent.display()))?;
            }
        }
        let temporary = self.path.with_extension("json.tmp");
        fs::write(&temporary, text)
            .map_err(|err| format!("写入 {} 失败：{err}", temporary.display()))?;
        if let Err(err) = fs::rename(&temporary, &self.path) {
            let _ = fs::remove_file(&temporary);
            return Err(format!("替换 {} 失败：{err}", self.path.display()));
        }
        self.existed = true;
        self.needs_rebuild = false;
        Ok(())
    }

    /// 原子写回 `devices.json`；返回是否成功（失败原因见 [`Self::save_checked`]）。
    pub fn save(&mut self) -> bool {
        self.save_checked().is_ok()
    }

    /// 按 id 或 serial 查找。
    pub fn find(&self, needle: &str) -> Option<&DeviceRecord> {
        let needle = normalize_serial(needle);
        self.devices
            .iter()
            .find(|record| record.id == needle)
            .or_else(|| self.find_by_serial(&needle))
    }

    /// 按端点 serial（或别名）查找。
    pub fn find_by_serial(&self, serial: &str) -> Option<&DeviceRecord> {
        let needle = normalize_serial(serial);
        if needle.is_empty() {
            return None;
        }
        self.devices
            .iter()
            .find(|record| record.endpoints.iter().any(|endpoint| endpoint.matches(&needle)))
    }

    /// 按硬件序列号查找（忽略大小写）。
    pub fn find_by_hardware(&self, hardware_serial: &str) -> Option<&DeviceRecord> {
        let needle = hardware_serial.trim();
        if needle.is_empty() {
            return None;
        }
        self.devices
            .iter()
            .find(|record| record.hardware_serial.eq_ignore_ascii_case(needle))
    }

    /// 按 id 查找。
    pub fn find_by_id(&self, id: &str) -> Option<&DeviceRecord> {
        self.devices.iter().find(|record| record.id == id)
    }

    /// 记录排序：当前设备优先，其次最近出现。
    fn ordered(&self, current: &str) -> Vec<&DeviceRecord> {
        let mut items: Vec<&DeviceRecord> = self.devices.iter().collect();
        items.sort_by(|left, right| {
            let left_owner = left.endpoint(current).is_some();
            let right_owner = right.endpoint(current).is_some();
            right_owner
                .cmp(&left_owner)
                .then_with(|| right.last_seen.cmp(&left.last_seen))
                .then_with(|| right.primary_serial(current).cmp(&left.primary_serial(current)))
        });
        items
    }

    /// 全部设备的主端点地址（当前设备排第一）。
    pub fn serials(&self, current: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for record in self.ordered(current) {
            let serial = record.primary_serial(current);
            if !serial.is_empty() {
                out.push(serial);
            }
        }
        out
    }

    /// 插入或合并一次连接（对应 Python `upsert`）；返回记录 id。
    pub fn upsert(
        &mut self,
        serial: &str,
        hardware_serial: &str,
        model: &str,
        mac: &str,
        android_id: &str,
        source: &str,
    ) -> Option<String> {
        let text = normalize_serial(serial);
        if text.is_empty() {
            return None;
        }
        let hardware = canonical_hardware_serial(hardware_serial, &text);
        let mac = normalize_mac(mac);
        let stamp = clockfmt::iso_seconds();

        let mut target: Option<usize> = None;
        if !hardware.is_empty() {
            target = self.devices.iter().position(|record| {
                !record.hardware_serial.is_empty()
                    && record.hardware_serial.eq_ignore_ascii_case(&hardware)
            });
        }
        if target.is_none() {
            target = self
                .devices
                .iter()
                .position(|record| record.endpoint(&text).is_some());
        }
        if target.is_none() && !mac.is_empty() {
            target = self
                .devices
                .iter()
                .position(|record| record.macs.iter().any(|item| item == &mac));
        }
        if let Some(index) = target {
            let existing = self.devices[index].hardware_serial.clone();
            if !hardware.is_empty() && !existing.is_empty() && !existing.eq_ignore_ascii_case(&hardware)
            {
                target = None;
            }
        }

        let mut index = match target {
            Some(index) => index,
            None => {
                let id = record_id(&hardware, &text);
                match self.devices.iter().position(|record| record.id == id) {
                    Some(index) => index,
                    None => {
                        if self.devices.len() >= MAX_DEVICES {
                            self.devices.remove(0);
                        }
                        self.devices.push(DeviceRecord {
                            id,
                            hardware_serial: hardware.clone(),
                            model: String::new(),
                            android_id: String::new(),
                            macs: Vec::new(),
                            endpoints: Vec::new(),
                            first_seen: stamp.clone(),
                            last_seen: stamp.clone(),
                        });
                        self.devices.len() - 1
                    }
                }
            }
        };

        if !hardware.is_empty() {
            if let Some(record) = self.devices.get_mut(index) {
                record.hardware_serial = hardware.clone();
                record.id = record_id(&hardware, &text);
            }
        }

        // 合并同一身份的多条记录（同 hw 必合并；临时记录按 mac/端点合并）。
        let mut cursor = 0;
        while cursor < self.devices.len() {
            if cursor != index {
                let same_hw = !hardware.is_empty()
                    && self.devices[cursor]
                        .hardware_serial
                        .eq_ignore_ascii_case(&hardware);
                let temporary = self.devices[cursor].hardware_serial.is_empty();
                let same_mac = !mac.is_empty() && self.devices[cursor].macs.iter().any(|item| item == &mac);
                let same_endpoint = self.devices[cursor].endpoint(&text).is_some();
                // 无线调试的端口每次打开都会变，端点比对永远对不上；只要临时记录
                // 和这次连接在同一台主机、型号也不冲突，就当同一台设备合并。
                let same_host = !hardware.is_empty()
                    && is_wireless_serial(&text)
                    && self.devices[cursor]
                        .endpoints
                        .iter()
                        .any(|endpoint| {
                            !endpoint.host.is_empty()
                                && endpoint.host == split_endpoint(&text).0
                                && model_compatible(&self.devices[cursor].model, model)
                        });
                if same_hw || (temporary && (same_mac || same_endpoint || same_host)) {
                    let other = self.devices.remove(cursor);
                    if cursor < index {
                        index -= 1;
                    }
                    if let Some(record) = self.devices.get_mut(index) {
                        merge_record(record, other);
                    }
                    continue;
                }
            }
            cursor += 1;
        }

        // 同一端点不能挂在两台设备上。
        for (position, record) in self.devices.iter_mut().enumerate() {
            if position == index {
                continue;
            }
            record
                .endpoints
                .retain(|endpoint| !endpoint.matches(&text));
        }

        let Some(record) = self.devices.get_mut(index) else {
            return None;
        };
        match record.endpoints.iter_mut().find(|endpoint| endpoint.matches(&text)) {
            Some(endpoint) => {
                endpoint.last_ok = stamp.clone();
                endpoint.last_seen = stamp.clone();
                endpoint.fail_count = 0;
                endpoint.last_error.clear();
            }
            None => {
                record.endpoints.insert(0, Endpoint::new(&text, source, &stamp));
            }
        }
        record.endpoints.truncate(MAX_ENDPOINTS);
        record.last_seen = stamp;
        if !model.trim().is_empty() {
            record.model = model.trim().to_string();
        }
        if !android_id.trim().is_empty() {
            record.android_id = android_id.trim().to_string();
        }
        if !mac.is_empty() && !record.macs.contains(&mac) {
            record.macs.push(mac);
            record.macs.truncate(MAX_MACS);
        }
        Some(record.id.clone())
    }

    /// 端点改名（无线地址变化时保留历史别名）。
    ///
    /// 目标端点已经挂在另一条记录上时不再直接放弃：只要两条记录可以证明是同一台
    /// 设备（同硬件序列号，或其中一条还是没有身份的临时记录），就先合并再改名。
    /// 否则"新端口先被建成临时记录、随后改名被拒绝"就会永久留下两条记录
    /// （2026-11-14 用户截图里的 CGA W00 / CGA-W00）。
    pub fn rename_endpoint(
        &mut self,
        previous: &str,
        target: &str,
        mac: &str,
        source: &str,
    ) -> Option<String> {
        let previous = normalize_serial(previous);
        let target = normalize_serial(target);
        if previous.is_empty() || target.is_empty() {
            return None;
        }
        let mut index = self
            .devices
            .iter()
            .position(|record| record.endpoint(&previous).is_some())?;
        if let Some(other) = self
            .devices
            .iter()
            .position(|record| record.endpoint(&target).is_some())
        {
            if other != index {
                let mergeable = {
                    let left = &self.devices[index];
                    let right = &self.devices[other];
                    let same_hw = !left.hardware_serial.is_empty()
                        && left.hardware_serial.eq_ignore_ascii_case(&right.hardware_serial);
                    // 同主机 + 型号不冲突才算同一台；只凭"有一条没有身份"就合并，
                    // 会把同一网段里两台都没拿到硬件序列号的平板并成一条。
                    let same_host = left.endpoints.iter().any(|left_endpoint| {
                        right.endpoints.iter().any(|right_endpoint| {
                            !left_endpoint.host.is_empty()
                                && left_endpoint.host == right_endpoint.host
                                && model_compatible(&left.model, &right.model)
                        })
                    });
                    same_hw || same_host
                };
                if !mergeable {
                    return None;
                }
                let other_record = self.devices.remove(other);
                if other < index {
                    index -= 1;
                }
                if let Some(record) = self.devices.get_mut(index) {
                    merge_record(record, other_record);
                } else {
                    return None;
                }
            }
        }
        let stamp = clockfmt::iso_seconds();
        let record = self.devices.get_mut(index)?;
        if previous.eq_ignore_ascii_case(&target) {
            if let Some(endpoint) = record.endpoints.iter_mut().find(|item| item.matches(&target)) {
                endpoint.last_ok = stamp;
            }
            return Some(record.id.clone());
        }
        // 目标端点可能已经在这条记录里（另一条记录刚被合并进来，或同一记录里
        // 本来就存着新旧两个端口）。这时把旧端点并进目标端点，而不是把旧端点
        // 改名成 target —— 那会留下两条 serial 完全相同的端点。
        let previous_pos = record.endpoints.iter().position(|item| item.matches(&previous));
        let target_pos = record.endpoints.iter().position(|item| item.matches(&target));
        if let (Some(previous_pos), Some(target_pos)) = (previous_pos, target_pos) {
            if previous_pos != target_pos {
                let old = record.endpoints.remove(previous_pos);
                let target_pos = if previous_pos < target_pos {
                    target_pos - 1
                } else {
                    target_pos
                };
                let endpoint = &mut record.endpoints[target_pos];
                for alias in old.aliases.into_iter().chain(std::iter::once(old.serial)) {
                    if !alias.eq_ignore_ascii_case(&target)
                        && !endpoint.aliases.iter().any(|item| item.eq_ignore_ascii_case(&alias))
                    {
                        endpoint.aliases.push(alias);
                    }
                }
                endpoint.aliases.truncate(MAX_ENDPOINTS);
            }
            if let Some(endpoint) = record.endpoints.get_mut(target_pos) {
                if !previous.eq_ignore_ascii_case(&target)
                    && !endpoint.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(&previous))
                {
                    endpoint.aliases.push(previous.clone());
                    endpoint.aliases.truncate(MAX_ENDPOINTS);
                }
                let (host, port, transport) = split_endpoint(&target);
                endpoint.serial = target.clone();
                endpoint.host = host;
                endpoint.port = port;
                endpoint.transport = transport;
                endpoint.label = endpoint_label(&target);
                endpoint.source = source.to_string();
                endpoint.last_ok = stamp.clone();
                endpoint.last_seen = stamp.clone();
                endpoint.fail_count = 0;
                endpoint.last_error.clear();
            }
        } else if let Some(endpoint) = record.endpoints.iter_mut().find(|item| item.matches(&previous)) {
            let old = endpoint.serial.clone();
            if !endpoint.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(&old)) {
                endpoint.aliases.push(old);
            }
            endpoint.aliases.truncate(MAX_ENDPOINTS);
            let (host, port, transport) = split_endpoint(&target);
            endpoint.serial = target.clone();
            endpoint.host = host;
            endpoint.port = port;
            endpoint.transport = transport;
            endpoint.label = endpoint_label(&target);
            endpoint.source = source.to_string();
            endpoint.last_ok = stamp.clone();
            endpoint.last_seen = stamp.clone();
            endpoint.fail_count = 0;
            endpoint.last_error.clear();
        }
        let mac = normalize_mac(mac);
        if !mac.is_empty() && !record.macs.contains(&mac) {
            record.macs.push(mac);
            record.macs.truncate(MAX_MACS);
        }
        record.last_seen = stamp;
        Some(record.id.clone())
    }

    /// 扫描/刷新时把"同一台平板的新无线端点"认回到已有记录上。
    ///
    /// 无线调试每开一次端口都会变，`adb devices` 立刻就能看到新地址，但注册表
    /// 里还是旧地址——如果不管，界面上就是"在线的新端口"和"不在线的旧记录"
    /// 两条（用户 2026-11-14 的截图）。这里按"同一主机 + 型号不冲突 + 旧端点
    /// 此刻不在线"把新端点改名到旧记录上。
    pub fn adopt_live_endpoint(
        &mut self,
        serial: &str,
        model: &str,
        live: &[String],
    ) -> Option<String> {
        let text = normalize_serial(serial);
        if text.is_empty() || !is_wireless_serial(&text) {
            return None;
        }
        let (host, _, _) = split_endpoint(&text);
        if host.is_empty() {
            return None;
        }
        let mut adopt: Option<String> = None;
        for record in &self.devices {
            if record.endpoint(&text).is_some() {
                // 已经认识这个端点，不需要改名。
                return None;
            }
            if !model_compatible(&record.model, model) {
                continue;
            }
            for endpoint in &record.endpoints {
                if endpoint.host != host || endpoint.serial == text {
                    continue;
                }
                // 旧端点还在线说明是同主机的另一个连接，别动它。
                if live.iter().any(|item| item == &endpoint.serial) {
                    continue;
                }
                adopt.get_or_insert(endpoint.serial.clone());
            }
        }
        let previous = adopt?;
        self.rename_endpoint(&previous, &text, "", "scan")
    }

    /// 合并已经落盘的重复记录；返回合并条数。
    ///
    /// 判据只有两条，都要求"可以证明是同一台设备"：同 MAC，或同主机 + 型号
    /// 不冲突。宁可不合并也不要把两台不同的平板并成一条。
    pub fn merge_duplicates(&mut self) -> usize {
        let mut merged = 0;
        let mut cursor = 0;
        while cursor < self.devices.len() {
            let mut other = cursor + 1;
            while other < self.devices.len() {
                let same_mac = self.devices[cursor].macs.iter().any(|mac| {
                    !mac.is_empty() && self.devices[other].macs.iter().any(|item| item == mac)
                });
                let same_hw = !self.devices[cursor].hardware_serial.is_empty()
                    && self.devices[cursor]
                        .hardware_serial
                        .eq_ignore_ascii_case(&self.devices[other].hardware_serial);
                let same_host = self.devices[cursor].endpoints.iter().any(|left| {
                    !left.host.is_empty()
                        && left.transport == "wifi"
                        && self.devices[other].endpoints.iter().any(|right| {
                            right.transport == "wifi"
                                && right.host == left.host
                                && model_compatible(&self.devices[cursor].model, &self.devices[other].model)
                        })
                });
                if !(same_mac || same_hw || same_host) {
                    other += 1;
                    continue;
                }
                // 有硬件序列号的那条当主记录，身份更稳。
                let (keep, drop_at) = if self.devices[other].hardware_serial.is_empty()
                    && !self.devices[cursor].hardware_serial.is_empty()
                {
                    (cursor, other)
                } else {
                    (other, cursor)
                };
                let removed = self.devices.remove(drop_at);
                let keep = if drop_at < keep { keep - 1 } else { keep };
                if let Some(record) = self.devices.get_mut(keep) {
                    merge_record(record, removed);
                }
                merged += 1;
                cursor = 0;
                other = 0;
                break;
            }
            if other >= self.devices.len() {
                cursor += 1;
            }
        }
        merged
    }

    /// 删除某个端点；记录空了就整条删除。返回是否删掉。
    pub fn remove(&mut self, serial: &str) -> bool {
        let Some(index) = self
            .devices
            .iter()
            .position(|record| record.endpoint(serial).is_some())
        else {
            return false;
        };
        let Some(record) = self.devices.get_mut(index) else {
            return false;
        };
        record.endpoints.retain(|endpoint| !endpoint.matches(serial));
        if record.endpoints.is_empty() {
            self.devices.remove(index);
        }
        true
    }

    /// 失败计数（身份校验失败时）。
    pub fn mark_failure(&mut self, serial: &str, detail: &str) {
        let Some(index) = self
            .devices
            .iter()
            .position(|record| record.endpoint(serial).is_some())
        else {
            return;
        };
        if let Some(record) = self.devices.get_mut(index) {
            if let Some(endpoint) = record.endpoints.iter_mut().find(|item| item.matches(serial)) {
                endpoint.fail_count = (endpoint.fail_count + 1).min(9_999);
                // 按字符而不是字节截断：detail 带中文前缀，按字节 truncate 会落在
                // 多字节字符中间直接 panic。
                endpoint.last_error = detail.chars().take(300).collect();
                endpoint.last_seen = clockfmt::iso_seconds();
            }
        }
    }

    /// 旧配置（device.known / device.macs）导入；返回导入条数。
    pub fn import_legacy(
        &mut self,
        current: &str,
        known: &[String],
        macs: &[(String, String)],
    ) -> usize {
        let mut serials: Vec<String> = Vec::new();
        for serial in known {
            let serial = normalize_serial(serial);
            if serial.is_empty() || serials.iter().any(|item| item.eq_ignore_ascii_case(&serial)) {
                continue;
            }
            serials.push(serial);
        }
        let current = normalize_serial(current);
        if !current.is_empty() && !serials.iter().any(|item| item.eq_ignore_ascii_case(&current)) {
            serials.insert(0, current);
        }
        let mac_for = |serial: &str| -> String {
            macs.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(serial))
                .map(|(_, value)| normalize_mac(value))
                .unwrap_or_default()
        };
        let mut imported = 0;
        let stamp = clockfmt::iso_seconds();
        for serial in serials {
            if self.find_by_serial(&serial).is_some() {
                continue;
            }
            let mac = mac_for(&serial);
            let id = record_id("", &serial);
            self.devices.push(DeviceRecord {
                id,
                hardware_serial: String::new(),
                model: String::new(),
                android_id: String::new(),
                macs: if mac.is_empty() { Vec::new() } else { vec![mac] },
                endpoints: vec![Endpoint {
                    source: "legacy".to_string(),
                    ..Endpoint::new(&serial, "legacy", &stamp)
                }],
                first_seen: stamp.clone(),
                last_seen: stamp.clone(),
            });
            imported += 1;
        }
        if self.devices.len() > MAX_DEVICES {
            let overflow = self.devices.len() - MAX_DEVICES;
            self.devices.drain(0..overflow);
        }
        imported
    }
}

fn backup(path: &Path) -> Option<String> {
    let stamp = clockfmt::Stamp::now().compact();
    let name = path.file_name()?.to_string_lossy().to_string();
    let target = path.with_file_name(format!("{name}.bad-{stamp}"));
    fs::copy(path, &target).ok()?;
    Some(
        target
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("padlend-registry-{name}-{}.json", std::process::id()));
        path
    }

    #[test]
    fn normalize_mac_accepts_dashes_and_rejects_garbage() {
        assert_eq!(normalize_mac("88-A4-79-1A-2B-3C"), "88:a4:79:1a:2b:3c");
        assert_eq!(normalize_mac("88:a4:79:1a:2b:3c"), "88:a4:79:1a:2b:3c");
        assert_eq!(normalize_mac("not-a-mac"), "");
        assert_eq!(normalize_mac(""), "");
    }

    #[test]
    fn canonical_hardware_serial_rejects_wireless_and_placeholders() {
        assert_eq!(canonical_hardware_serial("ABC123", "ABC123"), "ABC123");
        assert_eq!(canonical_hardware_serial("unknown", ""), "");
        assert_eq!(canonical_hardware_serial("1.2.3.4:5555", "1.2.3.4:5555"), "");
        assert_eq!(
            canonical_hardware_serial("adb-1234-_adb-tls-connect._tcp", ""),
            ""
        );
    }

    #[test]
    fn split_endpoint_distinguishes_usb_and_wifi() {
        assert_eq!(split_endpoint("R58M123"), ("R58M123".to_string(), 0, "usb".to_string()));
        assert_eq!(
            split_endpoint("192.168.1.5:5555"),
            ("192.168.1.5".to_string(), 5555, "wifi".to_string())
        );
        assert_eq!(
            split_endpoint("[fe80::1]:37000"),
            ("fe80::1".to_string(), 37000, "wifi".to_string())
        );
        // 多冒号（裸 IPv6）没有端口。
        assert_eq!(split_endpoint("fe80::1").1, 0);
    }

    #[test]
    fn upsert_merges_usb_and_wireless_endpoints_of_one_device() {
        let mut registry = Registry::new(temp_path("merge"));
        let id = registry
            .upsert("R58M123", "R58M123", "Galaxy_Tab", "", "", "connect")
            .expect("应插入");
        let same = registry
            .upsert("192.168.1.5:5555", "R58M123", "", "88:a4:79:1a:2b:3c", "", "connect")
            .expect("应合并");
        assert_eq!(id, same);
        assert_eq!(registry.devices.len(), 1);
        let record = registry.find_by_id(&id).expect("记录存在");
        assert_eq!(record.endpoints.len(), 2);
        assert_eq!(record.primary_serial("R58M123"), "R58M123");
        assert_eq!(record.macs, vec!["88:a4:79:1a:2b:3c".to_string()]);
    }

    #[test]
    fn upsert_does_not_merge_two_different_hardware_serials_on_one_mac() {
        let mut registry = Registry::new(temp_path("distinct"));
        registry.upsert("1.2.3.4:5555", "HW-ONE", "", "88:a4:79:1a:2b:3c", "", "");
        registry.upsert("1.2.3.5:5555", "HW-TWO", "", "88:a4:79:1a:2b:3c", "", "");
        assert_eq!(registry.devices.len(), 2);
    }

    #[test]
    fn upsert_replaces_endpoint_owner_and_caps_endpoints() {
        let mut registry = Registry::new(temp_path("cap"));
        registry.upsert("R58M123", "R58M123", "", "", "", "");
        for index in 0..12 {
            registry.upsert(
                &format!("10.0.0.{index}:5555"),
                "R58M123",
                "",
                "",
                "",
                "",
            );
        }
        let record = registry.find_by_hardware("R58M123").expect("记录存在");
        assert_eq!(record.endpoints.len(), MAX_ENDPOINTS);
    }

    #[test]
    fn rename_endpoint_keeps_alias_and_updates_display_label() {
        let mut registry = Registry::new(temp_path("rename"));
        let id = registry
            .upsert("10.0.0.2:5555", "", "", "", "", "")
            .expect("应插入");
        let renamed = registry
            .rename_endpoint("10.0.0.2:5555", "10.0.0.9:37000", "", "locate")
            .expect("可改名");
        assert_eq!(id, renamed);
        let record = registry.find_by_id(&id).expect("记录存在");
        assert_eq!(record.endpoints[0].serial, "10.0.0.9:37000");
        assert!(record.endpoints[0].aliases.contains(&"10.0.0.2:5555".to_string()));
        assert_eq!(record.endpoints[0].label, "10.0.0.9:37000");
        // 目标已被另一条记录占用时拒绝。
        registry.upsert("10.0.0.7:5555", "", "", "", "", "");
        assert!(registry
            .rename_endpoint("10.0.0.9:37000", "10.0.0.7:5555", "", "locate")
            .is_none());
    }

    #[test]
    fn mark_failure_counts_up_and_remove_drops_empty_records() {
        let mut registry = Registry::new(temp_path("failure"));
        registry.upsert("R58M1", "", "", "", "", "");
        registry.mark_failure("R58M1", "身份不符");
        let record = registry.find_by_serial("R58M1").expect("记录存在");
        assert_eq!(record.endpoints[0].fail_count, 1);
        assert_eq!(record.endpoints[0].last_error, "身份不符");
        assert!(registry.remove("R58M1"));
        assert!(registry.devices.is_empty());
    }

    #[test]
    fn save_and_load_round_trip_keeps_records() {
        let path = temp_path("roundtrip");
        let _ = fs::remove_file(&path);
        let mut registry = Registry::new(path.clone());
        registry.upsert("R58M123", "R58M123", "Galaxy_Tab", "88-a4-79-1a-2b-3c", "", "connect");
        assert!(registry.save());
        let loaded = Registry::load(path.clone());
        assert_eq!(loaded.devices.len(), 1);
        assert_eq!(loaded.devices[0].hardware_serial, "R58M123");
        assert_eq!(loaded.devices[0].macs, vec!["88:a4:79:1a:2b:3c".to_string()]);
        assert!(loaded.issues.is_empty());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn save_failure_reports_reason_instead_of_silently_false() {
        let blocker = std::env::temp_dir().join(format!(
            "padlend-registry-blocked-{}.json",
            std::process::id()
        ));
        fs::write(&blocker, "占位：让 devices.json 的父路径变成文件").expect("写占位文件");
        let mut registry = Registry::new(blocker.join("devices.json"));
        let err = registry
            .save_checked()
            .expect_err("父路径是文件时必须报错");
        assert!(err.contains("创建设备记录目录"), "错误要说明原因：{err}");
        assert!(!registry.save(), "save 保留旧的布尔接口");
        let _ = fs::remove_file(&blocker);
    }

    #[test]
    fn load_of_corrupt_file_rebuilds_and_backs_up() {
        let path = temp_path("corrupt");
        let _ = fs::remove_file(&path);
        fs::write(&path, "{not json").expect("写文件");
        let loaded = Registry::load(path.clone());
        assert!(loaded.devices.is_empty());
        assert!(loaded.needs_rebuild);
        assert!(loaded.issues[0].contains("损坏"));
        let _ = fs::remove_file(path);
        // 清理备份
        for entry in fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("padlend-registry-corrupt-") && name.contains(".bad-") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    #[test]
    fn import_legacy_skips_known_serials_and_attaches_macs() {
        let mut registry = Registry::new(temp_path("legacy"));
        registry.upsert("R58M123", "R58M123", "", "", "", "");
        let imported = registry.import_legacy(
            "R58M123",
            &["R58M123".to_string(), "ABC:5555".to_string()],
            &[("ABC:5555".to_string(), "88-A4-79-1A-2B-3C".to_string())],
        );
        assert_eq!(imported, 1);
        let record = registry.find_by_serial("ABC:5555").expect("导入记录");
        assert_eq!(record.endpoints[0].source, "legacy");
        assert_eq!(record.macs, vec!["88:a4:79:1a:2b:3c".to_string()]);
    }

    #[test]
    fn rename_endpoint_merges_the_record_holding_the_new_port() {
        let mut registry = Registry::new(temp_path("rename-merge"));
        let id = registry
            .upsert("10.210.247.159:42263", "R58M123", "CGA-W00", "", "", "connect")
            .expect("应插入");
        // 新端口先被扫描建成一条没有身份的临时记录。
        registry.upsert("10.210.247.159:44667", "", "CGA W00", "", "", "scan");
        assert_eq!(registry.devices.len(), 2);
        let renamed = registry
            .rename_endpoint("10.210.247.159:42263", "10.210.247.159:44667", "", "locate")
            .expect("同主机应合并而不是拒绝");
        assert_eq!(renamed, id);
        assert_eq!(registry.devices.len(), 1);
        let record = registry.find_by_id(&id).expect("记录存在");
        assert_eq!(record.hardware_serial, "R58M123");
        assert!(record
            .endpoints
            .iter()
            .any(|endpoint| endpoint.serial == "10.210.247.159:44667"));
    }

    #[test]
    fn adopt_live_endpoint_updates_the_old_record_in_place() {
        let mut registry = Registry::new(temp_path("adopt"));
        let id = registry
            .upsert("10.210.247.159:42263", "R58M123", "CGA-W00", "", "", "connect")
            .expect("应插入");
        let adopted = registry.adopt_live_endpoint("10.210.247.159:44667", "CGA W00", &[]);
        assert_eq!(adopted.as_deref(), Some(id.as_str()));
        assert_eq!(registry.devices.len(), 1);
        let record = registry.find_by_id(&id).expect("记录存在");
        assert!(record
            .endpoints
            .iter()
            .any(|endpoint| endpoint.serial == "10.210.247.159:44667"));
        // 旧端口留在别名里，布局迁移还能用。
        assert!(record.endpoints.iter().any(|endpoint| endpoint
            .aliases
            .iter()
            .any(|alias| alias == "10.210.247.159:42263")));
    }

    #[test]
    fn adopt_live_endpoint_leaves_a_still_online_sibling_alone() {
        let mut registry = Registry::new(temp_path("adopt-online"));
        registry.upsert("10.210.247.159:42263", "R58M123", "CGA-W00", "", "", "connect");
        assert!(registry
            .adopt_live_endpoint(
                "10.210.247.159:44667",
                "CGA W00",
                &["10.210.247.159:42263".to_string()]
            )
            .is_none());
    }

    #[test]
    fn merge_duplicates_folds_the_same_tablet_on_one_host() {
        let mut registry = Registry::new(temp_path("dedupe"));
        registry.upsert("10.210.247.159:42263", "R58M123", "CGA-W00", "", "", "connect");
        registry.upsert("10.210.247.159:44667", "", "CGA W00", "", "", "scan");
        assert_eq!(registry.devices.len(), 2);
        assert_eq!(registry.merge_duplicates(), 1);
        assert_eq!(registry.devices.len(), 1);
        let record = &registry.devices[0];
        assert_eq!(record.hardware_serial, "R58M123");
        assert_eq!(record.endpoints.len(), 2);
    }

    #[test]
    fn merge_duplicates_keeps_different_hosts_apart() {
        let mut registry = Registry::new(temp_path("dedupe-hosts"));
        registry.upsert("10.0.0.7:5555", "", "CGA-W00", "", "", "scan");
        registry.upsert("10.0.0.8:5555", "", "CGA-W00", "", "", "scan");
        assert_eq!(registry.merge_duplicates(), 0);
        assert_eq!(registry.devices.len(), 2);
    }

    #[test]
    fn mark_failure_truncates_multibyte_detail_without_panicking() {
        let mut registry = Registry::new(temp_path("failure-utf8"));
        registry.upsert("10.0.0.7:5555", "R58M123", "CGA-W00", "", "", "connect");
        let detail = "硬件序列号不符：".to_string() + &"中".repeat(400);
        registry.mark_failure("10.0.0.7:5555", &detail);
        let endpoint = &registry.devices[0].endpoints[0];
        assert_eq!(endpoint.fail_count, 1);
        assert_eq!(endpoint.last_error.chars().count(), 300);
        assert!(endpoint.last_error.starts_with("硬件序列号不符："));
    }

    #[test]
    fn rename_endpoint_keeps_exactly_one_target_endpoint() {
        let mut registry = Registry::new(temp_path("rename-dedupe"));
        let id = registry
            .upsert("10.0.0.7:1111", "R58M123", "CGA-W00", "", "", "connect")
            .expect("应插入");
        // 同一记录里已经同时有旧端口与新端口（例如扫描先认领了新端口）。
        registry.upsert("10.0.0.7:2222", "R58M123", "CGA-W00", "", "", "scan");
        let renamed = registry
            .rename_endpoint("10.0.0.7:1111", "10.0.0.7:2222", "", "locate")
            .expect("应改名");
        assert_eq!(renamed, id);
        let record = registry.find_by_id(&id).expect("记录存在");
        assert_eq!(
            record.endpoints.iter().filter(|endpoint| endpoint.serial == "10.0.0.7:2222").count(),
            1,
            "同一记录不能留下重复的 target 端点"
        );
        let endpoint = record.endpoint("10.0.0.7:2222").expect("目标端点");
        assert!(endpoint.aliases.iter().any(|alias| alias == "10.0.0.7:1111"));
    }

    #[test]
    fn rename_endpoint_promotes_hardware_identity_when_merging() {
        let mut registry = Registry::new(temp_path("rename-promote"));
        // 临时记录先占着旧端口，有硬件身份的记录占着新端口。
        registry.upsert("10.0.0.7:1111", "", "CGA-W00", "", "", "scan");
        let identity = registry
            .upsert("10.0.0.7:2222", "R58M123", "CGA-W00", "", "", "connect")
            .expect("应插入");
        let renamed = registry
            .rename_endpoint("10.0.0.7:1111", "10.0.0.7:2222", "", "locate")
            .expect("同主机应合并");
        assert_eq!(renamed, identity);
        assert_eq!(registry.devices.len(), 1);
        let record = &registry.devices[0];
        assert_eq!(record.hardware_serial, "R58M123");
        assert_eq!(record.id, "hw:r58m123");
        assert_eq!(
            record.endpoints.iter().filter(|endpoint| endpoint.serial == "10.0.0.7:2222").count(),
            1
        );
    }

    #[test]
    fn endpoint_from_dict_rejects_wrapped_port() {
        let endpoint = Endpoint::from_dict(&json!({
            "serial": "10.0.0.7:5555",
            "port": 70000
        }));
        assert_eq!(endpoint.port, 5555);
        let endpoint = Endpoint::from_dict(&json!({
            "serial": "USB123",
            "port": 70000
        }));
        assert_eq!(endpoint.port, 0);
    }

    #[test]
    fn load_marks_non_array_devices_as_needing_rebuild() {
        let path = temp_path("bad-shape");
        let _ = fs::remove_file(&path);
        fs::write(&path, r#"{"version":1,"devices":"oops"}"#).expect("写文件");
        let loaded = Registry::load(path.clone());
        assert!(loaded.devices.is_empty());
        assert!(loaded.needs_rebuild);
        assert!(loaded.issues.iter().any(|issue| issue.contains("格式不正确")));
        let _ = fs::remove_file(path);
    }
}
