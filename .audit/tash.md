# PadLend 2.7.1 外壳层审计报告（src-tauri + 外壳↔引擎契约）

- **审计对象**：`src-tauri/src/{bridge,commands,lib,updates,audio,tray,shell_log}.rs`、`src-tauri/tauri.conf.json`、`src-tauri/windows/installer-hooks.nsh`、`src-tauri/capabilities/`。
- **对照范围**：`src/api/client.ts`、`src/lib/actions.ts`、`src/lib/updates.ts`、`src/store/events.ts`、`src/store/appStore.ts`，以及引擎侧 `padlend-core/src/{main.rs,rpc.rs,methods.rs,service/*,tablet/*}`。
- **方法**：只读静态审计（read / grep / 只读 pwsh 读文件与二进制内嵌模板），未修改任何仓库文件。
- **计数**：严重 2、中等 9、轻微 7。另有「已核实非问题」一节，用于排除重复怀疑。

> 行号一律为当前工作区实际行号（与任务描述里给出的行数略有出入：bridge.rs 实际 280 行而非 265，commands.rs 124、lib.rs 155、updates.rs 239、audio.rs 1108、tray.rs 129、shell_log.rs 80）。

---

## 一、严重

### S1. `PADLEND_SIMULATE` 在两处实现里语义不同：外壳只判断「变量存在」，引擎判断「值是否为真」——`=0` 会静默进入演示模式

- **位置**：`src-tauri/src/bridge.rs:244`（对照 `src-tauri/src/bridge.rs:251-253`、`263-265`；`padlend-core/src/main.rs:113-121`；`padlend-core/src/main.rs:95-98`）
- **证据**：

```rust
// src-tauri/src/bridge.rs:242-253
// PADLEND_SIMULATE 对随包 exe 与 PADLEND_SERVICE_CMD 两种启动方式都要生效，
// 先在这里取值：否则 SERVICE_CMD 分支提前 return 时会把 --simulate 丢掉。
let simulate = env::var("PADLEND_SIMULATE").is_ok();   // ← 只判断存在性
if let Ok(raw) = env::var("PADLEND_SERVICE_CMD") {
    ...
    if simulate { args.push("--simulate".to_string()); }
```

```rust
// padlend-core/src/main.rs:112-121
fn simulate_requested() -> bool {
    match std::env::var("PADLEND_SIMULATE") {
        Ok(value) => matches!(value.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        Err(_) => false,
    }
}
```

- **为什么是问题**：同一个开关被两套实现解释。外壳的 `.is_ok()` 把 `"0" / "false" / "off" / ""` 全部当成「要模拟」，于是命令行里出现 `--simulate`；而 `args.simulate || simulate_requested()`（main.rs:98）里 `args.simulate` 已经是真，环境变量怎么填都没用。这不是「两份实现恰好等价」，而是**互相矛盾**：用户按下最常见的关闭写法（`PADLEND_SIMULATE=0`）反而强制打开了模拟。
- **影响**：外壳会连上一台根本不存在的「模拟平板」。设备页/布局页/托盘没有演示标识（`simulated` 只在 About 页脚渲染成一小段文字，见 `src/features/about/AboutPage.tsx:52`），用户看到的现场是「显示已连接，但平板毫无反应」——正好是 2.x 反复修过的那类最难查的症状。此外 `Command::spawn` 默认继承环境变量，引擎本来就能自己读到它，外壳再拼一次 `--simulate` 对真值也是纯冗余。
- **建议**：删掉外壳侧的注入，只保留「环境变量由子进程继承 + 引擎 `simulate_requested()` 解析」这一条路径；若必须显式传参（`PADLEND_SERVICE_CMD` 指向包装脚本的极端场景），解析规则必须与 `simulate_requested()` 完全一致（抽成共享函数或干脆只判断 `== "1"`）。

### S2. 检查更新：Rust 的错误被前端吞掉，兜底 fetch 在桌面端必然被 CSP 拦住 —— 失败时用户只能看到一条误导信息，且同一逻辑两份实现

- **位置**：`src/lib/actions.ts:370-378`、`src-tauri/tauri.conf.json:30`、`src/lib/updates.ts:5-12`、`src-tauri/src/updates.rs:3-9`
- **证据**：

```ts
// src/lib/actions.ts:370-378
if (isTauri) {
  try {
    const payload = await backend.checkUpdate();
    result = resultFromTag(s.version, payload.tag, payload.release);
  } catch {
    result = null;                  // ← Rust 侧具体错误在这里被丢弃
  }
}
const final = result ?? (await fetchLatestRelease(s.version));   // ← 桌面端必失败
```

