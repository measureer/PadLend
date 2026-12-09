# padlend-core/src/service 只读审计报告

- 仓库：C:\Code\PadLend（PadLend 2.7.1）
- 审计范围：padlend-core/src/service/ 下 engine.rs、api.rs、registry.rs、diagnostics.rs、serializers.rs、clockfmt.rs、mod.rs；为核对契约额外只读 padlend-core/src/methods.rs、rpc.rs、config.rs、constants.rs、tablet/adb.rs、logic/router.rs 与 src/api、src/store、src/lib/actions.ts、src-tauri/src/bridge.rs 的相关片段。
- 实测行数（与任务书给的数字略有出入，以实际文件为准）：engine.rs 2954、api.rs 1343、registry.rs 1310、diagnostics.rs 701、serializers.rs 550、clockfmt.rs 104、mod.rs 38。
- 方法：静态阅读 + 仓库内 grep 交叉核对（未运行 cargo/测试，未修改仓库任何文件）。
- 结论速览：发现 4 个严重、12 个中等、若干轻微问题。

## RPC 方法表 / api 实现 / serializers 三方对照结论

1. methods.rs:13-44 的白名单共 29 项，api.rs:74-114 的 dispatch 恰好 29 个方法分支，逐一对应，没有“白名单有而 dispatch 无”或反之的漂移。
2. 但 app.shutdown 在生产路径不会进 dispatch：rpc.rs:196-200 在 stdin 主循环里先截获该 method、同步执行 engine.shutdown() 后直接写响应并 break，因此 api.rs:78 的 app.shutdown 分支只在单元测试里可达；api.rs:66 的注释“app.shutdown 由 methods 层提前拦截”也因此是错的（拦截发生在 rpc 层）。
3. 前端 RPC 表只有 25 项（src/api/client.ts:141-168），config.get、engine.state、engine.metrics 三项白名单方法与 dispatch 实现齐全却全仓无调用者（只有 methods.rs/api.rs/测试/mock 出现），属于死 RPC。
4. serializers 与前端类型的字段集整体一致：facts_dict、device_entry_dict、desktop_dict、placement_dict、metrics 键名、snapshot 与 src/api/types.ts 的 DeviceFacts/DeviceItem/Desktop/Placement/Metrics/Bootstrap 均对得上；唯一明确的契约矛盾是 DiagnosticsResult.device.serial（见 S2）。
5. 事件侧：engine 的 state/metrics/facts/devices/placement/config/clipboard/orientation/log 与 diagnostics.progress 都有前端订阅（src/store/events.ts:48-105），没有“只发不收”的事件名；但 devices 事件的语义被破坏（见 S1）。

---

## 严重

### S1. devices 事件会把在线设备列表整个覆盖成“只剩历史离线记录”

- 位置：padlend-core/src/service/engine.rs:1793-1797（publish_devices 末尾无条件赋值并 emit），engine.rs:1857-1864（locate_devices 传 &[]），engine.rs:2088-2090（maybe_auto_relocate 传 &[]）；前端 src/store/events.ts:67-71、src/lib/actions.ts:101-107。
- 问题：publish_devices(entries, error) 用参数 entries 重新构造 self.devices；locate_devices 与 maybe_auto_relocate 调它时 entries 传空数组。publish_devices 结尾不看 entries 是否为空，1485 行左右构造好的 devices 里只会有 known_records 生成的 remembered 离线行，然后无条件写入 self.devices 并推送 devices 事件。前端 events.ts:67-71 收到后直接 setDevices(p.devices)，是整体替换；locateDevices（actions.ts:101-107）拿到 devices.locate 的返回值后既不刷新列表也不重扫。
- 影响：用户在设备页点“查找设备”（或后台每轮自动重定位成功）后，正在连接的平板会从设备页消失/变为离线，必须手动再点“扫描”。bootstrap 时 actions.ts:72-73 并行发 devices.scan 与 devices.locate，竞态下列表也可能被 locate 覆盖。watcher 每 500ms 调 maybe_auto_relocate（engine.rs:1029-1054），随时可能触发。
- 建议：publish_devices 在 entries 为空时只更新 located/日志、不覆盖 self.devices、不发 devices；或给 locate 单独的事件/参数（merge 而非 replace）。

