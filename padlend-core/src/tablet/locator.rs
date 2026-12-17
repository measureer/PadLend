//! 启动时查找上次连接的平板（对应 tablet/locator.py，0.3.13）。
//!
//! 无线调试的两个东西都会变：路由器可能给平板换了局域网 IP，平板重启后
//! 「无线调试」的端口也会重新随机分配。只按上次的 ip:port 去连，经常会
//! 明明在同一个 Wi-Fi 里却报「离线」。
//!
//! 这里的思路是三层递进：
//!
//! 1. 先用上次记下的地址做一次 TCP 连接（端口能连上基本就说明 adb 还在）；
//! 2. 连不上就查 mDNS——无线调试会通过 mDNS 广播当前端口。优先用
//!    adb mdns services；Windows 上 adb 常常没有 mDNS 守护进程，这时退回
//!    tablet::mdns::discover 直接查询，同一个 IP 换了端口也能找到；
//! 3. IP 也变了的话，用上次记下的 MAC 在系统 ARP 邻居表里找它现在挂在哪个
//!    地址上；找到 IP 后再回头查 mDNS 有没有对应端口。
//!
//! 三层都失败才算离线。查询函数全部可注入，便于单测。

use std::collections::BTreeMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::tablet::mdns::{self, MdnsService};

/// 上次的地址仍然在线。
pub const STATUS_ONLINE: &str = "online";
/// 找到了，但地址/端口变了。
pub const STATUS_MOVED: &str = "moved";
/// 找到了 IP，但无线调试端口未知。
pub const STATUS_NO_PORT: &str = "no_port";
/// 局域网里找不到。
pub const STATUS_OFFLINE: &str = "offline";

/// 无线调试的连接服务；配对服务是另一个名字，不能用它来 connect。
const ADB_CONNECT_SERVICE: &str = "_adb-tls-connect._tcp";
/// ARP 查询的命令超时（秒）。
const ARP_TIMEOUT_S: f64 = 5.0;
/// adb over TCP 的老默认端口（`adb tcpip 5555`）。
pub const WIRELESS_LEGACY_PORT: u16 = 5555;
/// Android 无线调试的端口由系统临时端口分配（Linux ephemeral range）。
pub const WIRELESS_PORT_RANGE: (u16, u16) = (32_768, 60_999);
/// 端口扫描的并发线程数：单个 IP 的整个端口段要在一两秒内扫完。
const SCAN_WORKERS: usize = 256;
/// 端口扫描时单次 TCP 连接的超时（秒）；局域网内基本是 RST，几十毫秒足够。
const SCAN_TCP_TIMEOUT: f64 = 0.04;

/// 查找结论的状态（对应 Python 的四个 STATUS_* 字符串常量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocateStatus {
    /// 原地址可用。
    Online,
    /// 找到了新地址。
    Moved,
    /// 找到 IP、缺端口。
    NoPort,
    /// 找不到。
    Offline,
}

impl LocateStatus {
    /// 冻结的字符串值（与 Python 的 STATUS_* 一致，GUI 与诊断包按它判断）。
    pub fn as_str(self) -> &'static str {
        match self {
            LocateStatus::Online => STATUS_ONLINE,
            LocateStatus::Moved => STATUS_MOVED,
            LocateStatus::NoPort => STATUS_NO_PORT,
            LocateStatus::Offline => STATUS_OFFLINE,
        }
    }
}

/// 一次查找的结论；detail 是可以直接显示给用户的中文句子。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Located {
    /// 结论状态。
    pub status: Option<LocateStatus>,
    /// 可用的 adb serial（离线时为空）。
    pub address: String,
    /// 定位到的 IP。
    pub ip: String,
    /// 定位到的端口（0 = 未知）。
    pub port: u16,
    /// 规范化后的 MAC。
    pub mac: String,
    /// 给用户看的说明。
    pub detail: String,
}

impl Located {
    /// 是否可以直接连接。
    pub fn online(&self) -> bool {
        self.status == Some(LocateStatus::Online)
    }

    /// 至少 IP 上找到了，只是可能缺端口。
    pub fn reachable(&self) -> bool {
        matches!(
            self.status,
            Some(LocateStatus::Online) | Some(LocateStatus::Moved) | Some(LocateStatus::NoPort)
        )
    }

    /// 冻结的字符串状态（None 视为 offline，与 Python 默认值一致）。
    pub fn status_str(&self) -> &'static str {
        self.status.unwrap_or(LocateStatus::Offline).as_str()
    }
}

/// 拆出 (host, port)，支持 IPv4、主机名、[IPv6]:port 与裸 IPv6。
///
/// 无线调试在 VPN/异地组网下可能是主机名或 IPv6，不能只按第一个冒号切。
/// 没有端口时按 adb 的老默认 5555 处理；非法端口也回退 5555。
pub fn split_address(address: &str) -> (String, u16) {
    let text = address.trim();
    if text.is_empty() {
        return (String::new(), 0);
    }

    let mut host = text.to_string();
    let mut port_text = String::new();
    if text.starts_with('[') {
        let Some(close) = text.find(']') else {
            return (String::new(), 0);
        };
        host = text[1..close].trim().to_string();
        let rest = text[close + 1..].trim();
        if let Some(stripped) = rest.strip_prefix(':') {
            port_text = stripped.trim().to_string();
        }
    } else if text.matches(':').count() == 1 {
        let mut parts = text.splitn(2, ':');
        host = parts.next().unwrap_or_default().trim().to_string();
        port_text = parts.next().unwrap_or_default().to_string();
    } else if text.matches(':').count() >= 2 {
        // 裸 IPv6：没有方括号时无法区分末尾数字是地址一部分还是端口，
        // 统一按默认端口处理；用户要指定端口请用 [addr]:port。
        host = text.to_string();
    }
    if host.is_empty() {
        return (String::new(), 0);
    }
    if !port_text.is_empty() && port_text.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Ok(value) = port_text.parse::<u32>() {
            if value > 0 && value < 65_536 {
                return (host, value as u16);
            }
        }
    }
    (host, 5555)
}

/// (host, port) → adb serial；IPv6 必须带方括号才能和端口共存。
pub fn format_address(host: &str, port: u16) -> String {
    let clean = host.trim();
    if clean.is_empty() || port == 0 {
        return String::new();
    }
    if clean.contains(':') && !clean.starts_with('[') {
        return format!("[{clean}]:{port}");
    }
    format!("{clean}:{port}")
}