```json
// src-tauri/tauri.conf.json:30
"csp": "default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' asset: http://asset.localhost data: blob:; ..."
```

- **为什么是问题**：三份注释互相打架：
  - `src-tauri/src/updates.rs:3-6`：「github.com 的网页端点没有 CORS 头，WebView2 里 fetch 会被浏览器拦掉」；
  - `src/lib/updates.ts:12`：「只依赖浏览器 fetch：WebView2 走系统代理，正好覆盖需要代理的机器」；
  - `src/lib/actions.ts:367-368`：「浏览器预览 / 外壳命令失败时退回纯前端 fetch」。
  
  而 `capabilities` 只放行 `connect-src ipc: http://ipc.localhost`，桌面端对 `https://github.com`、`https://api.github.com` 的 fetch 会被 CSP 直接拒绝（连 CORS 预检都到不了）。所以 `actions.ts:378` 这条兜底在安装版上是**死路**：Rust 失败 → 丢错误 → 再发一轮注定失败的请求 → 把 fetch 的报错当最终结果。
- **影响**：`check_update` 失败的真实原因（限流 403、代理不通、超时）永远到不了界面；用户看到的是「无法连接 GitHub：…「connect-src」…」这类与真实原因无关的字样，排障方向被带偏。一次检查最多打 3 个请求（`latest_tag` + `release_details` + fetch ×2），其中至少一个必失败。
- **建议**：桌面端 `catch` 里把 `(error as Error).message` 原样抛给 store（`setUpdate({error})`），仅在 `!isTauri` 时才调用 `fetchLatestRelease`；若要保留兜底，CSP 需加 `connect-src https://github.com https://api.github.com`，并同步修掉 `updates.ts:12` 与 `updates.rs:3-6` 中互相矛盾的说明。

---

## 二、中等

### M1. `ui.tray_notifications` 有定义、有默认值、有设置项、有文档，但全仓库没有任何消费者

- **位置**：`padlend-core/src/config.rs:518`、`:528`、`:1234`；`src/api/types.ts:170`；`src/api/mock.ts:82`；`src/lib/configSchema.ts:166`；`README.md:146`；`docs/DESIGN.md:967`；`docs/CHANGELOG.md:1657`
- **证据**：全仓库 `tray_notifications` 只出现在「定义 / 默认值 / 解析 / 类型 / mock / 设置项渲染 / 文档」这 7 类位置，**没有任何读取方**：
  - `src-tauri/Cargo.toml:16-40` 没有 `tauri-plugin-notification`；
  - `src-tauri/src/tray.rs` 全文无气泡/通知路径（只有 `set_menu` / `set_tooltip`，tray.rs:121-128）；
  - 前端 toast（`appStore.pushToast`）从不检查该字段。
- **为什么是问题**：docs/CHANGELOG.md:1657 明确承诺「`ui.tray_notifications` 保持默认开启，继续控制『诊断摘要已复制』这类其余气泡」，README/DESIGN 也把它列在配置样例里；用户在设置页（configSchema.ts:166「托盘气泡通知」）勾掉它，行为完全没有变化。
- **影响**：可切换但无效果的开关 = 假配置面。用户据此排障（「我关了气泡怎么还有」或反过来）会得到错误结论；配置项还会随 `config.save` 往返写盘，增加无谓的契约面。
- **建议**：二选一——接一个真实的通知通道（`tauri-plugin-notification`，或托盘 tooltip 队列，并在 `tray.rs` 里判断该字段），或把该键从 `config.rs` / `configSchema.ts` / 文档里一并删除（旧配置删除键会触发「未知配置项」告警，需保留兼容读取但不再渲染）。

### M2. 一次「退出」走三条路径，`bridge.shutdown()` 被调用两次，`service_shutdown` 与 `quit_app` 完全重复

- **位置**：`src/lib/actions.ts:413-418` → `src/api/client.ts:119-126` → `src-tauri/src/commands.rs:111-124` → `src-tauri/src/bridge.rs:166-207`
- **证据**：

```ts
// src/lib/actions.ts:413-418
export async function quitApp(): Promise<void> {
  await backend.shutdown().catch(() => undefined);   // ① app.shutdown RPC + ② service_shutdown
  if (isTauri) await backend.quitApp().catch(() => undefined);  // ③ quit_app
}
// src/api/client.ts:119-122
async shutdown(): Promise<void> {
  await this.call('app.shutdown').catch(() => undefined);
  await invoke('service_shutdown').catch(() => undefined);
}
```

