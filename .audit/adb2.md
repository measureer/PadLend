# PadLend 2.7.1 — tablet/adb 层只读审计报告

审计对象（只读，未修改仓库、未构建、未跑测试）：

- padlend-core/src/tablet/adb.rs（2353 行）
- padlend-core/src/tablet/locator.rs（1355 行，含测试）
- padlend-core/src/tablet/mdns.rs（639 行）
- padlend-core/src/tablet/adb_links.rs（76 行）
- 契约面：padlend-core/src/tablet/server.rs、padlend-core/src/tablet/session.rs、padlend-core/src/logic/router.rs、padlend-core/src/service/engine.rs、padlend-core/src/service/api.rs、padlend-core/src/constants.rs

方法：逐文件通读 + 调用点反查（全仓 grep）+ 注释承诺逐条比对。行号为当前工作树行号。

| 严重度 | 数量 | 主题 |
|---|---|---|
| 高 | 5 | 超时路径可永久阻塞、断开语义被覆盖、mDNS 去重失效、zombie/错误吞掉、adb server 归属竞态 |
| 中 | 11 | 取消粒度、shutdown 预算冲突、disconnect 契约、路径扫描耗时、地址解析漂移、端口不校验 |
| 低 | 14 | 前缀剥离顺序、死代码/重复代码、注释与实现不符、超时硬编码 |

---

## 一、高严重度

### H1 超时路径上的读者线程 join 没有上限 —— 「超时」可能永远不返回
padlend-core/src/tablet/adb.rs:503-563

