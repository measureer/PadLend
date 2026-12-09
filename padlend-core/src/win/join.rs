//! 线程「带超时的 join」助手。
//!
//! Windows 输入侧的三条后台线程（热键、键盘钩子、rawinput）都必须在退出路径上
//! 有界等待：`JoinHandle::join` 没有超时，线程一旦卡在消息泵/DLL 里，Drop 或
//! stop() 就会挂住调用方（GUI 主线程）。三处曾各自复制同一段轮询逻辑（P2#9），
//! 这里统一成一份，语义保持不变：超时就放弃 join（`JoinHandle` 被 drop，线程
//! detach），由调用方决定是否记日志/重试。

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 轮询间隔：足够细（退出路径最坏多等 5ms），也不至于空转烧 CPU。
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// 等线程结束，最多 `timeout`；超时返回 `false`，并且 **丢弃** `handle`
/// （等价于 `thread::JoinHandle` 的 detach：线程继续跑，但不再有人 join 它）。
///
/// 返回 `true` 表示线程已结束且已被 join（线程 panic 也返回 `true`——对退出路径
/// 来说 panic 已由线程自身处理，不属于超时）。
pub(crate) fn join_with_timeout(handle: JoinHandle<()>, timeout: Duration) -> bool {
    let started = Instant::now();
    while !handle.is_finished() {
        if started.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    let _ = handle.join();
    true
}