```rust
// src-tauri/src/commands.rs:111-124
pub fn service_shutdown(bridge: State<'_, Arc<Bridge>>) { bridge.shutdown(); }
pub fn quit_app(app: AppHandle, bridge: State<'_, Arc<Bridge>>) { bridge.shutdown(); app.exit(0); }
```

- **为什么是问题**：三条路径做同一件事，其中 `service_shutdown` 与 `quit_app` 的前半段一字不差；第二次 `bridge.shutdown()` 因为 `stdin/child` 已被 `take()`（bridge.rs:170、178）而完全空转。另外 `'app.shutdown'` 是裸字符串，没进 `client.ts` 的 `RPC` 表（其余方法都在表里），改方法名时 grep 不到。
- **影响**：冗余且语义重叠的退出链，任何一环将来改动（比如给 `service_shutdown` 加「只停引擎不退进程」的语义）都会产生难以推理的行为。`app.shutdown` 还会被发两遍（RPC 一次、`bridge.shutdown()` 里 id=0 一次，bridge.rs:167），只是靠引擎读循环已 `break` 才没被执行两遍。
- **建议**：前端只保留 `quitApp()`（内部一条 `invoke('quit_app')`），删掉 `service_shutdown` 命令与 `client.shutdown()`；`app.shutdown` 若要保留就走 `RPC` 表里的常量。

### M3. 退出路径上的同步命令在 UI 主线程上最多阻塞 8 秒——与同文件里自己写下的原则相反

- **位置**：`src-tauri/src/commands.rs:120-124`、`src-tauri/src/lib.rs:101-104`、`src-tauri/src/bridge.rs:180-185`
- **证据**：

```rust
// src-tauri/src/commands.rs:86-87（自己写的原则）
// 网络请求放到阻塞线程：同步命令会占着主线程，界面会卡住。
// src-tauri/src/commands.rs:120-124（违反该原则）
pub fn quit_app(app: AppHandle, bridge: State<'_, Arc<Bridge>>) {
    bridge.shutdown();          // 内部 for _ in 0..80 { sleep(100ms) } → 最坏 8s
    app.exit(0);
}
// src-tauri/src/lib.rs:101-104：窗口关闭事件（主/事件线程）里同样同步等待
} else {
    app.state::<Arc<bridge::Bridge>>().shutdown();
}
```

- **为什么是问题**：`bridge.shutdown()` 的等待是 `80 × 100ms` 的 sleep 循环（bridge.rs:180-185），`quit_app` 是同步命令、`CloseRequested` 回调也在事件循环线程上，两者都会把界面冻住整整一个 teardown 时长。8s 这个数字是对侧约定的（`padlend-core/src/service/engine.rs:2165`「外壳只等 8s 就 taskkill」、`tablet/adb.rs:34`），不是问题；**问题是在哪个线程上等**。
- **影响**：退出时窗口白屏/「未响应」最多 8 秒（收起托盘模式下点 X 不触发此路径，默认 `close_to_tray=true` 时相对少见；但托盘「退出 PadLend」与设置页退出每次都会走）。用户很可能在 3 秒后强杀进程，反而破坏了引擎的 UHID/遮罩清理——正是 bridge.rs:160-165 注释里想避免的事。
- **建议**：`quit_app` 改为 `async` 并把 `bridge.shutdown()` 放进 `spawn_blocking`（同 `check_update` 的写法），完成后 `app.exit(0)`；关窗分支里把 `shutdown()` 同样挪到后台线程，或用「先 prevent_close + 后台 shutdown + 完成后 exit」的两段式。

### M4. 托盘 `quit` / `open-logs` 两个动作在 Rust 侧已 `return`，前端的对应分支是死代码，两套设计并存

- **位置**：`src-tauri/src/tray.rs:68-74`（quit）、`:75-85`（open-logs）对照 `src/store/events.ts:26-28`、`:40-42`
- **证据**：

```rust
// src-tauri/src/tray.rs:68-85
if action == "quit" { app.state::<Arc<crate::bridge::Bridge>>().shutdown(); app.exit(0); return; }
if action == "open-logs" { let dir = crate::shell_log::log_dir(); ... return; }
```

```ts
// src/store/events.ts:26-28
case 'open-logs':  await actions.openPath('logs'); break;
// src/store/events.ts:40-42
case 'quit':       await actions.quitApp(); break;
```

