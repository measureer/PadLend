# padlend-core  tablet/ 子模块只读审计报告

- 审计对象：C:\Code\PadLend\padlend-core\src\tablet\ 下除 adb.rs、session.rs 之外的文件
- 覆盖文件与行数：protocol.rs(896)、uhid.rs(432)、server.rs(1081)、audio.rs(490)、keymap.rs(977)、simulated.rs(617)、mod.rs(12)；另核实 service/registry.rs、service/engine.rs 的「是否无线」判定
- 方式：纯静态阅读 + 与 scrcpy 2.x/3.x control_msg.h、HID 1.11 附录 A/B、Win32 VK 语义逐项比对；未修改任何源文件
- 仓库状态：git 干净，HEAD = ddc47fc，.audit/ 未跟踪
- 结论速览：高 1 条、中 8 条、低 14 条；protocol.rs 的字节序/长度/上下界未发现缺陷（详见第 4 节，避免重复劳动）

| 级别 | 条数 | 主题 |
|---|---|---|
| 高 | 1 | F7 幽灵 UHID 清理校验永久失效 |
| 中 | 8 | HID 常量死副本、第二套键盘状态机死代码、服务端启动/停止序列双实现、remote_jar 与 CLASSPATH 脱钩、kill 语义与耗时、音频 sink 无写超时+线程 detach、forward 副作用与无锁、无线判定四副本冲突 |
| 低 | 14 | 死常量、纯别名、死 getter、clamp 死分支、ignored 无界、重复清理、facts 快照、三处逐字重复的 VK 直通、注释与实现不符等 |

---

## 1. 高

### H-1  F7 清理校验命令与本程序注册的 UHID 设备名不匹配，幽灵 UHID 永远检不出

位置：padlend-core/src/tablet/server.rs:34-35

    /// 清理校验命令：数 scrcpy 相关输入设备。
    pub const VERIFY_CMD: &str = "dumpsys input | grep -c scrcpy";

相关实现与消费点：

- server.rs:404-427 verify_clean()：解析 grep -c 的数字，count != 0 才判脏；count == 0 → "clean" 并返回 true
- server.rs:437-454 stop()：verify_clean 失败才走「sleep 200ms + 再 pkill 一遍」的补刀分支
- session.rs:3604-3624 teardown()：verify_clean 失败才打印 EVENT_TABLET_CLEANUP_GHOST 并补一刀 pkill
- server.rs:8-9 模块头注释：「清理要幂等：kill → forward --remove → 校验（grep scrcpy 计数），校验失败再补一刀 pkill，否则会留下幽灵 UHID（F7）」

事实：本程序注册的 UHID 设备名不是 scrcpy，而是 PadLend 前缀：

- constants.rs:332  pub const HID_MOUSE_NAME: &[u8] = b"PadLend Mouse";
- constants.rs:336  pub const HID_MOUSE_DEVICE_NAME: &str = "PadLend Mouse";（注释：用于在 dumpsys input 文本里认设备，形如 Device <id>: PadLend Mouse）
- constants.rs:338  pub const HID_KEYBOARD_NAME: &[u8] = b"PadLend Keyboard";
- session.rs:3039-3051 建 UHID 时用的就是 C::UHID_MOUSE_ID / C::HID_MOUSE_NAME / C::HID_MOUSE_DESCRIPTOR 这一组
- session.rs:1722 反向证明：本程序自己就是拿 HID_MOUSE_DEVICE_NAME（"PadLend Mouse"）去 dumpsys input 里解析指针真值的

    let Some((panel_x, panel_y)) = parse_pointer_position(text, C::HID_MOUSE_DEVICE_NAME) else { ... };