/// 统一成小写冒号分隔；88-A4-79-... 与 88:a4:79:... 等价。
pub fn normalize_mac(value: &str) -> String {
    let lowered = value.trim().to_lowercase().replace('-', ":");
    let mut collapsed = String::with_capacity(lowered.len());
    let mut last_was_colon = false;
    for ch in lowered.chars() {
        if ch == ':' {
            if last_was_colon {
                continue;
            }
            last_was_colon = true;
        } else {
            last_was_colon = false;
        }
        collapsed.push(ch);
    }
    if is_mac(&collapsed) {
        collapsed
    } else {
        String::new()
    }
}

/// 严格校验 aa:bb:cc:dd:ee:ff（小写，长度 17）。
fn is_mac(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 17 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        if index % 3 == 2 {
            if *byte != b':' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase() {
            return false;
        }
    }
    true
}

/// 这个地址现在是否接受连接（不依赖 adb，避免触发 adb server 启动）。
pub fn tcp_open(ip: &str, port: u16, timeout: f64) -> bool {
    if ip.is_empty() || port == 0 {
        return false;
    }
    let budget = if timeout > 0.0 { timeout } else { 0.001 };
    let duration = Duration::from_secs_f64(budget);
    let addresses = match (ip, port).to_socket_addrs() {
        Ok(addresses) => addresses,
        Err(_) => return false,
    };
    for address in addresses {
        if TcpStream::connect_timeout(&address, duration).is_ok() {
            return true;
        }
    }
    false
}

/// 从 adb mdns services 的输出里抽出 (ip, port) 列表。
///
/// service 非空时只保留包含该服务名的行（例如 _adb-tls-connect._tcp），
/// 避免把配对端口当成连接端口。
pub fn parse_mdns(lines: &[String], service: Option<&str>) -> Vec<(String, u16)> {
    let wanted = service
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.')
        .to_lowercase();
    let mut found: Vec<(String, u16)> = Vec::new();
    for line in lines {
        if !wanted.is_empty() && !line.to_lowercase().contains(&wanted) {
            continue;
        }
        for (host, port) in find_ipv4_pairs(line) {
            if port > 0 && !found.iter().any(|(h, p)| *h == host && *p == port) {
                found.push((host, port));
            }
        }
    }
    found
}

/// 扫描文本里所有 IPv4:port 形式的片段（对应 Python 的 _IPV4 正则）。
fn find_ipv4_pairs(text: &str) -> Vec<(String, u16)> {
    let bytes = text.as_bytes();
    let mut found: Vec<(String, u16)> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        match parse_ipv4_pair_at(bytes, index) {
            Some((host, port, end)) => {
                found.push((host, port));
                index = end;
            }
            None => index += 1,
        }
    }
    found
}

/// 从 index 处尝试解析 a.b.c.d:port；成功返回 (host, port, 结束偏移)。
fn parse_ipv4_pair_at(bytes: &[u8], index: usize) -> Option<(String, u16, usize)> {
    let (octets, mut cursor) = parse_ipv4_at(bytes, index)?;
    if cursor >= bytes.len() || bytes[cursor] != b':' {
        return None;
    }
    cursor += 1;
    let start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && cursor - start < 5 {
        cursor += 1;
    }
    if cursor == start {
        return None;
    }
    let port: u32 = std::str::from_utf8(&bytes[start..cursor])
        .ok()?
        .parse()
        .ok()?;
    if port == 0 || port > 65_535 {
        return None;
    }
    Some((octets, port as u16, cursor))
}