- **为什么是问题**：`tray.rs` 在这两个分支 `return` 前没有 `emit`，`tray:action` 事件永远不会带 `quit`/`open-logs`，所以 `events.ts` 的这两个 case 不可达。同一功能保留了两份实现（外壳直调 vs 前端转发），且文件头注释（tray.rs:1「动作统一以事件交给前端编排」）已经与实现不符。
- **影响**：死代码 + 误导性注释。后来者若照注释「统一交给前端」去加新菜单项，会与 `quit`/`open-logs` 的现有做法冲突；`openPath('logs')` 走的还是引擎 `system.paths.logDir`，与外壳 `shell_log::log_dir()` 是两条不同的路径来源（见 M5）。
- **建议**：删掉 `events.ts` 里这两个 case 与 `actions.openPath('logs')` 的日志分支，并在 `tray.rs` 头部注释里写明「需要进程生命周期的动作由外壳直接处理，其余转前端」。

### M5. 日志目录有三份独立实现，只靠「大家碰巧都写 LOCALAPPDATA\\PadLend」保持一致

- **位置**：`src-tauri/src/bridge.rs:36-38`（service.log）、`src-tauri/src/shell_log.rs:29-34`（shell.log）、`padlend-core/src/service/api.rs:145-153`（`system.paths.logDir`）
- **证据**：

```rust
// src-tauri/src/bridge.rs:36-38
let log_path = env::var("LOCALAPPDATA")
    .map(|base| PathBuf::from(base).join("PadLend").join("service.log"))
    .unwrap_or_else(|_| std::env::temp_dir().join("padlend-core.log"));
// src-tauri/src/shell_log.rs:29-33
base.join("PadLend").join("shell.log")
// padlend-core/src/service/api.rs:145-153：同样的 LOCALAPPDATA\\PadLend，另写一份
```

- **为什么是问题**：三处各自拼字符串，没有共享常量、没有 `PADLEND_LOG_DIR` 之类的传播；`padlend-core/src/service/api.rs:1057-1067` 甚至有一个测试「断言 logDir 必须是外壳日志目录」，但它断言的是一个独立实现出来的路径，不是同一个来源。历史上已经因为这类分散出过问题（`docs/CHANGELOG.md:665`「日志目录不再是空的」、`:1028` 托盘菜单打开日志目录完全无效）。
- **影响**：任一处改目录（例如按版本分子目录、或改用 config 目录）会出现「界面上说日志在 A、引擎实际写 B」，而且编译器不会报错；用户回传的日志缺一半。
- **建议**：由外壳在 `Bridge::start` 里用 `env` 传一个 `PADLEND_LOG_DIR` 给引擎（已有 `PADLEND_AUDIO_PORT` 的先例，bridge.rs:54），引擎 `log_dir_text()` 只读该变量，三处路径收敛为一个来源。

### M6. 音频协议常量在两侧各写一份，外壳对不匹配的格式是「直接断开连接」

- **位置**：`src-tauri/src/audio.rs:55-59` 对照 `padlend-core/src/tablet/audio.rs:22-28`；校验在 `src-tauri/src/audio.rs:184-198`
- **证据**：

```rust
// src-tauri/src/audio.rs:55-59
const MAGIC: &[u8; 4] = b"PLAU";
const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
const BITS: u32 = 16;
// src-tauri/src/audio.rs:194-198
if rate != SAMPLE_RATE || channels != CHANNELS || bits != BITS {
    return Err(format!("不支持的音频格式：{rate} Hz / {channels} ch / {bits} bit"));
}
```

- **为什么是问题**：两份常量各自硬编码（`padlend-core/src/tablet/audio.rs:22-28` 里 MAGIC/采样率/声道/位深同样再写一遍），而外壳是硬性拒绝而非重采样。**（澄清用户线索：重采样/水位/静音逻辑并不存在两份——外壳 `audio.rs:739-936` 的 PcmBuffer、`:487-559` 的静音自愈、`:289-415` 的设备跟随是唯一实现；`padlend-core/src/tablet/audio.rs` 只是字节中继，见 `AudioRelay`。）** 真正重复的是这组协议常量。
- **影响**：若将来给 scrcpy 传 `audio_sample_rate` 或改位深（例如 44.1k 或 float32），必须同时改两侧，否则音频转发一条都播不出来，现场只剩 shell.log 里一行「不支持的音频格式」——而引擎侧看起来完全正常（连接建立、字节在流）。
- **建议**：把 16 字节头与格式常量收进一个共享 crate（或至少在 `vendor/` 下放一份生成物），引擎按常量组包、外壳按常量校验；若不打算共享，外壳应重采样而不是拒绝（PcmBuffer 已有重采样通路，`audio.rs:739-936`）。

