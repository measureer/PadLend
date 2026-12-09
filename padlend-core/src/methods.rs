//! RPC 方法表与分派（对应 Python service/api.py 的 call()）。
//!
//! 方法本身在 crate::service::api 的 `HANDLERS` 表里 —— 这里不再手抄一份名单，
//! dispatch 直接查那张表；运行期通过全局 OnceLock 拿到 Engine。

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::service::api;
use crate::service::engine::Engine;

/// 一次分派的结果（rpc 层据此写响应）。
#[derive(Debug)]
pub enum Reply {
    /// 成功：写 result。
    Ok(Value),
    /// 失败：写 error 文本。
    Error(String),
}

static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new();

/// 安装引擎（只允许一次）；已安装返回 false。
pub fn install(engine: Arc<Engine>) -> bool {
    ENGINE.set(engine).is_ok()
}

/// 当前引擎（未接线时为 None）。
pub fn engine() -> Option<Arc<Engine>> {
    ENGINE.get().cloned()
}

/// 是否已经接线。
pub fn installed() -> bool {
    ENGINE.get().is_some()
}

/// 分派一个方法：未知方法 / 未接线都有明确中文错误。
pub fn dispatch(method: &str, params: &Value) -> Reply {
    if !api::is_known(method) {
        return Reply::Error(format!("未知方法：{method}"));
    }
    let Some(engine) = engine() else {
        return Reply::Error("引擎未启动".to_string());
    };
    api::call(&engine, method, params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 方法表与前端契约对齐：`src/api/client.ts` 的 RPC 表是 26 项
    /// （`src/tests/rpc.test.ts` 也断言 26），两边增删必须同步。
    #[test]
    fn method_table_matches_rpc_contract() {
        let names: Vec<&str> = api::method_names().collect();
        assert_eq!(names.len(), 26, "前端 RPC 表是 26 项，两边必须同步");
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 26, "方法名不得重复");
        for required in [
            "app.bootstrap",
            "app.shutdown",
            "layout.save",
            "system.paths",
            "diagnostics.export",
            "wizard.check",
            "logs.recent",
        ] {
            assert!(api::is_known(required), "缺少方法 {required}");
        }
    }

    /// 白名单就是 api::HANDLERS：每一项都必须能过「未知方法」这一关。
    /// （2.0.0 漏过一次：实现写在 api.rs，白名单没加 → 运行期「未知方法」。）
    #[test]
    fn every_handler_passes_the_whitelist() {
        for method in api::method_names() {
            assert!(api::is_known(method), "{method} 不在白名单里");
            if let Reply::Error(message) = dispatch(method, &json!({})) {
                assert!(
                    !message.starts_with("未知方法"),
                    "{method} 在表里却被当成未知方法：{message}"
                );
            }
        }
        for method in [
            "pointer.calibrate_begin",
            "pointer.calibrate_state",
            "pointer.calibrate_end",
        ] {
            assert!(api::is_known(method), "{method} 不在白名单里");
        }
    }

    /// 2.8.0 删掉的三个死 RPC：表里没有，dispatch 必须报未知方法。
    /// 前端 src/api/client.ts 的 RPC 表也已同步删除（rpc.test.ts 断言不含）。
    #[test]
    fn removed_dead_endpoints_are_unknown() {
        for method in ["config.get", "engine.state", "engine.metrics"] {
            assert!(!api::is_known(method), "{method} 已删除，不应再出现在表里");
            match dispatch(method, &json!({})) {
                Reply::Error(message) => assert_eq!(message, format!("未知方法：{method}")),
                other => panic!("{method} 应报未知方法：{other:?}"),
            }
        }
    }

    #[test]
    fn unknown_method_is_reported_as_unknown() {
        match dispatch("no.such.method", &json!({})) {
            Reply::Error(message) => assert_eq!(message, "未知方法：no.such.method"),
            other => panic!("应报未知方法：{other:?}"),
        }
    }

    #[test]
    fn dispatch_requires_engine_installation() {
        // 该方法测试运行期间全局 ENGINE 必须未被安装（其它测试不 install）。
        assert!(!installed(), "测试进程不应安装全局引擎");
        match dispatch("devices.scan", &json!({})) {
            Reply::Error(message) => assert_eq!(message, "引擎未启动"),
            other => panic!("应报引擎未启动：{other:?}"),
        }
    }
}