### S2. diagnostics.run 的 RPC 返回值里 summary/errors 未脱敏，且 device.serial 恒为字面量 "<serial>"，与前端类型声明相反

- 位置：padlend-core/src/service/api.rs:899-915；padlend-core/src/service/diagnostics.rs:203-233（summary 第一行是真实序列号）、diagnostics.rs:249-255（只有 text 里的 summary 被 redact）；前端 src/api/types.ts:199-205、测试 api.rs:1305。
- 问题：diagnostics_run 中 text = report.to_text() 是脱敏后的，但 summary = report.summary()（api.rs:900）与 errors = report.errors.clone()（api.rs:901）是原始数据，一起放进同一个 RPC result；summary 第一行是“设备：{entry.serial}（state）”（diagnostics.rs:206），errors 来自 adb stderr，可能带序列号/IP。另一方面 api.rs:905-908 把真实 serial 丢弃，恒返回 "<serial>"，而 types.ts:203 注释声明这是真实序列号，api.rs:1305 的测试还把这个占位符固化了下来。
- 影响：隐私承诺（diagnostics.rs:240、导出包 README 第 320 行）只对 text 成立；任何拿 summary/errors 做展示或转存的调用方都会拿到原始序列号。device.serial 恒占位又让前端无法区分“没检测到设备”和“有设备但被隐藏”，类型契约失真。
- 建议：summary/errors 走与 text 相同的 redact；device.serial 要么返回脱敏后的值并改类型注释，要么删掉该字段；同步修改 api.rs:1305 的测试预期。

### S3. 脱敏规则覆盖不足：短序列号、IPv6、连字符 MAC、大小写不同的用户目录都不处理，但文案声称已隐藏

- 位置：padlend-core/src/service/diagnostics.rs:294-303（device_serials 只收 len>=4）、diagnostics.rs:443-453（redact 只替换 len>=4 的序列号）、diagnostics.rs:455-480（MAC 只认冒号分隔）、diagnostics.rs:482-524（只认 IPv4）、diagnostics.rs:526-540（只认反斜杠 "\\Users\\"）；声明见 diagnostics.rs:240 与 diagnostics.rs:317-321。
- 问题：序列号长度小于 4 时完全跳过；IPv6 地址、AA-BB-CC-DD-EE-FF 形式的 MAC、小写 \\users\\ 或正斜杠 C:/Users/ 都不会命中。diagnostics.rs:581-589 的测试本身就用 "ABC"/"OFF" 这类短串，正好落在不脱敏区间。
- 影响：导出的 zip 与 RPC 文本可能带出真实隐私数据，与 README.txt 的“已自动隐藏设备序列号、IP/MAC 地址、Windows 用户名与用户目录路径”不符；支持人员按说明以为安全。
- 建议：去掉 len>=4 门槛（短串脱敏误伤可接受/可加词边界）；MAC 同时支持 - 分隔；补 IPv6 与两种斜杠/大小写的用户目录规则；用测试覆盖这些形态。

### S4. 退出路径可能被外壳 8s 强杀，导致“不写 exit.clean”这一步都没机会执行，下一次启动会信任上一轮遗留的 exit.clean

- 位置：padlend-core/src/service/engine.rs:2163-2206（5s 会话超时→release_adb_connections→kill_server→mask_release→unclip→最后才写/删 exit.clean），engine.rs:2125-2136（每个无线端点 adb disconnect 各 3s），src-tauri/src/bridge.rs:160-206（发完 app.shutdown 后最多等 8s 就 taskkill /T /F）。
- 问题：引擎 shutdown 的最坏耗时是 5s（recv_timeout）+ N×3s（release_adb_connections）+ kill_server，之后才执行 mask_release/unclip 与 exit.clean 的写/删。外壳只等 8s。若超时被 taskkill，engine.rs:2205 的 remove_file(exit.clean) 不会执行，上一轮正常退出留下的 exit.clean 仍在；下次启动读到它就会跳过孤儿清理（注释与启动逻辑均以该文件为“上次干净退出”的依据）。同时 rpc.rs:196-200 在 stdin 线程同步跑 shutdown，rpc.rs:212-221 只给在飞请求 1.5s（CONNECT_TIMEOUT 却是 30s），在飞的 devices.connect 等可能在 shutdown 之后继续写配置/拉会话。
- 影响：平板上的 scrcpy-server、adb forward、pointer_speed、ClipCursor 遮罩可能残留；用户看到“退出后平板还在被接管/鼠标被锁”。强杀还会让退出过程不可诊断。
- 建议：shutdown 一开始就删除/标记 exit.clean（把“本次不干净”先落盘），再做慢清理；外壳等待时间与引擎预算对齐（或两阶段退出）；把 shutdown 放到可以 join 的线程并拒收新请求，给在飞请求明确的取消与超时。