### M7. `Bridge::call` 的 120s 固定超时与引擎侧长操作不匹配；超时/写失败会留下无法回收的 pending 条目

- **位置**：`src-tauri/src/bridge.rs:150-157`、`:131-148`
- **证据**：

```rust
// src-tauri/src/bridge.rs:134-148
self.pending.lock().unwrap().insert(id, tx);
...
let Some(stdin) = guard.as_mut() else {
    return Err("业务服务已退出".to_string());   // ← 不 remove(id)
};
stdin.write_all(...).map_err(|e| format!("写入业务服务失败：{e}"))?;  // ← 不 remove(id)
// src-tauri/src/bridge.rs:150
match tokio::time::timeout(Duration::from_secs(120), rx).await {
```

- **为什么是问题**：超时值是全局常量，`devices.connect` 在引擎侧是已知的长操作（`padlend-core/src/rpc.rs:202-205` 明确说「devices.connect 要跑几十秒」，`main.rs` 的 `start()` 还要走 supervisor 线程连接）。超时一旦触发，前端拿到「业务方法 devices.connect 超时」并结束 `busy`，但引擎仍会继续把设备连上——随后到达的响应因为 `pending` 已被移除（bridge.rs:154）被丢弃，UI 只能靠后续 `state`/`facts` 事件自愈。另外两处提前 `return`/报错都没删 `pending`，条目永久残留（每失败一次多一条）。
- **影响**：慢一点的无线投屏（adb push jar + 建 UHID）可能被误判为失败，用户重试造成重复连接；`pending` 泄漏虽小但属于「错误路径状态未清理」的同一类问题。
- **建议**：按方法区分超时（`connect`/`add`/`diagnostics.run` 给 300s，其余 30s），或超时后把该 id 标记为「僵尸」并在响应到达时记一行日志；两处 `return` 前补 `self.pending.lock().unwrap().remove(&id);`（或用 `scopeguard` 统一清理）。

### M8. 更新检查的 Rust 实现：`HTTP 200` 是唯一不给 REST 回退的状态码；回退路径会重复请求同一个 URL；仓库常量两份

- **位置**：`src-tauri/src/updates.rs:175`、`:182-183`、`:203-216`、`:23`；`src/lib/updates.ts:15`
- **证据**：

```rust
// src-tauri/src/updates.rs:174-183
Ok((404, _, _)) => return Err("仓库还没有发布任何 Release".into()),
Ok((200, _, _)) => return Err("网页端点未按预期重定向（HTTP 200），请改用 REST API 或手动查看 Releases".into()),  // ← 硬失败
Ok((status, _, _)) => { crate::shell_log!("[update] 网页端点返回 HTTP {status}，改用 REST API"); }
...
let api_path = format!("/repos/{REPO}/releases/latest");
let (status, _, body) = http_get("api.github.com", &api_path, true)?;
// src-tauri/src/updates.rs:203-205（release_details 再请求同一个 URL）
pub fn release_details() -> Option<serde_json::Value> {
    let api_path = format!("/repos/{REPO}/releases/latest");
    match http_get("api.github.com", &api_path, true) {
```

- **为什么是问题**：
  1. 其它所有非 3xx 状态（403/429/5xx）都会落到 REST 回退，唯独 200 直接 `Err`。一旦企业 TLS 检查代理或镜像站把重定向吞掉、返回 200 的 HTML，用户会看到「网页端点未按预期重定向」，而 REST 回退本来是能工作的——且报错文案还是写给开发者的。
  2. 当 `latest_tag()` 走了 REST 回退并成功，`commands::check_update`（commands.rs:88-89）紧接着调用 `release_details()`，对**同一个 URL** 再发一次 GET（updates.rs:183 与 204-205）。未认证配额 60/h，等于每次回退都白花一个额度。
  3. `REPO` 在 Rust（updates.rs:23）与 TS（updates.ts:15 `RELEASES_REPO`）各写一份，改名时只会改一边。
- **影响**：更新检查在代理环境下的失败率与误导信息；回退时多一次请求；仓库常量漂移风险。
- **建议**：200 也走 REST 回退（并记录「网页端点返回 200」）；`latest_tag()` 把已解析的 release JSON 一并返回（或 `release_details` 接受一个「刚刚用过的 body」），避免重复请求；`REPO` 收进构建期注入的常量（`env!`/`tauri.conf.json` 的 `repository` 字段）。