~~~rust
let stdout = child.stdout.take().map(|stream| std::thread::spawn(move || read_all(stream)));
let stderr = child.stderr.take().map(|stream| std::thread::spawn(move || read_all(stream)));
...
Ok(false) => {
    if remaining.is_zero() {
        let _ = child.kill();
        let _ = child.wait();
        break None;              // ← 之后继续往下
    }
...
let stdout_bytes = stdout.and_then(|handle| handle.join().ok()).unwrap_or_default();  // 549-554
~~~

注释契约在 adb.rs:441：/// 同步执行并等结果；超时必须杀掉进程并返回 [RunnerError::TimedOut]。

问题：child.kill() 只终止 **adb 客户端**。adb 客户端在需要时会用自己再拉起 adb.exe server（Windows 上以继承 std 句柄的方式 CreateProcess），server 是**孙进程**，持有我们这两个管道的写端。客户端被 kill 后管道不会 EOF，read_to_end 永远阻塞，handle.join() 也就永远不返回 —— RunnerError::TimedOut 根本不会被构造出来。

影响：首次设备扫描（此时 server 尚未运行、命令内会拉起 server）一旦超时，调用线程永久卡住。调用链是 session.start_locked → select_device → adb.devices()（session.rs:2315/2348），表现就是「连接平板永远转圈，取消也点不动」，engine 的 8s/30s 预算全部失效。

对照现实：Windows 上 kill 不会带走子孙，prepare_command（adb.rs:454-468）也没有 Job Object / 进程组，所以这不是理论问题。

### H2 「断开连接」会被自动重定位在 10~30s 内撤销
padlend-core/src/service/engine.rs:2044-2101

~~~rust
fn maybe_auto_relocate(&self) {
    if lock(&self.facts).is_some() && self.state() != "fault" { ... return; }
    ...
    let (online, moved) = self.relocate_wireless_with(1.2, 1.0, allow_scan);
    if !moved.is_empty() {
        ...
        if let Some(router) = self.router() {
            let new_serial = moved[0].1.clone();
            self.set_requested_serial(&new_serial);
            router.connect_device(Some(new_serial.as_str()));   // 2097-2101
        }
~~~

router.connect_device 一开头就清掉挂起标记（padlend-core/src/logic/router.rs:2190、2199-2200：inner.device_suspended = false;），而用户点「断开」走 disconnect_device（router.rs:2230-2258：inner.device_suspended = true; inner.next_reconnect_at = f64::INFINITY;）。

问题：maybe_auto_relocate（watcher 每 500ms 调一次）完全不看 device_suspended。断开后 facts 为 None、state 为 Idle，条件通过；只要平板换了无线端口/地址（mDNS 每 10s 探一次），moved 非空就主动 connect_device，把 device_suspended 重置、会话重新拉起。

影响：devices.disconnect 的语义是「用户主动断开，禁止自动重连」（router.rs:2229 注释），实际最多 30s 就自己连回去；auto_connect 打开时尤其明显。用户看到的是「点了断开没用」。

### H3 devices -l 的 mDNS 去重条件过严，带空格的伪 serial 会留在列表里
padlend-core/src/tablet/adb.rs:287-305

~~~rust
// mDNS 会让同一台设备出现两次：带空格的实例名 + 干净的地址。只要干净的
// 在线行存在，就丢掉带空格的那条。
.filter(|entry| {
    if !entry.serial.contains(' ') { return true; }
    !entries.iter().any(|other| {
        other.serial != entry.serial && !other.serial.contains(' ')
            && other.online()
            && other.model == entry.model
            && other.device == entry.device
    })
})
~~~

问题：丢弃条件是 **serial 不含空格 + 在线 + model 相等 + device 相等** 四条同时成立。真实 adb devices -l 输出里，带空格的那条（adb-XXX (2)._adb-tls-connect._tcp）常带完整属性，干净的那条可能属性为空或差一个 device: 字段；只要 model/device 任一不相等，any() 为 false，**两条都留下**。

影响：select_device_from（adb.rs:314-356）按 online[0] 取第一台，可能拿到带空格的 serial；build_argv（adb.rs:1200-1216）把它塞进 -s，Windows 引号机制能保住空格，但 connect/disconnect/adb_links 都以该串为 key，容易出现「命令报 device not found，界面显示在线」。测试只覆盖了 model/device 全等的理想行。

### H4 后台子进程无 Drop、stderr 被丢弃、terminate 等同 kill —— zombie 与错误信息黑洞
padlend-core/src/tablet/adb.rs:583-610、613-706

~~~rust
if let Some(stderr) = child.stderr.take() {
    // Python 用 stderr=STDOUT 合并；这里把 stderr 抽干，避免管道写满。
    std::thread::spawn(move || { let _ = read_all(stderr); });   // 内容直接丢弃 595-600
}
~~~

三件事叠在一起：

1. SystemChild/SystemStream 都没有 impl Drop，也没有 kill-on-drop。ScrcpyServer.proc（server.rs:101）是唯一持有者，一旦某条清理路径漏了 reap_local()（server.rs:387-401），adb.exe shell app_process ... 会一直存活，远端 app_process 也继续跑 —— 就是 PITFALLS 里的「幽灵 UHID」类残留。
2. spawn_stream 把 stderr 单独抽干后**丢掉**（Python 是 stderr=STDOUT 合并），服务端报错文本进不了 next_line()，只剩 EOF。
3. terminate() 与 kill() 实现完全相同（adb.rs:635-641、699-705）：self.child.kill()，Windows 上没有优雅路径，也没有进程组。

补充：popen_shell 走 spawn_detached，stdout/stderr 全部 Stdio::null()（adb.rs:570-573）。server.rs:278-295 的 spawn() 只要 spawn 成功就返回 Ok；之后 app_process 立刻因 class 路径/版本不符退出时，本地拿不到任何错误文本，只能等 socket 握手 30s 超时（session.rs:2161-2189 的注释正是这个坑）。

### H5 adb server 归属：执行前探测 + 一次固化 + 端口写死，会 kill 掉别人的 server
padlend-core/src/tablet/adb.rs:716-762、1219-1228、1462-1474

~~~rust
pub fn run(...) {
    let argv = self.build_argv(args)?;
    let subcommand: Vec<String> = args.iter().map(|v| (*v).to_string()).collect();
    note_server_ownership(&subcommand, self.probe);   // 1228：在命令执行「之前」探测
    ...
}
fn note_server_ownership(args: &[String], probe: Probe) {
    if SERVER_OWNED.load(Ordering::SeqCst) != 0 { return; }   // 725：第一次结果永久固化
    ...
    SERVER_OWNED.store(if listening { 2 } else { 1 }, Ordering::SeqCst);
}
pub fn server_listening() -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], ADB_SERVER_DEFAULT_PORT));  // 固定 5037
~~~

三层问题：

- **时序**：adb 是「命令执行时才自动拉起 server」（adb devices 隐式启动）。探测发生在执行前，首次 devices -l 几乎必然探到「未监听」→ 记成 1 == 由 PadLend 拉起。若 server 实际由别的工具（Android Studio、scrcpy、用户在 cmd 里跑 adb）在这条命令前后拉起，归属记错。
- **不可修正**：!= 0 就 return，整个进程生命周期不再复检。
- **退出即杀**：engine.rs:2187-2191 调 adb.kill_server()，adb.rs:1462-1474 只要 ownership == Some(true) 就执行 kill-server。误判后果是**把用户其他工具的 adb server 一起杀掉**，那些工具里的设备全部掉线。

补充：server_listening() 写死 5037，忽略 ANDROID_ADB_SERVER_PORT；SERVER_OWNED 是进程级 static（adb.rs:57），同机第二个 PadLend 实例/测试与生产共用，没有跨进程仲裁。

---

## 二、中严重度

### M1 取消（devices.cancel）粒度是一整条 adb 命令（最长 8s）
padlend-core/src/tablet/session.rs:2049-2059、adb.rs:950-980、1310-1339