/// 解析 a.b.c.d（每段 1..=3 位，贪心带回溯），返回 (点分字符串, 结束偏移)。
fn parse_ipv4_at(bytes: &[u8], index: usize) -> Option<(String, usize)> {
    let mut cursor = index;
    let mut octets: Vec<&[u8]> = Vec::with_capacity(4);
    for group in 0..4 {
        if group > 0 {
            if cursor >= bytes.len() || bytes[cursor] != b'.' {
                return None;
            }
            cursor += 1;
        }
        // 贪心：先试 3 位，再 2 位、1 位（与正则的回溯结果一致）。
        let mut matched = None;
        for length in (1..=3).rev() {
            if cursor + length > bytes.len() {
                continue;
            }
            let slice = &bytes[cursor..cursor + length];
            if slice.iter().all(|byte| byte.is_ascii_digit()) && slice[0].is_ascii_digit() {
                matched = Some(slice);
                break;
            }
        }
        let slice = matched?;
        octets.push(slice);
        cursor += slice.len();
    }
    let host = octets
        .iter()
        .map(|slice| std::str::from_utf8(slice).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(".");
    Some((host, cursor))
}

/// 发现无线调试服务，保留 TXT 里的 serial/model。
///
/// adb mdns services 的原始行没有 TXT 字段，但能给出当前端口；直接 mDNS
/// 查询（Windows 上更常见）则能拿到硬件序列号。
///
/// P1-15：两路必须合并，不能「adb 有结果就直接返回」。`adb mdns services` 的输出
/// 只有「实例名 / 服务类型 / 地址」三列，硬件序列号只存在于直接 mDNS 查询的 TXT
/// 记录里；旧实现在 adb 那一路一旦有结果就提前返回，构造出的 `MdnsService.serial`
/// 永远是空串，`locate_with` 里「换 IP 后按硬件序列号找回」于是永不命中
/// （PITFALLS 1.6 记录过同一个 bug，见 locator.py:153）。现在两路都跑：同 ip:port
/// 用 TXT 补全 serial/model，只有 adb 那一路才有的候选原样保留。
///
/// 代价：adb 有结果时也要等一次直接查询（最多 timeout 秒）。调用点在断线重定位的
/// 10s 循环里（service/engine.rs 的 relocate_wireless），不在热路径上。
pub fn discovered_mdns(
    adb_mdns: Option<&dyn Fn() -> Vec<String>>,
    timeout: f64,
) -> Vec<MdnsService> {
    discovered_mdns_with(adb_mdns, timeout, &mdns::discover)
}

/// [discovered_mdns] 的可注入版本：discover 是直接 mDNS 查询（测试替换成假查询）。
fn discovered_mdns_with(
    adb_mdns: Option<&dyn Fn() -> Vec<String>>,
    timeout: f64,
    discover: &dyn Fn(f64) -> Vec<MdnsService>,
) -> Vec<MdnsService> {
    let mut found: Vec<MdnsService> = Vec::new();
    if let Some(query) = adb_mdns {
        let lines = query();
        for (ip, port) in parse_mdns(&lines, Some(ADB_CONNECT_SERVICE)) {
            push_mdns_service(
                &mut found,
                MdnsService {
                    ip,
                    port,
                    ..MdnsService::default()
                },
            );
        }
    }
    for item in discover(timeout) {
        push_mdns_service(&mut found, item);
    }
    found
}

/// 按 ip:port 去重；重复时用后到的 TXT 信息补全前一条（serial/model/target/name）。
fn push_mdns_service(found: &mut Vec<MdnsService>, item: MdnsService) {
    if let Some(existing) = found
        .iter_mut()
        .find(|other| other.ip == item.ip && other.port == item.port)
    {
        if existing.serial.is_empty() {
            existing.serial = item.serial;
        }
        if existing.model.is_empty() {
            existing.model = item.model;
        }
        if existing.name.is_empty() {
            existing.name = item.name;
        }
        if existing.target.is_empty() {
            existing.target = item.target;
        }
        return;
    }
    found.push(item);
}

/// 兼容旧调用方：只返回 (ip, port)。
pub fn discovered_services(
    adb_mdns: Option<&dyn Fn() -> Vec<String>>,
    timeout: f64,
) -> Vec<(String, u16)> {
    discovered_mdns(adb_mdns, timeout)
        .into_iter()
        .map(|item| (item.ip, item.port))
        .collect()
}

/// 在已知服务列表里按 IP 找端口；找不到返回 0。
pub fn mdns_port_for(ip: &str, services: &[(String, u16)]) -> u16 {
    services
        .iter()
        .find(|(host, _)| host == ip)
        .map(|(_, port)| *port)
        .unwrap_or(0)
}

/// 系统 ARP 邻居表：MAC（统一格式）→ IP（真实 subprocess，单独隔离）。
pub fn arp_table() -> BTreeMap<String, String> {
    let output = run_arp();
    match output {
        Some(bytes) => parse_arp(&bytes),
        None => BTreeMap::new(),
    }
}

/// 跑 arp -a；失败返回 None（对应 Python 的 try/except）。
fn run_arp() -> Option<Vec<u8>> {
    use std::process::{Command, Stdio};
    let mut command = Command::new("arp");
    command.arg("-a");
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    // stderr 不参与解析；用 null 免得子进程写满管道后在 try_wait 循环里死锁。
    command.stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("[tablet.locator] arp -a failed: {error}");
            return None;
        }
    };
    let stdout = child.stdout.take();
    // 必须并发抽干 stdout：输出超过管道缓冲时子进程会阻塞在写端，永远不退出。
    let reader = stdout.map(|mut stream| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer: Vec<u8> = Vec::new();
            let _ = stream.read_to_end(&mut buffer);
            buffer
        })
    });
    let deadline = std::time::Instant::now()
        + Duration::from_secs_f64(ARP_TIMEOUT_S.max(0.001));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(reader) = reader {
                        let _ = reader.join();
                    }
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(reader) = reader {
                    let _ = reader.join();
                }
                return None;
            }
        }
    }
    let buffer = reader
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    Some(buffer)
}

/// 解析 arp -a 的输出（纯函数；中文 Windows 的 GBK 页头按替换解码）。
pub fn parse_arp(output: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(output);
    let mut table: BTreeMap<String, String> = BTreeMap::new();
    for line in text.split(['\r', '\n']) {
        let Some((ip, mac)) = parse_arp_line(line) else {
            continue;
        };
        let mac = normalize_mac(&mac);
        if mac.is_empty() || ip == "0.0.0.0" || ip == "255.255.255.255" {
            continue;
        }
        table.entry(mac).or_insert(ip);
    }
    table
}

/// 在一行里找 IPv4 + 8-8-8-8-8-8 形式的 MAC。
fn parse_arp_line(line: &str) -> Option<(String, String)> {
    let bytes = line.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        if let Some((ip, end)) = parse_ipv4_at(bytes, index) {
            let mut cursor = end;
            let spaces_start = cursor;
            while cursor < bytes.len() && (bytes[cursor] as char).is_whitespace() {
                cursor += 1;
            }
            if cursor > spaces_start {
                if let Some(mac) = parse_dashed_mac_at(bytes, cursor) {
                    return Some((ip, mac));
                }
            }
            index = end;
        } else {
            index += 1;
        }
    }
    None
}