影响：
1. dumpsys input 里只会出现 PadLend Mouse / PadLend Keyboard，不会出现 scrcpy 字样，grep -c scrcpy 恒为 0，verify_clean 恒返回 true。
2. 于是 server.rs:445-453 的补刀分支、session.rs:3616 的补刀 pkill、session.rs:3612 的 EVENT_TABLET_CLEANUP_GHOST 事件在生产上全部不可达：即使最终真的留下幽灵 UHID（用户表现：平板上多出一个永不消失的鼠标/键盘，且后续连接的输入被它抢走），也既不会补刀也不会告警。
3. 校验恒为「clean」还会让日志与事件统计说谎，排查 F7 类故障时失去唯一可信信号。
4. 附带缺陷：即便把模式改成 PadLend，teardown 里 destroy_uhid()（session.rs:3595）与 verify_clean 之间没有任何等待，内核摘除 UHID 设备是异步的，紧跟其后的 dumpsys 仍可能数到旧设备，产生假「脏」并每次多补一刀 pkill——校验需要带 deadline 的轮询，而不是一次采样。

建议：VERIFY_CMD 改为按 HID_MOUSE_DEVICE_NAME / HID_KEYBOARD_NAME 计数（或 grep -c "PadLend"），模式串从 constants 派生以免出现第三处字面量；verify 改为轮询到超时。

---

## 2. 中

### M-1  HID 常量死副本：注释声称 constants.rs 副本已删，实际相反，且线上用的是 constants 那份

位置：padlend-core/src/tablet/uhid.rs:13-14

    /// Rust 版以本模块为 HID 报告布局与描述符常量的唯一家
    /// （constants.rs 曾有重复副本，2026-11 已删）。

核实结论（这是给「已确认事实」补的行为结论）：

- 两份逐字节相同：mouse 描述符 62 字节、keyboard 描述符 45 字节、设备名 13/16 字节、HID_CLAMP=127（uhid.rs:27 与 constants.rs:365）。
- 线上实际使用的是 constants.rs 那份：session.rs:3039-3051 用 C::UHID_MOUSE_ID / HID_VENDOR_ID / HID_MOUSE_PRODUCT_ID / HID_MOUSE_NAME / HID_MOUSE_DESCRIPTOR；uhid.rs:264-290 的 HID_* 只被 protocol.rs 的测试引用。
- 因此真正的死副本在 uhid.rs，注释把方向说反了。按注释去改 uhid.rs 的常量会得到「cargo test 全绿、线上行为一点没变」；只改 constants.rs 则 protocol 测试仍用旧值通过。
- HID_CLAMP 同样两处：uhid.rs:27（mouse_report 用自己那份）与 constants.rs:365（router/config 用），改一处会让鼠标单报文夹取与滚轮换算分档。

影响：高危维护陷阱（当前两份同值、暂无行为差异），错误的注释会持续误导后来者。

建议：uhid.rs 改为 pub use crate::constants::{...} 再导出，或直接删除 uhid.rs 副本；注释更正为「constants.rs 是唯一家」。

### M-2  uhid::KeyboardState 整套状态机是死代码（约 100 行），文档仍指向它，且 ignored 无界增长

位置：padlend-core/src/tablet/uhid.rs:146-254

    /// 按键状态机：维护修饰位图 + 按下顺序（6KRO，先按优先）。
    /// 只做状态，不发包；调用方拿 KeyboardState::report 的结果走
    /// protocol::uhid_report。同一次按下重复出现是幂等的……
    pub struct KeyboardState { modifier: u8, pressed: Vec<u8>, ignored: Vec<u8> }

- 全项目零生产引用：只出现在 uhid.rs 自己的测试（403/427/443/456/469）。生产键盘状态机是 keymap::Keymap（logic/router.rs 使用 Keymap，发送走 session.rs:3682 的 uhid::keyboard_report）。
- 文档说「调用方拿 KeyboardState::report 的结果走 uhid_report」，在现网不成立，会诱导后来者接入第二套状态机。
- 一旦被接入即出现无界增长缺陷：uhid.rs:219-222

      if self.pressed.len() >= KEYBOARD_KRO {
          self.ignored.push(value);
          return Ok(false);
      }

  自动重复（按住第 7 个键）每来一次 WM_KEYDOWN 就 push 一次，无去重、无上限，长按可无限涨内存；且 ignored 里的键在释放后永远不会补入 pressed（文档自称「释放后不会自动补上」，语义上等于永久丢键）。