---

## 中等

### M1. layout.save 在持有配置锁的闭包里做磁盘 IO，且保存失败不回滚内存；layout.remove 的删除与保存拆成两次加锁（非原子）

- 位置：padlend-core/src/service/api.rs:704-729（with_config 闭包内 config.save，724-727 失败只 push problem 后返回 Err），api.rs:781-790（remove 与 save 分两次 with_config），api.rs:795（无条件 set_layout_key("","")）。
- 问题：layout_save 先在闭包内改 config.layouts/config.placement，再在锁内 config.save；失败时只把错误返回，内存配置仍是新值。对比 config.save 的 api.rs:195-205 有 backup + replace_config 回滚，两条写配置路径的失败语义相反。layout_remove 先删（781）再单独加锁保存（782-790），期间其它请求能看到“已删除但未落盘”的状态；保存失败同样不回滚。
- 影响：磁盘写失败（只读目录、磁盘满、杀软锁文件）后，界面提示保存失败，但引擎继续用新布局；下一次任意 config.save 会把这份“失败”的布局落盘。layout.remove 无条件清 layout_key 还会丢掉仍在生效的布局键。
- 建议：layout_save 复用 config_save 的备份/回滚模式，并把 save 移出锁外；layout_remove 合并为一次 with_config（删除+保存），失败恢复；只有确实删掉了才清 layout_key。

### M2. devices.connect 的两条取消路径不回滚 requested_serial，失败路径才回滚

- 位置：padlend-core/src/service/api.rs:303-316、api.rs:329-334（取消直接 return），api.rs:388-392（失败路径才恢复 previous_serial）。
- 问题：进入函数就先 set_requested_serial(serial)，取消时立刻返回，不恢复 previous_serial。配置里留下一个用户主动取消/未连上的地址。api.rs:301-302 的注释明确说这样会让下次启动 auto_connect 照着它连。
- 影响：用户取消连接后重启，auto_connect 会尝试一个已知连不上的地址，表现为“启动后长时间连不上”。
- 建议：把恢复逻辑抽成 guard/闭包，所有早退路径统一恢复；或在成功后才持久化 requested_serial。

### M3. 同一“是否无线端点”的规则有三份实现，且互相矛盾

- 位置：padlend-core/src/service/engine.rs:2461-2470（冒号 / "_adb-tls" / 可解析为 IP）、padlend-core/src/service/registry.rs:54-60（冒号 / 以 VOLATILE_SUFFIXES 结尾）、padlend-core/src/tablet/adb.rs:210-214（冒号 / "_adb-tls-connect" / ".tcp"）；调用点 engine.rs:2411、api.rs:306、api.rs:371、api.rs:547。
- 问题：裸 IP（如 192.168.1.20）在 engine 版是无线、在 registry 版不是；mDNS 名 "xxx._adb-tls-pairing._tcp" 在 registry 版取决于后缀表，在 adb 版可能不命中；devices_connect 又用裸 serial.contains(':')（api.rs:306），是第四份。于是同一台设备在不同路径得到不同分类：should_auto_relocate（engine.rs:2411）会把它当无线而要求 auto_connect 开关，registry 的 canonical_hardware_serial（registry.rs:68）却可能把它当硬件身份，传输类型展示（serializers.rs:157）又走 adb 版。
- 影响：无线/USB 判定不一致会导致自动重定位、硬件身份归一化、USB-only 向导过滤在不同入口表现不同；换 DHCP 地址后布局身份可能跟着变。
- 建议：只保留一个函数（建议放 tablet/adb.rs 或 constants 旁）并统一调用；补裸 IP、mDNS 名、大小写、端口缺省的测试。

