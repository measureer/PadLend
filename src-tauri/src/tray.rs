//! 系统托盘：菜单结构与旧版 Qt 版一致。
//!
//! 菜单动作默认以 `tray:action` 事件交给前端编排；两个例外在壳内直接处理、不发事件：
//! 「退出 PadLend」（必须走 `app.exit`，前端 `windowClose()` 在最小化到托盘时只会隐藏
//! 窗口）与「打开日志目录…」（引擎已直接返回真实 `%LOCALAPPDATA%\PadLend`，少一跳转发）。

use serde_json::json;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Wry};

fn build_menu(app: &AppHandle, captured: bool, connected: bool) -> Result<Menu<Wry>, String> {
    let toggle = MenuItem::with_id(
        app,
        "toggle",
        if captured { "交还控制权" } else { "手动接管" },
        connected,
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    let reconnect = MenuItem::with_id(app, "reconnect", "重连", connected, None::<&str>)
        .map_err(|e| e.to_string())?;
    let open_config = MenuItem::with_id(app, "open-config", "打开配置…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let copy_diagnostics = MenuItem::with_id(app, "copy-diagnostics", "复制诊断信息", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let open_logs = MenuItem::with_id(app, "open-logs", "打开日志目录…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let about = MenuItem::with_id(app, "about", "关于 PadLend…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let run_diagnostics = MenuItem::with_id(app, "run-diagnostics", "运行诊断…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let wizard = MenuItem::with_id(app, "wizard", "首次设置向导…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let quit = MenuItem::with_id(app, "quit", "退出 PadLend", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let s1 = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let s2 = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let s3 = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    // 显式声明 trait object 数组：MenuItem 与 PredefinedMenuItem 是不同类型，
    // 只有统一成 &dyn IsMenuItem 才能放进同一个切片。
    let items: [&dyn tauri::menu::IsMenuItem<Wry>; 12] = [
        &toggle,
        &reconnect,
        &s1,
        &open_config,
        &copy_diagnostics,
        &open_logs,
        &about,
        &s2,
        &run_diagnostics,
        &wizard,
        &s3,
        &quit,
    ];
    Menu::with_items(app, &items).map_err(|e| e.to_string())
}

pub fn install(app: &AppHandle) -> Result<(), String> {
    let menu = build_menu(app, false, false)?;
    let mut builder = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .tooltip("PadLend · 未连接");
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder
        .on_menu_event(|app, event| {
            let action = event.id.as_ref().to_string();
            if action == "quit" {
                // 退出不能交给前端的 windowClose()：close_to_tray=true 时它只会
                // 隐藏窗口（缺陷 B）。与 quit_app 共用「后台收尾后再 app.exit」，
                // 避免在托盘事件主线程上同步等引擎（旧实现最坏 8s 假死）。
                let bridge = app.state::<Arc<crate::bridge::Bridge>>();
                crate::commands::quit_after_shutdown(app, Arc::clone(bridge.inner()));
                return;
            }
            if action == "open-logs" {
                // 不走前端：引擎的 system.paths.logDir 现已直接返回真实日志目录
                // %LOCALAPPDATA%\PadLend（shell.log 与 service.log 都在这里）。由外壳
                // 直接打开该目录，少一跳前端转发，也确保用户拿到的就是真实目录。
                let dir = crate::shell_log::log_dir();
                let _ = std::fs::create_dir_all(&dir);
                if let Err(err) = crate::commands::open_path(dir.display().to_string()) {
                    crate::shell_log::write_line(&format!("打开日志目录失败：{err}"));
                }
                return;
            }
            // 这些菜单项打开的是应用内的对话框：窗口收在托盘里时如果不先亮出来，
            // 用户点了会觉得「没反应」（对话框确实渲染了，只是没人看得见）。
            if matches!(action.as_str(), "about" | "wizard" | "run-diagnostics") {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }
            let _ = app.emit("tray:action", json!({ "action": action }));
        })
        .on_tray_icon_event(|tray, event| {
            use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let visible = window.is_visible().unwrap_or(false);
                    let minimized = window.is_minimized().unwrap_or(false);
                    if visible && !minimized {
                        let _ = window.hide();
                    } else {
                        let _ = window.show();
                        // 最小化的窗口仍算 visible；不补 unminimize 的话点托盘回不到窗口。
                        let _ = window.unminimize();
                        let _ = window.set_focus();
                    }
                }
            }
        })
        .build(app)
        .map_err(|e| format!("托盘创建失败：{e}"))?;
    Ok(())
}

/// 状态变化时只替换菜单，不重建托盘图标（避免图标闪动 / 资源抖动）。
pub fn update(app: &AppHandle, captured: bool, connected: bool, tooltip: &str) {
    if let Some(tray) = app.tray_by_id("main") {
        if let Ok(menu) = build_menu(app, captured, connected) {
            let _ = tray.set_menu(Some(menu));
        }
        let _ = tray.set_tooltip(Some(tooltip));
    }
}
