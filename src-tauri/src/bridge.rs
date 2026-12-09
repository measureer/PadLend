//! 业务引擎（`padlend-core`）的异步 JSON-RPC 客户端。
//!
//! * 命令调用走 `stdin`，响应与事件走 `stdout`（NDJSON）；
//! * `call()` 是 async 的，等待期间不占用任何线程，WebView 永远不被阻塞；
//! * 服务进程里发生的事件直接转发为 Tauri `emit`，前端只需订阅一次；
//! * 退出时先发 `app.shutdown` 让引擎优雅释放 UHID / 遮罩 / 指针速度，
//!   超时才强杀。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

pub struct Bridge {
    next_id: AtomicU64,
    pending: Pending,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    /// A14：`app.shutdown` 只发一次（前端 RPC 与 quit_app 会各走一条路径）。
    shutdown_sent: AtomicBool,
}

/// 主线程最多等这么久：引擎已把遮罩释放与正常退出标记挪到慢清理之前（A14），
/// 1.5s 足够覆盖这两步，其余收尾交给后台线程。
const SHUTDOWN_QUICK_WAIT: Duration = Duration::from_millis(1500);

/// 后台线程等满 60s 再强杀：覆盖会话 teardown 5s + 每条 adb disconnect 3s
/// + adb server 关闭 2s 的最坏组合，正常情况几秒内就退出。
const SHUTDOWN_KILL_AFTER: Duration = Duration::from_secs(60);

impl Bridge {
    pub fn start(app: AppHandle, audio_port: u16) -> Result<Arc<Self>, String> {
        let (program, args, cwd) = resolve_service();
        let mut command = Command::new(&program);
        // 业务引擎的 stderr 是唯一的诊断入口（用它打日志），
        // 不能丢进 null：落到 %LOCALAPPDATA%\PadLend\service.log，用户可直接回传。
        // 目录判定与引擎的 system.paths.logDir 共用 core 里的唯一实现（2.8.0 前
        // 两处各写一份，兜底路径还不一样，"打开日志目录"会指向空目录）。
        let log_path = padlend_core::logic::paths::log_dir().join("service.log");
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let stderr = std::fs::File::create(&log_path)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        command
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            // 孤儿保护靠 stdin EOF：外壳退出（哪怕崩溃）后管道关闭，引擎
            // rpc.rs 读循环随之结束并自行 shutdown teardown，全屏遮罩不会残留
            // （1.2.0 缺陷 A 的失效安全）——不再注入父进程 PID，引擎侧从未读取它。
            // 0 表示音频 sink 没起来；引擎会把它当成“只读掉音频、不播放”。
            .env("PADLEND_AUDIO_PORT", audio_port.to_string());
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        // 引擎是控制台子系统程序：保留 stdio 管道，但不弹黑框。
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("无法启动业务服务 {program}：{e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "业务服务 stdin 不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "业务服务 stdout 不可用".to_string())?;

        let bridge = Arc::new(Self {
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            shutdown_sent: AtomicBool::new(false),
        });

        let reader_bridge = Arc::clone(&bridge);
        let reader_app = app.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(id) = value.get("id").and_then(Value::as_u64) {
                    if id == 0 {
                        continue; // 一次性通知（如 shutdown）没有等待者
                    }
                    let result = if value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                        Ok(value.get("result").cloned().unwrap_or(Value::Null))
                    } else {
                        Err(value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("业务服务未返回错误详情")
                            .to_string())
                    };
                    if let Some(sender) = reader_bridge.pending.lock().unwrap().remove(&id) {
                        let _ = sender.send(result);
                    }
                } else if let Some(event) = value.get("event").and_then(Value::as_str) {
                    let name = normalize_event(event);
                    let data = value.get("data").cloned().unwrap_or(Value::Null);
                    let _ = reader_app.emit(&name, data);
                }
            }
            // 进程退出：把仍在等待的请求全部唤醒，避免前端 Promise 永远挂起。
            let mut pending = reader_bridge.pending.lock().unwrap();
            for (_, sender) in pending.drain() {
                let _ = sender.send(Err("业务服务已退出".to_string()));
            }
            let _ = reader_app.emit("service:disconnected", json!({}));
        });

        Ok(bridge)
    }

    /// 调用一个业务方法。`write` 只在同步代码块里持锁，绝不跨 `.await`。
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        // A14：前端退出链路会先 `rpc app.shutdown`，随后 quit_app 再调 shutdown()；
        // 这里先置位，shutdown() 就不会重复发同一条请求。
        if method == "app.shutdown" {
            self.shutdown_sent.store(true, Ordering::SeqCst);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);

        let request = json!({ "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
        line.push('\n');
        {
            let mut guard = self.stdin.lock().unwrap();
            let Some(stdin) = guard.as_mut() else {
                return Err("业务服务已退出".to_string());
            };
            stdin
                .write_all(line.as_bytes())
                .map_err(|e| format!("写入业务服务失败：{e}"))?;
            stdin.flush().map_err(|e| format!("刷新业务服务失败：{e}"))?;
        }

        match tokio::time::timeout(Duration::from_secs(120), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("业务服务连接已断开".to_string()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("业务方法 {method} 超时"))
            }
        }
    }

    /// 请求优雅退出；慢收尾不阻塞调用方（A14）。
    ///
    /// 以前这里在主线程上最多等 8s 再 taskkill：引擎的遮罩释放 / ClipCursor 兜底
    /// 排在 adb 清理之后，8s 一到就被砍，鼠标会锁在 1px 边条里；而 quit_app 是同步
    /// 命令（主线程），8s 期间界面完全卡死，同时窗口关闭事件还会再发一次 shutdown。
    ///
    /// 现在：
    /// 1. `app.shutdown` 只发一次（前端 RPC 已发过时 `call()` 会置位），但 stdin
    ///    总会关掉——EOF 是引擎读循环的失效安全兜底；
    /// 2. 主线程最多等 1.5s（引擎已把遮罩释放与正常退出标记提前到慢清理之前）；
    /// 3. 未退出就交给后台线程等 60s，仍不退出才按进程树强杀。即使外壳进程先退
    ///    （quit_app → app.exit），引擎也会因为 stdin EOF 自己把有界清理跑完。
    pub fn shutdown(&self) {
        let first = !self.shutdown_sent.swap(true, Ordering::SeqCst);
        {
            let mut guard = self.stdin.lock().unwrap();
            if let Some(mut stdin) = guard.take() {
                if first {
                    let request = r#"{"id":0,"method":"app.shutdown","params":{}}"#;
                    let _ = stdin.write_all(request.as_bytes());
                    let _ = stdin.write_all(b"\n");
                    let _ = stdin.flush();
                }
            }
            // 关掉 stdin 让引擎的读循环立即 EOF：app.shutdown 正常会让它跳出
            // 循环并退出，但若那一行没送到（管道写失败），EOF 是唯一的兜底。
        }
        let child = self.child.lock().unwrap().take();
        let Some(mut child) = child else {
            return;
        };
        if wait_child(&mut child, SHUTDOWN_QUICK_WAIT) {
            return;
        }
        // 慢收尾（会话 teardown + adb disconnect + adb server）放到后台线程：
        // 调用方（Tauri 同步命令）不再被阻塞，进程正常存续时也不会无限期放过僵尸。
        std::thread::spawn(move || {
            if !wait_child(&mut child, SHUTDOWN_KILL_AFTER) {
                kill_process_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
            }
        });
    }
}