### M4. adb devices 输出有两份解析器，状态集合与兼容性不同；诊断报告与设备页可能给出不同结果

- 位置：padlend-core/src/service/diagnostics.rs:63-95（7 种状态、大小写敏感、要求 serial 与 state 各占一个 token），padlend-core/src/tablet/adb.rs:224-...（KNOWN_STATES 12 种、处理 "no permissions"、把 serial 允许含空格并 lower-case 比较），api.rs:941-958（又一份“第二列 == device”的简化解析）。
- 问题：diagnostics 版不识别 "no permissions" 等状态，也没有大小写归一化；遇到带空格的 mDNS serial 会把状态 token 错位后丢弃。于是 devices.scan（adb.rs）能看到/标注的设备，在 diagnostics.run 的“设备”概要里变成“未检测到设备”或不同状态；wizard 的 online_serials 又只认第二个 token 为 device。
- 影响：用户拿诊断包求助时，报告与界面事实不一致，增加误判。
- 建议：diagnostics/api 直接复用 tablet/adb.rs::parse_devices，删除副本；wizard 的 USB 过滤在解析结果上做。

### M5. 热键同时注册到 RegisterHotKey 与低级键盘钩子两条派发路径，没有去抖/幂等

- 位置：padlend-core/src/service/engine.rs:833-835（router.set_capture_hotkeys）、engine.rs:853-894（HotkeyManager 注册同一批热键）、engine.rs:905-913（两条路径最终都进 fire_hotkey）；padlend-core/src/logic/router.rs:5590-5605（Captured 时吞键并写 pending_hotkey）。
- 问题：同一组合键既注册了系统热键（WM_HOTKEY），又交给钩子在接管态匹配。正常情况靠 router 的“Captured 才吞”和状态机避免双触发，但两条路径没有共享的“本次按键已处理”标记；当低级钩子被系统跳过/超时（LL 钩子有超时限制）而 WM_HOTKEY 仍投递，或状态切换与钩子回调交错时，一次按键会执行两次 fire_hotkey（Toggle 类动作会“交还再接管”）。
- 影响：用户按一次交还热键，可能瞬间恢复接管，表现为热键偶尔失灵/闪一下。
- 建议：两条路径共用“按键时间戳+动作”去抖（例如 50ms 内同一动作只执行一次），或接管态不再注册系统热键。

### M6. rpc 请求线程没有 catch_unwind：handler panic 时前端要等满 120s 才收到超时

- 位置：padlend-core/src/rpc.rs:229-272（每请求一线程，243-265 直接调 methods::dispatch），src-tauri/src/bridge.rs:150（call 超时 120s）。
- 问题：dispatch 或 handler 里的 panic 只会让该线程展开，既不写响应也不通知前端；in_flight 名额随 Drop 归还，但调用方永远等不到结果，直到 120s 超时。
- 影响：一次意外 panic（索引越界、除零、unwrap）表现为界面卡 2 分钟，且日志里可能只有 stderr 的 panic 信息，用户以为软件死了。
- 建议：在请求线程内 catch_unwind，panic 时写结构化错误响应；同时保留 panic payload 到日志。

### M7. rpc 读循环遇到非 UTF-8 行会 break，整个业务服务退出

- 位置：padlend-core/src/rpc.rs:162-170（for line in reader.lines()，Err 时打印并 break）。
- 问题：stdin 的 NDJSON 里只要出现一行非法 UTF-8（外壳 bug、外部工具写入、编码损坏），lines() 返回 Err，循环退出，服务自行 shutdown；前端只看到 service:disconnected。
- 影响：单行坏数据导致整个引擎停摆，正在接管的平板被释放。
- 建议：对 read_line 的 InvalidData 跳过该行继续读（或按字节缓冲 + 逐行 from_utf8 容错），并记录告警。

### M8. maybe_auto_relocate 在 500ms 轮询线程里同步跑最多数秒的网络扫描

