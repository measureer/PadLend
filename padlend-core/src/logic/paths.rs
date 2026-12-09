//! 进程级路径：日志目录的唯一来源。
//!
//! 2.8.0 之前 `%LOCALAPPDATA%\PadLend` 这段判断抄了三份：外壳
//! （`src-tauri/src/bridge.rs` 的 service.log、`src-tauri/src/shell_log.rs` 的
//! shell.log）与引擎（`service/api.rs` 的 `system.paths.logDir`）。三份的兜底
//! 各不相同 —— 用户点「打开日志目录…」可能打开一个没有日志的空目录。
//!
//! 日志目录用 LOCALAPPDATA 而不是 `constants::config_dir`（%APPDATA% /
//! PADLEND_HOME）：service.log / shell.log 是**本机**运行日志，不进 Roaming。
//! 拿不到 LOCALAPPDATA 时才退回 config_dir()/logs（历史行为），再不行用临时
//! 目录 —— 外壳不能因为解析日志目录失败就起不来。
//!
//! 解析逻辑集中在 [`resolve`] 这个纯函数里，单测直接喂参数 —— 不去读/改进程
//! 环境变量，避免与其它测试并行时互相踩。

use std::ffi::OsString;
use std::path::PathBuf;

use crate::constants as C;

/// 日志目录：`%LOCALAPPDATA%\PadLend`。
///
/// 兜底顺序：LOCALAPPDATA → [`C::log_dir`] → 临时目录下的 PadLend。
pub fn log_dir() -> PathBuf {
    resolve(std::env::var_os("LOCALAPPDATA"), C::log_dir().ok())
}

/// 纯解析：LOCALAPPDATA 优先（空串视为未设置），否则用 config_dir 的 logs，
/// 都拿不到时退回临时目录。
fn resolve(local_appdata: Option<OsString>, config_log_dir: Option<PathBuf>) -> PathBuf {
    if let Some(base) = local_appdata.filter(|value| !value.is_empty()) {
        return PathBuf::from(base).join("PadLend");
    }
    config_log_dir.unwrap_or_else(|| std::env::temp_dir().join("PadLend"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localappdata_wins_and_gets_padlend_subdirectory() {
        let dir = resolve(
            Some(OsString::from("C:\\Users\\tester\\AppData\\Local")),
            Some(PathBuf::from("C:\\Users\\tester\\AppData\\Roaming\\PadLend\\logs")),
        );
        assert_eq!(
            dir,
            PathBuf::from("C:\\Users\\tester\\AppData\\Local").join("PadLend"),
            "LOCALAPPDATA 存在时不能退回 Roaming 的 config_dir/logs"
        );
    }

    #[test]
    fn blank_localappdata_is_ignored() {
        // 环境变量存在但为空串：与未设置同样处理（以前外壳会拼出相对路径 PadLend/）。
        let dir = resolve(Some(OsString::new()), Some(PathBuf::from("D:\\cfg\\logs")));
        assert_eq!(dir, PathBuf::from("D:\\cfg\\logs"));
    }

    #[test]
    fn missing_localappdata_uses_constants_log_dir() {
        let fallback = PathBuf::from("E:\\roaming\\PadLend\\logs");
        assert_eq!(resolve(None, Some(fallback.clone())), fallback);
    }

    #[test]
    fn temp_dir_when_localappdata_and_config_dir_both_missing() {
        // 连 config_dir 都解析不出来时也不能返回空路径：外壳要拿它写 service.log。
        let dir = resolve(None, None);
        assert_eq!(dir, std::env::temp_dir().join("PadLend"));
        assert!(dir.is_absolute(), "兜底必须是绝对路径：{}", dir.display());
    }
}
