//! Windows 电源事件：休眠 / 恢复。
//!
//! 外壳只处理窗口关闭，休眠与强制关机不会给它任何机会执行清理。这里注册
//! `PowerRegisterSuspendResumeNotification`（DEVICE_NOTIFY_CALLBACK 模式），
//! 回调只置原子标志，真正的收尾交给 Engine 的 watcher 线程 —— 回调里不拿锁、
//! 不碰 adb。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::Win32::Foundation::{HANDLE, WIN32_ERROR};
use windows::Win32::System::Power::{
    PowerRegisterSuspendResumeNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
};
use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;

/// PBT_APMSUSPEND：系统即将休眠。
const PBT_APMSUSPEND: u32 = 0x0004;
/// PBT_APMRESUMESUSPEND：用户操作唤醒。
const PBT_APMRESUMESUSPEND: u32 = 0x0007;
/// PBT_APMRESUMEAUTOMATIC：系统自动恢复（含从休眠唤醒）。
const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;

/// 电源事件信箱：回调置位，watcher 取走。
#[derive(Debug, Default)]
pub struct PowerEvents {
    suspend: AtomicBool,
    resume: AtomicBool,
}

impl PowerEvents {
    /// 新信箱。
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 注册系统通知；失败返回 false（不影响其余功能）。
    ///
    /// 注册一旦成功就活到进程退出：参数结构与 Arc 上下文都刻意泄漏，避免
    /// 系统在进程收尾阶段回调已释放的内存。
    pub fn start(self: &Arc<Self>) -> bool {
        let context = Box::into_raw(Box::new(Arc::clone(self))) as *mut c_void;
        let parameters = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(callback),
            Context: context,
        }));
        let mut handle: *mut c_void = std::ptr::null_mut();
        let result = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(parameters as *mut c_void),
                &mut handle,
            )
        };
        if result != WIN32_ERROR(0) {
            // 注册失败：把刚泄漏的两块内存收回来。
            unsafe {
                drop(Box::from_raw(parameters));
                drop(Box::from_raw(context as *mut Arc<PowerEvents>));
            }
            eprintln!("[win.power] 注册休眠通知失败: {}", result.0);
            return false;
        }
        eprintln!("[win.power] 已注册休眠/恢复通知");
        true
    }

    /// 取走一次休眠事件（没有则 false）。
    pub fn take_suspend(&self) -> bool {
        self.suspend.swap(false, Ordering::SeqCst)
    }

    /// 取走一次恢复事件（没有则 false）。
    pub fn take_resume(&self) -> bool {
        self.resume.swap(false, Ordering::SeqCst)
    }
}

unsafe extern "system" fn callback(context: *const c_void, event_type: u32, _setting: *const c_void) -> u32 {
    if context.is_null() {
        return 0;
    }
    // 上下文是 start() 里泄漏的 Arc<PowerEvents>，活到进程结束。
    let events = unsafe { &*(context as *const Arc<PowerEvents>) };
    match event_type {
        PBT_APMSUSPEND => events.suspend.store(true, Ordering::SeqCst),
        PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => {
            events.resume.store(true, Ordering::SeqCst)
        }
        _ => {}
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_clears_the_flag() {
        let events = PowerEvents::new();
        assert!(!events.take_suspend());
        events.suspend.store(true, Ordering::SeqCst);
        assert!(events.take_suspend());
        assert!(!events.take_suspend());
    }

    #[test]
    fn callback_maps_suspend_and_resume() {
        let events = PowerEvents::new();
        // 回调把 context 当成 *const Arc<PowerEvents>（start 里就是这样泄漏的），
        // 不能直接传 Arc::as_ptr——那是 PowerEvents 本身的地址。
        let context = Box::into_raw(Box::new(Arc::clone(&events))) as *const c_void;
        unsafe {
            callback(context, PBT_APMSUSPEND, std::ptr::null());
            assert!(events.take_suspend());
            callback(context, PBT_APMRESUMEAUTOMATIC, std::ptr::null());
            assert!(events.take_resume());
            drop(Box::from_raw(context as *mut Arc<PowerEvents>));
        }
    }
}