- 位置：padlend-core/src/service/engine.rs:1029-1054（watcher 每 500ms sleep 后 poll_facts_once + maybe_auto_relocate），engine.rs:2086-2090（relocate_wireless_with(1.2, 1.0, allow_scan)），engine.rs:55-57（扫描总预算 3.5s、单次握手 4.0s）。
- 问题：watcher 的节拍是 500ms，但一次自动重定位可能做 mDNS/ARP/端口扫描，预算 3.5s，单次 adb connect 握手 4s。扫描期间 facts 轮询完全停摆。
- 影响：设备插拔/转屏后 UI 的状态、facts、布局切换最多延迟数秒；如果扫描重试，延迟会叠加，表现为“转屏后布局慢半拍”。
- 建议：把重定位拆到独立线程/任务，watcher 只投递请求；或在扫描期间用独立 facts 轮询线程。

### M9. remember_device 在注册表锁内做磁盘保存，并且用 let _ 吞掉保存错误（同类失败在别处会记日志）

- 位置：padlend-core/src/service/engine.rs:1542、engine.rs:1596（let _ = registry.save()），engine.rs:1697-1705（同类路径用 save_checked + emit_log）。
- 问题：remember_device 持 registry 锁调用 registry.save()（写盘+rename），阻塞其它设备查询/注册表操作；写失败时静默。adopt_live_endpoint 路径却会显式记录失败。
- 影响：磁盘异常时“记住设备”悄悄失效，重启后设备列表丢失；高频 facts 变化时持锁 IO 放大延迟。
- 建议：锁内只改内存，锁外统一 save_checked 并记日志；所有落盘点共用一套错误处理。

### M10. 死 RPC 与两套 metrics 口径：engine.state 用最近推送值，engine.metrics 用实时值，而两者前端都不调用

- 位置：padlend-core/src/service/api.rs:870-879（engine.state 用 engine.metrics_value()），api.rs:104-105（engine.metrics 用 current_metrics_value()），engine.rs:1195-1208（两个取值函数）；前端 src/api/client.ts:141-168 没有这两项。
- 问题：两个 RPC 形状重叠、metrics 口径不同（一个可能是 500ms 前的旧值，一个是即时值），且白名单/dispatch 都保留着，容易让后续调用方误用；engine.state 的字段与 app.bootstrap 的 snapshot 也大面积重叠。
- 影响：维护成本与误用风险；当前无功能影响（无调用者）。
- 建议：删除 config.get/engine.state/engine.metrics 或让它们复用 snapshot/current_metrics 的唯一实现；若保留，明确文档口径。

---

## 轻微

