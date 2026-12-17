//! 平板端看门狗：PC 休眠、断电或强杀后，让平板自己把 scrcpy server 收掉。
//!
//! 音频转发期间 scrcpy server 会占用平板的 remote submix，只要它还活着，平板
//! 自己就不出声。PC 正常退出会走会话 teardown；但休眠/强制关机时 PC 来不及
//! 执行任何清理，adb 也只是 TCP 半开，server 会一直留在平板上。
//!
//! 这里在会话期间往平板推一个小脚本：脚本每 2s 看一眼心跳文件的秒数（开机时间，
//! 不受系统校时跳变影响），
//! 超过 [DEFAULT_TIMEOUT_S] 没更新就 pkill 三个 scrcpy 进程并还原
//! pointer_speed / screen_off_timeout。PC 侧另起一个交互式 adb shell，每秒写
//! 一行；这一行会让设备上的 while-read 循环刷新心跳文件。PC 一停（休眠、断电、
//! 进程被杀），心跳自然断掉，脚本接管清理。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::adb::{AdbApi, AdbError, StreamChild};

/// 设备上的看门狗脚本。
pub const REMOTE_SCRIPT: &str = "/data/local/tmp/padlend-watchdog.sh";
/// 心跳文件：内容是设备开机时间的整数秒（PC 心跳循环写入）。
pub const REMOTE_HEARTBEAT: &str = "/data/local/tmp/padlend-heartbeat";
/// 脚本 pid 文件（停止时按 pid 杀，避免 pkill 误伤 adb shell 父进程）。
pub const REMOTE_PID: &str = "/data/local/tmp/padlend-watchdog.pid";
/// 心跳停多久后清理（秒）。
pub const DEFAULT_TIMEOUT_S: u64 = 10;
/// PC 写心跳的间隔。
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);
/// 停止时轮询心跳线程的粒度。
const STOP_POLL: Duration = Duration::from_millis(100);

/// 看门狗需要还原的平板设置。None = 本次会话没改过，脚本里就不写。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchdogConfig {
    /// 会话开始前的 pointer_speed。
    pub pointer_speed: Option<i64>,
    /// 会话开始前的 screen_off_timeout（只有被改大过才有值）。
    pub screen_timeout: Option<i64>,
}

impl WatchdogConfig {
    /// 生成设备端脚本。
    pub fn script(&self) -> String {
        let mut restore = String::new();
        if let Some(value) = self.pointer_speed {
            restore.push_str(&format!("    settings put system pointer_speed {value} 2>/dev/null\n"));
        }
        if let Some(value) = self.screen_timeout {
            restore.push_str(&format!("    settings put system screen_off_timeout {value} 2>/dev/null\n"));
        }
        format!(
            r#"#!/system/bin/sh
# PadLend 平板端看门狗：PC 心跳停了就收掉 scrcpy server，让平板恢复外放。
HB={heartbeat}
PIDFILE={pid}
echo $$ > "$PIDFILE"
while true; do
  sleep 2
  read up _ < /proc/uptime
  now=${{up%.*}}
  last=$(cat "$HB" 2>/dev/null)
  case "$last" in
    ''|*[!0-9]*) continue ;;
  esac
  if [ "$last" -gt "$now" ]; then
    continue
  fi
  if [ $((now - last)) -ge {timeout} ]; then
    pkill -9 -f com.genymobile.scrcpy.Server 2>/dev/null
    pkill -9 -f com.genymobile.scrcpy.CleanUp 2>/dev/null
    pkill -9 -f scrcpy-server-manual.jar 2>/dev/null
{restore}    rm -f "$HB" "$PIDFILE"
    exit 0
  fi
done
"#,
            heartbeat = REMOTE_HEARTBEAT,
            pid = REMOTE_PID,
            timeout = DEFAULT_TIMEOUT_S,
            restore = restore,
        )
    }
}