注释承诺（session.rs:2051-2053）：

~~~
/// devices.cancel / 断开 / 换设备都会先置 closing，阻塞在 adb 子进程或
/// 握手里的 start 只会在下一个检查点退出——所以要塞在每一个可能耗时的
/// 阶段之间，而不是只在 handshake 内部。
~~~

实际：wait_for_device 的循环体是 cancel() → select_device(None, true) → 睡眠（每 50ms 检查一次）。select_device 内部跑 self.devices()，超时 C::ADB_SERVER_TIMEOUT = 8.0（constants.rs:277）。取消只能落在**两次 adb 调用之间**，最坏 8s 才生效；select_candidate 里的 adb.connect 更久（CANDIDATE_CONNECT_TIMEOUT_S = 4.0，session.rs:194；api.rs 侧 6.0/20.0）。

影响：api.rs:328-334 的轮询在取消后最多还要等一次 devices.connect 的 30s 循环收尾；用户点「取消连接」后 UI 先显示已取消、会话仍可能在后台把设备连上（api.rs:329-334 用「再挂起一次」兜底，属补丁而非根治）。

### M2 shutdown 的 5s 预算 / router.stop 的无超时 join / teardown 最坏耗时互相冲突
padlend-core/src/service/engine.rs:2160-2208、padlend-core/src/logic/router.rs:2101-2148、padlend-core/src/tablet/session.rs:3592-3624

- engine.rs:2167-2178：session.stop() 丢进独立线程，rx.recv_timeout(Duration::from_secs(5))，超时按「没清干净」处理（不写 exit.clean）。
- session.rs:3592-3624：teardown 里 server.kill(2.0) 会对 3 个 pattern 各跑一次 pkill -9 -f（server.rs:375-384，3×2s），再 verify_clean(2.0)，不干净再补 pkill + verify_clean(2.0) → 最坏约 10s+，必然超过 5s。
- engine.rs:2160-2162 在 session 之前先 router.stop()，而 router.rs:2103 注释自己承认：「若 supervisor 正卡在 session.start()（ADB 最长 40s），这里会等到它返回」。

影响：外壳 taskkill 窗口（adb.rs:34 注释：外壳只等引擎 8s）与这些预算对不上；正常退出常有概率写不进 exit.clean，下次启动走强制清理，可能再次触发 M1 的长等待。

### M3 disconnect(None) 与模块契约相反：会断掉用户自己建立的连接
padlend-core/src/tablet/adb.rs:1439-1459 对照 padlend-core/src/tablet/adb_links.rs:8-10

adb_links.rs 的模块注释：

~~~
//! 这里只登记 PadLend **亲手建立**的连接（usb 序列号、空串一律不记），断开或
//! 退出时只关登记过的地址：用户自己在终端里 adb connect 的链路不归我们管，
//! 不能顺手掐掉。
~~~

实现：

~~~rust
let target = address.map(normalize_address).unwrap_or_default();
if !target.is_empty() { args.push(&target); }
...
if target.is_empty() {
    crate::tablet::adb_links::take_all();   // 清空登记表
} else {
    crate::tablet::adb_links::unmark(&target);
}
~~~

args 只有 ["disconnect"] 时 adb 的语义是**断开所有无线连接**（包括用户的）；同时 take_all() 清空登记表，之后「只关自己建的」再也做不到。

当前调用点都先归一化并判非空（engine.rs:2026/2134、api.rs:562），所以是**潜在**而非现网必现；但 normalize_address("1.2.3.4:abc") 恰好返回空串（见 L1 与 M6），任何未来调用方把原始输入传进来就会踩中。

### M4 shell_result 吞掉 stderr/超时，导致「清理校验」在设备干净时判失败
padlend-core/src/tablet/adb.rs:1484-1497

~~~rust
pub fn shell_result(&self, args: &[&str], timeout: f64) -> (i32, String) {
    match self.run(&full, timeout, AdbErrorCode::DeviceOffline, false) {
        Ok(output) => (output.returncode, output.stdout_text()),
        Err(_) => (1, String::new()),          // 1488-1491：原因全丢
    }
}
~~~

使用者 server.rs:404-427（verify_clean）靠解析 grep -c 的数字；只要 adb 超时/不可用，text 为空 → 解析失败 → verify_detail = 「grep 输出不可解析（rc=1）: ""」→ 返回 false。注释（server.rs:405-407）特意说明「设备其实干净时不能误判、不能每次退出都多补一刀 pkill」，而这条路径恰好把超时误判成「不干净」，于是每次退出多 3 次 pkill（各 2s），进一步加剧 M2。

同类：Adb::md5 → shell_result（adb.rs:1610-1615），超时被判成「远端 md5 不同」，于是重推 120s 的 jar（constants.rs:269 ADB_PUSH_TIMEOUT = 120.0）。

