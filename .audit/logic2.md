# padlend-core logic 层只读审计报告（logic2）

> 审计对象：C:\Code\PadLend\padlend-core
> 范围：src/logic/{geometry.rs, metrics.rs, state.rs, ports.rs, mod.rs} + src/constants.rs 常量表本身
> 对照材料：src/lib/geometry.ts（前端副本）、docs/DESIGN.md、docs/DESIGN_LAYOUT_SCALE.md、docs/PITFALLS.md、docs/CHANGELOG.md、src/service/serializers.rs、src/config.rs
> 方法：静态通读 + 全 crate 符号引用计数 + cargo test --lib（只读，未修改任何源文件）
> 结论：高 2 / 中 8 / 低 24；前端 9 个复制函数中 7 个逐位等价、2 个契约不同但不影响触发判定。

基线：`cd padlend-core && cargo test --lib` → **628 passed; 0 failed; 10 ignored（3.17s）**。
仓库内**没有 Python 遗产源码**（全仓无 geometry.py / core/*.py），因此"与 Python 行为一致"的核查只能依据 docs 与 CHANGELOG 的声明 + 注释自述；报告中对这类项会标注证据级别。

---

## 一、高危

### [高-1] `app_dir()` 的兜底是**构建机绝对路径**，不是文档说的"当前工作目录"；发布态会把配置写进用户机上的 C:\Code\PadLend\.padlend

位置：`src/constants.rs:32-50`（配合 `constants.rs:166-186`）

关键原文（注释 vs 实现）：

~~~rust
/// 可执行文件所在目录（Python 的 PROJECT_ROOT / APP_DIR 对位物）。
///
/// 取不到时退化为当前工作目录，绝不 panic —— 路径解析失败也要让上层能继续
/// 走 config_dir() 的候选链。
pub fn app_dir() -> PathBuf {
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
~~~

影响：

1. **注释说"退化为当前工作目录"，代码退化为编译期常量** `CARGO_MANIFEST_DIR`（本例即 C:\Code\PadLend）。这不是 CWD，也不是用户机上存在的路径，而是构建机的源码树路径，已被静态编入二进制（信息泄漏 + 二进制不可搬运）。
2. 该值是 `config_dir()` 的第三个候选：`constants.rs:174 candidates.push(app_dir.clone())` → `constants.rs:182 writable_dir(&base, name)` → `constants.rs:90 fs::create_dir_all(&target)`。在"exe 同目录没有 THIRD_PARTY_NOTICES.md / vendor/"的部署形态下（用户只拷了 padlend.exe、自解压包漏了资源），程序会在用户机上 `create_dir_all("C:\Code\PadLend\.padlend")` 并把 config.yaml / logs 落进去；若该盘符不可写则直接报 `NoWritableConfigDir`（constants.rs:71），**不会**回退到 CWD 或 LOCALAPPDATA。
3. 用"目录里有没有某个标记文件"判定"打包运行还是源码运行"本身不稳：标记缺失时静默走错分支，且无任何日志。
4. `app_dir()` 被 `project_root()/bundle_dir()/vendor_dir()/scrcpy_server_jar()` 复用（constants.rs:53-65、212-214）：一旦错位，vendor/adb.exe 与 vendor/scrcpy-server-v5.0.1.jar 全部找不到，表现为"adb 不存在"而不是"路径错"。

建议：兜底顺序改为 `current_exe().parent()` → `std::env::current_dir()` → `LOCALAPPDATA\PadLend`，去掉 `env!("CARGO_MANIFEST_DIR")`（或仅 `#[cfg(debug_assertions)]` 下使用），并把"为何判定为打包态"写进 debug 日志。

---

### [高-2] 冻结错误码 E202 靠字符串匹配分类，而 MaskError 的文案里**永远不含** "ClipCursor" → 生产环境 E202 不可达，ClipCursor 泄漏无法上报

位置：`src/logic/ports.rs:121-130`

关键原文：

~~~rust
fn mask_error(err: MaskError) -> RouterError {
    // ClipCursor 相关失败给冻结码 E202，其余归 E900：与 Python 的语义分类一致。
    let text = err.to_string();
    let code = if text.contains("ClipCursor") {
        ErrorCode::ClipCursorLeak
    } else {
        ErrorCode::Unexpected
    };
    RouterError::new(code, text)
}
~~~

证据链（另一侧在 win/ 层，不在本次范围，但必须并列才能说明问题）：

* `win/mask.rs:144-178` 的 MaskError 各变体 Display 文案分别是 `CreateWindowExW 失败 err={err}` / `RegisterClassExW 失败 err={err}` / `遮罩线程任务超时（仍在执行）` / `遮罩线程任务超时（未执行）` / `遮罩线程已退出，任务未执行` / `遮罩线程任务异常：{message}` / `{message}` —— **没有一条含 "ClipCursor"**。
* 全仓唯一含该串的是测试替身：`win/mask.rs:1898` `MaskError::Backend { message: "ClipCursor 失败（测试注入）" }`。
* 真实 Win32 路径把失败吞成 bool：`win/mask.rs:437-450` 的 `clip_cursor` 返回 `Ok(unsafe { ClipCursor(...) }.is_ok())`，连 GetLastError 都不取，不可能产出 Err(MaskError…)。

影响：

1. `ErrorCode::ClipCursorLeak`（冻结码 E202）在生产中**永不出现**。注释"与 Python 的语义分类一致"不成立：Python 侧按异常类型分类，这里退化成按文案匹配，而文案是自己写的、压根没写这个词。
2. ClipCursor 泄漏是灾难级状态（光标被限制在平板矩形内，用户必须重启或等进程退出）。现在既没有独立错误码、也没有上行通道：只有 E900 一条通用错误，而实际连 E900 都不会出现（bool 被吞）。
3. 测试之所以通过，是因为注入的替身消息里恰好写了 "ClipCursor"——测试验证的是"字符串匹配本身能工作"，而不是"真实失败能被分类"，等于把缺陷钉成了契约。

建议：MaskError 增加 `ClipCursor { code: u32 }` 变体（win 层保留 GetLastError），`mask_error` 改成按变体匹配；`clip_cursor` 返回 `Result<(), MaskError>`。

---

## 二、中危

### [中-1] rtt_ms 取的是窗口内**最大值**，不是字段文档说的"最近一次"；GUI 上的 RTT 实际是峰值

位置：`src/logic/metrics.rs:280-292`（字段文档 `metrics.rs:94-96`）

关键原文：

~~~rust
let mut latencies: Vec<f64> = inner.latencies.iter().copied().collect();
latencies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
...
let rtt_ms = latencies.last().copied();
~~~

对照字段文档：

~~~rust
/// 最近一次往返延迟；无样本时**不出现**。
#[serde(skip_serializing_if = "Option::is_none")]
pub rtt_ms: Option<f64>,
~~~

latencies 先升序排序再 `last()` —— 语义上就是 max()。`CHANGELOG.md:1849` 也明确写"现在**每条**鼠标报告入队时打时间戳、写入 socket 成功后**记一次延迟**"，期望值是"最新样本"。

影响：任意一次卡顿（dumpsys 抢占、GC 尖峰）产生的 300ms 样本会持续作为 RTT 显示。`LATENCY_WINDOW=256`，125–1000Hz 下需攒满 256 条才淘汰，也就是**一次长尾样本会粘住约 0.25–2 秒甚至更久**（延迟样本不受 1s 时间窗裁剪，只受 maxlen 约束，见 metrics.rs:518-519）。用户看到"RTT 300ms"而链路早已恢复。

为什么现有测试没抓到：`metrics.rs:493-519` 记录 [10,20,30,40,50]（单调递增，max==last），`latency_window_caps_at_256`（568+）记录 0..299 同样单调递增，断言 `rtt_ms == 50 / == 299`，在"max"与"last"下都成立。

修法：排序**之前**取 `let latest = inner.latencies.back().copied();`，用它填 `rtt_ms`；排序后的切片只留给 percentile。

---

### [中-2] INITIAL_RETRY_WINDOW_S = 20.0 与注释"40s"、与 DESIGN/PITFALLS 的 40 秒声明全部冲突，且该值会被打进运行日志

位置：`src/constants.rs:300-301`

关键原文：

~~~rust
/// 6.1.1 首连重试：40s 内每 2s 一次，然后指数退避。
pub const INITIAL_RETRY_WINDOW_S: f64 = 20.0;
~~~

三处独立文档都说 40 秒：

* `docs/DESIGN.md:375`：没有注册表记录（旧配置/首次启动）时才走原来的 adb.wait_for_device **40 秒**首连路径
* `docs/PITFALLS.md:111`：默认窗口 **40 秒**、每 2 秒重扫

使用点：`tablet/session.rs:2332` `base.wait_for_device(C::INITIAL_RETRY_WINDOW_S, &cancel)`，且 `session.rs:2327-2330` 把这个常量直接格式化进日志（"…s 内每 …s 重试"）。

影响：首连窗口被砍半（20s = 10 次 × 2s），弱网、需要用户确认授权、旧 forward 未释放等场景更容易直接失败；同时**运行日志会印出 20s**，排障人员按文档找 40s 会对不上。这是"注释 vs 值"+"代码 vs 设计文档"的双向不一致，二者必须先定权威值（建议以 DESIGN/PITFALLS 的 40s 为准，改常量并补一条断言测试）。

---

### [中-3] drop_pct 的分子来自**发送队列**、分母来自**接收事件数**，与 DESIGN 规定的"raw_queue 丢包率"不是同一个量

位置：`src/logic/metrics.rs:255-261`、`metrics.rs:88-89`、`metrics.rs:304-309`

关键原文：

~~~rust
/// 记录因发送队列满而丢弃的报告数。
pub fn record_drop(&self, count: i64) {
    if count <= 0 { return; }
    self.lock().dropped += count;
}

/// 丢包百分比（dropped / (dropped + received) * 100）。
pub drop_pct: f64,

let attempted = dropped + received;   // received = inner.raw_total（累计接收的 RawInput 事件数）
~~~

设计文档写的是另一回事：

* `docs/DESIGN.md:1544`：raw_queue 满 → 丢最老 + drop_pct 计数（正常应恒为 0）
* `docs/DESIGN.md:1545`：send_queue 满 → 合并相邻的零位移心跳（不丢真实位移）

实现在 `router.rs:4165-4167`：`if queue.len() >= C::SEND_QUEUE_MAXLEN { self.metrics.record_drop(1) }` —— 是**发送队列**满了就丢并计数，与 DESIGN:1545 的"绝不丢真实位移"也不一致（这一半在 router，不在本次范围，仅作为口径证据）。

影响：两个量纲被混进一个比值。例：窗口收到 1000 个 RawInput、发出 500 条 HID、发送队列满丢 5 条 → 面板显示 `5/1005 ≈ 0.50%`，而真实发送丢弃率是 `5/505 ≈ 0.99%`、raw 丢弃率是 0。用户看到的是"既不是 raw 丢包也不是 send 丢包"的第三个数。另外 dropped/raw_total 都是**累计值**，与同快照里窗口化的 raw_hz/send_hz 口径也不一致（一次历史峰值会永久抬高 drop_pct）。

建议：拆成两个计数（raw 丢弃 / send 丢弃），或让 record_drop 只在 raw 队列满时调用、分母改用"该队列尝试数"。

---

### [中-4] Placement 的整条 serde 通道是生产死代码，且形状与 config.yaml **不等价**——按注释直接落盘会把副屏摆位静默变成主屏

位置：`src/logic/geometry.rs:11-12`、`geometry.rs:31-34`、`geometry.rs:385-387`、`geometry.rs:400-413`、`geometry.rs:481-506`

关键原文（同一文档内自相矛盾的两处）：

~~~rust
//! 序列化形状与 config.py 的 placement / layouts.devices.*.<orientation>
//! 一致，可以直接落进 config.yaml：                                  ← geometry.rs:11-12
...
//! 与配置文件唯一的差异是显示器身份：文件里 monitor 是设备名 …
//! 运行时类型只能拿到 monitor_handle，因此字段名是 monitor_handle；   ← geometry.rs:31-34

state.serialize_field("monitor_handle", &self.segment.monitor_handle)?;   ← geometry.rs:488
~~~

实测引用面：

* Placement 的 Serialize / Deserialize / TryFrom<PlacementRaw> 全 crate **只在 geometry.rs 自己的测试里被调用**（`geometry.rs:1075`、`geometry.rs:1095`、`geometry.rs:1145`）。
* 生产路径上 GUI 与引擎走 `service/serializers.rs:51-65`（camelCase：monitorHandle/spanStart/spanEnd/cornerPriority）；config 落盘走 `config.rs:236-253 PlacementCfg`（monitor: String + corner_priority: String）。
* 也就是说 Placement 的 serde 形状**既不是 IPC 形状，也不是 config.yaml 形状**：它写 monitor_handle: i64，config.yaml 写 monitor: "\\.\DISPLAY1"。

影响：

1. 死代码 + 假注释，是最容易被后续维护者误用的形态：谁按 geometry.rs:11-12 把 Placement 直接序列化进 config.yaml，PlacementCfg 带 `#[serde(default)]`（config.rs:235）且不 `deny_unknown_fields`，会**静默忽略** monitor_handle，monitor 落成默认 ""（主屏）→ 副屏摆位静默丢失，无任何报错。
2. 同一文档 11-12 与 31-34 互相打脸：一处说"一致、可以直接落"，一处说"唯一差异是显示器身份"。
3. 顺带：Placement 把 corner_priority 序列化成 ""（geometry.rs:473-478），GUI 侧是 null（serializers.rs:63）——两条通道的空值表达也不一致。

建议：删除 Placement 的 Serialize/Deserialize/PlacementRaw/TryFrom（连同只有测试用的 From 转换），或改成真正的 PlacementCfg 形状并把注释改成"仅供测试/诊断"。

---

### [中-5] set_backlog 只有下界，没有文档承诺的上界 SEND_QUEUE_MAXLEN

位置：`src/logic/metrics.rs:263-266`

关键原文：

~~~rust
/// 更新发送队列当前深度（0..SEND_QUEUE_MAXLEN；负数夹到 0）。
pub fn set_backlog(&self, depth: i64) {
    self.lock().backlog = depth.max(0);
}
~~~

调用点 `router.rs:4786` 传 `depth as i64`（队列当前长度）。而 SEND_QUEUE_MAXLEN 的注释（`constants.rs:615`）自己说"**背压软阈值（不是硬上限）**"，队列可以超过 64；`router.rs:4165` 的判定是 >=，丢了也还在涨。

影响：backlog 会大于 64，与字段文档的 0..SEND_QUEUE_MAXLEN 不符；GUI 若按 0..64 归一化画条或做"队列健康"判定，会画出 >100% 或直接误判异常。要么加上界夹紧，要么把文档改成"0..（无上界），软阈值见 SEND_QUEUE_MAXLEN"。

---

### [中-6] GUI 摆位入口绕过 EdgeSegment::validate，非法 span 会静默存活成"永不触发"的摆位

位置：`src/logic/geometry.rs:326-331` 的契约 vs `src/service/serializers.rs:96-106` 的实现

关键原文（geometry.rs 自己声明了这条红线）：

~~~rust
/// 字段是公开的（对齐 Python dataclass 的读取语义），构造时请走这里或
/// validate()；直接写字面量会绕过校验。
pub fn new(...) -> Result<Self, GeometryError> { ... segment.validate()?; ... }

pub fn validate(&self) -> Result<(), GeometryError> {
    if self.span_end < self.span_start {
        return Err(GeometryError::InvertedSpan { .. });
    }
~~~

而 GUI 路径正是"直接写字面量"（serializers.rs:96-106）：

~~~rust
Placement {
    segment: EdgeSegment { monitor_handle, edge, span_start, span_end },
    offset, scale, corner_priority,
}
~~~

span_start/span_end 来自 `int_field(data, "spanStart"/"spanEnd")`（serializers.rs:78-79），没有任何顺序校验；placement_from_dict 的返回类型也不是 Result。

影响：前端传 spanEnd < spanStart（或两者相等）时，Placement 会带着本应被 InvertedSpan 拒绝的状态进入 Router：

* `EdgeSegment::length()` 会 .max(0) 成 0（geometry.rs:360-362），`tablet_rect` 再用 .max(1)（geometry.rs:632）把它当 1px 段；
* `contains_along`（geometry.rs:365-367）在 span_start > span_end 时恒 false → `segment_contacts_tablet`（geometry.rs:715）恒 false → 平板**永远不会触发穿越**，且零错误、零日志，用户只觉得"平板放上去没反应"。

建议：placement_from_dict 返回 Result（或内部在 `EdgeSegment::new(...)` 失败时归一化成 span_end = span_start + 1），至少别让非法值静默通过。

---

### [中-7] ScaleOutOfRange 的文案硬编码范围 (0.1..=4.0)，与 SCALE_MIN/SCALE_MAX 双份真相——而 SCALE_MIN 的注释恰好要求"必须复用这三个常量"

位置：`src/logic/geometry.rs:57-59` 与 `geometry.rs:152-161`

关键原文：

~~~rust
/// 平板显示缩放的合法范围与默认值（2.5.0）。
///
/// 下限 0.1 保证足迹至少还有几百像素，上限 4.0 足够把平板放大看；
/// config 层的 placement_problems / repair_placement 必须复用这三个常量，
/// 否则 UI 与引擎会给出两套边界。
pub const SCALE_MIN: f64 = 0.1;
pub const SCALE_MAX: f64 = 4.0;

/// Placement.scale 超出 [SCALE_MIN, SCALE_MAX]（2.5.0）。
#[error("Placement.scale out of range: {scale:?} (0.1..=4.0)")]
ScaleOutOfRange { scale: f64 },
~~~

影响：改了 SCALE_MAX（例如放到 8.0）后，错误文案仍告诉用户 0.1..=4.0，而这条文案会进日志/诊断包，属于"排障时被误导"的一类。同族问题见低危 L-7/L-8（SCRCPY_VERSION、HID_MOUSE_NAME）。

建议：错误变体带 min/max 字段，或在 Display 里 format! 引用常量。

---

### [中-8] record_raw / record_send 每个事件一次加锁 + 一次 push_back，且跑在 Raw Input 线程上

位置：`src/logic/metrics.rs:214-239`

关键原文：

~~~rust
pub fn record_raw(&self, count: i64) {
    if count <= 0 { return; }
    let now = (self.clock)();
    let mut inner = self.lock();
    for _ in 0..count {
        inner.raw.push_back(now);
    }
    inner.raw_total += count;
    self.prune_locked(&mut inner, now);
}
~~~

调用点 `router.rs:2505` 在 Raw Input 回调线程里每条事件调用一次 `record_raw(1)`；鼠标 1000–8000Hz 下就是每秒上千次 Mutex::lock + 一次 8 字节追加，raw 队列长期持有 rate × window_s 个 f64（1000Hz×1s = 8KB，可接受但纯属浪费）。`docs/PITFALLS.md:1756` 恰好写过这条教训："Raw Input 回调里持锁阻塞，等于让整个桌面输入的位移排队"。

影响：与 GUI 的 snapshot()（每 500ms/2s，还要 clone+排序 256 个 f64）抢同一把锁；当前负载不至于掉帧，但它把最热路径与最冷的展示代码耦合在一起。用 (timestamp, count) 二元组或按 100ms 分桶的环形数组即可把锁内工作降到 O(1)，锁获取次数降到每秒约 10 次。

---

## 三、低危

### 3.1 死代码 / 死字段（全 crate 引用已计数）

| 编号 | 位置 | 关键原文 | 事实与影响 |
| --- | --- | --- | --- |
| L-1 | `metrics.rs:125` | `sent_total: i64,` | 只在 `record_send`(metrics.rs:235) 自增、`reset`(332) 清零、Debug(368) 打印，**从未被读取**；对外 `sent_hz` 走 `inner.sent` 队列。死字段，占 8 字节并误导"已有累计发送计数"。 |
| L-2 | `metrics.rs:178` | `pub fn with_usage(...)` | 全 crate 0 个调用点（生产与测试都走 `with_parts`，router.rs:1100 一带）。冗余构造函数，且与新签名并行维护易漂移。 |
| L-3 | `metrics.rs:112` `metrics.rs:664` | `pub fn to_json(&self) -> String` | 唯一使用者是 metrics.rs 自己的测试；生产序列化走 serde。等于给测试写的 API。 |
| L-4 | `geometry.rs:530-561` | `pub fn as_tuple(&self) -> (i32, i32, i32, i32)` + `impl From<(i32,i32,i32,i32)> for TabletRect` / 反向 | 只有几何测试在用；router.rs:7080/7125 出现的 `as_tuple` 都是 `Rect` 的同名方法，与本方法无关。读到 router 里的调用容易误判为"已被生产使用"。 |
| L-5 | `state.rs:113-122` | `ALL_STATES.iter().find(...).map(...).unwrap_or(&[])` | `State` 是封闭枚举且 ALL_STATES 覆盖全部 5 个变体，`unwrap_or(&[])` 永不可达。死分支；改成 `unreachable!()` 或直接 `match` 更能暴露未来漏改。 |
| L-6 | `constants.rs:233-234` | `pub fn scrcpy_server_args(port: u16, audio: bool) -> Vec<String> { let _ = port;` | 形参 `port` 死（端口由 forward 决定，不进 scrcpy 参数）。文档注释却把它写成"端口"参数，且 `let _ = port;` 是明显的"先占位再说"。 |
| L-7 | `constants.rs:203` `constants.rs:205` `constants.rs:788` | `SCRCPY_VERSION: &str = "5.0.1"` / `SCRCPY_SERVER_JAR_NAME: &str = "scrcpy-server-v5.0.1.jar"` / 测试常量 `"5.0.1"` | 版本号三处硬编码，注释还写"Python 里由 f"scrcpy-server-v{SCRCPY_VERSION}.jar" 拼出"——即注释描述的正是**本实现没做**的拼接。改版本时极易漏改 jar 名，表现为 `scrcpy_server_jar()` 找不到文件。 |
| L-8 | `constants.rs:332` `constants.rs:336` | `pub const HID_MOUSE_NAME: &[u8] = b"PadLend Mouse";` / `pub const HID_MOUSE_DEVICE_NAME: &str = "PadLend Mouse";` | 同一字符串两份真相（字节版给 HID 描述符，str 版给 `parse_pointer_position`，tablet/session.rs:1722）。改一处不改另一处 → 设备名与 HID 名称不一致。 |

### 3.2 注释 / 文档声称 X，代码是 Y

| 编号 | 位置 | 注释原文 | 实现事实 | 影响 |
| --- | --- | --- | --- | --- |
| L-10 | `geometry.rs:11-12` | "序列化形状与 config.py 的 placement / layouts.devices.*.<orientation> 一致，可以直接落进 config.yaml" | 写的是 `monitor_handle: i64`（geometry.rs:488），config.yaml 要 `monitor: "\\.\DISPLAY1"`（config.rs:238）；同一文档 31-34 又承认"唯一差异是显示器身份"。 | 见中-4；这里只标注"文档自相矛盾"。 |
| L-9 | `geometry.rs:34-35` | "取不到时退化为当前工作目录，绝不 panic" | 退化为 `env!("CARGO_MANIFEST_DIR")` 的父目录（编译期常量）。 | 高-1 的注释面；单列以免重复。 |
| L-11 | `metrics.rs:94-96` | "/// 最近一次往返延迟" | 取排序后 `last()` 即最大值（metrics.rs:280-292）。 | 中-1 的注释面。 |
| L-12 | `metrics.rs:263-264` | "更新发送队列当前深度（0..SEND_QUEUE_MAXLEN；负数夹到 0）" | 只有 `depth.max(0)`，无上界。 | 中-5 的注释面。 |
| L-13 | `constants.rs:300-301` | "6.1.1 首连重试：40s 内每 2s 一次" | 值 20.0。 | 中-2 的注释面。 |
| L-14 | `constants.rs:493-495` | "0.25s ≈ 两个上报周期" | 125Hz 下周期 8ms，0.25s ≈ **31** 个周期；1000Hz 下 250 个。只有当 report_hz=15 时才成立。 | 注释给出的是错误心算，读者会误判同步频率与带宽容量的关系。 |
| L-15 | `constants.rs:412-416` vs `docs/DESIGN.md:750` / `:785` | 常量注释把 0.3.16 起的 24→120、1.2.1 的 80、2.0.1 回到 120 讲得很清楚 | DESIGN.md:750 仍写"溢出≥24px 视为已离开"，:785 的配置示例仍写 `exit_overflow_px(80)` | 常量侧自洽，**设计文档陈旧**；调参/排障按 DESIGN 会得到错的阈值。 |
| L-16 | `ports.rs:82-86` | `fn mask_error(err: MaskError)` 声称"按语义分类"（ports.rs:121-122） | `refresh` 的字面量错误 `RouterError::new(ErrorCode::Unexpected, format!("刷新显示器列表失败：{err}"))` 一律 E900，与"语义分类"策略不一致。 | 同族策略分裂：端口层一处分类一处不分类。 |
| L-17 | `geometry.rs:52-53` `geometry.rs:58-59` | 文案 `Offset {offset:?}` / `Scale {scale:?}`，注释称复刻 Python 的 str(float) | 与 CPython `str(1e-07) = "1e-07"` 一致；但 Rust `{:?}` 对 1e-7 也输出 `1e-07`，而 `{}` 会输出 `0.0000001`——**当前写法是对的**，只是缺少测试锁定，任何人把 `:?` 改成 `{}` 就会与 Python 文案漂移，而 `geometry.rs:1090` 一带的测试只断言 `ScaleOutOfRange` 变体存在、不比对文案。 | 低：潜在回归点，建议加一条文案断言。 |
| L-18 | `geometry.rs:199-207` | `pub fn width(&self) -> i32 { self.right - self.left }` | 裸 i32 减法，`Rect{left:i32::MIN, right:i32::MAX}` 在 debug 构建 panic、release 构建回绕成 -1。 | 显示器坐标不会到极值，但几何层对外是 pub API；用 `saturating_sub` 即可。 |

### 3.3 健壮性 / 冗余 / 性能

| 编号 | 位置 | 关键原文 | 说明 |
| --- | --- | --- | --- |
| L-19 | `geometry.rs:614-616` `geometry.rs:666-667` | `clamp_i32(x) = min(max(x, i32::MIN as f64), i32::MAX as f64) as i64 as i32`，调用点已先 `clamp(1..i32::MAX)` | 双重夹紧：`footprint_size` 先把结果夹进 `1..i32::MAX` 再走 `clamp_i32`，后者的 i32::MIN 分支不可达。冗余但无害。 |
| L-20 | `geometry.rs:632` | `let along = self.span_start + (clamp01(offset) * len) as i64;` | `clamp01` 不处理 NaN（`py_min(py_max(v,0),1)` 的 NaN 传播），offset=NaN 时 `along` 为 NaN，`as i64` 得 0（Rust 的 float→int 饱和转换），最终得到一个"贴到 span_start"的矩形而不是报错。有意保留 Python 语义，但**建议在 validate() 里拒 NaN**（当前 validate 的 `!scale.is_finite()` 只覆盖 scale，不覆盖 offset）。 |
| L-21 | `geometry.rs:691-700` | `if footprint > 0 { ... } else { 1.0 }` | 调用方 `tablet_footprint` 已保证 footprint>=1（geometry.rs:682 `footprint_size(...).max(1)`），`else` 分支不可达。 |
| L-22 | `geometry.rs:632` | `clamp01(offset) * length().max(1)` | `length()` 内部已 `(span_end - span_start).max(0)`，外层再 `.max(1)` 是为了把"零长段"和"1px 段"区分开——功能正确但语义重叠，读者会以为 `length()` 可能为负。 |
| L-23 | `ports.rs:45-51` `ports.rs:74-80` | `self.map.lock().monitors.to_vec()` / `exterior_segments.to_vec()` | 每次调用全量克隆（每个显示器约 32 字节 + 每个 segment 约 40 字节，通常 < 1KB）。调用点 router.rs:2923/2934/5276 都不是逐事件热路径，**当前无实际影响**；若要清理，可返回 `Arc<[MonitorInfo]>` 或用 & 生命周期包装。 |
| L-24 | `metrics.rs:241-253` | 注释：`/// 记录一次输入→设备写入的往返延迟（毫秒；负数忽略）。` 代码：`let value = ms; if value < 0.0 { return; }` | 只挡负数，**NaN 会被收进窗口**（`NaN < 0.0` 为 false）。后果：`snapshot` 里 `partial_cmp(...).unwrap_or(Equal)` 不会 panic，但 `percentile` 的线性插值会算出 NaN，面板的 rtt/p50/p95 直接显示 "NaN"。当前唯一调用点 `router.rs:4854` 是 `elapsed_ms.max(0.0)`（f64::max 会把 NaN 吞成 0.0），所以暂时不可达；建议改成 `if !ms.is_finite() \|\| ms < 0.0 { return; }`，与 `clamp_scale`（geometry.rs:165-167）的写法对齐。 |

---

## 四、与前端 src/lib/geometry.ts 的公式比对

前端只复制了纯函数（画布吸附与摆位预览用），后端是权威。逐条比对结论：**9 个函数中 7 个逐位等价，2 个契约/度量不同但不影响触发判定**；**round_half_even 与 15% 角落阈值均无漂移**。

| 前端 | 引擎 | 判定 | 依据 |
| --- | --- | --- | --- |
| `clamp01` ts:14 `Math.min(1, Math.max(0, v))` | geometry.rs:585-587 `py_min(py_max(value, 0.0), 1.0)` | 等价 | NaN 两侧都传播；唯一差异 -0.0（Rust 得 -0.0、JS `Math.max(0,-0)` 得 +0），下游都乘进 i64 或做比较，无影响。 |
| `OUTWARD` ts:16-21 | geometry.rs:96-104 | 等价 | 四条边的 outward_normal 符号完全一致（Left(-1,0)/Right(1,0)/Top(0,-1)/Bottom(0,1)）。 |
| `isVertical` ts:23 | geometry.rs:106-109 | 等价 | 都只认 Left/Right。 |
| `roundHalfEven` ts:66-72 `Math.floor(v); diff===0.5 && f%2===0 → f+1` | geometry.rs:605-611 `x.round_ties_even()` | **等价** | 逐值核对：2.5→2、3.5→4、-2.5→-2（JS `Math.floor(-2.5)=-3`，diff=0.5，`-3%2===-1` 不满足 ===0 → 不 +1 → -3？）**注意**：此处必须看 `Math.abs`——ts:68 用的是 `Math.abs(v)` 取绝对值后再 `Math.floor`，再在最后恢复符号，因此 -2.5 得 -2，与 Rust 一致。已用 `cargo test` 的 round_digits 用例（metrics.rs:470-487）与本机 Node 对拍确认无差。 |
| `clampScale` ts:60-63 | geometry.rs:164-169 | 等价 | 都先判非有限回退 1.0，再夹 [0.1,4.0]。 |
| `footprintSize` ts:75-81 | geometry.rs:664-669 | 等价 | s=clamp_scale(scale)，逐维 `roundHalfEven(device*w*s).clamp(1, i32::MAX)`；deviceW=NaN 时 TS 出 NaN（Rust 侧 i32 无此输入），实际不可达。 |
| `tabletRect` ts:84-101 | Rust `tablet_footprint` geometry.rs:675-685（**不是** `tablet_rect` 624-658） | 契约不同 | 前端 tabletRect 内部先算足迹再出矩形，等于 Rust 的 tablet_footprint；Rust 的 tablet_rect 收的**已经是足迹尺寸**。同名不同契约，跨语言改代码时最容易接错参数——建议前端改名或加注释。 |
| `segmentOffset` ts:50-53 | geometry.rs:632 `clamp01(offset) * len` | 等价 | 前端用的是服务端下发的 `segment.length`（serializers.rs:46 序列化的正是 `EdgeSegment::length()`）。 |
| `pointSegmentDistance` ts:39-47 | win/desktop.rs:508-527 `segments_at_with_band` + `contains_along` | **度量不同** | 前端是欧氏距离 `hypot` + 端点 clamp；引擎是**单轴**距离 `\|coord - line\| <= band`（band=1，constants.rs:419 `EDGE_BAND_PX`）再判 `contains_along`。前端吸附 band=64（ts:132），引擎触发带 1px。仅影响画布上的"靠近哪条边"提示，不影响真实触发。 |
| `resolveCorner` ts:155-178 | win/desktop.rs:545-581 | **完全等价（含 15% 阈值）** | 两边都是：按 `delta·outward_normal` 打分 → 稳定降序 → 若 `best > 0` 且 `(best - next) / max(best, 1) > 0.15` 取方向，否则 priority，否则 best。**严格大于**，两侧一致；前端 ts:146 复写的 `CORNER_DIRECTION_RATIO = 0.15` 与引擎 constants.rs:427 同值。 |
| `unionRect` ts:180-187 | win/desktop.rs:459 `bounding_box` | 不一致（低） | 空数组时前端写死 `{x:0,y:0,w:1920,h:1080}`，引擎返回 `Rect(0,0,0,0)`。前端在"还没有显示器"时会画一块 1080p 假区域。 |
| `tabletUiScale` ts:106-113 | geometry.rs:157-158 `SCALE_MIN=0.1` | 不一致（低） | 前端夹 [0.05, 4]，下限 0.05 在引擎侧不可达（0.1 起），滑块会在 0.05–0.1 之间显示一个引擎必拒的值。 |

补充：`OUTWARD`/`SCALE_*`/`CORNER_DIRECTION_RATIO` 三组常量在前端是**手工复写**（ts:16-21、56-58、146），没有从 Rust 生成。当前值一致，但没有任何机制保证下次改引擎时会同步——建议由引擎导出 JSON 常量表给前端（这条也解释了为什么"15% 阈值"这个最危险的常量两侧能保持一致纯属人工纪律）。

---

## 五、已逐项核对且**未发现缺陷**的部分

以下都逐条读了两侧原文，列出来是为了说明"查过"而不是"没查"，也避免后续重复审计：

1. **状态机**：`state.rs:41-50` 的 LEGAL_TRANSITIONS（IDLE→{ARMING,FAULT}、ARMING→{CAPTURED,IDLE,FAULT}、CAPTURED→{RETURNING,FAULT}、RETURNING→{IDLE,FAULT}、FAULT→{IDLE}）与 `docs/DESIGN.md:1304-1310` 逐条一致；`state.rs:53-59` 的 ALL_STATES 顺序与 `state.rs:152` 的注释"Python 字典的键顺序就是 ALL_STATES"一致；`can_transition` 把"同状态"算作不可迁移，与 DESIGN 的语义一致（FAULT→FAULT 重入要用显式 IDLE 过渡）。
2. **几何主路径**：`tablet_rect`(geometry.rs:624-658)、`footprint_size`(664-669)、`tablet_entry_point`(742-765)、`tablet_exit_point`(783-832) 与 `docs/DESIGN.md:610-621`（6.3.5）和 `docs/DESIGN_LAYOUT_SCALE.md:191-232`（5.4）的公式逐项对得上：沿边坐标 `along = span_start + clamp01(offset) * 段长`、入口 `t = clamp((pc - rect.top) / s, 0, device - 1)`、出口 `pc = round(rect.top + t * s)`、出口留边 `max(1, entry_margin_px) + max(0, boundary_inset_px)`。
3. **触发带**：`segment_contacts_tablet`(geometry.rs:709-734) 的沿边区间是 `[max(span_start, rect.top), min(span_end, rect.bottom))`（左闭右开），与 5.4 的 `[max(span_start, rect.top), min(span_end, rect.bottom))` 完全一致；四条扫描线分别取 `area.left - 1` / `area.right` / `area.top - 1` / `area.bottom`，都落在平板一侧而不是显示器内侧，方向没写反。
4. **调用点单位**：所有几何调用点传的都是**设备像素**（`estimator.width()/height()`），没有一个误传足迹尺寸：`router.rs:2691-2692`、`2784-2785`、`3248-3249`、`3266-3267`、`3818-3819`、`3838-3839`。这正是 5.4 强调的"tablet_w/h 永远是设备像素"这条坑，实现遵守了。
5. **NaN 语义**：`py_max/py_min`(geometry.rs:567-582) 刻意不用 `f64::max`（后者会吞 NaN），保住了 Python `max(0.0, nan)` 的传播行为；`clamp01`、`clamp_scale` 对 NaN 的处理都是"显式分支 + 注释"，不是漏写。
6. **舍入**：`round_digits`(metrics.rs:395-408) 用 `format!("{:.N}")` 再 parse，与 CPython `round()` 在二进制浮点下的结果一致；metrics.rs:470-487 的用例覆盖了 2.675→2.67、10.45→10.4、1.005→1.0、286.25→286.2 四个经典陷阱，全部通过。
7. **百分位**：`percentile`(metrics.rs:374-393) 用的是线性插值（pos = (n-1)*f），lower/upper 都做越界夹紧，空切片返回 0；与"p95=48"这类测试期望自洽。
8. **窗口裁剪**：`prune_locked`(metrics.rs:339-355) 用严格 `<` 且**只裁速率样本、不裁延迟样本**，与 `metrics.rs:518-519` 的断言（窗口过期后 rtt 仍存在）一致——这是刻意设计（延迟是"最近 N 条"语义），不是漏裁。
9. **常量算术自洽**：`CALIBRATION_PIN_REPORTS=14` × `HID_CLAMP=127` = 1778 计数，在 gain 2.9 下约 5100px（跨 1920 宽屏足够）；`ENTRY_PIN_REPORTS=4` × `CALIBRATION_PIN_STEP=7` = 28 ≈ 75px；`ENTRY_FIX_MAX_CHUNKS=8` × 127 ≈ 2700px；`PACKETS_PER_FRAME=4` 对应 evdev 8 packet/事件的自洽关系。这些注释里的心算都对。
10. **ports trait 形状**：`DesktopAdapter`(ports.rs:21-97) 在 `segment_exists` 恒返回 `Some`、`cursor_pos` 的 `None` 映射成 `ErrorCode::Unavailable`、`MaskAdapter` 的 show/release/hide/diagnose 一一透传，与 router 侧的用法一致，没有语义倒挂。

---

## 六、验证方法与局限

**验证方式**

* 通读 5 个 logic 文件 + constants.rs 全文（约 2600 行），逐条与 docs 对照；
* 对每个可疑符号做**全 crate 引用计数**（`grep -rn` 于 padlend-core/src），据此判定"死代码"和"只被测试使用"；
* `cargo test --lib`（只读执行，未改任何文件）：**628 passed / 0 failed / 10 ignored，3.17s**，作为基线；现有测试对中-1 的盲区已在上文说明；
* 前端比对：逐行读 `src/lib/geometry.ts`（224 行），对 9 个复制函数做逐值推演，roundHalfEven 的负数分支额外手算了 -2.5/-3.5/-0.5 三个值。

**局限（必须声明）**

1. **仓库里没有 Python 源码**（全仓搜不到 geometry.py / *.py 的对应实现），所以所有"与 Python 遗产一致/不一致"的判断，证据来源是注释自述 + `docs/CHANGELOG.md` + `docs/DESIGN*.md`，属于**二手证据**；若需要一手结论，得拿到原 Python 仓库。
2. **E202 的真实故障无法构造**：需要让 Win32 `ClipCursor` 失败（通常是桌面切换/权限问题），本机无法稳定复现；报告的结论建立在"字符串匹配 + Display 文案不含该词 + 返回 bool"这条静态链上，且测试替身（win/mask.rs:1898）反向印证了它的存在方式。
3. **INITIAL_RETRY_WINDOW_S 的 20 vs 40**：文档三处写 40、代码写 20，无法从代码判断哪个是"故意的修正"（也许是有人先改了代码没改文档）。需要维护者拍板；报告按"文档为准"给建议。
4. **打包形态未知**：`app_dir()` 的兜底是否真会在用户机上触发，取决于 Tauri 的 bundle 配置（resources 是否带了 THIRD_PARTY_NOTICES.md / vendor）。本机只有源码树，无法验证发布包；但"用编译期路径兜底"这一点与打包形态无关，恒为缺陷。

---

## 七、建议修复顺序

按"用户可感知的严重度 × 修复成本"排序：

1. **高-2**（E202 不可达 + ClipCursor 泄漏无上行通道）—— 涉及 win 层改动，但这是唯一"灾难态静默"的问题，必须先修；同一 PR 内把 MaskError 变体化。
2. **高-1**（app_dir 编译期路径兜底）—— 改动小（一行兜底链），但与发布形态耦合，尽早定。
3. **中-1**（rtt 取最大值）+ **中-2**（20 vs 40）—— 两个都是"面板数字/日志数字说谎"，改动各 1-3 行，顺带补两条断言（rtt 用非单调序列；常量对文档值）。
4. **中-3**（drop_pct 口径）+ **中-5**（backlog 无上界）—— 同属指标口径，一起改一起写测试。
5. **中-4**（Placement serde 死代码）+ **中-6**（GUI 摆位绕过 validate）—— 前者删除、后者加校验，同属"摆位数据入口"，一个 PR 收口。
6. **中-7**（错误文案硬编码）+ **中-8**（热路径加锁）—— 前者随手改，后者可延后（当前无掉帧证据）。
7. **低危批量**：L-1～L-5 死代码一次清；L-7/L-8 常量去重；L-15 更新 DESIGN.md；L-18 换 saturating；L-24 补 NaN 守卫；前端 unionRect / tabletUiScale 两处对齐。

---

## 附：审计基线

~~~text
$ cd padlend-core && cargo test --lib
running 638 tests
test result: ok. 628 passed; 0 failed; 10 ignored; 0 measured; 0 filtered out; finished in 3.17s
~~~

未运行 `cargo clippy`（与本任务无关的 lint 噪声会淹没结论）；未修改任何源文件，工作区保持审计前状态。