- 附带死防御：uhid.rs:63-73 clamp_signed 的 let high = if limit < 0 { -limit } else { limit }; 在 limit == i32::MIN 时溢出（debug 构建 panic），实际只以 127 调用。

### M-3  ScrcpyServer::start()/stop() 生产无调用，session 另写了一套启动与 F7 清理序列，两套逻辑已开始漂移

位置：padlend-core/src/tablet/server.rs:364-370、435-454

    /// 推送 → 清理 → 启动 → 转发，返回端口（对应 start）。
    pub fn start(&self) -> Result<u16, AdbError> {
        self.push_if_needed()?;
        let _ = self.kill(5.0);
        self.spawn()?;
        self.forward()
    }

- 两函数只有 server.rs:1171 / server.rs:1141 的测试调用；生产走 session.rs:2121-2125（push/kill/spawn/forward）与 session.rs:3599-3620（kill/forward_remove/verify/补刀），是逐条手抄的实现。
- 已经漂移的证据：session 版用 kill(2.0)，还额外调 restore_pointer_speed / restore_keep_screen_on 并发送 EVENT_TABLET_CLEANUP_GHOST；server 版固定 kill(5.0) + sleep(200ms)，而它的校验因 H-1 恒真。
- 后果：修 F7 时若只改 server.rs（注释与「对应 start/stop」的措辞都指向那里），线上不生效；反之亦然。

建议：二选一——session 改为调用 server.start()/stop()，或删掉这两个方法并把注释指向 session 的真实实现。

### M-4  ScrcpyServer.remote_jar 字段与实际启动命令的 CLASSPATH 脱钩

位置：padlend-core/src/tablet/server.rs:238/251/259/261 与 266-275

    if let Some(remote) = self.adb.md5(&self.remote_jar) { ... }
    self.adb.push(&self.jar, &self.remote_jar)?;
    ...
    pub fn command(&self) -> String {
        let port = self.port().unwrap_or(C::DEFAULT_SERVER_PORT);
        let mut args = C::scrcpy_server_args(port, self.audio);
        if args.len() > 4 { args[4] = self.version.clone(); }
        args.join(" ")
    }

- 推送/md5 用 self.remote_jar（可由 with_parts 覆盖），但 scrcpy_server_args 把 CLASSPATH 写死为 C::SCRCPY_REMOTE_JAR（constants.rs:236），command() 不做替换。
- 一旦调用方用 with_parts 覆盖 remote_jar，就会「jar 推到 A、启动时从 B 取」，表现为 app_process 立刻退出或跑到旧 jar（当前生产恒传 None，属潜伏缺陷）。
- 同一处还有脆弱的隐式契约：command() 依赖 scrcpy_server_args 把版本固定在索引 4（constants.rs:235-240），参数表一旦插入新项，版本覆盖会静默改到别的参数上。
- constants.rs:203/205 的注释也不成立：注释说 SCRCPY_SERVER_JAR_NAME 由 SCRCPY_VERSION 拼出，实际是两个独立字面量 "5.0.1" 与 "scrcpy-server-v5.0.1.jar"，升版本漏改一处就找不到 jar。

建议：CLASSPATH 由 self.remote_jar 现算；jar 名改为 const fn / once 拼接。

### M-5  kill() 的文档与日志同实现不符，且串行 pkill + reap 最坏阻塞十余秒

位置：padlend-core/src/tablet/server.rs:372-384

    /// 杀掉远端残留与本进程启动的服务端（对应 kill）。
    ///
    /// 返回是否出了错（远端 pkill 失败不致命，与 Python 一样只看本地回收）。
    pub fn kill(&self, timeout: f64) -> Result<(), AdbError> {
        for pattern in KILL_PATTERNS {
            self.adb.shell_ok(&["pkill", "-9", "-f", pattern], timeout);
        }
        self.reap_local();
        eprintln!(
            "[tablet.server] 已执行 pkill -9 -f Server / CleanUp / scrcpy-server-manual.jar"
        );
        Ok(())
    }

