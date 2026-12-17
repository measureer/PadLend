//! PadLend Rust sidecar（B2 迁移）。
//!
//! 与 Python 版 `service/server.py` 共用同一份传输契约：
//! 请求 `{"id":1,"method":"app.bootstrap","params":{}}`，响应
//! `{"id":1,"ok":true,"result":...}` / `{"id":1,"ok":false,"error":"..."}`，
//! 事件 `{"event":"state","data":...}`，每行一个 JSON，UTF-8，\n 结尾。
//!
//! 子命令：
//! * `--debug-raw`：统计 Raw Input 事件计数（1.x 时代用于与 Python 版对拍）；
//! * `--serve`（默认）：NDJSON RPC 服务，供 Tauri 外壳调用。

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use padlend_core::{rpc, win, VERSION};

#[derive(Debug, Default)]
struct Args {
    debug_raw: bool,
    duration_s: f64,
    json: bool,
    simulate: bool,
    no_hooks: bool,
    config: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--debug-raw" => args.debug_raw = true,
            // 兼容旧参数：2.0.6 起 --serve 就是默认行为（只有 --debug-raw 才分叉），
            // 保留接受但不再记录状态 —— 以前 args.serve 从头到尾没人读。
            "--serve" => {},
            "--json" => args.json = true,
            "--simulate" => args.simulate = true,
            "--no-hooks" => args.no_hooks = true,
            "--version" | "-V" => {
                println!("padlend-core {VERSION}");
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!(
                    "padlend-core {VERSION}\n\n\
                     --debug-raw            统计 Raw Input 事件\n\
                     --duration <秒>        运行时长，0=直到 Ctrl+C\n\
                     --json                 结束时输出一行 JSON 汇总\n\
                     --serve                NDJSON RPC 服务（默认）\n\
                     --simulate             使用内存假平板\n\
                     --no-hooks             不安装 Raw Input / 键盘钩子\n\
                     --config <路径>        指定 config.yaml"
                );
                std::process::exit(0);
            }
            "--duration" => {
                let value = it.next().ok_or("--duration 缺少参数")?;
                let seconds: f64 = value.parse().map_err(|_| format!("--duration 非法：{value}"))?;
                if !seconds.is_finite() || seconds < 0.0 {
                    return Err(format!("--duration 非法：{value}（需为不小于 0 的有限秒数）"));
                }
                args.duration_s = seconds;
            }
            "--config" => {
                args.config = Some(it.next().ok_or("--config 缺少参数")?);
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(args)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("[error] {err}");
            return ExitCode::from(2);
        }
    };

    // PITFALLS 5.1：DPI 感知必须早于任何窗口创建，否则遮罩矩形与坐标换算全错。
    // 失败不致命（96 DPI 单屏仍可用），但要在 stderr 留证据。
    if !win::dpi::set_dpi_awareness() {
        eprintln!("[warn] Per-Monitor V2 DPI 感知设置失败；高 DPI 下遮罩可能错位");
    }

    if args.debug_raw {
        return match run_debug_raw(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("[error] {err}");
                ExitCode::from(1)
            }
        };
    }

    // --simulate 或 PADLEND_SIMULATE 为真即模拟。
    // **默认必须是真实设备**——生产与调试行为不能靠构建类型分叉，否则本地调试时
    // 一切"正常"而发布版连的是真平板。门禁与演示显式设 PADLEND_SIMULATE=1。
    let simulate = args.simulate || simulate_requested();
    match rpc::serve(rpc::ServeOptions {
        simulate,
        no_hooks: args.no_hooks,
        config_path: args.config.as_ref().map(PathBuf::from),
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[error] {err}");
            ExitCode::from(1)
        }
    }
}

/// 是否请求模拟模式：只看环境变量，缺省为 false（真实设备）。
fn simulate_requested() -> bool {
    match std::env::var("PADLEND_SIMULATE") {
        Ok(value) => parse_simulate_value(&value),
        Err(_) => false,
    }
}

/// `PADLEND_SIMULATE` 的取值语义（A12）。
///
/// 只有显式的真值才进入模拟模式；`0` / `false` / `off` / 空值都表示真实设备。
/// 历史外壳用 `env::var(...).is_ok()`（存在即为真），导致 `PADLEND_SIMULATE=0`
/// 反而连不上真机；现在两侧都走这一个判定。
fn parse_simulate_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// `--debug-raw` 主循环：每秒打印一次计数（格式沿用 1.x Python 版，便于历史输出 diff）。
fn run_debug_raw(args: &Args) -> Result<(), String> {
    let source = win::rawinput::RawInputSource::start()?;
    if !args.json {
        println!("Raw Input 已启动；移动鼠标/滚轮，Ctrl+C 退出");
    }

    let started = Instant::now();
    let mut last = started;
    let mut last_count = 0u64;
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        let now = Instant::now();
        let count = source.count();
        let delta = count - last_count;
        last_count = count;
        if !args.json {
            println!("[raw] {} events / {:.1}s", delta, (now - last).as_secs_f64());
        }
        last = now;
        if args.duration_s > 0.0 && started.elapsed().as_secs_f64() >= args.duration_s {
            break;
        }
    }

    let stats = source.stats();
    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "events": stats.events,
                "moves": stats.moves,
                "wheel": stats.wheel,
                "buttons": stats.buttons,
                "absolute": stats.absolute,
                "seconds": (Instant::now() - started).as_secs_f64(),
            })
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulate_env_accepts_only_explicit_truthy_values() {
        for value in ["1", "true", "TRUE", " yes ", "On"] {
            assert!(parse_simulate_value(value), "{value:?} 应进入模拟模式");
        }
        for value in ["0", "false", "off", "no", "", "  ", "2", "simulate"] {
            assert!(!parse_simulate_value(value), "{value:?} 不应进入模拟模式");
        }
    }
}