/// 等到 child 退出或超时；返回是否已退出。
fn wait_child(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 按进程树强杀：引擎自己会派生 adb 等子进程，只 kill 外层会留下它们。
fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let pid_arg = pid.to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", pid_arg.as_str(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

/// 事件名归一化：引擎发的仍是 Python 时代的点分名字（`diagnostics.progress`），
/// 前端 `store/events.ts` 订阅的是冒号形式（`diagnostics:progress`）。
///
/// 只换分隔符：不改大小写、不拆 camelCase；本来就没有点的名字（`log`）原样返回，
/// 已经是冒号形式的也原样返回（幂等）。
fn normalize_event(name: &str) -> String {
    name.replace('.', ":")
}

/// 按空白切分，但双引号包裹的部分算一个参数（引号本身不保留）。
/// 仅供 PADLEND_SERVICE_CMD 用：开发机的引擎路径可能含空格。
fn split_quoted(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in raw.chars() {
        match ch {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// 解析引擎启动方式：环境变量 → 随包 exe。
///
/// 1.7.0 起只剩 Rust 引擎（`padlend-core`）：Python sidecar 随实现一起移除，
/// 所以这里不再有“找不到 exe 就退回 `python -m service.server`”的分支。
fn resolve_service() -> (String, Vec<String>, Option<PathBuf>) {
    // A12：不再由外壳注入 --simulate。引擎侧 `main.rs` 自己读 PADLEND_SIMULATE
    // 并在 `args.simulate || simulate_requested()` 里合并，子进程继承环境变量；
    // 外壳以前用 `env::var(..).is_ok()`（存在即为真）拼参数，导致
    // `PADLEND_SIMULATE=0` 反而进演示模式、连不上真机。这里只负责找程序。
    if let Ok(raw) = env::var("PADLEND_SERVICE_CMD") {
        // 引号感知切分：双引号包裹的部分算一个参数（引号本身不保留），
        // 引擎路径带空格也能写，如 PADLEND_SERVICE_CMD="C:\my tools\core.exe" --serve。
        let parts = split_quoted(&raw);
        if let Some(program) = parts.first() {
            let args: Vec<String> = parts[1..].to_vec();
            return (program.clone(), args, None);
        }
    }

    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let args: Vec<String> = Vec::new();
    // 安装包里叫 padlend-core.exe；开发时 tauri 会把带 target triple 的名字拷到
    // 可执行目录，所以两个名字都认。（P3：原来还有第三个候选 "resources/padlend-core.exe"，
    // 但 tauri 的 externalBin 不会往 resources/ 放 sidecar，全仓也没有生产者——已删。）
    for name in [
        "padlend-core-x86_64-pc-windows-msvc.exe",
        "padlend-core.exe",
    ] {
        let path = exe_dir.join(name);
        if path.is_file() {
            return (path.to_string_lossy().to_string(), args.clone(), Some(exe_dir.clone()));
        }
    }
    // 都没找到时仍然返回约定名字：spawn 会失败，原因由上层显示给用户。
    ("padlend-core.exe".to_string(), args, Some(exe_dir))
}

#[cfg(test)]
mod tests {
    use super::normalize_event;

    /// P2#21：前端按冒号名订阅（events.ts 的 `diagnostics:progress`），
    /// 引擎发的是点分名 —— 这条替换是两边的唯一契约，以前没有任何测试。
    #[test]
    fn normalize_event_maps_dotted_names_to_colons() {
        assert_eq!(normalize_event("diagnostics.progress"), "diagnostics:progress");
        assert_eq!(normalize_event("app.shutdown"), "app:shutdown");
        assert_eq!(normalize_event("devices.updated.tick"), "devices:updated:tick");
    }

    #[test]
    fn normalize_event_keeps_names_without_dots() {
        assert_eq!(normalize_event("log"), "log");
        assert_eq!(normalize_event("devices:connected"), "devices:connected");
        assert_eq!(normalize_event(""), "");
    }
}