- 文档说「返回是否出了错」，实现无条件 Ok(())；调用方（session.rs:2123 / 3599）的 let _ = 因此毫无信息量。
- shell_ok 的返回值被丢弃，日志却恒打印「已执行 pkill …」，即使三条 pkill 全部失败（toybox 无 pkill、设备掉线、权限问题）也打印成功，掩盖真实失败。
- 耗时：三条 pkill 各按 timeout 串行（session 传 2.0）→ 最坏 6s；reap_local 再 terminate + wait 2s + kill + wait 2s → 最坏 10s，全部阻塞在调用线程（停止/重连路径）。server.stop() 更糟：kill(5.0)=15s + 200ms + verify 2s + 3×pkill(2s) + verify 2s ≈ 22s。
- 这些调用都在 UI/RPC 的停止或重连线程上同步执行，用户看到的就是「点断开后卡十几秒」。

建议：kill 返回真实结果；日志按实际结果打印；三条 pkill 合并为一条 sh -c 或共享一个 deadline。

### M-6  音频 sink 无写超时：relay 线程可永久阻塞，stop() 超时后 detach 造成线程/socket 泄漏；且 stop 标志不可复位

位置：padlend-core/src/tablet/audio.rs:52-66、147-163、204-217、229-241

    pub fn connect_sink(port: u16, timeout: f64, factory: &dyn SocketFactory) -> Result<Arc<dyn SocketIo>, String> {
        ...
        let _ = socket.set_read_timeout(None);
        Ok(socket)
    }

    match sink.write_all(chunk) { ... }

- connect_sink 只设读超时，从不 set_write_timeout（SocketIo 有该方法，控制通道在 session.rs:2795 就设了 send_timeout）。播放器端口若活着但不读（播放器卡死、TCP 缓冲区满），write_all 会无界阻塞。
- stop()（audio.rs:147-163）用 join_timeout(2s)（audio.rs:229-241，10ms 忙等轮询）后直接丢弃 JoinHandle：线程被 detach，仍持有 Arc<Self> 与音频 socket。卡在 write_all 的线程既不会看 stop 标志也不会退出，形成「线程 + socket + 2 个 Arc」的永久泄漏；下一次连接再新建 relay，泄漏逐次累积。
- stop 标志不可复位：start()（audio.rs:128-144）不清 self.stop，若复用同一个 relay，stop 后的 start 会立刻退出循环——而文档两处都写「幂等」（audio.rs:127、146），语义上不成立（当前每次连接新建 relay，掩盖了这一点）。
- stop() 里 close_sink() 之后又 self.sink.lock() 置 None（audio.rs:159-162），重复清理。
- 死字段：factory（audio.rs:72）仅在 run() 末尾 let _ = &self.factory;（audio.rs:224）被引用，纯为延命；degraded 在 sink_port = None 时为 false，即「没配播放器」与「播放器正常」不可区分。

建议：connect_sink 里 set_write_timeout(1~2s)；join_timeout 超时记录告警；start() 复位 stop。

### M-7  forward() 对候选端口逐个执行外部副作用，port 写入无锁

位置：padlend-core/src/tablet/server.rs:314-338

    let candidates: Vec<u16> = match self.port() {
        Some(port) => vec![port],
        None => C::SERVER_PORT_RANGE.collect(),
    };
    for port in &candidates {
        // 旧 forward 必须先摘掉，否则 adb 报 "already exists"。
        self.adb.forward_remove(*port);
        match self.adb.forward(*port, REMOTE_ABSTRACT) {
            Ok(()) => { ...; *guard = Some(*port); return Ok(*port); }
            ...
        }
    }

