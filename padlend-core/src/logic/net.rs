//! 端点形状判定（无线 adb / USB）。
//!
//! 2.8.0 之前这套判定在 5 处各写一份且结论不同（tablet/adb.rs 的
//! DeviceEntry::is_wireless、tablet/session.rs 的 looks_wireless、
//! service/registry.rs 的 is_wireless_serial、service/engine.rs 的同名私有
//! 函数、service/api.rs 里裸 contains(':')）。裸 IP 在引擎算无线、在设备页
//! 算 USB；mDNS 名在两处也算得不一样 —— 同一个端点因此可能得到相反的结论。
//! 这里只保留这一份，其余调用点一律改调这里。

/// 是否是无线 adb 端点。
///
/// 判据（按顺序）：
/// 1. 含冒号：host:port 与 IPv6 字面量（含带方括号的写法）；
/// 2. 含 adb mDNS 的服务名片段 _adb-tls（_adb-tls-connect / _adb-tls-pairing）；
/// 3. 含 .tcp 的 mDNS 名（adb-xxx._adb-tls-connect._tcp）；
/// 4. 裸 IP 字面量：adb connect 192.168.1.5 会按默认 5555 端口连，属于无线。
///
/// USB 设备的 serial（R58M123ABC、emulator-5554）都不命中上面任何一条。
pub fn is_wireless_endpoint(serial: &str) -> bool {
    let text = serial.trim();
    if text.is_empty() {
        return false;
    }
    if text.contains(':') {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("_adb-tls") || lower.contains(".tcp") {
        return true;
    }
    text.parse::<std::net::IpAddr>().is_ok()
}

/// 是否是 USB（非无线）端点：与 is_wireless_endpoint 严格互补。
pub fn is_usb_endpoint(serial: &str) -> bool {
    !is_wireless_endpoint(serial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port_is_wireless() {
        assert!(is_wireless_endpoint("10.144.144.5:34567"));
        assert!(is_wireless_endpoint(" 10.0.0.2:5555 "));
        assert!(is_wireless_endpoint("[::1]:5555"));
        assert!(is_wireless_endpoint("fe80::1"));
    }

    #[test]
    fn bare_ip_is_wireless() {
        assert!(is_wireless_endpoint("192.168.1.20"));
        assert!(is_wireless_endpoint("192.168.1.20 "));
    }

    #[test]
    fn mdns_names_are_wireless() {
        assert!(is_wireless_endpoint("adb-AM4NBB5C230016-xyz._adb-tls-connect._tcp"));
        assert!(is_wireless_endpoint("adb-AM4NBB5C230016-xyz._adb-tls-pairing._tcp"));
        assert!(is_wireless_endpoint("some-device.local.tcp"));
    }

    #[test]
    fn usb_serials_are_not_wireless() {
        assert!(!is_wireless_endpoint("AM4NBB5C230016"));
        assert!(!is_wireless_endpoint("R58M123ABC"));
        assert!(!is_wireless_endpoint("emulator-5554"));
        assert!(!is_wireless_endpoint(""));
        assert!(!is_wireless_endpoint("   "));
    }

    #[test]
    fn plain_domain_names_are_usb_but_host_port_is_wireless() {
        // 不带端口的域名命中不了任何无线形状：adb 连不上它（adb 只认 IP[:port]），
        // 当 USB 处理。带端口才算无线。
        assert!(!is_wireless_endpoint("tablet.local"));
        assert!(!is_wireless_endpoint("example.com"));
        assert!(is_wireless_endpoint("tablet.local:5555"));
        assert!(is_wireless_endpoint("example.com:5555"));
    }

    #[test]
    fn usb_is_the_complement() {
        assert!(is_usb_endpoint("AM4NBB5C230016"));
        assert!(!is_usb_endpoint("192.168.1.20"));
    }
}