1. engine.rs:1126-1128 的 started() 无调用者；engine.rs:1143-1145 system_adb() 只被测试 engine.rs:2607 使用；engine.rs:1252-1254 log_count 仅测试；engine.rs:2145-2147 shutdown 里的 if !started.swap(false) 是空体——四处死代码。
2. engine.rs:533 在 init_router 之后执行 *lock(&engine.metrics)=engine.current_metrics_value()，此时 router 刚建、尚未 start，结果与 metrics 自身等价，等于一次无作用的写。
3. diagnostics.rs:56 的 server_jar 字段在 diagnostics.rs:145 与 411 被赋值，但全仓没有读取（只用 server_jar_present，diagnostics.rs:230）——死字段，且容易让报告里看起来“有 jar 信息”其实文末不展示。
4. api.rs:66 注释称 app.shutdown 由 methods 层提前拦截，实际是 rpc.rs:196-200；api.rs:78 的分支生产不可达（见对照结论第 2 条）。
5. 配置校验两份：serializers.rs:266 已调用 crate::config::validate_tree，api.rs:199 又调 config.validate()；config.rs:821-856 的 validate 与 config.rs:1437 的 validate_tree 是两套规则（文案相同），而 config.rs:1434-1436 注释声称只保留 validate_tree 一份。
6. 朝向规则两份：engine.rs:1381-1391（orientation_bucket）与 serializers.rs:127-137（facts_dict 内联）逐字重复；layout_identity（engine.rs:1358-1371）又与前端 actions.ts:203 的 hardwareSerial||serial 重复。建议抽一处。
7. engine.rs:1376 与 1359 在已传入 facts 的情况下仍先 lock(&self.facts).clone()，每次调用多一次加锁+克隆（布局/朝向判定频率不低）。
8. placement_from_config（engine.rs:1286-1331）对每个 segment 调 monitor_device（engine.rs:1276-1283 每次都 desktop.monitors() 全量克隆+线性查找），apply_placement_to_config（engine.rs:1334-1348）再调一次，O(n²) 且重复枚举；显示器/段数量小，影响有限。
9. devices_remove（api.rs:648-657）：无论是否真的移除成功都 engine.save_config()、emit config、并写“已从列表移除 {serial}”日志（removed=false 时文案错误）。
10. devices_scan（api.rs:225-230）把任何包含 "adb" 的错误统一改写成“未找到 adb（打包版应内置）”，掩盖 adb 版本不匹配/接口不可用等真实原因。
11. wizard_check：api.rs:966 用 stdout.contains("unauthorized") 裸子串判断；api.rs:1015 对 step>1 一律 ok，而 src/features/dialogs/SetupWizard.tsx:50-52 只调用 step 0/1，该分支不可达；step1 忽略 run_adb 的退出码。
12. devices_add（api.rs:271-285）先 adb connect 20s，随后 devices_connect（api.rs:306-310）对同一地址再 connect 6s，重复探测一次。
13. 连接/取消/断开各写两条日志：api.rs:305 + actions.ts:116；api.rs:314/333 + actions.ts:140；api.rs:436 + actions.ts:152——同一次操作在日志面板出现重复条目。
14. 转屏也是两条：engine.rs:1023-1027 写“屏幕方向：WxH”，src/store/events.ts:85-91 又写一条“平板旋转为…”。
15. layout_save 与 layout_remove 对空 bucket 的展示默认值相反：api.rs:745 默认“竖屏”、api.rs:778 默认“横屏”；空方向时日志与实际行为可能不符（layout_save 只改全局 placement）。
16. 两份同值常量：engine.rs:60 ADB_DISCONNECT_TIMEOUT_S 与 api.rs:64 REMOVE_ADB_DISCONNECT_TIMEOUT_S 都是 3.0，容易各自漂移。
17. 超时注释漂移：api.rs:22 定义 CONNECT_TIMEOUT_S=30，但 engine.rs:357 注释写“不必干等 45s”、api.rs:35 写“真机上是 35s 白等”。
18. README.md:104-105 说 known/macs“非空时每次启动幂等并入 devices.json”，实际只在 registry.devices.is_empty() 时导入一次（engine.rs:415-426），之后不再并入。
19. diagnostics.rs:242 把应用版本当运行时版本（“运行时：Rust {C::VERSION}”）；244 硬编码“配置：config.yaml（位于应用配置目录）”，真实路径是 %APPDATA%\PadLend\config.yaml（constants.rs:189-192），LOCALAPPDATA 存在时日志目录又是另一处（api.rs:145-153）。
20. 诊断包文案：src/features/dialogs/DiagnosticsDialog.tsx:14 称 zip 附带最近 512 KB 日志，实际只有 README.txt+diagnostics.txt（diagnostics.rs:315-326、README.md:164）；src/lib/actions.ts:332 固定 toast“诊断包已导出到桌面”，但 diagnostics.rs:427-440 优先导出到 Downloads。
21. 按键看门狗（engine.rs:211-238）每 20ms 永久唤醒，engine.rs:685 用 std::mem::forget 丢弃 JoinHandle，shutdown 也没有停止条件；退出后到进程结束前仍每秒唤醒 50 次。
22. engine.rs:832 先把 double_taps.clone() 写入，然后立刻对 double_taps.iter() 遍历，克隆可以提前 move 掉（轻微多余分配）。
23. methods.rs:74-76 与 api.rs:113 各自实现“未知方法”错误文案，两处需同步。
24. 事件名/路径依赖：bridge.rs:210-212 把事件里的 '.' 换成 ':'，所以 engine 发 diagnostics.progress、前端订阅 diagnostics:progress 是对的；但 rpc 层直接写 stdout 的响应与事件共用一把 stdout 锁（rpc.rs:130-139），高日志量时会阻塞事件推送（轻微）。

---

## 未覆盖 / 限制

本次未运行 cargo/clippy/测试（避免在仓库内产生构建产物），也未审计 service/ 之外的 tablet/、logic/、win/、src-tauri/ 全量代码；表中的跨模块结论仅来自契约对照所需的最小阅读。