### M9. 平板→PC 剪贴板同步不更新去重变量：1 秒后同一文本会被回写给平板，注释宣称的「去重」不成立

- **位置**：`src/lib/actions.ts:26-31` 对照 `:34-43`
- **证据**：

```ts
// src/lib/actions.ts:26-31
export async function noteTabletClipboard(text: string): Promise<void> {
  if (!text || !store().config.misc.clipboard_sync) return;
  tabletClipboardSuppressUntil = Date.now() + 1000;   // 只给 1 秒时间窗
  await backend.clipboardWrite(text).catch(() => undefined);
  store().pushToast('平板剪贴板已同步到 PC');
}
// src/lib/actions.ts:34-43
export async function tickClipboardSync(): Promise<boolean> {
  ...
  if (Date.now() < tabletClipboardSuppressUntil) return false;
  const text = await backend.clipboardRead().catch(() => '');
  if (!text || text === lastPcClipboard) return false;   // lastPcClipboard 从未被 noteTabletClipboard 更新
  lastPcClipboard = text;
  await backend.call(RPC.engineInjectClipboard, { text }).catch(() => undefined);
```

- **为什么是问题**：`noteTabletClipboard` 把平板文本写进系统剪贴板后没有同步 `lastPcClipboard`，1 秒窗口一过，500ms 轮询读到的仍是这段文本，与旧的 `lastPcClipboard` 不等 → 立刻 `engine.inject_clipboard` 回写平板（`padlend-core/src/service/api.rs:859-868` → `router.inject_clipboard` → `session.set_clipboard`）。函数注释（actions.ts:33「500ms 轮询 + 去重」）描述的去重只对「PC 自己复制」成立。
- **影响**：每次平板复制都会多一次无意义 RPC 与一次平板剪贴板写入；更麻烦的是 `padlend-core/src/tablet/session.rs:3003-3016` 的 `DEVICE_MSG_CLIPBOARD` 转发**不区分来源**，如果 scrcpy-server 把被写入的剪贴板变化再上报（ACK 路径只打日志，session.rs:3018-3023），就会形成 ~1.5s 周期的回写环，每轮都弹一条「平板剪贴板已同步到 PC」。
- **建议**：`noteTabletClipboard` 里补 `lastPcClipboard = text;`（并保留时间窗作为二阶保险）；`inject_clipboard` 若被用于回写，应带上 sequence 让引擎侧 `DEVICE_MSG_ACK_CLIPBOARD` 参与抑制。

---

## 三、轻微

### L1. `audio.rs` 测试里的 `&vec![...]`（clippy::useless_vec），而 CI 既不跑 clippy 也不跑外壳的测试

- **位置**：`src-tauri/src/audio.rs:1053`、`:1090`、`:1092`、`:1101`（用户线索指出的 1092 只是其中一处）；`.github/workflows/ci.yml` 的 desktop job
- **证据**：`b.push_samples(&vec![0.5; 2]);`（audio.rs:1092）等四处，`&Vec<f32>` 会自动解引用成 `&[f32]`，`vec!` 纯属多余。
- **影响**：本身零运行时影响；实际风险在于**这些问题没有任何自动拦截**——CI 的 desktop job 是 `npx tauri build --no-bundle`（只编译），`src-tauri` 的 `#[cfg(test)]` 单测（含 `updates.rs:233-238` 的 tag 解析）从未被执行，也没有 clippy 步骤。
- **建议**：这四处改成 `&[0.5; N]` 或 `&vec!` → `#[allow]`；CI 增加 `cargo clippy -- -D warnings` 与 `cargo test --manifest-path src-tauri/Cargo.toml`（音频真机用例已 `#[ignore]`，可行）。

### L2. `resolve_service()` 的第三个候选名来自已不存在的布局（死分支）

- **位置**：`src-tauri/src/bridge.rs:268-272`
- **证据**：

```rust
for name in [
    "padlend-core-x86_64-pc-windows-msvc.exe",
    "padlend-core.exe",
    "resources/padlend-core.exe",   // ← 无生产者
] {
```

- **为什么是问题**：`tauri.conf.json:37` 用 `externalBin`，Tauri 把 sidecar 放在**可执行文件同目录**（`padlend-core.exe`）；免安装 zip 也由 `tools/release.ps1:119` 复制到 `$appDir\padlend-core.exe`。`resources/` 下不会出现这个文件（`bundle.resources` 只映射 vendor 与许可证，tauri.conf.json:44-50）。
- **影响**：无害但会误导排障（看起来「资源目录里也应该有一份」），以及每次启动多一次 `is_file()`。
- **建议**：删掉该候选，或补一条注释说明它是 1.x 布局的遗留。