- 每个候选端口都先 adb forward --remove（一次进程往返），失败还会继续下一个：范围 1234..=1244（constants.rs:219，11 个），最坏 11 次 remove + 11 次 forward，按每次 50-150ms 计可达 1-3s，全部在连接关键路径上；且 remove 是全局副作用，会摘掉别的 PadLend 实例或用户手工建的、恰好落在该范围的 forwarding。
- 「先 remove 再 forward」本身正确（防 already exists），但应只对即将尝试的那个端口做，而不是对全部候选无差别执行。
- forward() 是 pub fn，port 的读-改-写没有整体加锁（只在最后写 Some 时短暂持锁）：并发调用会各自 forward 成功不同端口、后者覆盖 port，前者留下无人释放的 adb forward。spawn() 同样有 TOCTOU（server.rs:279 proc_alive → 291-293 塞 child），并发会起两个 app_process。当前调用点都在连接序列内、未发现并发，属接口层隐患。
- 失败时 port 不回滚为 None，后续 forward_remove 会摘「上一次的端口」而不是本次尝试的端口。

### M-8  「是否无线」四副本行为确实不同（核实结论，供决策）

四处实现（已知存在四份），差异是实的，不只是重复：

| 位置 | 判定 | 是否 trim |
|---|---|---|
| tablet/adb.rs:210-214 | serial.contains(':') \|\| contains("_adb-tls-connect") \|\| contains(".tcp") | 否 |
| tablet/session.rs:821-823 | 同 adb.rs（用于决定「USB 报错」还是「TCP 探测」，session.rs:2355） | 否 |
| service/registry.rs:54-60 | trim 后 contains(':') \|\| 对 VOLATILE_SUFFIXES（registry.rs:26）做 ends_with | 是 |
| service/engine.rs:2461-2470 | contains(':') \|\| contains("_adb-tls") \|\| serial.parse::<IpAddr>() 成功 | 否 |

典型分歧：
- 裸 IP "192.168.1.20"：engine 判无线，其余三处判 USB → UI 标 USB，engine 按无线做重定位。
- "adb-XXX._adb-tls-pairing._tcp"（配对临时名）：registry/engine 判无线，adb.rs/session 判 USB → 界面标 USB、session 直接报「USB 未连接」，registry 却当无线丢弃/合并身份。
- "foo.tcp"：adb.rs/session/registry 判无线，engine 判 USB。
- 带尾点或前后空格（mDNS 名常见）：registry 的 trim/ends_with 与另三处的 contains 再分叉。

使用面：UI 传输标签走 adb::is_wireless（serializers.rs:157）；身份归一化与同主机合并走 registry 版（registry.rs:63-75、686、854；api.rs:371/547/956）；engine 走自己那份（engine.rs:2070/2411）。同一 serial 在「界面标签 / 身份归一化 / 断线重定位」三处可能得到相反答案。

建议：收敛为一处 pub fn is_wireless_serial(&str) -> bool（以 registry 版为基线，补裸 IP、去 pairing 后缀、统一 trim），其余三处改为调用。

---

## 3. 低

L-1  protocol.rs:26/28 死常量：MSG_INJECT_TOUCH_EVENT、MSG_INJECT_SCROLL_EVENT 全项目零引用（触摸/滚轮走 UHID）。建议删或注明「故意不实现」。

L-2  protocol.rs:455-459、527-534 死构造器：back_or_screen_on 与 MSG_BACK_OR_SCREEN_ON 只在测试用（生产后退走 inject_keycode），open_hard_keyboard_settings 只在测试用。属「协议能力保留」，建议注释说明。

L-3  protocol.rs:536-538 protocol::uhid_report 是 uhid_input 的纯别名，生产 3 处调用（session.rs:3073/3669/3684）；两名字并存让「改一个忘一个」变得可能。

L-4  uhid.rs:89-91 all_released_report 只在自身测试使用；生产防粘键收尾直接构造全零报告。

L-5  uhid.rs:63-73 clamp_signed 的负 limit 分支不可达且 limit == i32::MIN 时溢出（见 M-2 末段）。

L-6  server.rs:161-189、303-311 死 getter：audio()、jar()、pushed()、running() 在生产无业务调用（仅 Display 与测试）。其中 running() 每次 fork 最多 3 次 pgrep，若被健康检查误用会变成高频 adb 调用。