/// 停止/回滚时共用的远端清理命令：按 pid 杀脚本，再删心跳与 pid 文件。
fn stop_remote_command() -> String {
    format!(
        "pid=$(cat {pid} 2>/dev/null); case \"$pid\" in ''|*[!0-9]*) ;; *) if grep -q padlend-watchdog /proc/$pid/cmdline 2>/dev/null; then kill -9 $pid; fi ;; esac; rm -f {heartbeat} {pid}",
        pid = REMOTE_PID,
        heartbeat = REMOTE_HEARTBEAT,
    )
}

/// 设备上负责刷心跳的 while-read 循环。
fn heartbeat_loop_command() -> String {
    format!(
        "while read -r line; do read up _ < /proc/uptime; echo ${{up%.*}} > {heartbeat}.tmp; mv {heartbeat}.tmp {heartbeat}; done",
        heartbeat = REMOTE_HEARTBEAT
    )
}

/// 一次会话的看门狗。
#[derive(Debug)]
pub struct TabletWatchdog {
    adb: Arc<dyn AdbApi>,
    stop: Arc<AtomicBool>,
    heartbeat: Mutex<Option<JoinHandle<()>>>,
    active: AtomicBool,
}

impl TabletWatchdog {
    /// 推脚本、创建心跳、启动脚本与心跳线程。
    ///
    /// 任何一步失败都会回滚远端状态并返回错误；调用方按"不致命"处理即可
    ///（会话本身仍然可用，只是少了异常退出兜底）。
    pub fn start(adb: Arc<dyn AdbApi>, config: WatchdogConfig) -> Result<Self, AdbError> {
        // 先收掉上一次异常退出残留的看门狗与心跳。
        let _ = adb.shell(&[stop_remote_command().as_str()], 2.0);
        let local = local_script_path();
        write_local_script(&local, &config.script())?;
        let pushed = adb.push(&local, REMOTE_SCRIPT);
        let _ = std::fs::remove_file(&local);
        pushed?;
        // 先建立心跳通道，再启动脚本：反过来的话，adb 慢一拍脚本就会拿着
        // 刚写过的时间戳空转，最坏在 10s 后把这次刚连上的会话误杀。
        let child = match adb.shell_interactive(&heartbeat_loop_command()) {
            Ok(child) => child,
            Err(error) => {
                let _ = adb.shell(&["rm", "-f", REMOTE_SCRIPT], 2.0);
                return Err(error);
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let heartbeat = spawn_heartbeat(Arc::clone(&stop), child);
        let boot = format!(
            "read up _ < /proc/uptime; rm -f {hb}; echo ${{up%.*}} > {hb}.tmp; mv {hb}.tmp {hb}; chmod 755 {script}; nohup sh {script} >/dev/null 2>&1 &",
            hb = REMOTE_HEARTBEAT,
            script = REMOTE_SCRIPT,
        );
        if let Err(error) = adb.shell(&[boot.as_str()], 2.0) {
            stop.store(true, Ordering::SeqCst);
            let _ = heartbeat.join();
            let _ = adb.shell(&[stop_remote_command().as_str()], 2.0);
            let _ = adb.shell(&["rm", "-f", REMOTE_SCRIPT], 2.0);
            return Err(error);
        }
        Ok(Self {
            adb,
            stop,
            heartbeat: Mutex::new(Some(heartbeat)),
            active: AtomicBool::new(true),
        })
    }

    /// 停心跳线程，保留远端脚本与心跳文件（正常停止的中间步骤）。
    fn pause_heartbeat(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.heartbeat.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }

    /// 正常结束：停心跳线程，杀脚本，删心跳与脚本。幂等。
    pub fn stop(&self) {
        if !self.active.swap(false, Ordering::SeqCst) {
            return;
        }
        self.pause_heartbeat();
        let _ = self.adb.shell(&[stop_remote_command().as_str()], 2.0);
        let _ = self.adb.shell(&["rm", "-f", REMOTE_SCRIPT], 2.0);
    }
}

impl Drop for TabletWatchdog {
    fn drop(&mut self) {
        // Drop 可能发生在网络已断、甚至 teardown 持锁的路径上：只释放本地资源，
        // 不 join、不碰 adb。心跳线程看到标志后会杀掉自己的 adb shell。
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.heartbeat.lock() {
            let _ = guard.take();
        }
    }
}

fn spawn_heartbeat(stop: Arc<AtomicBool>, mut child: Box<dyn StreamChild>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            if !child.write_line("x") {
                break;
            }
            let deadline = Instant::now() + HEARTBEAT_INTERVAL;
            while Instant::now() < deadline {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(STOP_POLL);
            }
        }
        child.kill();
        let _ = child.try_wait();
    })
}