### L3. `close_to_tray` 的外壳初值是 `false`，而配置默认是 `true`——真值依赖前端 hydrate 后回填

- **位置**：`src-tauri/src/lib.rs:74` 对照 `padlend-core/src/config.rs:529-531` 与 `src/lib/actions.ts:57`
- **证据**：`app.manage(Arc::new(AtomicBool::new(false)));`（lib.rs:74）；`close_to_tray: true`（config.rs:531，注释「2.5.4：首次安装默认『关闭窗口 = 收进托盘』」）；实际值要等 `bootstrap()` 成功后 `backend.setCloseToTray(data.config.ui.close_to_tray)`（actions.ts:57）。
- **影响**：从窗口创建到 `hydrate` 完成之间（冷启动可达数百毫秒，webview 加载失败时则是整个会话），点 X 的行为与用户配置相反（直接退出而不是收进托盘）。概率低，但属于「默认值两份、以后端为准」的典型不一致。
- **建议**：外壳在 `setup` 里自己读一次 `config.yaml` 的 `ui.close_to_tray`（或让引擎在 `Bridge::start` 后立刻推一个 `config` 事件让外壳初始化），至少把初值与配置默认对齐为 `true`。

### L4. 第二实例只负责「置前」，却顺手把页面切回设备页

- **位置**：`src-tauri/src/lib.rs:34-44` → `src/store/events.ts:104`
- **证据**：`let _ = app.emit("app:present", json!({}));`（lib.rs:43）与 `backend.on('app:present', () => s().setPage('devices'));`（events.ts:104）。
- **影响**：用户正在「设置」页调参数，从桌面快捷方式再点一次 PadLend（很常见的「找回窗口」动作），页面被强制切走，未保存的表单状态丢失（设置页有本地草稿时尤其明显）。置前/还原窗口已经由 Rust 侧 `show/unminimize/set_focus` 完成，切页没有对应需求。
- **建议**：`app:present` 只做置前（或干脆不订阅）；若要「首次启动默认落在设备页」，交给 `hydrate` 的初始 `page`。

### L5. `shell_log::write_line` 每行 open/append/close，且轮转只在 `init()` 做一次

- **位置**：`src-tauri/src/shell_log.rs:62-72`、`:45-59`、`:18-20`
- **证据**：`OpenOptions::new().create(true).append(true).open(&path).and_then(...)` 每行一次；轮转判断只在 `init`（「运行期 write_line 只追加，不做轮转检查」，第 19 行）。
- **影响**：日志量不大时没问题；但音频模块会把「每次连接/每个错误」写进来（`audio.rs:128-133`、`:193`、`unmute` 路径等），长时间挂机 + 反复换设备时，单文件会在一次会话内远超 1 MiB 而不轮转，回传的日志变成单文件巨型文本。每行开关文件本身也是不必要的系统调用。
- **建议**：用 `OnceLock<Mutex<File>>` 持住句柄，`write_line` 里维护累计字节、超阈值就地 rename（跟 `init` 复用同一段轮转逻辑）。

### L6. `docs/PITFALLS.md` 的 6.1/6.2 已与实现不符（默认值、引用的行号、已删除的进程名）

- **位置**：`docs/PITFALLS.md:388`、`:390`、`:391`
- **证据**：
  - `:388`「`ui.close_to_tray=true`（**非默认**，用户在设置/向导里显式开启）… 默认是 `false`（`config.py:141`）」——实际 `padlend-core/src/config.rs:531` 默认 `true`，且 `config.py` 早已不存在（2.x 是 Rust 引擎）。
  - `:390` 引用 `src-tauri/src/commands.rs:50-53`（实际 111-124）、`src/lib/actions.ts:309-315`（实际 413-418）、`lib.rs:52-67`（实际 91-106）。
  - `:391` 回归口径里仍在说「任务管理器无 `PadLend.exe`/`padlend-service.exe`、`exit.clean` 更新」——`padlend-service.exe` 与 `exit.clean` 都是 Python 版遗留，本仓库已无。
- **影响**：排障文档把最常见分支（X = 收进托盘，2.5.4 起的默认）描述成「非默认」，用户按文档排查会得到相反结论。
- **建议**：按现实现重写 6.1/6.2 的默认值与行号，删掉 Python 时代的产物名。