/// 解析 aa-bb-cc-dd-ee-ff。
fn parse_dashed_mac_at(bytes: &[u8], index: usize) -> Option<String> {
    if index + 17 > bytes.len() {
        return None;
    }
    let slice = &bytes[index..index + 17];
    for (offset, byte) in slice.iter().enumerate() {
        if offset % 3 == 2 {
            if *byte != b'-' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(String::from_utf8_lossy(slice).into_owned())
}

/// 按 MAC 在邻居表里找 IP。
pub fn find_ip_by_mac(mac: &str, table: &BTreeMap<String, String>) -> String {
    let wanted = normalize_mac(mac);
    if wanted.is_empty() {
        return String::new();
    }
    table.get(&wanted).cloned().unwrap_or_default()
}

/// 按「原地址 → mDNS → MAC/ARP → 离线」的顺序找上次那台平板。
///
/// hardware_serial 来自设备注册表。mDNS TXT 里的 serial 是硬件序列号，
/// 在路由器换 IP 后仍不变，因此它的优先级高于「同 IP 换端口」；MAC/ARP
/// 只在没有 mDNS 信息时兜底。
pub fn locate(
    address: &str,
    mac: &str,
    hardware_serial: &str,
    services: Option<&dyn Fn() -> Vec<String>>,
    mdns_lookup: Option<&dyn Fn() -> Vec<MdnsService>>,
    arp: Option<&dyn Fn() -> BTreeMap<String, String>>,
    timeout: f64,
) -> Located {
    locate_with(
        address,
        mac,
        hardware_serial,
        services,
        mdns_lookup,
        arp,
        timeout,
        &tcp_open,
    )
}

/// [locate] 的可注入版本：tcp 用来判断地址是否可达（测试替换成假探针）。
#[allow(clippy::too_many_arguments)]
pub fn locate_with(
    address: &str,
    mac: &str,
    hardware_serial: &str,
    services: Option<&dyn Fn() -> Vec<String>>,
    mdns_lookup: Option<&dyn Fn() -> Vec<MdnsService>>,
    arp: Option<&dyn Fn() -> BTreeMap<String, String>>,
    timeout: f64,
    tcp: &dyn Fn(&str, u16, f64) -> bool,
) -> Located {
    let (host, port) = split_address(address);
    if host.is_empty() {
        return Located {
            status: Some(LocateStatus::Offline),
            mac: normalize_mac(mac),
            detail: "还没有连接过设备".to_string(),
            ..Located::default()
        };
    }

    if tcp(&host, port, timeout) {
        let formatted = format_address(&host, port);
        return Located {
            status: Some(LocateStatus::Online),
            address: formatted.clone(),
            ip: host,
            port,
            mac: normalize_mac(mac),
            detail: format!("上次的地址 {formatted} 仍然在线"),
        };
    }

    let mut found: Vec<MdnsService> = Vec::new();
    let mut add = |item: MdnsService| {
        if item.ip.is_empty() || item.port == 0 {
            return;
        }
        if let Some(existing) = found
            .iter_mut()
            .find(|other| other.ip == item.ip && other.port == item.port)
        {
            if existing.serial.is_empty() {
                existing.serial = item.serial;
            }
            if existing.model.is_empty() {
                existing.model = item.model;
            }
            if existing.name.is_empty() {
                existing.name = item.name;
            }
            if existing.target.is_empty() {
                existing.target = item.target;
            }
            return;
        }
        found.push(item);
    };

    if let Some(query) = services {
        for (item_ip, item_port) in parse_mdns(&query(), None) {
            add(MdnsService {
                ip: item_ip,
                port: item_port,
                ..MdnsService::default()
            });
        }
    }

    if let Some(query) = mdns_lookup {
        for item in query() {
            add(item);
        }
    }

    let wanted_hw = hardware_serial.trim().to_lowercase();
    if !wanted_hw.is_empty() {
        // 统一复用 service_matches_hardware：既看 TXT serial，也看实例名里的序列号
        // （不发 TXT 的固件），并允许重名后缀 " (2)"。
        if let Some(service) = found
            .iter()
            .find(|item| service_matches_hardware(item, &wanted_hw))
            .cloned()
        {
            if tcp(&service.ip, service.port, timeout) {
                let formatted = format_address(&service.ip, service.port);
                return Located {
                    status: Some(LocateStatus::Moved),
                    address: formatted.clone(),
                    ip: service.ip,
                    port: service.port,
                    mac: normalize_mac(mac),
                    detail: format!("按硬件序列号在 mDNS 找到 {formatted}"),
                };
            }
        }
    }

    let pairs: Vec<(String, u16)> = found
        .iter()
        .map(|item| (item.ip.clone(), item.port))
        .collect();
    // 同一 IP 可能有多个候选端口：逐个 TCP 预检，不能只试第一条。
    let port_for = |ip: &str| -> Option<u16> {
        pairs
            .iter()
            .filter(|(item_ip, _)| item_ip == ip)
            .map(|(_, port)| *port)
            .find(|port| tcp(ip, *port, timeout))
    };
    if let Some(new_port) = port_for(&host) {
        return Located {
            status: Some(LocateStatus::Moved),
            address: format_address(&host, new_port),
            ip: host,
            port: new_port,
            mac: normalize_mac(mac),
            detail: format!("IP 没变，无线调试端口换成了 {new_port}"),
        };
    }

    let wanted_mac = normalize_mac(mac);
    if !wanted_mac.is_empty() {
        let mut table: BTreeMap<String, String> = BTreeMap::new();
        if let Some(query) = arp {
            table = query();
        }
        let moved_ip = find_ip_by_mac(&wanted_mac, &table);
        if !moved_ip.is_empty() {
            if moved_ip != host {
                if let Some(moved_port) = port_for(&moved_ip) {
                    return Located {
                        status: Some(LocateStatus::Moved),
                        address: format_address(&moved_ip, moved_port),
                        ip: moved_ip.clone(),
                        port: moved_port,
                        mac: wanted_mac,
                        detail: format!("IP 从 {host} 换成了 {moved_ip}，端口 {moved_port}"),
                    };
                }
                if tcp(&moved_ip, 5555, timeout) {
                    return Located {
                        status: Some(LocateStatus::Moved),
                        address: format_address(&moved_ip, 5555),
                        ip: moved_ip.clone(),
                        port: 5555,
                        mac: wanted_mac,
                        detail: format!("IP 从 {host} 换成了 {moved_ip}（端口 5555）"),
                    };
                }
                return Located {
                    status: Some(LocateStatus::NoPort),
                    address: String::new(),
                    ip: moved_ip.clone(),
                    port: 0,
                    mac: wanted_mac,
                    detail: format!("在 {moved_ip} 找到这台平板，但无线调试端口未知"),
                };
            }
            // 同 IP 换端口到传统 5555 时 ARP 仍命中这台设备：mDNS 没有候选端口也要试一次。
            if tcp(&moved_ip, 5555, timeout) {
                return Located {
                    status: Some(LocateStatus::Moved),
                    address: format_address(&moved_ip, 5555),
                    ip: moved_ip.clone(),
                    port: 5555,
                    mac: wanted_mac,
                    detail: format!("IP 没变，无线调试端口 5555 可连接"),
                };
            }
        }
    }

    Located {
        status: Some(LocateStatus::Offline),
        ip: host,
        port,
        mac: wanted_mac,
        detail: "在局域网里找不到这台平板".to_string(),
        address: String::new(),
    }
}

/// mDNS 广播是不是这台平板：先比 TXT 里的硬件序列号，再退回服务实例名。
///
/// Android 11+ 的实例名形如 `adb-<硬件序列号>-<随机后缀>._adb-tls-connect._tcp`；
/// 少数固件不发 TXT serial，但实例名里仍然带着序列号，所以两种都要认。
pub fn service_matches_hardware(service: &MdnsService, hardware_serial: &str) -> bool {
    let wanted = hardware_serial.trim().to_lowercase();
    if wanted.is_empty() {
        return false;
    }
    if service.serial.trim().to_lowercase() == wanted {
        return true;
    }
    let name = service.name.trim().to_lowercase();
    let needle = format!("adb-{wanted}");
    // 实例名是 adb-<序列号>-<随机后缀>；要求序列号后面紧跟分隔符，
    // 否则 9YSGY... 会把 9YSGY...1 当成同一台设备。
    match name.find(&needle) {
        Some(index) => {
            let rest = &name[index + needle.len()..];
            if rest.is_empty() || rest.starts_with('-') || rest.starts_with('.') {
                return true;
            }
            // Android 17 的 mDNS 重名实例会带 " (2)" 这类后缀：
            // adb-<序列号> (2)._adb-tls-connect._tcp。
            let Some(after) = rest.strip_prefix(" (") else {
                return false;
            };
            let Some(close) = after.find(')') else {
                return false;
            };
            let digits = &after[..close];
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return false;
            }
            let tail = &after[close + 1..];
            tail.is_empty() || tail.starts_with('-') || tail.starts_with('.')
        }
        None => false,
    }
}

/// 没有可用的历史无线地址时，只按硬件序列号在 mDNS 里找这台平板的无线端点。
///
/// 这是"只用 USB 连过一次、随后拔掉 USB"的场景：注册表里只有 USB 序列号，
/// 但硬件序列号在 mDNS 广播里不变，可以据此把新无线端点对回同一台设备。
pub fn locate_by_hardware(
    hardware_serial: &str,
    mdns_lookup: Option<&dyn Fn() -> Vec<MdnsService>>,
    timeout: f64,
    tcp: &dyn Fn(&str, u16, f64) -> bool,
) -> Located {
    let wanted = hardware_serial.trim().to_lowercase();
    let mut located = Located {
        status: Some(LocateStatus::Offline),
        detail: if wanted.is_empty() {
            "没有硬件序列号，无法按序列号发现无线端点".to_string()
        } else {
            "局域网里没有这台平板的 mDNS 广播".to_string()
        },
        ..Located::default()
    };
    if wanted.is_empty() {
        return located;
    }
    let services = mdns_lookup.map(|query| query()).unwrap_or_default();
    for item in &services {
        if item.port == 0 || item.ip.is_empty() || !service_matches_hardware(item, &wanted) {
            continue;
        }
        if !tcp(&item.ip, item.port, timeout) {
            continue;
        }
        located.status = Some(LocateStatus::Moved);
        located.address = format_address(&item.ip, item.port);
        located.ip = item.ip.clone();
        located.port = item.port;
        located.detail = format!("按硬件序列号在 mDNS 找到 {}", located.address);
        return located;
    }
    located
}

/// 对一台设备已知的 IP 做无线调试端口扫描（只扫这台设备的地址，不扫网段）。
///
/// 顺序：先试历史端口与 5555（一次 TCP + 一次 adb 握手），都没有再并发扫
/// Android 的临时端口段；`probe` 负责真正的 adb 握手，避免把随便一个开着的
/// 端口当成无线调试。总耗时受 `budget` 限制。
pub fn scan_wireless_ports(
    ip: &str,
    prefer: &[u16],
    budget: f64,
    tcp: &(dyn Fn(&str, u16, f64) -> bool + Sync),
    probe: &(dyn Fn(&str, u16) -> bool + Sync),
) -> Option<u16> {
    scan_ports_with(
        ip,
        prefer,
        WIRELESS_PORT_RANGE,
        budget,
        SCAN_WORKERS,
        SCAN_TCP_TIMEOUT,
        tcp,
        probe,
    )
}

/// [scan_wireless_ports] 的可注入版本：范围、并发数、超时都能在单测里收小。
#[allow(clippy::too_many_arguments)]
pub fn scan_ports_with(
    ip: &str,
    prefer: &[u16],
    range: (u16, u16),
    budget: f64,
    workers: usize,
    tcp_timeout: f64,
    tcp: &(dyn Fn(&str, u16, f64) -> bool + Sync),
    probe: &(dyn Fn(&str, u16) -> bool + Sync),
) -> Option<u16> {
    if ip.trim().is_empty() {
        return None;
    }
    let budget = if budget > 0.0 { budget } else { 0.001 };
    let deadline = Instant::now() + Duration::from_secs_f64(budget);
    let timeout = if tcp_timeout > 0.0 { tcp_timeout } else { 0.01 };

    // 第一层：历史端口 + 5555，命中就不必扫端口段。
    let mut tried: Vec<u16> = Vec::new();
    for port in prefer
        .iter()
        .copied()
        .chain(std::iter::once(WIRELESS_LEGACY_PORT))
    {
        if port == 0 || tried.contains(&port) {
            continue;
        }
        tried.push(port);
        if Instant::now() >= deadline {
            return None;
        }
        if tcp(ip, port, timeout.min(0.3)) && probe(ip, port) {
            return Some(port);
        }
    }

    let (start, end) = range;
    if start == 0 || end < start {
        return None;
    }
    let cursor = AtomicU32::new(u32::from(start));
    let stop = u32::from(end) + 1;
    let found: Mutex<Option<u16>> = Mutex::new(None);
    // adb 握手串行执行：同一次扫描最多只有一条 adb connect 在跑，别把 adb server 打满。
    let handshake = Mutex::new(());
    let workers = workers.clamp(1, 512);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if Instant::now() >= deadline {
                    break;
                }
                if found
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .is_some()
                {
                    break;
                }
                let value = cursor.fetch_add(1, Ordering::Relaxed);
                if value >= stop {
                    break;
                }
                let port = value as u16;
                if tried.contains(&port) || !tcp(ip, port, timeout) {
                    continue;
                }
                let _guard = handshake.lock().unwrap_or_else(|error| error.into_inner());
                if found
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .is_some()
                {
                    break;
                }
                if probe(ip, port) {
                    *found.lock().unwrap_or_else(|error| error.into_inner()) = Some(port);
                    break;
                }
            });
        }
    });
    found.into_inner().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    // 逐条对应 tests/test_locator.py

    fn always(value: bool) -> impl Fn(&str, u16, f64) -> bool {
        move |_ip: &str, _port: u16, _timeout: f64| value
    }

    #[test]
    fn split_address_handles_port_and_fallbacks() {
        assert_eq!(split_address("192.168.1.8:37495"), ("192.168.1.8".to_string(), 37495));
        assert_eq!(split_address("192.168.1.8"), ("192.168.1.8".to_string(), 5555));
        assert_eq!(split_address(" 192.168.1.8:abc "), ("192.168.1.8".to_string(), 5555));
        assert_eq!(split_address("192.168.1.8:70000"), ("192.168.1.8".to_string(), 5555));
        assert_eq!(split_address(":5555"), (String::new(), 0));
        assert_eq!(split_address(""), (String::new(), 0));
    }

    #[test]
    fn split_address_handles_ipv6_and_hostnames() {
        assert_eq!(split_address("[fd7a::1]:5555"), ("fd7a::1".to_string(), 5555));
        assert_eq!(split_address("[fd7a::1]"), ("fd7a::1".to_string(), 5555));
        assert_eq!(split_address("fd7a::1"), ("fd7a::1".to_string(), 5555));
        assert_eq!(split_address("tablet.local"), ("tablet.local".to_string(), 5555));
        assert_eq!(format_address("fd7a::1", 5555), "[fd7a::1]:5555");
        assert_eq!(format_address("192.168.1.8", 5555), "192.168.1.8:5555");
        assert_eq!(format_address("", 5555), "");
        assert_eq!(format_address("1.2.3.4", 0), "");
    }

    #[test]
    fn normalize_mac_accepts_dashes() {
        assert_eq!(normalize_mac("88-A4-79-1A-2B-3C"), "88:a4:79:1a:2b:3c");
        assert_eq!(normalize_mac("88:a4:79:1a:2b:3c"), "88:a4:79:1a:2b:3c");
        assert_eq!(normalize_mac("nope"), "");
        assert_eq!(normalize_mac(""), "");
    }

    #[test]
    fn parse_mdns_and_port_lookup() {
        let lines = vec![
            "List of discovered mdns services".to_string(),
            "adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string(),
            "adb-XYZ._adb-tls-pairing._tcp\t192.168.1.9:37000".to_string(),
            "adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string(),
        ];
        let services = parse_mdns(&lines, None);
        assert_eq!(
            services,
            vec![
                ("192.168.1.8".to_string(), 41234),
                ("192.168.1.9".to_string(), 37000)
            ]
        );
        assert_eq!(mdns_port_for("192.168.1.8", &services), 41234);
        assert_eq!(mdns_port_for("10.0.0.1", &services), 0);
    }

    #[test]
    fn parse_mdns_can_filter_to_connect_service() {
        let lines = vec![
            "adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string(),
            "adb-XYZ._adb-tls-pairing._tcp\t192.168.1.9:37000".to_string(),
        ];
        assert_eq!(
            parse_mdns(&lines, Some("_adb-tls-connect._tcp")),
            vec![("192.168.1.8".to_string(), 41234)]
        );
    }

    #[test]
    fn locate_reports_online_when_address_answers() {
        let found = locate_with(
            "192.168.1.8:37495",
            "",
            "",
            None,
            None,
            None,
            1.5,
            &always(true),
        );
        assert_eq!(found.status, Some(LocateStatus::Online));
        assert_eq!(found.address, "192.168.1.8:37495");
        assert!(found.detail.contains("仍然在线"));
    }

    #[test]
    fn locate_follows_a_new_port_from_mdns() {
        let tcp = |ip: &str, port: u16, _timeout: f64| (ip, port) == ("192.168.1.8", 41234);
        let services = || vec!["192.168.1.8:41234".to_string()];
        let found = locate_with(
            "192.168.1.8:37495",
            "",
            "",
            Some(&services),
            None,
            None,
            1.5,
            &tcp,
        );
        assert_eq!(found.status, Some(LocateStatus::Moved));
        assert_eq!(found.address, "192.168.1.8:41234");
    }

    #[test]
    fn locate_follows_a_new_port_from_direct_mdns() {
        let tcp = |ip: &str, port: u16, _timeout: f64| (ip, port) == ("192.168.1.8", 44803);
        let lookup = || {
            vec![MdnsService {
                ip: "192.168.1.8".to_string(),
                port: 44803,
                ..MdnsService::default()
            }]
        };
        let found = locate_with(
            "192.168.1.8:37495",
            "",
            "",
            None,
            Some(&lookup),
            None,
            1.5,
            &tcp,
        );
        assert_eq!(found.status, Some(LocateStatus::Moved));
        assert_eq!(found.address, "192.168.1.8:44803");
    }

    #[test]
    fn locate_follows_a_new_ip_through_the_arp_table() {
        let tcp = |ip: &str, port: u16, _timeout: f64| (ip, port) == ("192.168.1.42", 41234);
        let services = || vec!["192.168.1.42:41234".to_string()];
        let arp = || {
            let mut table: BTreeMap<String, String> = BTreeMap::new();
            table.insert("88:a4:79:1a:2b:3c".to_string(), "192.168.1.42".to_string());
            table
        };
        let found = locate_with(
            "192.168.1.8:37495",
            "88-a4-79-1a-2b-3c",
            "",
            Some(&services),
            None,
            Some(&arp),
            1.5,
            &tcp,
        );
        assert_eq!(found.status, Some(LocateStatus::Moved));
        assert_eq!(found.address, "192.168.1.42:41234");
        assert!(found.detail.contains("换成了"));
    }

    #[test]
    fn locate_reports_no_port_when_only_the_ip_is_found() {
        let arp = || {
            let mut table: BTreeMap<String, String> = BTreeMap::new();
            table.insert("88:a4:79:1a:2b:3c".to_string(), "192.168.1.42".to_string());
            table
        };
        let found = locate_with(
            "192.168.1.8:37495",
            "88:a4:79:1a:2b:3c",
            "",
            None,
            None,
            Some(&arp),
            1.5,
            &always(false),
        );
        assert_eq!(found.status, Some(LocateStatus::NoPort));
        assert_eq!(found.ip, "192.168.1.42");
        assert!(found.reachable() && !found.online());
        assert_eq!(found.status_str(), STATUS_NO_PORT);
    }

    #[test]
    fn locate_reports_offline_when_nothing_answers() {
        let arp: BTreeMap<String, String> = BTreeMap::new();
        let empty = || arp.clone();
        let found = locate_with(
            "192.168.1.8:37495",
            "88:a4:79:1a:2b:3c",
            "",
            None,
            None,
            Some(&empty),
            1.5,
            &always(false),
        );
        assert_eq!(found.status, Some(LocateStatus::Offline));
        assert!(found.detail.contains("找不到"));
    }

    #[test]
    fn locate_without_any_remembered_address_is_offline() {
        let found = locate("", "", "", None, None, None, 1.5);
        assert_eq!(found.status, Some(LocateStatus::Offline));
        assert!(found.detail.contains("还没有连接过"));
    }

    #[test]
    fn discovered_mdns_fills_the_hardware_serial_from_the_direct_query() {
        // P1-15：adb mdns services 的输出没有 TXT，serial 只能由直接 mDNS 查询补。
        // 旧实现只要 adb 那一路有结果就提前返回，serial 永远是空串，
        // locate_with 的「按硬件序列号找回」永不命中。
        let lines = || {
            vec![
                "adb-AM4NBB5C23001691-xn14x2._adb-tls-connect._tcp\t192.168.1.8:41234".to_string(),
            ]
        };
        let direct = |_timeout: f64| {
            vec![MdnsService {
                ip: "192.168.1.8".to_string(),
                port: 41234,
                name: "adb-AM4NBB5C23001691-xn14x2._adb-tls-connect._tcp".to_string(),
                serial: "AM4NBB5C23001691".to_string(),
                model: "CGA-W00".to_string(),
                ..MdnsService::default()
            }]
        };
        let found = discovered_mdns_with(Some(&lines), 1.2, &direct);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].serial, "AM4NBB5C23001691");
        assert_eq!(found[0].model, "CGA-W00");
        assert_eq!(found[0].port, 41234);
    }

    #[test]
    fn discovered_mdns_keeps_candidates_from_both_sources_without_duplicates() {
        let lines = || vec!["adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string()];
        let direct = |_timeout: f64| {
            vec![
                MdnsService {
                    ip: "192.168.1.8".to_string(),
                    port: 41234,
                    serial: "HW1".to_string(),
                    ..MdnsService::default()
                },
                MdnsService {
                    ip: "192.168.1.8".to_string(),
                    port: 44803,
                    serial: "HW1".to_string(),
                    ..MdnsService::default()
                },
                MdnsService {
                    ip: "192.168.1.8".to_string(),
                    port: 44803,
                    serial: "HW1".to_string(),
                    ..MdnsService::default()
                },
            ]
        };
        let found = discovered_mdns_with(Some(&lines), 1.2, &direct);
        let pairs: Vec<(String, u16)> = found
            .iter()
            .map(|item| (item.ip.clone(), item.port))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("192.168.1.8".to_string(), 41234),
                ("192.168.1.8".to_string(), 44803)
            ]
        );
        assert!(found.iter().all(|item| item.serial == "HW1"));
    }

    #[test]
    fn discovered_services_falls_back_to_the_direct_query() {
        // Windows 上 adb mdns 常常没有守护进程：adb 那一路为空也要能发现。
        let empty_lines = || Vec::new();
        let direct = |_timeout: f64| {
            vec![MdnsService {
                ip: "192.168.1.9".to_string(),
                port: 37000,
                serial: "HW9".to_string(),
                ..MdnsService::default()
            }]
        };
        let found = discovered_mdns_with(Some(&empty_lines), 1.2, &direct);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].serial, "HW9");
    }

    #[test]
    fn discovered_mdns_dedupes_when_the_direct_query_is_empty() {
        let lines = || {
            vec![
                "adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string(),
                "adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string(),
            ]
        };
        let empty = |_timeout: f64| Vec::new();
        let found = discovered_mdns_with(Some(&lines), 0.15, &empty);
        assert_eq!(found.len(), 1);
        assert!(found[0].serial.is_empty());
    }

    #[test]
    fn locate_uses_the_txt_serial_from_a_merged_discovery() {
        // 端到端回归：adb mdns 只给 ip:port，直接查询补出硬件序列号，
        // 换 IP 后 locate_with 才能按序列号找回（旧实现在这里永远匹配不到）。
        let lines = || vec!["adb-ABC._adb-tls-connect._tcp\t192.168.1.8:41234".to_string()];
        let direct = |_timeout: f64| {
            vec![MdnsService {
                ip: "10.0.0.5".to_string(),
                port: 5555,
                serial: "HW1".to_string(),
                ..MdnsService::default()
            }]
        };
        let services = discovered_mdns_with(Some(&lines), 1.2, &direct);
        let lookup = || services.clone();
        let tcp = |ip: &str, port: u16, _timeout: f64| (ip, port) == ("10.0.0.5", 5555);
        let found = locate_with(
            "192.168.1.8:37495",
            "",
            "HW1",
            None,
            Some(&lookup),
            None,
            1.5,
            &tcp,
        );
        assert_eq!(found.status, Some(LocateStatus::Moved));
        assert_eq!(found.address, "10.0.0.5:5555");
        assert!(found.detail.contains("硬件序列号"));
    }

    #[test]
    fn locate_finds_a_new_ip_by_hardware_serial() {
        let tcp = |ip: &str, port: u16, _timeout: f64| (ip, port) == ("10.0.0.5", 5555);
        let lookup = || {
            vec![MdnsService {
                ip: "10.0.0.5".to_string(),
                port: 5555,
                serial: "HW1".to_string(),
                ..MdnsService::default()
            }]
        };
        let found = locate_with(
            "192.168.1.8:37495",
            "",
            "HW1",
            None,
            Some(&lookup),
            None,
            1.5,
            &tcp,
        );
        assert_eq!(found.status, Some(LocateStatus::Moved));
        assert_eq!(found.address, "10.0.0.5:5555");
        assert!(found.detail.contains("硬件序列号"));
    }

    #[test]
    fn arp_table_reads_windows_output() {
        let output = "接口: 192.168.1.5 --- 0x9\r\n  \
                       192.168.1.1           88-a4-79-1a-2b-3c     动态\r\n  \
                       192.168.1.42          88-a4-79-1a-2b-3c     动态\r\n";
        let table = parse_arp(output.as_bytes());
        assert_eq!(
            find_ip_by_mac("88-a4-79-1a-2b-3c", &table),
            "192.168.1.1"
        );
    }

    #[test]
    fn parse_arp_skips_broadcast_and_bad_lines() {
        let output = "0.0.0.0 ff-ff-ff-ff-ff-ff x\n255.255.255.255 ff-ff-ff-ff-ff-ff x\n\
                      garbage line\n1.2.3.4 aa:bb:cc:dd:ee:ff wrong-format\n";
        let table = parse_arp(output.as_bytes());
        assert!(table.is_empty(), "广播地址与点分隔 MAC 都必须被跳过");
    }

    #[test]
    fn tcp_open_rejects_empty_input_without_io() {
        assert!(!tcp_open("", 5555, 0.1));
        assert!(!tcp_open("127.0.0.1", 0, 0.1));
    }

    /// 真实 socket：手动跑，避免占用测试时间/网络。
    #[test]
    #[ignore = "真实 socket：tcp_open 会真的建连"]
    fn tcp_open_localhost_closed_port_is_false() {
        // 1 端口基本不会有服务；只验证不 panic 且返回 bool。
        let _ = tcp_open("127.0.0.1", 1, 0.2);
    }

    fn service(ip: &str, port: u16, serial: &str, name: &str) -> MdnsService {
        MdnsService {
            ip: ip.to_string(),
            port,
            serial: serial.to_string(),
            name: name.to_string(),
            ..MdnsService::default()
        }
    }

    #[test]
    fn service_matches_hardware_by_txt_serial_and_instance_name() {
        let with_txt = service(
            "192.168.66.73",
            44835,
            "AM4NBB5C23001691",
            "adb-am4nbb5c23001691-xn14x2._adb-tls-connect._tcp",
        );
        assert!(service_matches_hardware(&with_txt, "am4nbb5c23001691"));
        assert!(!service_matches_hardware(&with_txt, "9ysgy21726000032"));
        // 不发 TXT（serial 为空）的固件：实例名里仍然带硬件序列号。
        let without_txt = service(
            "10.0.0.5",
            37825,
            "",
            "adb-9YSGY21726000032-abc._adb-tls-connect._tcp",
        );
        assert!(service_matches_hardware(&without_txt, "9ysgy21726000032"));
        assert!(!service_matches_hardware(&without_txt, ""));
        // 序列号只是别人的前缀时不能误认（9YSGY… 不是 9YSGY…1）。
        assert!(!service_matches_hardware(&without_txt, "9ysgy2172600003"));
        let renamed = service(
            "10.0.0.6",
            37826,
            "",
            "adb-9YSGY21726000032 (2)._adb-tls-connect._tcp",
        );
        assert!(service_matches_hardware(&renamed, "9ysgy21726000032"));
    }

    #[test]
    fn locate_by_hardware_finds_the_wireless_endpoint() {
        let lookup = || {
            vec![service(
                "192.168.66.73",
                44835,
                "AM4NBB5C23001691",
                "adb-am4nbb5c23001691-xn14x2._adb-tls-connect._tcp",
            )]
        };
        let tcp = |ip: &str, port: u16, _timeout: f64| (ip, port) == ("192.168.66.73", 44835);
        let found = locate_by_hardware("AM4NBB5C23001691", Some(&lookup), 1.0, &tcp);
        assert_eq!(found.status, Some(LocateStatus::Moved));
        assert_eq!(found.address, "192.168.66.73:44835");
        assert!(found.detail.contains("按硬件序列号在 mDNS 找到"));
        // 端口在 mDNS 里出现了，但 TCP 连不上：不能当成找到了。
        let closed = |_ip: &str, _port: u16, _timeout: f64| false;
        let missing = locate_by_hardware("AM4NBB5C23001691", Some(&lookup), 1.0, &closed);
        assert_eq!(missing.status, Some(LocateStatus::Offline));
        assert!(locate_by_hardware("", Some(&lookup), 1.0, &tcp).address.is_empty());
    }

    #[test]
    fn scan_ports_tries_history_before_the_range() {
        let tcp = |_ip: &str, port: u16, _timeout: f64| port == 44835;
        let probe = |_ip: &str, port: u16| port == 44835;
        let found = scan_ports_with(
            "192.168.66.73",
            &[44835],
            (20, 30),
            2.0,
            4,
            0.05,
            &tcp,
            &probe,
        );
        assert_eq!(found, Some(44835));
    }

    #[test]
    fn scan_ports_finds_a_port_inside_the_range_and_probes_it() {
        let open: Vec<u16> = vec![25];
        let tcp = move |_ip: &str, port: u16, _timeout: f64| open.contains(&port);
        let probed = Mutex::new(Vec::<u16>::new());
        let probe = |_ip: &str, port: u16| {
            probed.lock().unwrap().push(port);
            port == 25
        };
        let found = scan_ports_with(
            "192.168.66.73",
            &[9000],
            (20, 30),
            2.0,
            8,
            0.05,
            &tcp,
            &probe,
        );
        assert_eq!(found, Some(25));
        // 只有 TCP 能连上的端口才值得做 adb 握手。
        assert_eq!(probed.into_inner().unwrap(), vec![25]);
    }

    #[test]
    fn scan_ports_returns_none_when_the_probe_rejects_everything() {
        let tcp = |_ip: &str, port: u16, _timeout: f64| (20..=30).contains(&port);
        let probe = |_ip: &str, _port: u16| false;
        let found = scan_ports_with(
            "192.168.66.73",
            &[],
            (20, 30),
            2.0,
            4,
            0.05,
            &tcp,
            &probe,
        );
        assert_eq!(found, None);
    }

    #[test]
    fn scan_ports_respects_the_time_budget() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let tcp = |_ip: &str, _port: u16, _timeout: f64| {
            calls.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(1));
            false
        };
        let probe = |_ip: &str, _port: u16| false;
        let started = Instant::now();
        let found = scan_ports_with(
            "192.168.66.73",
            &[],
            (10_000, 60_000),
            0.05,
            4,
            0.05,
            &tcp,
            &probe,
        );
        assert_eq!(found, None);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "扫描没有按预算停止：{:?}",
            started.elapsed()
        );
        assert!(calls.load(Ordering::Relaxed) < 50_000, "几乎扫完了整个端口段");
    }
}