fn local_script_path() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("padlend-watchdog-{}-{nanos}.sh", std::process::id()))
}

fn write_local_script(path: &std::path::Path, script: &str) -> Result<(), AdbError> {
    std::fs::write(path, script).map_err(|error| {
        AdbError::new(
            super::adb::AdbErrorCode::Unexpected,
            format!("无法生成看门狗脚本: {error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct FakeAdb {
        shells: Mutex<Vec<String>>,
        pushes: Mutex<Vec<String>>,
        writes: Arc<Mutex<usize>>,
    }

    impl AdbApi for FakeAdb {
        fn with_serial(&self, _serial: &str) -> Arc<dyn AdbApi> {
            Arc::new(FakeAdb::default())
        }

        fn shell(&self, args: &[&str], _timeout: f64) -> Result<String, AdbError> {
            self.shells.lock().unwrap().push(args.join(" "));
            Ok(String::new())
        }

        fn push(&self, _local: &std::path::Path, remote: &str) -> Result<(), AdbError> {
            self.pushes.lock().unwrap().push(remote.to_string());
            Ok(())
        }

        fn shell_interactive(&self, _command: &str) -> Result<Box<dyn StreamChild>, AdbError> {
            Ok(Box::new(HeartbeatStream {
                writes: Arc::clone(&self.writes),
            }))
        }
    }

    #[derive(Debug)]
    struct HeartbeatStream {
        writes: Arc<Mutex<usize>>,
    }

    impl StreamChild for HeartbeatStream {
        fn write_line(&mut self, _line: &str) -> bool {
            *self.writes.lock().unwrap() += 1;
            true
        }

        fn next_line(&mut self) -> Option<String> {
            None
        }

        fn try_wait(&mut self) -> Option<i32> {
            None
        }

        fn terminate(&mut self) {}

        fn kill(&mut self) {}
    }

    #[test]
    fn script_contains_timeout_cleanup_and_restore_values() {
        let script = WatchdogConfig {
            pointer_speed: Some(3),
            screen_timeout: Some(60000),
        }
        .script();
        assert!(script.contains("pkill -9 -f com.genymobile.scrcpy.Server"));
        assert!(script.contains("settings put system pointer_speed 3"));
        assert!(script.contains("settings put system screen_off_timeout 60000"));
        assert!(script.contains("-ge 10"));
        // 心跳文件必须原子替换；读到空/半截或未来时间要跳过，不能当 0 立即杀会话。
        assert!(script.contains("''|*[!0-9]*) continue ;;"));
        assert!(script.contains("[ \"$last\" -gt \"$now\" ]"));
        let heartbeat = heartbeat_loop_command();
        assert!(heartbeat.contains("padlend-heartbeat.tmp"));
        assert!(heartbeat.contains("mv /data/local/tmp/padlend-heartbeat.tmp /data/local/tmp/padlend-heartbeat"));
    }

    #[test]
    fn start_pushes_script_and_heartbeats_until_stop() {
        let adb = Arc::new(FakeAdb::default());
        let watchdog = TabletWatchdog::start(
            adb.clone(),
            WatchdogConfig {
                pointer_speed: Some(0),
                screen_timeout: None,
            },
        )
        .expect("start");
        assert!(adb.pushes.lock().unwrap().iter().any(|path| path == REMOTE_SCRIPT));
        std::thread::sleep(Duration::from_millis(1200));
        assert!(*adb.writes.lock().unwrap() >= 1);
        assert!(!adb.shells.lock().unwrap().is_empty());
        watchdog.stop();
        let shells = adb.shells.lock().unwrap().join("\n");
        assert!(shells.contains("rm -f /data/local/tmp/padlend-watchdog.sh"));
    }
}