### L7. 托盘菜单每次状态/事实变化都整块重建

- **位置**：`src-tauri/src/tray.rs:121-128`（`update` → `build_menu` → `tray.set_menu`），调用方 `src/lib/actions.ts:79-85`（`syncTray`）由 `events.ts:57-66` 的 `state`/`facts` 事件触发
- **证据**：`update()` 里 `if let Ok(menu) = build_menu(app, captured, connected) { tray.set_menu(Some(menu)); }` 每次创建 9 个 `MenuItem` + 3 个分隔符 + 1 个 `Menu`，旧菜单整体丢弃。
- **影响**：事件频率低（state/facts 都是变化才发），实际开销可忽略；但它是「按需改两项 enabled 状态」的过度实现，且每次重建都会让已展开的托盘菜单失焦/消失（Windows 上重建菜单时常见）。**注意**：`tray.rs:121` 的注释说「只替换菜单，不重建托盘图标」是对的，但「不重建菜单」才是更精确的目标。
- **建议**：保留 `Menu` 句柄，用 `MenuItem::set_enabled` / `set_text` 原地更新（Tauri 2 支持），只在首次安装时 build。

---

## 四、已核实、不是问题的点（避免重复怀疑）

| 线索 | 结论 | 依据 |
| --- | --- | --- |
| 事件名漂移 | **无**。引擎 11 类事件（`config`/`diagnostics.progress`/`clipboard`/`state`/`metrics`/`orientation`/`log`/`facts`/`placement`/`devices`/`ready`）与 `events.ts:49-105` 的订阅一一对应，`bridge.rs:210-212` 把 `.` 归一成 `:`（故 `diagnostics.progress` → `diagnostics:progress`）；`state` 事件确实是 `{old,new,reason}`（`service/engine.rs:1001-1013`），与 `events.ts:58` 的 `{new}` 匹配。 |
| RPC 参数 | **全部一致**：`config.save{patch}`、`devices.connect{serial}`、`devices.add{address,code}`、`devices.remove{serial}`、`layout.save{...}`、`engine.inject_clipboard{text}`、`wizard.check{step}`、`logs.recent{limit}`、`diagnostics.export{directory?}`，方法白名单见 `padlend-core/src/methods.rs:13`。 |
| 「两份音频实现」 | **不成立**：重采样/水位/静音自愈/设备跟随只在外壳 `audio.rs`（`739-936`/`487-559`/`289-415`）；`padlend-core/src/tablet/audio.rs` 是纯字节中继（`AudioRelay`），无重采样。重复的只有协议常量（见 M6）。 |
| `audio.rs:1092` | 确认是 clippy::useless_vec，但属测试代码（见 L1）。 |
| `capabilities/default.json` | 与前端实际调用匹配：`core:default` + `window:allow-minimize/toggle-maximize/close/start-dragging` + `clipboard-manager read/write-text`；opener 权限已移除是有意的（`commands.rs:42-46` 注释），`open_path`/`open_url` 走自建命令。 |
| `installer-hooks.nsh` 的 `$DeleteAppDataCheckboxState` / `$UpdateMode` | **两变量在 Tauri 的 NSIS 模板里真实存在**（已从 `node_modules/@tauri-apps/cli-win32-x64-msvc/cli.win32-x64-msvc.node` 内嵌模板中读出：`Var DeleteAppDataCheckboxState`、`Var UpdateMode`、`un.ConfirmLeave` 里 `BM_GETCHECK` 赋值、以及 `${If} $DeleteAppDataCheckboxState = 1 / ${AndIf} $UpdateMode <> 1` 的官方用法）；升级（`/UPDATE`）路径上模板会跳过删除，守卫成立。钩子在异常退出（taskkill/崩溃）后清残留 adb 的用途仍然成立（引擎侧已有 `adb kill_server()`，`padlend-core/src/service/engine.rs:2188`，属双保险）。 |
| `PADLEND_AUDIO_PORT` | 契约一致：`bridge.rs:54` 注入，`padlend-core/src/tablet/session.rs:789-799` 读取，`0` 视为未启用（bridge.rs:53 注释与实现一致）。 |
| 外壳等待 8s 的退出门限 | 与引擎侧约定一致（`service/engine.rs:2165`、`tablet/adb.rs:34` 都写着「外壳只等 8s」），数值本身不是问题；问题只在**在哪个线程上等**（见 M3）。 |
| `normalize_event` 的 `.`→`:` | 无冲突：引擎事件名里只有 `diagnostics.progress` 带点，映射后唯一。 |