### M5 devices.locate 会做全端口段扫描，单次可达数十秒
padlend-core/src/service/engine.rs:1857-1877、1933-1952、locator.rs:44-46、locator.rs:816-899

~~~rust
pub fn locate_devices(&self) -> BTreeMap<String, Value> {
    let (online, moved) = self.relocate_wireless(2.0, 1.0);   // → relocate_wireless_with(..., true)
~~~

allow_scan = true 意味着对每个目标 IP 调 scan_wireless_ports → WIRELESS_PORT_RANGE = (32_768, 60_999)，SCAN_WORKERS = 256，预算 WIRELESS_SCAN_BUDGET_S = 3.5（engine.rs:55）。但 probe 里是串行 adb 握手（locator.rs:858-860 的 handshake 互斥锁 + engine.rs:2007-2036 的 adb.connect(..., WIRELESS_SCAN_HANDSHAKE_S = 4.0)）：预算只挡「进入下一轮之前」，一旦某个 TCP 开着的端口进 probe，最坏再叠 4s；多个 IP 串行叠加。

影响：devices.locate 是同步 RPC（api.rs:242-246），用户点「查找设备」可能转十几秒到几十秒，期间 adb server 被 connect 打满。注释 engine.rs:2004-2006 说「只用于 mDNS/ARP 都没给出端口」，但 locate_devices 无条件允许扫描，等于手点一次就全量扫。

### M6 两套地址解析语义不一致，同一输入在两个流程得到不同结论
locator.rs:143-150 对照 adb.rs:163-174

~~~rust
// locator.rs
if !port_text.is_empty() && port_text.bytes().all(|b| b.is_ascii_digit()) {
    if let Ok(value) = port_text.parse::<u32>() {
        if value > 0 && value < 65_536 { return (host, value as u16); }
    }
}
(host, 5555)          // 非法端口 → 静默回落 5555
~~~

~~~rust
// adb.rs normalize_address
if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
    return String::new();                   // 非法端口 → 直接判无效
}
format!("{host}:{port}")                    // 且不校验 0..=65535
~~~

三者互不一致：split_address("1.2.3.4:abc") == ("1.2.3.4", 5555)，normalize_address("1.2.3.4:abc") == ""，而 normalize_address("1.2.3.4:70000") == "1.2.3.4:70000"（locator 侧回落 5555）。会话候选地址走 locator::split_address（session.rs:2362-2364），配对流走 normalize_address（api.rs:249），于是「添加设备」报无效地址、「连接」却按 5555 探测 —— 用户侧表现为自相矛盾的提示。

### M7 端口不校验范围，非法端口能写进配置
padlend-core/src/tablet/adb.rs:152-171

"1.2.3.4:99999"、"1.2.3.4:0" 都满足 all(is_ascii_digit)，原样返回并可进 config.device.serial；之后每次 auto_connect 都跑一条注定失败/超时的 adb connect，而 api.rs:390-392 只在 devices.connect 失败时还原，locate 写回的地址不受此保护。

### M8 wifi_mac(None) 会作用在「adb 默认设备」上
padlend-core/src/tablet/adb.rs:1508-1512

~~~rust
let dev = match serial {
    Some(value) if !value.trim().is_empty() => self.bound(value.trim()),
    _ => self.bound(&self.serial),   // base Adb 的 serial 是空串
};
~~~

engine.adb_api()（engine.rs:1139-1141）返回的是**未绑定**的 base Adb；bound("") 之后 build_argv 不会加 -s，命令作用在 adb 自己挑的默认设备上。当前唯一调用点 api.rs:371-382 传了 Some(serial)，属潜伏缺陷；但签名允许 None，语义上应表示「本会话设备」，实现却表示「任意设备」。

### M9 select_device_from 的「唯一在线设备」兜底与 select_candidate 的注释相反
padlend-core/src/tablet/adb.rs:327-337 对照 padlend-core/src/tablet/session.rs:2339