L-7  server.rs:387-401 reap_local 在 guard.take() 后立即释放锁，后续 terminate/wait 不持锁——此处无并发，本身不构成缺陷，但并发的 proc_alive() 会在 reap 期间看到 None 并误判「没在跑」，与 M-7 的 spawn TOCTOU 同源。

L-8  无 Drop for ScrcpyServer：对象被丢弃而未 kill/reap 时，Box<dyn ChildHandle> 里的本地 adb 子进程不会被回收（Windows 下不随父进程退出）。当前各路径都会显式 kill，属兜底缺失。

L-9  audio.rs:159-162 stop() 在 close_sink() 之后重复置 sink = None；audio.rs:224 的 let _ = &self.factory; 是纯延命死字段（均见 M-6）。

L-10 keymap.rs:300-328 keymap::key_report 是第二套 8 字节组装器，生产零引用（仅测试）；与 uhid::keyboard_report 语义不同（不去重、不跳 0、>6 直接 Err，而 uhid 版截断第 7 键并去重）。keymap.rs:295-297 已说明分工，属可接受的参考实现，但仍是重复逻辑。

L-11 keymap.rs:445-447 Keymap::report 每次按键 self.pressed.clone()，on_key 每事件返回 Vec，session 再经 uhid::keyboard_report 分配一次 kept：键盘路径每事件 2-3 次堆分配。事件频率低暂不构成性能问题，热路径可零分配（ArrayVec / 复用缓冲）。

L-12 simulated.rs:230-245 ack()/ack_count() 与 acked 字段只服务测试；health()（simulated.rs:303-322）五个字段全由 started 派生，同一布尔值重复四次，无法表达「socket 断但进程在」，做健康断言时容易误判；inject_text/set_clipboard 在未 start 时照样记录，而 send_key/send_mouse/android_action 未 start 时静默丢弃，同一个 double 内两套语义；facts 仅 start() 写一次快照（simulated.rs:353-355），with_size 之后 facts 与 width/height 可能不一致。

L-13 注释与实现不符（除已列者）：constants.rs:32 称 KILL_PATTERN 是「补一刀」用的特征，实际补刀 session.rs:3616 只用单个 KILL_PATTERN，而 server.stop()/kill 用整表；constants.rs:205 注释说 jar 名由版本拼出（见 M-4）；audio.rs:127/146 称 start/stop「幂等」（见 M-6）。

L-14 三处逐字重复的「VK 直通」：logic/router.rs:385-389（SessionPort 默认实现）、tablet/session.rs:1066-1069（send_vk）、tablet/simulated.rs:391-394（send_keycode）都是

        let usage = vk.clamp(0, 255) as u8;
        self.send_key(0, &[usage])

    ① 全部无生产调用（Router 注释自称「诊断/扩展面；Router 核心路径不调用」，RPC 也不调），只有测试与 trait 实现引用，属死/半死代码；② 语义隐患：参数是 Windows VK（VK_A=0x41），却被直接当作 HID usage（0x41 = Keyboard b/JIS），一旦有人真用这个扩展面，键位全错；③ 模拟侧与真实侧同错，因此测试也发现不了。建议删掉这两层重复，或改成 vk → keymap::usage_for(vk) 的真映射。

---

## 4. 已核对正确、不必重复报告的部分

为避免其他审计者重复劳动，以下项目已逐字节/逐条核对，未发现缺陷：

1. protocol.rs 控制消息编码：SET_CLIPBOARD=9（u64 sequence 大端 + u32 len 大端 + UTF-8）、UHID_CREATE=12、UHID_INPUT=13、UHID_DESTROY=14、OPEN_HARD_KEYBOARD_SETTINGS=15、EXPAND_NOTIFICATION_PANEL=5、INJECT_KEYCODE=0 等与 scrcpy 2.x/3.x control_msg.h 一致；u8/u16/u32 字段均先做范围校验（protocol.rs:239-272），无静默截断。
2. protocol.rs:398-452 deserialize_device_message：clipboard 头 type(1)+len(4)、ACK type(1)+seq(8)、UHID_OUTPUT type(1)+id(2)+len(2) 的字节偏移全部正确（body 已去掉 type 字节，故 header[0..2]=id、header[2..4]=len）；半包一律返回 (None, 0)；clipboard 上界 length > DEVICE_MSG_MAX_SIZE - 5 按整条消息算，与 scrcpy 一致；未知 type 返回 Err（流不可对齐，正确）。
3. protocol.rs:468-499 uhid_create 布局 id/vendor/product/nameLen(u8)/name/descLen(u16)/desc 与 scrcpy 一致，空 name、空 desc、长度越界均本地 Err。
4. uhid.rs 报告与描述符自洽：鼠标报告 4 字节对 62 字节描述符（5 键位图 + 相对 X/Y + 滚轮，Logical Min -127 / Max 127）；键盘报告 8 字节对 45 字节描述符（修饰 8 位 + 保留 1 字节 + 6KRO，Usage Max 0x65 恰好覆盖 keymap 里最大的 VK_APPS→0x65）；assemble_report 的 report[2 + slot] 在 slot < 6 时安全。
5. uhid::keyboard_report：usage==0 跳过、1..=255 校验、去重、6KRO 截断（先按优先）均正确。
6. keymap.rs 映射表：VK_TO_USAGE 74 条 = A-Z(26) + 0-9(10) + F1-F12(12) + 附录 B 26 条；公式段（0x41→0x04、0x31→0x1E、0x70→0x3A）与附录 B 静态行（LEFT 0x50 / RIGHT 0x4F / UP 0x52 / DOWN 0x51 / INSERT 0x49 / DELETE 0x4C / OEM 段）全部符合 HID 1.11 附录 B；测试用独立抄本 APPENDIX_B_LITERALS 逐条比对（含顺序）。
7. keymap::modifier_bit：VK_SHIFT 用 scan_low == 0x36 判右（扩展位不可靠，注释正确），VK_CONTROL/VK_MENU 用 is_extended || (scan & 0xE000) 判右；MODIFIER_VK_BITS 只收录 8 个具体左右 VK，通用 VK_SHIFT/VK_CONTROL/VK_MENU 走 scan 分支。
8. keymap::on_key 状态机：修饰键不占 6 个槽位、自动重复不重复占槽、先按优先顺序在释放后保持、溢出只在状态迁移时告警一次（overflowing）、未知 VK 只记一次（unknown_logged）、warnings 上限 WARN_LOG_CAP=64。
9. audio.rs 音频头 AUDIO_HEADER 为小端 "PLAU" + 48000 + 2 + 16，与测试逐字节一致；读循环把 Ok(0) 视为结束、WouldBlock/TimedOut 视为继续；写失败置 degraded 并 shutdown 掉 sink，之后继续读掉音频（不会把服务端写端堵死）。
10. server.rs 手写 md5_hex / sha256_hex 与 RFC 1321 / FIPS 180-4 已知答案一致（含百万 'a' 向量）；expected_jar_sha256 的注释行、星号前缀、带路径条目解析正确；verify_clean 先解析数字再看 rc（grep -c 无匹配时 rc=1 但输出 0），这个顺序本身正确——问题只在模式串（H-1）。
11. simulated.rs：未 start 时 send_mouse/send_key/android_action 静默丢弃（与 Python 一致）；clicks() 按 previous==0 && buttons&0x01 计数；start() 幂等并返回 fresh facts。
12. mod.rs 只有 7 个 pub mod 声明，无问题。

---

## 5. 建议的处理顺序

1. 先修 H-1（一行模式串 + 从 constants 派生 + verify 加轮询）——这是唯一会让用户直接看到「幽灵设备」却毫无信号的缺陷。
2. M-3 + M-5 一起处理：删掉 server.rs 的死 start/stop（或让 session 委托），kill 返回真实结果、合并 pkill、压缩超时。
3. M-6（写超时）与 M-1（常量收敛）是低成本高收益的健壮性修复。
4. M-8（无线判定）建议单独立项：涉及 registry/engine 的身份归一化，需要回归测试。
5. M-2、L-10、L-14 属于「删掉比修好更划算」的死代码清理。