~~~rust
// session.rs:2339
/// 只认注册表给出的地址；不再接受"唯一在线设备"兜底。
fn select_candidate(&self, serial: &Option<String>) -> Result<Arc<dyn AdbApi>, SessionError> {
    ...
    if self.candidates.is_none() {
        return self.select_device();      // 2344-2346：直接回到带兜底的路径
    }
~~~

select_device() → base.select_device(serial_ref, ...) → select_device_from，后者在「指定 serial 不在列表、恰好 1 台在线」时**静默改用那台**并只打一行 eprintln!（adb.rs:327-334）。

判定依据：生产路径 engine.rs:574-586 一定注入 candidates，主路径走严格分支；但 TabletSession::new(adb)（session.rs:981-983，无 candidates）及 SessionBuilder 的其他构造仍会命中这条兜底，把输入注入到另一台平板上。注释「不再接受」因此是**错的**：代码没删，只是主路径绕开了。

### M10 release_adb_connections 先清表后判可用性，N 条串行 3s
padlend-core/src/service/engine.rs:2120-2141

~~~rust
let owned = crate::tablet::adb_links::take_all();     // 先清空
if owned.is_empty() { return; }
let Some(adb) = self.adb_api() else { return; };      // adb 不可用 → 登记表已丢，不再重试
for serial in owned {
    let text = adb.disconnect(Some(serial.as_str()), ADB_DISCONNECT_TIMEOUT_S);  // 3.0s × N
}
~~~

两个问题：adb_api() 为 None（simulate/未初始化）时登记表已经没了，不会再有第二次机会；N 条每条 3s 串行，在 shutdown 里排在 5s 预算（M2）之外又增加 3N 秒。

### M11 扫描失败路径的 disconnect 只用 1.0s
padlend-core/src/service/engine.rs:2024-2027

~~~rust
if !online {
    // 端口开着但不是可用的调试设备：别把它留在 adb server 里。
    let _ = adb.disconnect(Some(&address), 1.0);
}
~~~

注释目标是不留残留，但 1.0s 小于同文件 ADB_DISCONNECT_TIMEOUT_S = 3.0（engine.rs:60）；端口扫描期间 adb server 正忙（串行握手），1s 很容易超时 → 残留恰恰发生在这条路径上。

---

## 三、低严重度

### L1 normalize_address 前缀剥离是单次顺序 for
padlend-core/src/tablet/adb.rs:123-128：for prefix in ["adb://", "tcp://", "adb connect ", "adb pair "] 只走一遍。粘贴 adb connect tcp://1.2.3.4:5555 后剩下 tcp://1.2.3.4:5555（tcp:// 已错过），随后 split_once(':') 得到 host=tcp、port=//1.2.3.4（非数字）→ 返回空串 → 提示「请填写 IP」，与注释「接受 adb 命令粘贴」不符。

### L2 parse_mdns 有一层恒真的死条件，且每个 IP 只留第一个端口
padlend-core/src/tablet/locator.rs:241-245

~~~rust
if port > 0 && !found.iter().any(|(item, _)| *item == host) {
    if !found.iter().any(|(h, p)| *h == host && *p == port) {   // 恒真：外层已保证无同 host
        found.push((host, port));
    }
}
~~~

内层判断是死代码；外层导致同一 IP 的第二个端口被丢。locate_with 里调用时 service = None（locator.rs:626），因此 _adb-tls-pairing 的端口也会被当连接端口候选：tcp_open 通过即判 Online/Moved，是「配对端口」的假阳性。discovered_mdns（locator.rs:361）正确传了 Some(ADB_CONNECT_SERVICE)，两条路径语义不一致（locator.rs:35-36 注释「配对服务不能用它来 connect」只对其中一条成立）。

### L3 run_arp 先等退出、后读管道
padlend-core/src/tablet/locator.rs:451-476：stdout 被 piped，但代码直到子进程退出后才 read_to_end。arp -a 在有 IPv6/多网卡的机器上输出可能超过管道缓冲（约 64KB），子进程写满后阻塞，5s 的 ARP_TIMEOUT_S 到点就 kill，返回 None → arp_table() 为空 → 「按 MAC 找回平板」永久失效，且日志只写「arp -a failed」。

### L4 mDNS 发现：5353 绑定与读取超时
padlend-core/src/tablet/mdns.rs:376-398：绑定 0.0.0.0:5353 未设 SO_REUSEADDR，被 Bonjour 占用时回落临时端口（此时用 QU 位，正确）。但「绑定成功、join_multicast_v4 失败」时仍用 CLASS_IN 发查询（mdns.rs:398：let qclass = if joined { CLASS_IN } else { CLASS_IN | CLASS_QU };），既不在组播组又不请求单播 → 静默收不到响应，只打一行「组播加入失败」。读超时 200ms（396）让 discover(1.2) 实际可达约 1.4s。

### L5 SRV 的目标名读取不受 rdlength 约束
padlend-core/src/tablet/mdns.rs:312-317：read_name(data, rdata + 6) 会顺着压缩指针/后续记录继续读。有界（read_name 内部检查越界），不会 panic，但畸形包能产出错误 target，让 addresses 查找落空、退回 source_ip。属健壮性瑕疵。

### L6 MdnsService.name 的注释与实现相反
padlend-core/src/tablet/mdns.rs:84：/// 服务实例名（已小写化？不——保留原始大小写，与 Python 一致）。而 parse_response 在 mdns.rs:303 就 let key = name.to_lowercase().trim_end_matches('.') 并把这个 key 当作 name 输出（mdns.rs:350）。service_matches_hardware（locator.rs:736）自己又 lower 一次，功能无碍；但注释是错的，且 name 会被拿去显示/比较。

### L7 popen_shell 把整条命令拼成单个字符串交给设备 sh
padlend-core/src/tablet/adb.rs:1552-1573：["shell", command]。注入面在**设备侧**。当前唯一生产调用点 server.rs:267-284 的命令由常量 C::scrcpy_server_args（constants.rs:233-254）拼出，只插入 port（u16）与 version（生产传 None → 常量），**没有用户可控文本**，现实风险低。但与全仓其它 shell(&["cmd","arg",...]) 的数组语义并存，是明显误用入口（wifi_mac 的 format!("/sys/class/net/{iface}/address") 就用 is_iface_name 白名单挡住了 —— adb.rs:907-915，这点是对的）。

### L8 死代码与重复代码
- padlend-core/src/tablet/adb.rs:1747-1757 pub fn to_router_code(...)：注释写 /// 把 adb 错误码映射成 Router 的错误码（session.rs 用）。，**全仓零调用**；session.rs:126-133 另写了一份一模一样的映射。
- adb.rs:950-980（trait 默认）与 adb.rs:1309-1339（Adb 固有实现）的 wait_for_device 是**逐行复制**的 30 行。
- Adb::exec_out（adb.rs:1499-1505 + trait 1694-1696）无任何生产调用者。
- popen_shell_stream（adb.rs:1044-1048/1565-1573/1718-1720）与 SystemRunner::spawn_stream（adb.rs:583-610）无任何生产调用者 —— H4 里「stderr 丢弃」那段目前是死路径，但它是唯一的流式通道，一旦接上就会踩坑。
- padlend-core/src/constants.rs:272-275 ADB_CONNECT_TIMEOUT = 20.0 / ADB_PAIR_TIMEOUT = 30.0 **全仓零引用**；调用点各自硬编码：api.rs:260 的 30.0、api.rs:272 的 20.0、api.rs:27 的 CONNECT_ADB_TIMEOUT_S = 6.0、session.rs:194 的 4.0、engine.rs:55-60 的 3.5/4.0/3.0、engine.rs:2026 的 1.0。同一条 adb connect 有 20/6/4 三种超时，同一个 adb disconnect 有 1/3/3 三种。
- adb.rs:457-460 注入 MSYS_NO_PATHCONV=1、PYTHONIOENCODING=utf-8：Python 版移植残留，对 adb.exe 无意义。

### L9 devices_add 对同一地址 connect 两次
padlend-core/src/service/api.rs:271-285 先 adb.connect(&address, 20.0)，成功后调 devices_connect（api.rs:288-310），后者在 306-309 又 adb.connect(&serial, CONNECT_ADB_TIMEOUT_S)。第二次一般返回 already connected to（不计入 adb_links，正确），但白花最多 6s，日志里制造两次「连接请求」。

### L10 kill_server 的归属状态不可逆
padlend-core/src/tablet/adb.rs:1462-1474：

~~~rust
let _ = self.run(&["kill-server"], ADB_KILL_SERVER_TIMEOUT_S, ..., false);  // 吞错
force_server_ownership(Some(false));                                       // 无条件置 false
true
~~~

kill 失败（2s 超时）也置 false，本次进程再也不会尝试关 server；后续任何命令又把 server 拉起（adb devices 隐式启动），归属已固定为「不是我的」，退出时不再 kill → 正是 engine.rs:2185-2186 注释里「adb.exe 常驻、升级替换 vendor 文件被占用（2.5.2）」的复发路径。

### L11 engine.run_adb 固定 12s，且错误只剩 detail
padlend-core/src/service/engine.rs:1828-1843：adb.run(args, 12.0, AdbErrorCode::Unexpected, false)，失败返回 (-1, "", err.detail)。12.0 是第四个魔法超时；Unexpected 抹掉了「adb 不存在/设备离线」的区别，调用方只能靠字符串判断。

### L12 server.command() 拿端口却不用
padlend-core/src/tablet/server.rs:267-275 的 let port = self.port().unwrap_or(C::DEFAULT_SERVER_PORT); 之后 C::scrcpy_server_args(port, self.audio) 第一行就是 let _ = port;（constants.rs:234）。不是 bug（tunnel_forward=true 时端口由 adb forward 决定），但「取参数又丢弃」容易被后续维护者误判为漏传，属契约噪音。

### L13 md5 读不到就当「需要重推」
padlend-core/src/tablet/server.rs:236-254：if let Some(remote) = self.adb.md5(&self.remote_jar) —— md5 走 shell_result，超时也返回 None，于是「设备忙/超时」被当成「jar 不同」，进入 120s 推送。设备离线时退出清理也可能因此卡住。

### L14 parse_devices 的状态词表含 no
padlend-core/src/tablet/adb.rs:39-52 的 KNOWN_STATES 含 no，正常靠 adb.rs:240-249 的「no + permissions」先行判定挡住。但若出现独立 no 的告警行（例如 adb: no devices/emulators found，tokens 为 adb: / no / devices/emulators / found，no 命中 → index==1 非 0）→ serial="adb:"，构造出一条假设备。属解析健壮性，建议 no 只在与下一 token 组合时才认。

---

## 四、重点核实项逐条结论（逐条验证，不照抄）

1. **adb 路径解析与 platform-tools 绑定** —— adb.rs:777-852 的 candidate_paths 顺序：explicit → PADLEND_ADB → vendor/adb/platform-tools/adb.exe → vendor/adb/adb.exe → which("adb.exe") → ANDROID_HOME/ANDROID_SDK_ROOT → LOCALAPPDATA\\Android\\Sdk → USERPROFILE\\AppData\\Local\\Android\\Sdk → C:\\Android\\platform-tools → Program Files。核实：**只按 C::ADB_EXE = "adb.exe" 查找**（constants.rs:265），非 Windows 上 PATH 里的 adb 永远找不到；对 Windows 发行版可接受，但注释 adb.rs:10-11 声称「路径解析顺序与 Python 完全一致」，而 Python shutil.which("adb") 会找无后缀的 adb —— 轻微不一致。另：resolve_adb（adb.rs:833-852）的错误文案只列前 8 个候选，第 9/10 个（Program Files）失败时用户看不到。
2. **adb start-server 竞态** —— 全仓**没有任何** adb start-server 调用（grep 仅命中 adb.rs:732 的跳过判断）。竞态来自「隐式启动 + 执行前探测 + 一次固化」，见 H5；它比「两个线程同时 start-server」更糟——归属一旦记错不可纠正。
3. **devices -l 解析** —— 见 H3、L14。另核实：状态 token 搜索在 adb.rs:237-255，state_index == 0 直接丢弃（259-261）；属性只认 product/model/device/transport_id（273-283），usb: 被丢弃，is_usb 靠「serial 不含冒号」推断（209-219）。于是 adb-XXX._adb-tls-connect._tcp 这类**不含冒号**的无线 serial 会被判成 USB，与 session.rs 的 looks_wireless 判定可能不一致（建议单列跟踪）。
4. **无线配对/connect 流程** —— connect（adb.rs:1364-1412）必须看到 connected to 才算成功、失败给中文定向提示；pair（1414-1437）必须看到 successfully paired，与注释/P1-30 一致，是**正面**实现。缺陷在标记侧：mark(&target) 用**用户输入归一化后的字符串**做 key，而 adb devices 显示的 serial 由 adb 自己规范化；一旦不一致，disconnect(&target) 断不掉真实连接、unmark 又已删掉 key（adb.rs:1452-1457 无论成败都 unmark）→ 连接泄漏且永不重试。
5. **mdns 发现与去重** —— parse_response 只从 **SRV** 记录产出服务（mdns.rs:326-361），依赖 PTR/A 在附加段；纯 PTR 响应（缓存应答常见）会得到空列表。去重是 seen 按 (ip,port)（mdns.rs:342-345、438-443），locator::push_mdns_service 按 (ip,port) 合并 TXT（locator.rs:379-399）。去重逻辑本身没错，问题在 H3（adb devices 侧二次去重）与 L2（parse_mdns 服务过滤不一致）。
6. **取消（devices.cancel）语义** —— 见 M1。补充：api.rs:300-316 用 connect_epoch 做代次比对、cancel_connect() 递增代次，devices_connect 轮询里检测，这是**能工作**的机制。缺口在会话层：closing 只能落到命令之间；且 session.rs:2212-2224 的 reconnect 在每次退避后又置检查，一旦 stop() 把 closing 清回 false（session.rs:2209），正在等待的后台重启仍可能继续。
7. **zombie adb 进程** —— 见 H4、H1。正面点：server.rs:375-384 的 kill 与 387-401 的 reap_local（terminate → 等 2s → kill → 等 2s）是对的；问题在「没有 Drop 兜底」与「kill 只杀 adb.exe、设备端靠 pkill 兜底」。
8. **locator 的「远端弹窗/坐标点击流程」** —— **核实结论：本层不存在，前提不成立。** locator.rs 全部代码是 TCP 探测、mDNS 解析、ARP 表、端口扫描与状态聚合，没有任何 input tap / input keyevent / 坐标注入（全仓 grep input tap 只命中 docs/DESIGN.md:84 对旧方案的描述）。与「平板弹窗」相关的只有 adb.rs:346 的一句静态文案「平板未授权 USB 调试，请在平板上点『允许』」。设计上也是必然：unauthorized 状态下 adb shell 不可用，任何「自动点掉授权弹窗」都不可能实现。若设计文档/UI 文案有「自动处理授权弹窗」的承诺，属**不可实现契约**，应改成引导文案。（坐标点击真正在 logic/router.rs 的指针校准/接管流程与 tablet/uhid.rs，与 locator 无关。）
9. **超时常量是否一致** —— **不一致**，详见 L8 与 M2/M4/M11：connect 20/6/4；disconnect 1/3/3；shell 5 与 ORIENTATION_QUERY_TIMEOUT_S = 8（session.rs:214）；teardown 预算 5s vs 最坏 10s+；两个 adb 常量零引用。
10. **Windows CreateProcess 标志/引号处理** —— 只设 CREATE_NO_WINDOW = 0x0800_0000（adb.rs:461-466、locator.rs:438-443）。**没有** CREATE_NEW_PROCESS_GROUP、DETACHED_PROCESS、Job Object，所以 kill() 只能杀直接子进程（H1/H4 的根因之一）。引号/参数层面**安全**：所有参数走 Command::arg（adb.rs:454-456），Windows 会正确加引号，含空格的 serial 不会被拆开；唯一裸字符串入口是 adb shell <command>（L7），由 adb 自己拼成字符串交给**设备端** sh，不经过 Windows 的 shell，因此不存在主机侧命令注入。真正的注入面在设备侧，且当前参数全部来自常量。

---

## 五、跨文件契约矩阵（漂移一览）

| 契约承诺 | 承诺处 | 实际实现 | 结论 |
|---|---|---|---|
| 只关 PadLend 建的无线连接 | adb_links.rs:8-10 | adb.rs:1453-1457 空目标时 take_all() + 无参 disconnect | 漂移（M3） |
| 不再接受「唯一在线设备」兜底 | session.rs:2339 | adb.rs:327-334 仍在，session.rs:2344-2346 可回落 | 漂移（M9） |
| adb 错误码映射给 Router 用 | adb.rs:1747 | 零调用；session.rs:126-133 另写一份 | 死代码 + 重复 |
| 超时必须返回 TimedOut | adb.rs:441 | 超时后无上限 join（adb.rs:549-554） | 可违反（H1） |
| 每个耗时阶段之间都能取消 | session.rs:2051-2053 | 只能落在 adb 调用之间（最长 8s） | 部分违反（M1） |
| 会话清理在 5s 内完成 | engine.rs:2166-2178 | teardown 最坏约 10s+（session.rs:3592-3624） | 冲突（M2） |
| 外壳只等引擎 8s | adb.rs:34 | router.stop() 无超时 join（router.rs:2103） | 冲突（M2） |
| 配对服务端口不能用来 connect | locator.rs:35-36 | locate_with 用 service=None（locator.rs:626） | 漂移（L2） |
| 实例名保留原始大小写 | mdns.rs:84 | mdns.rs:303/350 小写化 | 注释错（L6） |
| 端口必须是合法端口 | 隐含（api.rs:250-252 文案） | adb.rs:152-171 不校验范围，locator 校验并回落 | 漂移（M6/M7） |

---

## 六、建议修复顺序

1. **H1**：超时路径改为「kill 后按超时 join 读线程」（把 join 放进带超时的 channel，或 kill 后直接 drop(handle) 而不 join）。这是唯一能造成永久卡死的缺陷。
2. **H5**：归属改为「命令执行后探测 + 退出前复核」，读 ANDROID_ADB_SERVER_PORT；kill_server 失败不要置状态。
3. **H2**：maybe_auto_relocate 增加 router 的 device_suspended() 判断；用户断开后停止自动重定位。
4. **H3**：去重条件放宽为「存在干净且在线的不同 serial」即可，不再要求 model/device 相等；或按 transport_id/硬件序列号对齐。
5. **H4**：给 SystemChild/SystemStream 加 Drop（let _ = self.child.kill(); let _ = self.child.wait();），spawn_stream 合并 stderr 或至少缓存最后 N 行错误。
6. **M1/M2**：统一超时常量表（把 ADB_CONNECT_TIMEOUT/ADB_PAIR_TIMEOUT 用起来），会话侧给 adb 调用传「剩余预算」而非固定值；teardown 预算与 engine 5s 对齐（或 engine 放宽到 12s）。
7. **M3/M4/M9**：删除空目标的 disconnect 全断分支；shell_result 返回 Result（至少带出 stderr/超时原因）；补 select_device 的严格模式。
8. **M5/M10/M11**：devices.locate 默认 allow_scan=false（二段式：先 mDNS，再「深度查找」按钮）；release_adb_connections 先判 adb 可用再 take。
9. 其余 L 项：清理死代码（to_router_code、exec_out、popen_shell_stream、重复的 wait_for_device）、修正注释（session.rs:2339、mdns.rs:84、adb.rs:1747）、补端口范围校验。
