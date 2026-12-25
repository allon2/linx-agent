// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! LLM 网关(代理中转)Linx Agent。
//!
//! - `linx-agent serve` → 命令行模式,无窗口运行网关。
//! - `linx-agent`(不带参数)→ 启动 GUI(配置编辑 + 请求日志),同时后台跑网关。
//! - `linx-agent --help` / `linx-agent --version` → 帮助信息。

use tauri::Manager;

mod clientcfg;
mod claude_usage;
mod compact;
mod config;
mod logfile;
mod netinfo;
mod plugin;
mod protocol;
mod server;
mod single;
mod stream;
mod tray;
mod tray_update;
mod translate;
mod updater;
mod usage;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use serde_json::{json, Value};

/// 编译时间字符串(`yyyymmddhhmmss`,编译机本地时间,build.rs 注入)。
/// 版本号 = `major.minor.<它>`(前两段读 Cargo.toml);与文件名、Windows 资源版本同源同值。
const AGENT_BUILD_TS: &str = env!("AGENT_BUILD_TS");

/// 编译时间(unix 秒,build.rs 注入):GUI「更新」页显示"编译时间"用。
const AGENT_BUILD_UNIX: &str = env!("AGENT_BUILD_UNIX");

/// 编译机的本地时区偏移(本地时间 − UTC,秒;东八区 = 28800,build.rs 注入)。
/// 仅用于把**旧版本** exe 标记里的 10 位 unix 秒换算成本地时间(兼容显示)。
const AGENT_TZ_OFFSET: &str = env!("AGENT_TZ_OFFSET");

/// 编译标记:完整字符串 `agent-build-ts=<编译时间 yyyymmddhhmmss>`。
///
/// release 构建里 `env!()` 会展开成纯字面量,二进制里搜不到键名;这个常量
/// 把键名和时间戳拼在一起,**必然**以明文存在于 exe 中,自更新器
/// (updater.rs)靠它在旧/新 exe 里读编译时间做版本比较。
/// 注意两点(缺一不可,否则字符串进不了二进制、自更新永远报「已是最新」):
/// 1. 必须在运行时被真实引用(build_ts 从它解析),否则链接器把未使用的常量消掉;
/// 2. 引用处必须过 `black_box`,否则 LLVM 会把 strip_prefix+parse 整条链
///    常量折叠成单个数字,字符串字面量同样进不了二进制。
pub const BUILD_STAMP: &str = concat!("agent-build-ts=", env!("AGENT_BUILD_TS"));

/// 当前版本的编译时间数字(`yyyymmddhhmmss` 本地时间)。
///
/// 从 BUILD_STAMP 解析(而不是直接用 AGENT_BUILD_TS):保证 BUILD_STAMP
/// 完整字符串(含 `agent-build-ts=` 键名)被运行时代码引用而留在二进制里,
/// updater::read_build_stamp 才能在新旧 exe 里读到同样的标记。
/// 14 位本地时间数字按字典序/数值序都随编译时间单调递增,版本比较照旧成立;
/// 兜底解析 AGENT_BUILD_UNIX(万一字符串被极端优化,还比不出就当 0)。
pub fn build_ts() -> u64 {
    // black_box 阻断常量折叠:让编译器把 BUILD_STAMP 当运行时数据,
    // 字符串字面量才能留在 exe 里(updater 按它在二进制里找标记)。
    let stamp: &str = std::hint::black_box(BUILD_STAMP);
    stamp
        .strip_prefix("agent-build-ts=")
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| AGENT_BUILD_UNIX.parse().unwrap_or(0))
}

/// 版本号 = `<major>.<minor>.<编译时间>`(格式 `yyyymmddhhmmss`,**编译机本地时间**)。
///
/// **三段全部动态、任何地方不写死**:前两段(major.minor)取自 Cargo.toml 的
/// `package.version`([`version_mm`]),第三段 = build.rs 注入的 `AGENT_BUILD_TS`。
/// 改 Cargo.toml 的版本号即全局生效(显示/文件名/资源版本/更新比对)。
/// build.rs 已把本地时间字符串注入 `AGENT_BUILD_TS`(unix 秒另注入
/// `AGENT_BUILD_UNIX` 供「更新」页显示),运行时直接拼,不再换算。
/// 每次编译自动变化,因此 `--version`、serve 横幅、`/health`、GUI「更新」页
/// 与 exe 文件属性里显示的都是本次编译的本地时间。
pub fn version_string() -> String {
    format!("{}.{}", version_mm(), AGENT_BUILD_TS)
}

/// 包版本的主次段(`major.minor`,读自 Cargo.toml 的 `package.version` 前两段)。
///
/// 第三段是编译时间戳(见 [`version_string`])。运行期常量(OnceLock 缓存):
/// `CARGO_PKG_VERSION` 由 cargo 在编译期注入,天然与 Cargo.toml 同源。
pub fn version_mm() -> &'static str {
    static MM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MM.get_or_init(|| {
        let mut seg = env!("CARGO_PKG_VERSION").split('.');
        format!(
            "{}.{}",
            seg.next().unwrap_or("0"),
            seg.next().unwrap_or("0")
        )
    })
}

/// 给定编译时间戳的版本显示串(`major.minor.<ts>`,三段动态)。
///
/// 用于展示候选版本的版本号:14 位本地时间直接用;旧版 10 位 unix 秒
/// 标记按编译期时区偏移换算(见 [`format_build_ts`])。
pub fn version_of_ts(ts: u64) -> String {
    format!("{}.{}", version_mm(), format_build_ts(&ts.to_string()))
}

/// 解析版本时间字符串:14 位 `yyyymmddhhmmss` 直接用;旧的 10 位 unix 秒
/// (老版本 exe 的编译标记)按时区偏移换算成本地时间——自更新器显示
/// 候选版本号时两种都可能遇到(前缀 major.minor 由调用方用 [`version_of_ts`] 拼)。
fn format_build_ts(ts: &str) -> String {
    if ts.len() == 14 && ts.bytes().all(|b| b.is_ascii_digit()) {
        return ts.to_string();
    }
    // 旧格式:unix 秒。按编译期注入的时区偏移换算(东八区 +28800)。
    let secs: u64 = ts.parse().unwrap_or(0);
    let offset: i64 = AGENT_TZ_OFFSET.parse().unwrap_or(0);
    // 本地秒可能落在 1970-01-01 之前(负时区),用 i64 承接。
    let local: i64 = secs as i64 + offset;
    // 民用时间换算(不用 chrono):从本地 unix 秒算年月日时分秒。
    // 算法:先按 400/100/4/1 年周期拆,再按天算月日(Howard Hinnant 的
    // civil_from_days 算法,负值同样成立)。
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // 按天数算 y/m/d。
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let mo = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}{mo:02}{d:02}{h:02}{m:02}{s:02}")
}

/// 命令行参数。
struct Args {
    /// 子命令:`serve` / `gui` / `init` / `help` / `version`。
    command: String,
    /// 配置文件路径。
    config: Option<PathBuf>,
    /// 监听地址。
    host: Option<String>,
    /// 监听端口。
    port: Option<u16>,
}

fn parse_args() -> Args {
    let mut args = Args {
        command: "gui".to_string(),
        config: None,
        host: None,
        port: None,
    };
    let mut it = std::env::args().skip(1);
    let mut first = true;
    while let Some(a) = it.next() {
        match a.as_str() {
            "serve" | "gui" | "init" | "help" | "version" | "client" if first => {
                args.command = a.clone();
                first = false;
            }
            "--config" | "-c" => {
                args.config = it.next().map(PathBuf::from);
                first = false;
            }
            "--host" => {
                args.host = it.next();
                first = false;
            }
            "--port" | "-p" => {
                args.port = it.next().and_then(|p| p.parse().ok());
                first = false;
            }
            "--help" | "-h" => {
                args.command = "help".into();
                first = false;
            }
            "--version" | "-V" => {
                args.command = "version".into();
                first = false;
            }
            _ => {}
        }
    }
    args
}

fn print_help() {
    println!("linx-agent {}", version_string());
    println!();
    println!("用法:");
    println!("  linx-agent serve                 以命令行模式运行网关(无窗口)");
    println!("  linx-agent                       启动 GUI(配置编辑 + 请求日志)");
    println!("  linx-agent init                  生成一份示例配置文件");
    println!("  linx-agent client list           列出各客户端的配置文件状态");
    println!("  linx-agent client apply <客户端> [地址] [密钥]   把网关地址写入客户端配置(自动备份)");
    println!("  linx-agent client restore <客户端>               从最近的备份还原客户端配置");
    println!("  linx-agent --help                显示帮助");
    println!("  linx-agent --version             显示版本");
    println!();
    println!("选项:");
    println!("  -c, --config <路径>         配置文件路径(默认 <数据目录>/config.json;数据目录默认安装目录下 data\\,可设 LINX_AGENT_DATA_DIR 覆盖)");
    println!("      --host <地址>           监听地址(默认 127.0.0.1,可用 LINX_AGENT_HOST 覆盖)");
    println!("  -p, --port <端口>           监听端口(默认 8787,可用 LINX_AGENT_PORT 覆盖)");
    println!();
    println!("客户端接入:");
    println!("  Claude Code   ANTHROPIC_BASE_URL=http://127.0.0.1:8787");
    println!("  Codex / DeepSeek harness   OPENAI_BASE_URL=http://127.0.0.1:8787/v1");
}

fn main() {
    // panic 钩子最先装:panic 消息追加写 `~/.linx-agent/logs/panic.log`——
    // GUI(Windows 子系统)stderr 丢弃,没有钩子时 panic 完全不可见,事件
    // 日志只有 0xc0000409 fail-fast,表现为"无缘无故退出进程"(2026-12-18
    // 崩溃排查结论)。CLI/GUI 所有模式都装。
    logfile::install_panic_hook();
    // 重启等待模式:restart_app / 自搬迁 / 更新器 spawn 的「新进程」先带参
    // 等待旧进程退出(释放端口 + 单实例互斥体),再按正常流程启动。
    // `--from <exe>` 记录启动来源(自搬迁时 = 入口 linx-agent.exe 路径,其目录
    // 是更新扫描位置之一)。
    let rest: Vec<String> = std::env::args().skip(1).collect();
    let mut wait_ms: Option<u64> = None;
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == "--restart-wait-ms" {
            wait_ms = rest.get(i + 1).and_then(|s| s.parse().ok());
        } else if rest[i] == "--from" {
            if let Some(p) = rest.get(i + 1) {
                updater::set_launch_from(PathBuf::from(p));
            }
        }
        i += 1;
    }
    if let Some(ms) = wait_ms {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    // release 构建以入口 linx-agent.exe(cargo 产物/快捷方式目标)启动时,自搬迁为
    // 同目录带版本号副本常驻:运行中的进程不占用 cargo 产物,重新编译不需要
    // 先杀掉正在运行的实例。搬迁成功时本进程立即退出。
    if updater::relocate_out_of_target() {
        return;
    }

    let args = parse_args();
    run_with_args(args);
}

/// 按解析出的参数分发(正常启动入口)。
fn run_with_args(args: Args) {
    match args.command.as_str() {
        "help" => {
            print_help();
            return;
        }
        "version" => {
            println!("linx-agent {}", version_string());
            return;
        }
        "init" => {
            let path = args.config.clone().unwrap_or_else(config::default_config_path);
            let sample = config::sample_config();
            match sample.save(&path) {
                Ok(()) => println!("已写入示例配置: {}", path.display()),
                Err(e) => {
                    eprintln!("写入失败: {e}");
                    std::process::exit(1);
                }
            }
            return;
        }
        "client" => {
            // agent client <apply|restore|list> [客户端] [地址] [密钥]
            let rest: Vec<String> = std::env::args().skip(2).collect();
            match rest.first().map(|s| s.as_str()) {
                Some("list") | None => {
                    for c in clientcfg::client_status() {
                        println!(
                            "{}\t{}\t{}\t{}",
                            c["display"].as_str().unwrap_or(""),
                            c["path"].as_str().unwrap_or(""),
                            if c["exists"].as_bool().unwrap_or(false) { "存在" } else { "不存在" },
                            c["base_url"].as_str().unwrap_or("-"),
                        );
                    }
                }
                Some("apply") => {
                    let key = rest.get(1).cloned().unwrap_or_default();
                    let base = rest
                        .get(2)
                        .cloned()
                        .unwrap_or_else(|| "http://127.0.0.1:8787".into());
                    let key_secret = rest.get(3).cloned().unwrap_or_default();
                    // 生效模型清单:从网关拉一份(失败不阻塞写入)。
                    // dsh 必需;codex/claude-code/opencode 用它写默认模型与模型选择器。
                    // 保留 owned_by 作为 provider,供 codex 目录显示名加「提供商/」前缀。
                    let mut models: Vec<serde_json::Value> = Vec::new();
                    if let Ok(text) = http_get_text(&format!("{base}/v1/models")) {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                            if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
                                models = arr
                                    .iter()
                                    .filter_map(|m| {
                                        let id = m.get("id")?.as_str()?;
                                        Some(serde_json::json!({
                                            "id": id,
                                            "provider": m.get("owned_by").and_then(|o| o.as_str()).unwrap_or(""),
                                        }))
                                    })
                                    .collect();
                            }
                        }
                    }
                    match clientcfg::apply(&key, &base, &key_secret, &models) {
                        Ok(what) => println!("已写入 {what}"),
                        Err(e) => {
                            eprintln!("写入失败: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                Some("restore") => match clientcfg::restore(
                    rest.get(1).map(|s| s.as_str()).unwrap_or_default(),
                    // 可选第三个参数 = 备份时间戳(不带 = 最新一份)。
                    rest.get(2).and_then(|s| s.parse::<u64>().ok()),
                ) {
                    Ok(msg) => println!("{msg}"),
                    Err(e) => {
                        eprintln!("还原失败: {e}");
                        std::process::exit(1);
                    }
                },
                Some(other) => {
                    eprintln!("未知子命令: {other}(支持 list / apply / restore)");
                    std::process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }

    // 配置文件。
    let config_path = args
        .config
        .clone()
        .unwrap_or_else(config::default_config_path);
    let mut cfg = match config::Config::load(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    // 命令行覆盖配置。
    if let Some(h) = &args.host {
        cfg.server.host = h.clone();
    }
    if let Some(p) = args.port {
        cfg.server.port = p;
    }
    if let Some(h) = config::env_var(config::HOST_ENV) {
        if !h.trim().is_empty() && args.host.is_none() {
            cfg.server.host = h;
        }
    }
    if let Some(p) = config::env_var(config::PORT_ENV) {
        if let Ok(port) = p.trim().parse::<u16>() {
            if args.port.is_none() {
                cfg.server.port = port;
            }
        }
    }

    let host = cfg.server.host.clone();
    let port = cfg.server.port;

    if args.command == "serve" {
        run_cli(cfg, config_path, host, port);
    } else {
        run_gui(cfg, config_path, host, port);
    }
}

/// 命令行模式:只跑网关。
fn run_cli(cfg: config::Config, config_path: PathBuf, host: String, port: u16) {
    let addr: SocketAddr = match format!("{host}:{port}").parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("监听地址无效 {host}:{port} — {e}");
            std::process::exit(1);
        }
    };
    // Windows 下 GUI 构建为 windows_subsystem,这里显式附上控制台以便看到日志。
    #[cfg(windows)]
    attach_console();

    // 更新残留清理 + 启动来源处理(与 GUI 模式一致;serve 也能被更新)。
    // serve 无单实例互斥体,但更新链 spawn 时带 --restart-wait-ms 等待旧进程
    // 退出;这里再把清理放到监听建立之前,旧实例正常应已退出(文件锁释放)。
    let update_local = cfg.update.local_dir.clone();
    updater::cleanup_old_files(update_local.as_deref());

    println!("linx-agent 网关已启动(v{})", version_string());
    println!("  监听:    http://{addr}");
    println!("  配置:    {}", config_path.display());
    println!("  AI 提供商: {} 个", cfg.upstreams.len());
    if cfg.logging.file_enabled {
        let log_dir = cfg
            .logging
            .dir
            .as_ref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(logfile::default_log_dir);
        println!(
            "  日志:    {}(按天,保留 {} 天)",
            log_dir.display(),
            cfg.logging.retention_days
        );
    } else {
        println!("  日志:    已关闭(logging.file_enabled = false)");
    }
    println!("  Claude Code → ANTHROPIC_BASE_URL=http://{addr}");
    println!("  Codex/DeepSeek → OPENAI_BASE_URL=http://{addr}/v1");
    println!("按 Ctrl+C 停止。");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");
    // 最小内存模式:不记请求日志,只挂转发端点。
    if let Err(e) = runtime.block_on(server::serve_minimal(cfg, config_path, addr)) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// GUI 模式:窗口 + 后台网关。
fn run_gui(cfg: config::Config, config_path: PathBuf, host: String, port: u16) {
    // 单实例:已有 GUI 在跑时,发信号让它自己把窗口显示出来,然后本进程退出,
    // 避免双开抢端口/出双托盘。信号走命名事件,由**已有实例**自己调 Tauri 的
    // show()——外部用原生 ShowWindow 会让 Tauri 内部的可见性状态会与实际不一致,
    // 窗口之后 hide 不掉。
    let _single = match single::SingleInstance::acquire() {
        Ok(g) => g,
        Err(()) => {
            single::SingleInstance::signal_existing();
            return;
        }
    };
    // 更新残留清理(旧 exe 墓碑 / 已消费的带版本号更新包 / 旧版运行目录 app\)。
    // 必须在单实例接管**之后**:更新接班的进程此刻旧实例已退出、旧常驻文件的
    // 锁已释放,过时版本(含配置 local_dir 里的)一次删净;放在 acquire 之前
    // 时旧文件还被旧实例锁着删不掉,只能靠"下次启动"再试,永远慢一拍。
    // **丢后台线程**(启动不卡):扫描目录 + 删文件是纯磁盘 IO,几十 ms 到
    // 数百 ms;窗口"未响应"的空窗(见下方 setup 注释)里少一件事。晚几秒
    // 清理无影响——更新链路每个环节都有"下次启动再试"兜底。
    {
        let local_dir = cfg.update.local_dir.clone();
        std::thread::Builder::new()
            .name("update-cleanup".into())
            .spawn(move || updater::cleanup_old_files(local_dir.as_deref()))
            .ok();
    }
    // 唤起事件(供别的实例发信号),由后台线程监听。
    let activation = single::SingleInstance::create_activation_event();
    let addr: SocketAddr = match format!("{host}:{port}").parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("监听地址无效 {host}:{port} — {e}");
            std::process::exit(1);
        }
    };
    let state = server::GatewayState::new(cfg, config_path);
    let server_state = state.clone();
    // 启动方式:配置里 gui.start_minimized = true 时只显示托盘,不弹窗口(默认 true)。
    let start_minimized = state.config.lock().map(|c| c.gui.start_minimized).unwrap_or(true);

    // 后台起网关。
    tauri::async_runtime::spawn(async move {
        if let Err(e) = server::serve_with_state(server_state, addr).await {
            eprintln!("网关启动失败: {e}");
        }
    });

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        // 原生目录/文件选择对话框:设置页「数据目录」的「浏览…」按钮用。
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState { gateway: state })
        .setup(move |app| {
            // **setup 必须尽快返回**——它在事件循环开泵之前跑,窗口此刻已经
            // 创建(配置 visible:false),这里的每一毫秒都是"窗口显示后不处理
            // 消息"的空窗(Windows 判"未响应")。所以重活全部投递到
            // run_on_main_thread:事件循环开始泵消息后第一批执行。
            let handle = app.handle().clone();
            let h = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                // 窗口配置为初始隐藏,这里先最大化再按需显示,避免先出现小窗口再放大造成的闪烁。
                if let Some(win) = h.get_webview_window("main") {
                    let _ = win.maximize();
                    if !start_minimized {
                        let _ = win.show();
                    }
                }
                // 系统托盘:关闭窗口只是隐藏到托盘,网关继续后台运行。
                if let Err(e) = tray::build(&h) {
                    eprintln!("[tray] 托盘创建失败: {e}");
                }
            });
            // 单实例唤起:别的实例发来信号时,由本实例自己显示窗口(Tauri 路径,
            // 与 on_window_event 的 hide 状态一致)。后台线程阻塞等待。
            if let Some(activation) = activation {
                let handle = app.handle().clone();
                std::thread::spawn(move || loop {
                    if !activation.wait() {
                        // wait 失败(WAIT_FAILED 等):歇一下再等,别把线程跑掉。
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        continue;
                    }
                    eprintln!("[single] 收到唤起信号,显示窗口");
                    // 窗口操作必须跑在主线程的事件循环里,后台线程直接调 show() 不生效。
                    // 窗口可能已被销毁(隐藏到托盘时释放内存),show_main_window
                    // 会按需重建(渲染好才显示,无白屏)。
                    let h = handle.clone();
                    let _ = handle.run_on_main_thread(move || {
                        crate::tray::show_main_window(&h);
                    });
                });
            }
            Ok(())
        })
        // 点窗口关闭按钮 → 销毁窗口(WebView 全部释放,省 300+ MB 内存),
        // 网关继续在后台跑;再打开时 show_main_window 重建窗口(渲染好才显示)。
        // 之前是 hide():窗口和 WebView 常驻内存,隐藏后仍占 ~440 MB。
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    // destroy 不触发 CloseRequested(不会递归),直接释放窗口资源。
                    let _ = window.destroy();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status, save_config, save_upstream, get_logs, get_logs_since, get_log_entry,
            get_log_matches, clear_logs, fetch_models,
            detect_protocol,
            list_wifi_networks, current_wifi_ssid, get_client_configs, gateway_effective_models,
            apply_client_config, restore_client_config, list_client_backups, read_client_backup,
            sync_claude_auto_mode_model,
            set_default_route,
            set_antigravity_model,
            get_version, restart_app,
            check_update, apply_update, check_downloaded, apply_downloaded,
            start_update_download, update_download_status,
            test_models, test_models_image,
            get_sensitive_logs, delete_sensitive_log, clear_sensitive_logs, search_logs,
            get_usage_stats, get_tray_usage, tray_usage_ready, get_hourly_requests, get_file_logs_before, set_data_dir, get_claude_project_usage, rescan_claude_project_usage, get_claude_project_sessions
        ])
        .build(tauri::generate_context!())
        .expect("启动 Tauri 应用失败")
        // 主窗口销毁后窗口列表为空,Tauri 运行时会请求退出整个进程——必须拦下:
        // 关闭窗口只是"注销主窗口",托盘和网关要继续在后台跑。
        // 区分:code=Some 是程序主动退出(AppHandle::exit,托盘「退出」/更新重启),
        // 放行;code=None 是"最后一个窗口被销毁"这种用户交互,一律拦住。
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = event {
                api.prevent_exit();
            }
        });
}

/// GUI 侧共享状态。
struct AppState {
    gateway: Arc<server::GatewayState>,
}

/// 后台下载状态(GUI 轮询用;`start_update_download` 写,`update_download_status` 读)。
/// 实时字节进度不存这里——在 [`updater::download_progress`] 的原子量里,
/// 轮询时随手读,免得每次 copy 字节都改状态锁。
/// 托盘路径(`tray::start_background_download`)也写这个槽(2026-12-16),
/// 让 GUI 轮询能看到托盘发起的下载。
#[derive(Clone)]
pub struct UpdateDlState {
    downloading: bool,
    done: bool,
    error: Option<String>,
    version: Option<String>,
}

impl UpdateDlState {
    fn idle() -> Self {
        Self { downloading: false, done: false, error: None, version: None }
    }
    /// 托盘路径也写状态槽,构造器随之 pub(tray.rs 用)。
    pub fn downloading(ver: &str) -> Self {
        Self { downloading: true, done: false, error: None, version: Some(ver.to_string()) }
    }
    pub fn done(ver: String) -> Self {
        Self { downloading: false, done: true, error: None, version: Some(ver) }
    }
    pub fn failed(e: String) -> Self {
        Self { downloading: false, done: false, error: Some(e), version: None }
    }
}

/// 全局后台下载状态(单槽:同一时刻至多一个更新包在下载,由
/// updater::try_begin_download 保证互斥,这里只存展示用的结果)。
static UPDATE_DL_STATE: Mutex<Option<UpdateDlState>> = Mutex::new(None);

/// 写后台下载状态。
pub fn set_dl_state(s: UpdateDlState) {
    if let Ok(mut g) = UPDATE_DL_STATE.lock() {
        *g = Some(s);
    }
}

/// 读后台下载状态(无记录 = 空闲)。
fn update_dl_state() -> UpdateDlState {
    UPDATE_DL_STATE
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(UpdateDlState::idle)
}

/// 读网关状态(供前端渲染)。
#[tauri::command]
fn get_status(state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    let cfg = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
    Ok(serde_json::json!({
        "version": version_string(),
        // 编译时间(unix 秒),「更新」页显示用。
        "build_ts": AGENT_BUILD_UNIX,
        "server": {
            "host": cfg.server.host,
            "port": cfg.server.port,
            // Claude Code 启动默认路由(路由名,可空;Agent 页「默认路由」下拉回显)。
            "default_route": cfg.server.default_route,
        },
        // 本机对外可访问的 URL(局域网内其它设备也能用)。
        "local_urls": local_urls(&cfg.server),
        // 本机客户端密钥(脱敏显示):旧的 api_keys + 具名的 local_keys。
        "local_api_keys": cfg
            .server
            .api_keys
            .iter()
            .map(|k| mask_key(k))
            .collect::<Vec<_>>(),
        "local_keys": cfg
            .server
            .local_keys
            .iter()
            .map(|k| serde_json::json!({
                "name": k.name,
                "key": mask_key(&k.key),
                "enabled": k.enabled,
            }))
            .collect::<Vec<_>>(),
        "upstreams": cfg.upstreams.iter().map(|u| serde_json::json!({
            "name": u.name,
            "enabled": u.enabled,
            "protocol": u.protocol.as_str(),
            "base_url": u.base_url,
            "api_key": mask_key(&u.api_key),
            "models": u.models,
            "model_meta": u.model_meta,
            "default_model": u.default_model,
            "plugin": u.plugin,
            // 编辑弹窗要回显并原样保存的字段:缺了的话草稿里是 undefined,
            // serde #[serde(default)] 会把 proxy/timeout/headers 等重置成默认值
            // (表现为"编辑保存后代理没了/超时归零")。
            "proxy": u.proxy,
            "timeout_secs": u.timeout_secs,
            "headers": u.headers,
            "query": u.query,
            "extra_body": u.extra_body,
            "error_type": u.error_type,
        })).collect::<Vec<_>>(),
        "routes": cfg.routes.iter().map(|r| serde_json::json!({
            "name": r.name,
            "match": r.r#match,
            "upstream": r.upstream,
            "model": r.model,
            "targets": r.targets,
            "priority": r.priority,
            "master": r.master,
            "kind": r.kind,
            "keywords": r.keywords,
            "action": r.action,
            "prompt": r.prompt,
        })).collect::<Vec<_>>(),
        "plugins": cfg.plugins.iter().map(|p| serde_json::json!({
            "name": p.name,
            "kind": match p.kind { config::PluginKind::Upstream => "upstream", config::PluginKind::Transform => "transform" },
            "command": p.command,
            "args": p.args,
            "description": p.description,
        })).collect::<Vec<_>>(),
        "config_path": state.gateway.config_path().to_string_lossy(),
        // 数据根目录(配置/日志/用量/备份的根;设置页「数据目录」显示)。
        "data_dir": state.gateway.data_home().to_string_lossy(),
        "classifier": cfg.classifier,
        "logging": serde_json::json!({
            "enabled": cfg.logging.enabled,
            "keep_lines": cfg.logging.keep_lines,
            "file_enabled": cfg.logging.file_enabled,
            "dir": cfg.logging.dir,
            "retention_days": cfg.logging.retention_days,
            "log_bodies": cfg.logging.log_bodies,
        }),
        "gui": serde_json::json!({
            "start_minimized": cfg.gui.start_minimized,
        }),
        "update": serde_json::json!({
            // 更新源模式:必须回传——缺了的话 GUI 草稿里是 undefined,回显归
            // auto(表现为"选了 CNB 重启后显示自动模式"),此时点保存还会把
            // 已存的 source 洗掉。
            "source": cfg.update.source,
            "url": cfg.update.url,
            "local_dir": cfg.update.local_dir,
            "check_interval_hours": cfg.update.check_interval_hours,
            "proxy": cfg.update.proxy,
        }),
    }))
}

/// 尝试在给定超时内获取配置锁,避免被并发请求(如持锁期间做阻塞 I/O)
/// 饿死导致 save_config 永远挂起(既不成功也不报错)。
fn try_config_lock<'a>(
    m: &'a std::sync::Mutex<config::Config>,
    timeout_ms: u64,
) -> Result<std::sync::MutexGuard<'a, config::Config>, String> {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    loop {
        match m.try_lock() {
            Ok(g) => return Ok(g),
            Err(_) => {
                if start.elapsed() >= Duration::from_millis(timeout_ms) {
                    return Err("配置锁超时,请稍后再试".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// 保存配置(整份 JSON 覆盖)。
#[tauri::command]
fn save_config(
    state: tauri::State<'_, AppState>,
    config: serde_json::Value,
) -> Result<(), String> {
    let mut parsed: config::Config = serde_json::from_value(config).map_err(|e| e.to_string())?;
    // 前端提交的是脱敏值("前4位****后4位")时,保留原配置里的真实密钥。
    // 同名找不到(供应商改过名)时按掩码头尾匹配兜底,避免掩码落盘。
    // 此处只持锁做快速的内存读取,不做任何磁盘/网络 I/O。
    {
        let c = try_config_lock(&state.gateway.config, 5000)?;
        parsed.restore_masked_keys_from(&c);
        drop(c);
    }
    parsed.expand_env();
    parsed.migrate_legacy();
    // 磁盘写入在锁外进行,避免长时间占用配置锁。
    parsed.save(&state.gateway.config_path())?;
    // 写回内存:带超时,避免与并发请求争锁时永久挂起。
    let mut c = try_config_lock(&state.gateway.config, 5000)?;
    *c = parsed;
    drop(c);
    // 通知 serve 模式热重载(serve 进程在跑时收命名事件;没跑则无事件,静默)。
    single::notify_config_reload();
    Ok(())
}

/// 保存单个 AI 提供商(只替换这一个,其余配置保留)。
///
/// GUI 里每个提供商卡片有自己的「保存」按钮,不再整份覆盖配置。
#[tauri::command]
fn save_upstream(
    state: tauri::State<'_, AppState>,
    upstream: serde_json::Value,
) -> Result<(), String> {
    let mut u: config::Upstream = serde_json::from_value(upstream).map_err(|e| e.to_string())?;
    if u.name.trim().is_empty() {
        return Err("提供商名称不能为空".into());
    }
    // 提交的密钥含 `****`(脱敏值)时,保留配置里同名的原密钥,
    // 避免把 GUI 显示的掩码写回配置(与 save_config 的保护一致);
    // 改名场景同名找不到时按掩码头尾匹配兜底。
    if u.api_key.contains("****") {
        let c = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
        u.api_key = c.resolve_masked_key(&u.name, &u.api_key);
    }
    u.api_key = config::expand_env_str(&u.api_key);
    if let Some(p) = u.proxy.as_ref() {
        u.proxy = Some(config::expand_env_str(p));
    }
    let mut c = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
    c.upsert_upstream(u);
    let cfg = c.clone();
    drop(c);
    cfg.save(&state.gateway.config_path())?;
    let mut c = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
    *c = cfg;
    drop(c);
    // 通知 serve 模式热重载(serve 进程在跑时收命名事件;没跑则无事件,静默)。
    single::notify_config_reload();
    Ok(())
}

/// 取请求日志。
///
/// 优先返回本进程内存日志;为空时回退读当天的文件日志——GUI 与 `agent serve`
/// 是两个进程,若端口被 serve(最小内存模式,不写内存日志)占用,请求日志只落
/// 文件,GUI 从这里照样能看到请求与 route_hit 事件(数据流转图依赖它)。
/// 请求日志列表(日志页「请求列表」)。
///
/// **只返回内存保留的日志**(2026-12-18 起):此前内存为空时自动回退读
/// 当天文件尾(最多几百条)——加载页/切页时都要全量解析文件,页面上还
/// 一次性铺开大列表。现在文件日志改按需加载:列表底部「加载更多」按钮,
/// 点一次从文件读 10 条(`get_file_logs_before`)。
/// 用户刚点过「清空」:不回退,清空后界面保持空,直到有新请求进来。
#[tauri::command]
fn get_logs(state: tauri::State<'_, AppState>) -> Result<Vec<serde_json::Value>, String> {
    let logs = state.gateway.logs.lock().map_err(|_| "日志锁失败".to_string())?;
    match &*logs {
        Some(ring) if !ring.entries.is_empty() => {
            // **骨架模式**(2026-12-24 晚):返回骨架 + seq,**不解压大字段**
            // ——大字段由「详情」按钮按需单条取(get_log_entry),搜索走
            // get_log_matches(后端过滤)。此前全量返回完整条目:巨行场景
            // 500 × ~1.6MB = 800MB IPC + JS 堆,WebView 滚动卡顿的主因。
            // 骨架 clone ~1KB/条,全量 <10ms。
            Ok(ring
                .entries
                .iter()
                .map(|(seq, entry)| {
                    let mut v = entry.clone();
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("seq".into(), serde_json::json!(*seq));
                    }
                    v
                })
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}

/// 增量取日志:只返回序号大于 `afterSeq` 的条目(旧→新)+ 当前序号水位。
///
/// 3 秒轮询专用:内存环里条目带 (seq, entry),`after_seq = 上次 last_seq` 时
/// IPC 只传新到的几条——此前 `get_logs` 每次全量克隆整个环(log_bodies 开着
/// 时 500 条 × 数百 KB/条,几分钟就是 GB 级的序列化+拷贝,大请求高峰期的
/// 内存峰值来源之一,2026-12-18 崩溃排查)。
/// 返回 `{entries, last_seq, first_seq}`:`first_seq` = 环里最旧一条的序号,
/// 客户端缓存的最旧序号比它小(= 后端已挤出客户端要增量补的区间)时整体
/// 重新全量拉;`last_seq` = 环里最新序号,下轮 after_seq 传它。
/// 测试 mock 只给 `get_logs`(本命令缺 handler 时 invoke 返回 null):前端
/// 收到 null 回退全量刷新,行为与旧版一致。
#[tauri::command]
fn get_logs_since(
    state: tauri::State<'_, AppState>,
    after_seq: u64,
) -> Result<serde_json::Value, String> {
    let logs = state.gateway.logs.lock().map_err(|_| "日志锁失败".to_string())?;
    let empty = server::LogRing::default();
    let ring = logs.as_ref().unwrap_or(&empty);
    // 增量路径(3 秒轮询主力):通常只取 0~3 条新条目。**骨架模式**(与
    // get_logs 一致,2026-12-24 晚):不带大字段,详情/搜索按需走
    // get_log_entry / get_log_matches。骨架 clone ~1KB/条,零解压。
    let start = ring
        .entries
        .partition_point(|(s, _)| *s <= after_seq);
    let entries: Vec<serde_json::Value> = ring.entries[start..]
        .iter()
        .map(|(seq, entry)| {
            let mut v = entry.clone();
            if let Some(obj) = v.as_object_mut() {
                obj.insert("seq".into(), serde_json::json!(*seq));
            }
            v
        })
        .collect();
    Ok(serde_json::json!({
        "entries": entries,
        "last_seq": ring.last_seq(),
        "first_seq": ring.first_seq(),
    }))
}

/// 单条完整日志(骨架 + 大字段):日志详情弹窗按需取。
///
/// 表格/轮询只传骨架(见 get_logs),点「详情」时前端用条目上的 `seq`
/// 调本命令拿完整条目(input/output/body)。封存条目走解析缓存(每块只
/// 解压 parse 一次),单条 ~几 ms;条目被挤出/不存在返回 null(详情显示
/// 骨架里有什么就渲染什么)。
#[tauri::command]
fn get_log_entry(
    state: tauri::State<'_, AppState>,
    seq: u64,
) -> Result<Option<serde_json::Value>, String> {
    let logs = state.gateway.logs.lock().map_err(|_| "日志锁失败".to_string())?;
    let empty = server::LogRing::default();
    let ring = logs.as_ref().unwrap_or(&empty);
    let idx = ring.entries.partition_point(|(s, _)| *s < seq);
    Ok(match ring.entries.get(idx) {
        Some((s, _)) if *s == seq => ring.full_entry(idx),
        _ => None,
    })
}

/// 大字段关键词匹配(日志页搜索的后半部分):骨架模式下前端只有骨架字段,
/// input/output/body 在后端。返回**命中详情内容的 seq 列表**(骨架命中的
/// 已由前端自己过滤,不重复返回)。
///
/// 巨行场景全量扫 = 解析缓存加持(每块只解一次),首扫 ~3s、命中缓存后
/// 百 ms 级。`route_pick` 非空时只扫该路由的条目(减少解压面)。
#[tauri::command]
fn get_log_matches(
    state: tauri::State<'_, AppState>,
    keyword: String,
    route_pick: Option<String>,
) -> Result<Vec<u64>, String> {
    let kw = keyword.to_lowercase();
    if kw.is_empty() {
        return Ok(Vec::new());
    }
    let logs = state.gateway.logs.lock().map_err(|_| "日志锁失败".to_string())?;
    let empty = server::LogRing::default();
    let ring = logs.as_ref().unwrap_or(&empty);
    let mut hits = Vec::new();
    for (i, (seq, entry)) in ring.entries.iter().enumerate() {
        if let Some(rp) = &route_pick {
            if !rp.is_empty() && entry.get("route").and_then(|v| v.as_str()) != Some(rp.as_str()) {
                continue;
            }
        }
        // 骨架字段前端已查过,这里只看大字段(热区条目 full_entry 走明文
        // 回填路径,零解压;封存条目走解析缓存)。
        let has_big = ring.hot_parts.get(i).map_or(false, |p| p.is_some());
        if !has_big {
            continue;
        }
        if let Some(full) = ring.full_entry(i) {
            let hit = ["input", "output", "body"].iter().any(|k| {
                full.get(*k)
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_lowercase().contains(&kw))
                    .unwrap_or(false)
            });
            if hit {
                hits.push(*seq);
            }
        }
    }
    Ok(hits)
}

/// 清空内存日志(日志页「清空」按钮;只清内存展示,文件日志保留)。
#[tauri::command]
fn clear_logs(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.gateway.clear_logs();
    Ok(())
}

/// 「加载更多」:从文件日志读**更早**的请求日志(每次 `count` 条)。
///
/// 日志页默认只展示内存保留的日志;点「加载更多」才按需从文件读更早的
/// 一批(2026-12-18 起,`get_logs` 不再自动回退全量文件尾)。`before` =
/// 当前已显示最旧一条的 time(unix 秒);0 = 从最新开始(首次加载)。
/// 返回 ≤ `count` 条(新→旧排列,前端直接 prepend 到列表头部/旧端)。
/// 读今天 + 昨天(UTC 天)两天的文件,兼容归档档与旧版单文件。
#[tauri::command]
fn get_file_logs_before(
    state: tauri::State<'_, AppState>,
    before: u64,
    count: u32,
) -> Result<Vec<serde_json::Value>, String> {
    let count = count.clamp(1, 200) as usize;
    let dir = state.gateway.log_dir_public();
    // 今天按本机布局天算(与日志天目录同时区,2026-12-23 起;此前 UTC 天)。
    let (today, _) = logfile::local_layout_public(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    );
    // 流式读取(2026-12-18):旧实现 read_day_text 全量读两天日志再逐行
    // JSON 解析——日志开着 log_bodies 时一天几百 MB,点一次「加载更多」
    // 内存峰值放大数倍、耗时数秒,前端表现为"点按钮假死"。改为**从尾部
    // 向前**扫:每个小时文件只读尾部块,凑满 count 条就停。
    // 取序 = 紧挨 before 之前的一批(不是最旧的一批):倒序扫天然先命中
    // 最新的,凑满 count 即收手——比 before 更旧/更新(已加载过)的都不碰。
    let mut out: Vec<serde_json::Value> = Vec::new();
    for day in [today, today.saturating_sub(1)] {
        // 今天在前(更新);某天凑满就不再扫更旧的天。
        if out.len() >= count {
            break;
        }
        let need = count - out.len();
        let (picked, _more) = logfile::tail_day_lines(&dir, day, need, |shell| {
            // 过滤:time < before(严格小于;before 本身是内存里最旧一条,
            // 文件里与它同秒的行已在内存日志中)。首次 before=0 全要。
            if before == 0 {
                return true;
            }
            shell
                .get("msg")
                .and_then(|m| m.get("time"))
                .and_then(|t| t.as_str())
                .and_then(|s| s.strip_prefix('t'))
                .and_then(|s| s.parse::<u64>().ok())
                .map(|t| t < before)
                .unwrap_or(false)
        });
        // picked 是**外壳行**;取 msg 字段(与内存日志条目同形,旧实现语义)。
        let msgs: Vec<serde_json::Value> = picked
            .into_iter()
            .filter_map(|shell| shell.get("msg").cloned())
            .collect();
        // msgs 新→旧;拼到 out 尾(保持新→旧总序)。
        out.extend(msgs);
    }
    // out 目前新→旧;调用方(前端)按新→旧 prepend,直接返回。
    if out.len() > count {
        out.drain(count..);
    }
    Ok(out)
}

/// 「每小时用量」柱状图数据:从文件日志聚合当天逐小时请求量。
///
/// 图表不再依赖内存日志——内存环重启即空,重启后上午的量只剩文件里那一份
/// (文件日志按天落盘、保留 10 天,数据一直在)。`day_start`/`now` 由前端给
/// (本地今天 00:00 与当前时间的 unix 秒):本机进程,前端时钟即本机时区,
/// 后端不猜时区。
#[tauri::command]
fn get_hourly_requests(
    state: tauri::State<'_, AppState>,
    day_start: u64,
    now: u64,
) -> Result<serde_json::Value, String> {
    Ok(state.gateway.hourly_requests(day_start, now))
}

/// 设置页「数据目录」:保存自定义位置并**立即迁移**。
///
/// `dir` 为空 = 恢复默认(删安装目录指针文件,数据回安装目录下 `data\`)。
/// 保存 = 写指针文件 + 把当前数据目录**整体搬迁**到新位置(rename 原子;
/// 跨盘/被占用时报错回滚,指针文件已写、下次启动重试)。返回迁移后的实际
/// 数据目录,供界面提示。**配置文件本身也随迁**,保存成功后按新路径写盘。
#[tauri::command]
fn set_data_dir(
    state: tauri::State<'_, AppState>,
    dir: String,
) -> Result<String, String> {
    // 迁移前先把当前配置写盘(迁移会把 config.json 一并带走,别丢刚保存的改动)。
    {
        let cfg = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
        cfg.save(&state.gateway.config_path())?;
    }
    let from = state.gateway.data_home();
    let trimmed = dir.trim().to_string();
    // 写指针文件(空 = 恢复默认)。写到安装目录,与数据目录当前位置无关。
    config::set_data_dir_pointer(if trimmed.is_empty() { None } else { Some(&trimmed) })?;
    // 目标位置 = 新解析链算出的目录。
    let to = config::data_home_dir();
    if to == from {
        return Ok(to.to_string_lossy().to_string());
    }
    // 整体搬迁:rename 原子;跨盘 rename 失败时退化为复制+删除(尽力而为)。
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(&from, &to).is_err() {
        // 跨盘/被占用:复制树(保留旧目录作兜底,复制失败则报错回滚指针)。
        if copy_dir_recursive(&from, &to).is_err() {
            // 回滚:恢复指针为旧值。
            config::set_data_dir_pointer(Some(&from.to_string_lossy())).ok();
            return Err(format!(
                "迁移数据目录失败:{} → {}(目录被占用或跨盘复制失败,已恢复原设置)",
                from.display(),
                to.display()
            ));
        }
        // 复制成功:旧目录改名留作备份(不直接删,防丢数据)。
        let backup = from.with_extension("bak");
        let _ = std::fs::remove_dir_all(&backup);
        let _ = std::fs::rename(&from, &backup);
    }
    // 配置文件路径随迁:新目录下的 config.json(旧 config_path 指向旧目录)。
    *state.gateway.config_path.write().map_err(|_| "路径锁失败".to_string())? = to.join("config.json");
    *state.gateway.data_home.write().map_err(|_| "路径锁失败".to_string())? = to.clone();
    Ok(to.to_string_lossy().to_string())
}

/// 递归复制目录(硬链接不可用时兜底;小数据量——配置/日志/用量——足够)。
fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// 获取被安全分类器拦截的敏感信息记录列表。
#[tauri::command]
fn get_sensitive_logs(state: tauri::State<'_, AppState>) -> Result<Vec<serde_json::Value>, String> {
    let logs = state.gateway.sensitive_logs.lock().map_err(|_| "敏感日志锁失败".to_string())?;
    match &*logs {
        Some(list) => Ok(list.clone()),
        None => Ok(Vec::new()),
    }
}

/// 获取用量统计(按天/密钥/模型聚合,含成本)。
#[tauri::command]
fn get_usage_stats(state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    Ok(state.gateway.usage.stats())
}

/// Claude Code 本机会话用量(按项目):事后解析 `~/.claude/projects/` 下的
/// 会话转录(*.jsonl),把 assistant 行的 usage 归到行内 cwd 的项目目录——
/// 与网关转发无关,统计的是**客户端本机**的用量(Magpie 风格)。
/// `since`/`until` = unix 秒范围(可空 = 不限)。
///
/// **读落盘缓存**(`data/claude-usage-days.json`,按项目×本地天分桶):
/// 重启后秒开且转录被清理后历史不丢。缓存过期(> 10 分钟)时后台重扫,
/// 完成后落盘;「重新加载」按钮走 `rescan_claude_project_usage` 同步重扫。
/// `tz_offset` = 前端运行时本地偏移秒(`-getTimezoneOffset() * 60`),天键
/// 由它算,后端不猜时区。
#[tauri::command]
fn get_claude_project_usage(
    state: tauri::State<'_, AppState>,
    since: Option<u64>,
    until: Option<u64>,
    tz_offset: Option<i64>,
) -> Result<serde_json::Value, String> {
    let tz = tz_offset.unwrap_or(0);
    let cache = claude_usage::load_cache();
    let stale = match &cache {
        Some(c) => {
            let age = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                .saturating_sub(c.updated);
            age > 600
        }
        None => true,
    };
    // 缓存缺失或过期:后台重扫(扫描秒级,不阻塞本次返回;扫完落盘)。
    if stale {
        let gw = state.gateway.clone();
        tauri::async_runtime::spawn(async move {
            tauri::async_runtime::spawn_blocking(move || {
                claude_usage::scan_and_save(tz);
            })
            .await
            .ok();
            let _ = gw;
        });
    }
    let rows = match cache {
        Some(_) => claude_usage::cached_usage(since, until, tz),
        // 完全没有缓存(首次启动):同步扫一次,避免空表闪现。
        None => {
            let c = claude_usage::scan_and_save(tz);
            // scan_and_save 已落盘,cached_usage 从盘读——直接给行,省一次 IO。
            let _ = c;
            claude_usage::cached_usage(since, until, tz)
        }
    };
    let updated = claude_usage::cache_updated();
    Ok(serde_json::json!({
        "rows": rows.into_iter()
            .map(|p| serde_json::to_value(p).unwrap_or_default())
            .collect::<Vec<_>>(),
        "updated": updated,
    }))
}

/// 某项目的会话级行(用量页项目行**展开时懒加载**):从缓存读,按日期
/// 范围过滤(会话锚 = first_day),最后活动时间倒序。`project_key` = 项目
/// 行的 cwd(与缓存的键一致)。缓存过期不在这里重扫——展开是高频交互,
/// 快路径只读盘上的缓存;重扫由页面加载/「重新加载」负责。
#[tauri::command]
fn get_claude_project_sessions(
    project_key: String,
    since: Option<u64>,
    until: Option<u64>,
    tz_offset: Option<i64>,
) -> Result<serde_json::Value, String> {
    // 诊断版(2026-12-25):回显收到的参数 + 缓存键抽样,前端原样显示,
    // 一眼看出参数是否正确到达、键是否匹配。定位后恢复纯数组返回。
    let rows = claude_usage::cached_project_sessions(
        &project_key,
        since,
        until,
        tz_offset.unwrap_or(0),
    );
    let sample_keys: Vec<String> = claude_usage::cache_project_keys()
        .into_iter()
        .take(4)
        .collect();
    Ok(serde_json::json!({
        "__diag": {
            "received_project_key": project_key,
            "since": since,
            "until": until,
            "tz_offset": tz_offset,
            "row_count": rows.len(),
            "sample_cache_keys": sample_keys,
        },
        "rows": rows,
    }))
}

/// 「用量」页「重新加载」:重扫转录 + 落盘,返回合并后的按范围求和行。
/// **async 命令**(Tauri 的同步命令跑在主线程——此处虽用 spawn_blocking 扫描,
/// 外层 `block_on` 会停在主线程等它,扫描期间窗口事件循环不跑,标题栏
/// 「未响应」)。async 命令跑在异步运行时线程,主线程无阻塞;并发去抖
/// 由前端 `rescanning` 标志负责(按钮置灰),后端再加一道同刻去重。
#[tauri::command]
async fn rescan_claude_project_usage(
    since: Option<u64>,
    until: Option<u64>,
    tz_offset: Option<i64>,
) -> Result<serde_json::Value, String> {
    let tz = tz_offset.unwrap_or(0);
    tauri::async_runtime::spawn_blocking(move || {
        claude_usage::scan_and_save(tz);
        let updated = claude_usage::cache_updated();
        let rows = claude_usage::cached_usage(since, until, tz);
        Ok(serde_json::json!({
            "rows": rows.into_iter()
                .map(|p| serde_json::to_value(p).unwrap_or_default())
                .collect::<Vec<_>>(),
            "updated": updated,
        }))
    })
    .await
    .map_err(|e| format!("项目用量扫描失败: {e}"))?
}

/// 托盘悬浮卡片的今日用量:`since` = 前端本地「今天 00:00」(unix 秒)。
/// 前端给零点就不涉及后端时区换算(本机进程,前端时钟即本机时区)。
#[tauri::command]
fn get_tray_usage(
    state: tauri::State<'_, AppState>,
    since: u64,
) -> Result<serde_json::Value, String> {
    Ok(state.gateway.usage.stats_since(since))
}

/// 悬浮卡片页面渲染完成回执:此时才定位显示,避免空白卡片闪现。
/// `gen` = show 代次(卡片页面在 show 事件里自增并带回来,过期代次忽略——
/// 防止慢渲染的旧代次覆盖新一轮 show 的定位)。
#[tauri::command]
fn tray_usage_ready(app: tauri::AppHandle, gen: u64) {
    if gen >= TRAY_USAGE_GEN.load(std::sync::atomic::Ordering::Acquire) {
        crate::tray::position_and_show_usage_popup(&app);
    }
}

/// 悬浮卡片显示代次:每次「要显示」自增,页面回执带同代次才生效。
static TRAY_USAGE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 悬浮卡片「想要显示」标记:Enter 置位、Leave 清除。
/// 页面加载完成的重发与渲染回执都过这道门,防 Enter→Leave 竞态下卡片错显挂住。
static TRAY_USAGE_WANTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 删除指定索引的敏感信息记录。
#[tauri::command]
fn delete_sensitive_log(
    state: tauri::State<'_, AppState>,
    idx: usize,
) -> Result<(), String> {
    let mut logs = state.gateway.sensitive_logs.lock().map_err(|_| "敏感日志锁失败".to_string())?;
    if let Some(list) = logs.as_mut() {
        if idx < list.len() {
            list.remove(idx);
        }
    }
    Ok(())
}

/// 清空所有敏感信息记录。
#[tauri::command]
fn clear_sensitive_logs(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut logs = state.gateway.sensitive_logs.lock().map_err(|_| "敏感日志锁失败".to_string())?;
    if let Some(list) = logs.as_mut() {
        list.clear();
    }
    Ok(())
}

/// 搜索请求日志:按关键词模糊匹配,返回匹配条目及其前一条(未匹配的上下文)。
#[tauri::command]
fn search_logs(
    state: tauri::State<'_, AppState>,
    keyword: String,
) -> Result<Vec<serde_json::Value>, String> {
    let logs = state.gateway.logs.lock().map_err(|_| "日志锁失败".to_string())?;
    // 大字段分体存储(2026-12-24):搜索要匹配 input/output 全文,逐条
    // full_entry 解压回填。比旧版全量克隆整个环还快——旧版 clone 500 条巨行
    // ~4s(Value 树深拷贝),现在骨架克隆几乎零成本,块只解压命中的。
    let list: Vec<Value> = match &*logs {
        Some(ring) if !ring.entries.is_empty() => {
            (0..ring.entries.len()).filter_map(|i| ring.full_entry(i)).collect()
        }
        _ => {
            // 内存日志为空时回退读文件日志尾部
            state.gateway.tail_file_logs(state.gateway.log_capacity.max(500))
        }
    };
    let kw = keyword.trim().to_lowercase();
    if kw.is_empty() {
        return Ok(Vec::new());
    }
    let mut matched: Vec<(usize, Value)> = Vec::new();
    for (i, entry) in list.iter().enumerate() {
        let s = serde_json::to_string(entry).unwrap_or_default().to_lowercase();
        if s.contains(&kw) {
            matched.push((i, entry.clone()));
        }
    }
    // 为每条匹配条目追加其前一条(未匹配的上下文)
    let mut out: Vec<Value> = Vec::new();
    for (i, entry) in matched {
        out.push(json!({"type": "match", "index": i, "entry": entry}));
        if i > 0 {
            out.push(json!({"type": "context", "index": i - 1, "entry": list[i - 1].clone()}));
        }
    }
    Ok(out)
}

/// 列出支持的客户端(Codex / Claude Code / DeepSeek harness / OpenCode)的配置状态。
#[tauri::command]
fn get_client_configs() -> Vec<serde_json::Value> {
    clientcfg::client_status()
}

/// 拉取本网关当前生效的模型清单(apply 写客户端前用)。
///
/// 不走浏览器 fetch(WebView 跨域会被拦),直接在 Rust 侧读内存里的配置,
/// 用与 HTTP `/v1/models` 相同的发布规则生成清单:`{id, provider}` 数组
/// (id=网关公开名即请求 slug;provider=owned_by 即所属 AI 提供商/路由前缀)。
#[tauri::command]
fn gateway_effective_models(state: tauri::State<'_, AppState>) -> Result<Vec<serde_json::Value>, String> {
    let cfg = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
    let (pub_providers, pub_routes) = cfg.server.publish_models.effective();
    let mut out = Vec::new();
    if pub_providers {
        for u in &cfg.upstreams {
            if !u.enabled {
                continue;
            }
            for m in &u.models {
                if !u.model_valid(m) {
                    continue;
                }
                out.push(serde_json::json!({
                    "id": u.public_name(m),
                    "provider": u.name,
                }));
            }
        }
    }
    if pub_routes {
        let prefix = cfg.server.route_public_prefix().to_string();
        for r in &cfg.routes {
            // 失效的路由不发布(与 /v1/models 一致),客户端 /model 里看不到。
            if r.is_classifier() || !r.enabled {
                continue;
            }
            let Some(name) = r.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                continue;
            };
            out.push(serde_json::json!({
                "id": format!("{prefix}/{name}"),
                "provider": prefix,
            }));
        }
    }
    Ok(out)
}

/// 把本网关地址写入客户端配置文件(先自动备份)。
///
/// `api_key` 传客户端访问本网关用的本机密钥(可空)。
/// `models` 为模型清单项 `{id, provider}`(provider 来自 /v1/models 的 owned_by,
/// 用于 codex 目录显示名前缀);兼容旧的纯字符串格式。
/// `antigravity_model` 为 agy 启动默认模型公开名(可空:None 用清单第一个)。
#[tauri::command]
fn apply_client_config(
    state: tauri::State<'_, AppState>,
    client: String,
    base_url: String,
    api_key: String,
    models: Option<Vec<serde_json::Value>>,
    antigravity_model: Option<String>,
) -> Result<String, String> {
    // 分类器模型与默认路由从网关内存配置解析(Claude Code 写
    // CLAUDE_CODE_AUTO_MODE_MODEL / ANTHROPIC_MODEL 默认路由前缀名)。
    let (classifier, default_route) = {
        let c = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
        (
            clientcfg::classifier_auto_mode_model(&c),
            c.server.default_route.clone(),
        )
    };
    clientcfg::apply_client(
        &client,
        &base_url,
        &api_key,
        &models.unwrap_or_default(),
        classifier.as_deref(),
        default_route.as_deref(),
        antigravity_model.as_deref(),
    )
}

/// 把当前分类器路由的模型同步写进 Claude Code 的
/// `CLAUDE_CODE_AUTO_MODE_MODEL`(分类器下拉选完即调用,无需再点「应用」)。
/// 没配分类器模型时删除该键。
#[tauri::command]
fn sync_claude_auto_mode_model(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let m = {
        let c = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
        clientcfg::classifier_auto_mode_model(&c)
    };
    clientcfg::set_claude_auto_mode_model(m.as_deref())
}

/// 设置 Claude Code 启动默认路由(Agent 页「默认路由」下拉,选完即生效)。
///
/// 写进网关配置 `server.default_route` 并落盘(serve 进程热重载),
/// 同时把 Claude Code settings.json 的 `ANTHROPIC_MODEL` /
/// `ANTHROPIC_DEFAULT_OPUS_MODEL` 改成 `<route_prefix>/<路由名>`——
/// Claude 启动的第一个请求就带着这个名字,网关剥前缀直接命中该路由。
/// **`CLAUDE_CODE_AUTO_MODE_MODEL`(auto-mode 安全分类模型)同样跟随默认路由**:
/// auto-mode 的分类调用是独立的小请求,不带主对话的模型前缀,不跟着走就会被
/// 高优先级兜底路由截走;显式写成前缀名让它与主对话同路由。
/// `route` 传空串/None = 取消指定(清掉配置键,下次 apply 恢复清单第一个;
/// `CLAUDE_CODE_AUTO_MODE_MODEL` 保持不动——它由「安全分类器模型」下拉单独管)。
#[tauri::command]
fn set_default_route(
    state: tauri::State<'_, AppState>,
    route: Option<String>,
) -> Result<(), String> {
    let rn = route
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let prefix;
    let publish_routes;
    {
        let mut c = state.gateway.config.lock().map_err(|_| "配置锁失败".to_string())?;
        c.server.default_route = rn.clone();
        prefix = c.server.route_public_prefix().to_string();
        publish_routes = c.server.publish_models.effective().1;
        let snapshot = c.clone();
        drop(c);
        snapshot.save(&state.gateway.config_path())?;
    }
    // 同步写 Claude Code settings.json(存在才写;没装的客户端跳过)。
    // 只在「发布路由」开启时前缀名才会命中同名路由;否则保持原默认模型。
    if rn.is_some() && publish_routes {
        let public = format!("{prefix}/{}", rn.unwrap());
        clientcfg::set_claude_default_model(&public)?;
        // auto-mode 分类模型跟随默认路由(显式选择,不被兜底路由截走)。
        clientcfg::set_claude_auto_mode_model(Some(public.as_str()))?;
    }
    single::notify_config_reload();
    Ok(())
}

/// 设置 agy(Antigravity CLI)启动默认模型(Agent 页「默认模型」下拉,选完即生效)。
///
/// 写进 `~/.gemini/antigravity-cli/settings.json` 顶层 `model` 键——agy 启动后的
/// 首个请求就用这个模型,值必须是 customModels 里的 key(网关公开名),
/// 请求带着公开名进来网关路由直接命中。`model` 传空/None = 取消指定(删键,
/// 下次 apply 恢复清单第一个)。文件不存在(未 apply 过)时静默跳过。
#[tauri::command]
fn set_antigravity_model(model: Option<String>) -> Result<(), String> {
    let m = model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    clientcfg::set_antigravity_model(m)
}

/// 列出客户端的备份历史(「还原备份」弹窗数据:时间戳/路径/文件修改时间)。
#[tauri::command]
fn list_client_backups(client: String) -> Result<Vec<serde_json::Value>, String> {
    let c = clientcfg::parse_client_pub(&client)?;
    Ok(clientcfg::list_backups(c))
}

/// 读取某份备份的内容(「查看配置」弹窗)。
#[tauri::command]
fn read_client_backup(client: String, stamp: u64) -> Result<serde_json::Value, String> {
    let c = clientcfg::parse_client_pub(&client)?;
    clientcfg::read_backup(c, stamp)
}

/// 从备份还原客户端配置文件。
/// `stamp` 传具体备份时间戳 = 还原到指定历史;空 = 最新一份(旧流程)。
#[tauri::command]
fn restore_client_config(client: String, stamp: Option<u64>) -> Result<String, String> {
    clientcfg::restore(&client, stamp)
}

/// 取应用版本信息(「更新」页显示)。
///
/// version = `major.minor.<编译时间 yyyymmddhhmmss 本地时间>`;build_ts 为 unix 秒。
#[tauri::command]
async fn get_version() -> Result<serde_json::Value, String> {
    // os_display_name 在 Windows 上要跑 reg 子进程(几百 ms 级),丢进阻塞
    // 线程池,别把 WebView 主线程卡成「未响应」。
    let os = tauri::async_runtime::spawn_blocking(os_display_name)
        .await
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "version": version_string(),
        "build_ts": AGENT_BUILD_UNIX,
        // 系统信息:提交 bug 时一键复制(版本 + 系统 + 架构)。
        "os": os,
        "arch": std::env::consts::ARCH,
        "app_exe": std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    }))
}

/// 当前操作系统的展示名(如 "Windows 10 Pro 19045" / "macOS 14.5" / "Ubuntu 24.04")。
fn os_display_name() -> String {
    #[cfg(windows)]
    {
        // 注册表 CurrentBuild + DisplayVersion(Ub 20H2 之后才有 DisplayVersion,
        // 老系统退回 ReleaseId)+ProductName,拼成 "Windows 10 Pro 19045"。
        let read = |sub: &str| -> Option<String> {
            let out = crate::netinfo::silent_command("reg")
                .args(["query", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "/v", sub])
                .output()
                .ok()?;
            let s = String::from_utf8_lossy(&out.stdout);
            s.lines()
                .find(|l| l.trim_end().ends_with(sub))
                .and_then(|l| l.split_whitespace().last())
                .map(|v| v.trim().to_string())
        };
        let name = read("ProductName").unwrap_or_else(|| "Windows".into());
        let build = read("CurrentBuild").unwrap_or_default();
        let rel = read("DisplayVersion")
            .or_else(|| read("ReleaseId"))
            .unwrap_or_default();
        let mut s = name;
        if !rel.is_empty() {
            s.push(' ');
            s.push_str(&rel);
        }
        if !build.is_empty() {
            s.push_str(" (build ");
            s.push_str(&build);
            s.push(')');
        }
        s
    }
    #[cfg(target_os = "macos")]
    {
        // sw_vers 拼版本号。
        let prod = std::process::Command::new("sw_vers")
            .arg("-productName")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "macOS".into());
        let ver = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        if ver.is_empty() {
            prod
        } else {
            format!("{prod} {ver}")
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // /etc/os-release 的 PRETTY_NAME(Linux 各发行版都有)。
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("PRETTY_NAME="))
                    .map(|l| l.trim_start_matches("PRETTY_NAME=").trim_matches('"').to_string())
            })
            .unwrap_or_else(|| "Unix".into())
    }
}

/// 重启应用(「更新」页「重启应用」按钮):编译/更新后让新版本生效。
///
/// 流程:spawn 自身 `linx-agent --restart-wait-ms 2500`(新进程先睡 2.5s,等本进程
/// 退出并释放监听端口与单实例互斥体——托盘隐藏是主线程投递,退出要等它跑完;
/// 接班进程醒来后还能把过时版本的残留一次清干净)→ 本进程隐藏托盘图标 → exit(0)。
/// 新进程醒来后按 GUI 正常流程启动(单实例、清理、托盘、网关全部重建)。
#[tauri::command]
fn restart_app(app: tauri::AppHandle) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("取自身路径失败: {e}"))?;
    let mut cmd = crate::netinfo::silent_command(&exe.to_string_lossy());
    cmd.arg("--restart-wait-ms").arg("2500");
    cmd.spawn().map_err(|e| format!("启动新进程失败: {e}"))?;
    // 退出前把托盘图标藏起来,避免残留"幽灵图标"(与托盘退出菜单一致)。
    tray::hide_tray(&app);
    app.exit(0);
    Ok(())
}

/// 检查更新(「更新」页「检查更新」按钮)。
///
/// **轻量探测(2026-12-15 重构)**:只扫本地目录 + 查线上版本元数据
/// (GitHub API / CNB 页面数据,几 KB 请求,秒回),**不下载资产**——
/// 旧流程把几十 MB 包下载完才算"检查完",慢链路下按钮转圈几分钟还报超时
/// (表现为"检测更新没通过")。发现新版本后前端调 [`start_update_download`]
/// 后台下载,下载进度由 [`update_download_status`] 轮询。
///
/// 返回 `{available, version, source, asset_url}`:
/// available=true 时 asset_url 非空 = 线上有新版待下载;asset_url 为空 =
/// 本机已有更新包(可直接「重启以更新」)。
///
/// `proxy`/`url`/`local_dir` 覆盖:GUI「更新」页表单改动未保存时,点
/// 「检查更新」应按**页面当前值**跑(清空 = 直连),不能回落到配置里
/// 上次保存的旧值(表现为"删了代理没保存,检查更新还是走旧代理")。
/// 未传(None)时回落配置——托盘菜单没有表单,维持读配置;下载 URL 输入框
/// 已撤(2026-12-15),GUI 也不再传 url,统一回落配置的 update.url。
///
/// async + spawn_blocking:检查里有网络请求(GitHub API,30s 超时)与
/// 多目录扫描,同步跑在主线程会把 WebView 卡成「未响应」。
#[tauri::command]
async fn check_update(
    state: tauri::State<'_, AppState>,
    proxy: Option<String>,
    url: Option<String>,
    local_dir: Option<String>,
    token: Option<String>,
    source: Option<String>,
) -> Result<serde_json::Value, String> {
    let src = resolve_update_source(source, update_source(&state));
    let url = resolve_update_override(url, None, update_url(&state));
    let local_dir = resolve_update_override(local_dir, None, update_local_dir(&state));
    let proxy = resolve_update_override(proxy, None, update_proxy(&state));
    let token = resolve_update_override(token, None, update_token(&state));
    tauri::async_runtime::spawn_blocking(move || {
        let dirs = updater::scan_dirs(local_dir.as_deref());
        match updater::probe_for_update(
            src,
            url.as_deref(),
            &dirs,
            proxy.as_deref(),
            token.as_deref(),
        ) {
            Ok(Some(hit)) => Ok(serde_json::json!({
                "available": true,
                "build_ts": hit.build_ts,
                "version": version_of_ts(hit.build_ts),
                "source": hit.source,
                "asset_url": hit.asset_url,
            })),
            Ok(None) => Ok(serde_json::json!({"available": false})),
            Err(e) => Err(e),
        }
    })
    .await
    .map_err(|e| format!("检查更新线程失败: {e}"))?
}

/// 后台下载更新包(「检查更新」发现新版本后由前端发起;托盘路径同款)。
///
/// 立即返回 `started: true/false`(false = 已有下载在进行);下载在独立线程
/// 执行,进度/完成由 [`update_download_status`] 轮询 + 本地扫描感知
/// (落盘成规范更新包后「已下载」行自动亮起)。失败原因留存在
/// [`UPDATE_DL_STATE`],状态查询时带回给前端。
#[tauri::command]
async fn start_update_download(
    state: tauri::State<'_, AppState>,
    proxy: Option<String>,
    url: Option<String>,
    token: Option<String>,
    source: Option<String>,
) -> Result<serde_json::Value, String> {
    // asset_url 由 check_update 探测给出;这里再按同参解析一次源地址拿资产
    // URL(探测结果不落配置,重查一次元数据开销是几 KB)。
    let src = resolve_update_source(source, update_source(&state));
    let url = resolve_update_override(url, None, update_url(&state));
    let proxy = resolve_update_override(proxy, None, update_proxy(&state));
    let token = resolve_update_override(token, None, update_token(&state));
    if !updater::try_begin_download() {
        return Ok(serde_json::json!({"started": false, "reason": "downloading"}));
    }
    // 占到下载槽就立刻把状态置为 downloading(version 等探测完再补)——
    // 不然探测的 1~3s 里状态槽是 idle,前端轮询看到"没在下载"(2026-12-16
    // 起前端对 idle 会继续等,但进度条画不出来,还是从源头消灭这个窗口)。
    set_dl_state(UpdateDlState::downloading(""));
    // 探测放在下载线程里做:下载线程先探测(几 KB)再下载,失败原因统一记录。
    std::thread::spawn(move || {
        let dirs = updater::scan_dirs(None);
        let probe = updater::probe_for_update(
            src,
            url.as_deref(),
            &dirs,
            proxy.as_deref(),
            token.as_deref(),
        );
        let hit = match probe {
            Ok(Some(hit)) if !hit.asset_url.is_empty() => hit,
            Ok(_) => {
                // 无新版/本机已有包:以 done(idle 的 done=false 语义会与
                // "没开过下载"混淆)收尾,前端亮「已下载」行/提示。
                updater::end_download();
                set_dl_state(UpdateDlState::done(String::new()));
                return;
            }
            Err(e) => {
                updater::end_download();
                set_dl_state(UpdateDlState::failed(e));
                return;
            }
        };
        let ver = version_of_ts(hit.build_ts);
        set_dl_state(UpdateDlState::downloading(&ver));
        let res = updater::download_update(&hit.asset_url, proxy.as_deref(), token.as_deref());
        updater::end_download();
        match res {
            Ok(c) => set_dl_state(UpdateDlState::done(version_of_ts(c.build_ts))),
            Err(e) => set_dl_state(UpdateDlState::failed(format!("{ver} 下载失败: {e}"))),
        }
    });
    Ok(serde_json::json!({"started": true}))
}

/// 后台下载状态(GUI 轮询):`{downloading, done, error, version, received, total}`。
/// received/total 仅在 downloading=true 时有意义(实时字节进度,前端算速度)。
///
/// **兜底(2026-12-16)**:`UPDATE_DL_STATE` 只在 GUI `start_update_download`
/// 路径写入,且要等下载线程**探测完**才置 downloading(探测要 1~3s)——
/// 竞态窗口/托盘-静默检查发起的下载里,状态槽是 idle 但 `DOWNLOADING`
/// 原子量为 true。这时返回 downloading=true 的兜底行(字节进度从原子量
/// 直读,version 未知给空),前端轮询不扑空、进度条照画。
#[tauri::command]
fn update_download_status() -> serde_json::Value {
    let st = update_dl_state();
    if !st.downloading && updater::is_downloading() {
        let (received, total) = updater::download_progress();
        return serde_json::json!({
            "downloading": true,
            "done": false,
            "error": null,
            "version": st.version,
            "received": received,
            "total": total,
        });
    }
    // 下载中才附带实时进度;完成/失败态清零(前端不显示进度条)。
    let (received, total) = if st.downloading {
        updater::download_progress()
    } else {
        (0, 0)
    };
    serde_json::json!({
        "downloading": st.downloading,
        "done": st.done,
        "error": st.error,
        "version": st.version,
        "received": received,
        "total": total,
    })
}

/// 应用更新并重启(托盘「重启更新版本」/ 更新页「更新并重启」按钮)。
///
/// 重新检查一遍拿到候选(本地产物或下载),换文件后拉起新版本并退出。
///
/// `proxy`/`url`/`local_dir` 覆盖语义与 `check_update` 相同:表单改动未保存
/// 也要按页面当前值下载(清空 = 直连),未传回落配置。
///
/// async + spawn_blocking:候选检查含网络请求,下载超时 120s,
/// 同步跑在主线程会把 WebView 卡成「未响应」。
#[tauri::command]
async fn apply_update(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
    proxy: Option<String>,
    url: Option<String>,
    local_dir: Option<String>,
    token: Option<String>,
    source: Option<String>,
) -> Result<(), String> {
    let src = resolve_update_source(source, update_source(&state));
    let url = resolve_update_override(url, None, update_url(&state));
    let local_dir = resolve_update_override(local_dir, None, update_local_dir(&state));
    let proxy = resolve_update_override(proxy, None, update_proxy(&state));
    let token = resolve_update_override(token, None, update_token(&state));
    // AppHandle 可跨线程移动,拿去阻塞线程里用(apply 最后要退进程)。
    let res = tauri::async_runtime::spawn_blocking(move || {
        let dirs = updater::scan_dirs(local_dir.as_deref());
        let candidate =
            updater::check_for_update(src, url.as_deref(), &dirs, proxy.as_deref(), token.as_deref())?
            .ok_or("没有可用的新版本")?;
        eprintln!(
            "[updater] 应用更新: {} (编译时间 {})",
            candidate.path.display(),
            candidate.build_ts
        );
        updater::apply_update_and_restart(&candidate, Some(&app))
    })
    .await;
    // 走到这里通常意味着应用即将退出(spawn 成功时 apply 内部会 exit);
    // JoinError 只在阻塞线程 panic 时出现,转成错误返回。
    res.map_err(|e| format!("应用更新线程失败: {e}"))?
}

/// 查本机已下载/已存在的更新包(不联网)。
///
/// 返回比当前版本新的本地候选(编译时间最新),供「已下载 <版本> — 重启以更新」
/// 行显示;没有则 `downloaded: false`。只扫本地目录(exe 目录 + update 子目录 +
/// 启动来源目录 + 历史记录目录 + 配置的 local_dir),不发任何网络请求。
#[tauri::command]
async fn check_downloaded(
    state: tauri::State<'_, AppState>,
    local_dir: Option<String>,
) -> Result<serde_json::Value, String> {
    let local_dir = resolve_update_override(local_dir, None, update_local_dir(&state));
    tauri::async_runtime::spawn_blocking(move || {
        let dirs = updater::scan_dirs(local_dir.as_deref());
        match updater::find_local_update(&dirs) {
            Some(c) => Ok(serde_json::json!({
                "downloaded": true,
                "build_ts": c.build_ts,
                "version": version_of_ts(c.build_ts),
                "path": c.path.display().to_string(),
            })),
            None => Ok(serde_json::json!({"downloaded": false})),
        }
    })
    .await
    .map_err(|e| format!("扫描更新包线程失败: {e}"))?
}

/// 用已下载的更新包直接应用更新并重启(「重启以更新」按钮)。
///
/// 与 `apply_update` 的区别:不做网络检查、不下载——只扫本地目录拿候选,
/// 没有比当前新的包就报错。换文件/刷新入口/重启流程与 `apply_update` 相同。
#[tauri::command]
async fn apply_downloaded(
    app: tauri::AppHandle,
    local_dir: Option<String>,
) -> Result<(), String> {
    // 与「已下载」行的 check_downloaded 同参:显示时的目录 = 应用时的目录,
    // 否则会出现"行里显示已下载,点应用却说没有"。
    let local_dir = resolve_update_override(local_dir, None, update_local_dir(&app.state::<AppState>()));
    let res = tauri::async_runtime::spawn_blocking(move || {
        let dirs = updater::scan_dirs(local_dir.as_deref());
        let candidate =
            updater::find_local_update(&dirs).ok_or("本机没有已下载的新版本更新包")?;
        eprintln!(
            "[updater] 用已下载包应用更新: {} (编译时间 {})",
            candidate.path.display(),
            candidate.build_ts
        );
        updater::apply_update_and_restart(&candidate, Some(&app))
    })
    .await;
    // 走到这里通常意味着应用即将退出(spawn 成功时 apply 内部会 exit);
    // JoinError 只在阻塞线程 panic 时出现,转成错误返回。
    res.map_err(|e| format!("应用更新线程失败: {e}"))?
}

/// 更新设置:更新源模式(配置的 `update.source`:auto/github/cnb/custom)。
///
/// 原样返回(trim 后为空 = None),解析成枚举留给 `resolve_update_source`——
/// `None`/未识别值回退 Auto 的规则在 updater::UpdateSource::parse 里,托盘与
/// GUI 命令共用同一兜底。
fn update_source(state: &AppState) -> Option<String> {
    state
        .gateway
        .config
        .lock()
        .ok()
        .and_then(|c| c.update.source.clone())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 表单覆盖的模式与配置模式合成:传了覆盖值(Some)trim 后用表单的(空串 =
/// 表单没选,回落配置);未传(None,托盘路径)回落配置。两边都没有 → Auto。
/// 注意 `Some("")` 与 `None` 语义不同——前者是"用户把表单清空了",
/// 后者是"调用方没带表单"(托盘没有表单)。
fn resolve_update_source(ovr: Option<String>, fallback: Option<String>) -> updater::UpdateSource {
    let effective = match ovr {
        Some(v) => {
            let t = v.trim().to_string();
            if t.is_empty() { fallback } else { Some(t) }
        }
        None => fallback,
    };
    updater::UpdateSource::parse(effective.as_deref())
}

/// 更新设置:自定义下载地址(配置的 update.url,可选)。
///
/// 下载 URL 输入框已从表单撤掉(更新源下拉覆盖常规场景),配置字段保留:
/// 手工编辑配置文件填的自定义地址在 GUI 检查/应用更新时仍生效(命令的
/// url 覆盖参数回落到它)。
fn update_url(state: &AppState) -> Option<String> {
    state
        .gateway
        .config
        .lock()
        .ok()
        .and_then(|c| c.update.url.clone())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 更新设置:额外扫描目录(配置的 update.local_dir)。
fn update_local_dir(state: &AppState) -> Option<String> {
    state
        .gateway
        .config
        .lock()
        .ok()
        .and_then(|c| c.update.local_dir.clone())
}
/// 更新设置:检查更新与下载走的出站代理(配置的 update.proxy)。
///
/// 做 `${ENV}` 插值(如 `${HTTPS_PROXY}`)、trim 后为空视为未配置(直连)。
fn update_proxy(state: &AppState) -> Option<String> {
    let raw = state.gateway.config.lock().ok().and_then(|c| c.update.proxy.clone())?;
    let expanded = config::expand_env_str(raw.trim());
    let t = expanded.trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

/// 更新设置:更新源访问令牌(配置的 update.token,可选——CNB 公开仓库
/// 匿名可用,令牌只用于私有仓库/API 通道)。
///
/// 做 `${ENV}` 插值(如 `${CNB_TOKEN}`,令牌也可只存环境变量名不落配置文件)、
/// trim 后为空视为未配置。
fn update_token(state: &AppState) -> Option<String> {
    let raw = state.gateway.config.lock().ok().and_then(|c| c.update.token.clone())?;
    let expanded = config::expand_env_str(raw.trim());
    let t = expanded.trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

/// GUI 表单覆盖值与配置值的合成:传了覆盖值(Some)就 trim 后采用;trim 后为空
/// 用 `empty`(proxy/local_dir = None,直连/只扫 exe 目录;url = 内置默认地址,
/// 与输入框 placeholder「留空」语义一致);未传(None,托盘路径)回落配置解析值。
///
/// 注意 `Some("")` 与 `None` 语义不同——前者是"用户把表单清空了",
/// 后者是"调用方没带表单"。
fn resolve_update_override(
    ovr: Option<String>,
    empty: Option<String>,
    fallback: Option<String>,
) -> Option<String> {
    match ovr {
        Some(v) => {
            let t = v.trim().to_string();
            if t.is_empty() { empty } else { Some(t) }
        }
        None => fallback,
    }
}

/// 拉取上游的模型列表(GUI"拉取模型"按钮)。
///
/// `upstream` 为表单里的临时上游对象(未保存也能用):
/// `{protocol, base_url, api_key, proxy?}`。密钥支持 `${ENV}` 插值。
#[tauri::command]
async fn fetch_models(
    state: tauri::State<'_, AppState>,
    upstream: serde_json::Value,
) -> Result<Vec<server::ModelInfo>, String> {
    use crate::protocol::Protocol;
    let protocol = match upstream.get("protocol").and_then(serde_json::Value::as_str) {
        Some("openai") => Protocol::Openai,
        Some("responses") => Protocol::Responses,
        Some("gemini") => Protocol::Gemini,
        _ => Protocol::Anthropic,
    };
    let base_url = upstream
        .get("base_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    if base_url.trim().is_empty() {
        return Err("请先填写上游地址".into());
    }
    let api_key = upstream
        .get("api_key")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    // 掩码密钥(编辑弹窗回显的脱敏值)换成配置里的真实密钥,否则上游 401。
    let name = upstream
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let api_key = resolve_masked_api_key(&state, name, &api_key);
    // 密钥支持 ${ENV} 插值。
    let api_key = crate::config::expand_env_str(&api_key);
    let proxy = upstream
        .get("proxy")
        .and_then(serde_json::Value::as_str)
        .map(String::from)
        .filter(|s| !s.trim().is_empty())
        .map(|s| crate::config::expand_env_str(&s));
    server::fetch_upstream_models(protocol, &base_url, &api_key, proxy).await
}

/// 把 GUI 提交的掩码密钥(`abcd****wxyz`)换成配置里同名字供应商的真实密钥。
///
/// GUI `get_status` 返回的 `api_key` 是脱敏值,编辑弹窗的「拉取模型」「批量测试」
/// 会原样把它发上来——直接拿去请求上游必然 401(表现为"拉取模型没反应",
/// 错误只在底部状态栏)。按供应商名找到原密钥替换;找不到或提交的是真实
/// 密钥(新供应商/用户重新输入)则原样返回。
fn resolve_masked_api_key(
    state: &tauri::State<'_, AppState>,
    name: &str,
    api_key: &str,
) -> String {
    let cfg = state.gateway.config.lock().ok();
    cfg.map(|c| c.resolve_masked_key(name, api_key))
        .unwrap_or_else(|| api_key.to_string())
}

/// 猜测上游协议(GUI「自动判断」按钮)。
///
/// 输入 `{base_url, model?}`,返回 `anthropic` / `openai` / `responses` / `gemini`。
#[tauri::command]
fn detect_protocol(upstream: serde_json::Value) -> Result<String, String> {
    let base_url = upstream
        .get("base_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let model = upstream
        .get("model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    Ok(server::guess_protocol(base_url, model).as_str().to_string())
}

/// 批量测试模型有效性(模型表格「批量测试」按钮)。
///
/// 对上游的每个模型发一个最小对话请求,返回 `[{model, ok, status, error}]`。
#[tauri::command]
async fn test_models(
    state: tauri::State<'_, AppState>,
    upstream: serde_json::Value,
) -> Result<Vec<serde_json::Value>, String> {
    use crate::protocol::Protocol;
    let protocol = match upstream.get("protocol").and_then(serde_json::Value::as_str) {
        Some("openai") => Protocol::Openai,
        Some("responses") => Protocol::Responses,
        Some("gemini") => Protocol::Gemini,
        _ => Protocol::Anthropic,
    };
    let base_url = upstream
        .get("base_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    if base_url.trim().is_empty() {
        return Err("请先填写上游地址".into());
    }
    let api_key = upstream
        .get("api_key")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    // 掩码密钥(编辑弹窗回显的脱敏值)换成配置里的真实密钥,否则上游 401。
    let name = upstream
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let api_key = resolve_masked_api_key(&state, name, &api_key);
    let api_key = crate::config::expand_env_str(&api_key);
    let proxy = upstream
        .get("proxy")
        .and_then(serde_json::Value::as_str)
        .map(String::from)
        .filter(|s| !s.trim().is_empty())
        .map(|s| crate::config::expand_env_str(&s));
    let models: Vec<String> = upstream
        .get("models")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|m| m.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty() {
        return Err("没有可测试的模型".into());
    }
    Ok(server::test_models(
        protocol,
        &base_url,
        &api_key,
        proxy,
        models,
        30,
    )
    .await)
}

/// 批量测试模型是否支持图片解析(模型表格「批量测试图片」按钮)。
///
/// 对上游的每个模型发一个带 base64 图片的最小多模态请求,返回 `[{model, ok, status, error}]`。
#[tauri::command]
async fn test_models_image(
    state: tauri::State<'_, AppState>,
    upstream: serde_json::Value,
) -> Result<Vec<serde_json::Value>, String> {
    use crate::protocol::Protocol;
    let protocol = match upstream.get("protocol").and_then(serde_json::Value::as_str) {
        Some("openai") => Protocol::Openai,
        Some("responses") => Protocol::Responses,
        Some("gemini") => Protocol::Gemini,
        _ => Protocol::Anthropic,
    };
    let base_url = upstream
        .get("base_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    if base_url.trim().is_empty() {
        return Err("请先填写上游地址".into());
    }
    let api_key = upstream
        .get("api_key")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let name = upstream
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let api_key = resolve_masked_api_key(&state, name, &api_key);
    let api_key = crate::config::expand_env_str(&api_key);
    let proxy = upstream
        .get("proxy")
        .and_then(serde_json::Value::as_str)
        .map(String::from)
        .filter(|s| !s.trim().is_empty())
        .map(|s| crate::config::expand_env_str(&s));
    let models: Vec<String> = upstream
        .get("models")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|m| m.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty() {
        return Err("没有可测试的模型".into());
    }
    Ok(server::test_models_image(
        protocol,
        &base_url,
        &api_key,
        proxy,
        models,
        30,
    )
    .await)
}

/// 列出本机可见 / 已保存的无线网络名(SSID)。
///
/// 供 GUI 的路由匹配条件里下拉勾选,不用手工敲名字。
#[tauri::command]
async fn list_wifi_networks() -> Result<Vec<String>, String> {
    // netsh 子进程要跑一两秒,丢阻塞线程池,别卡 WebView 主线程。
    tauri::async_runtime::spawn_blocking(|| Ok(netinfo::list_wifi_networks()))
        .await
        .map_err(|e| e.to_string())?
}

/// 本机当前连接的无线网络名(SSID),取不到返回空串。
///
/// 供 GUI 的 SSID 下拉把当前连接的网络默认勾选。
#[tauri::command]
async fn current_wifi_ssid() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| Ok(netinfo::current_ssid().unwrap_or_default()))
        .await
        .map_err(|e| e.to_string())?
}

/// 密钥脱敏显示:前 4 位 + **** + 后 4 位;不足 8 位只显示 ****。
fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return "****".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}****{tail}")
}

/// 本机对外的网关 URL 列表。
///
/// - `127.0.0.1:端口` —— 本机自己访问;
/// - `<局域网IP>:端口` —— 同一局域网内其它设备访问(需网关监听 0.0.0.0)。
fn local_urls(server: &config::ServerConfig) -> Vec<String> {
    let port = server.port;
    let mut urls = Vec::new();
    // 监听 0.0.0.0 / :: 时,回环地址也能用。
    let host = server.host.trim();
    if host.is_empty() || host == "0.0.0.0" || host == "::" || host == "[::]" {
        urls.push(format!("http://127.0.0.1:{port}"));
        if let Some(ip) = netinfo::local_ipv4() {
            urls.push(format!("http://{ip}:{port}"));
        }
    } else {
        urls.push(format!("http://{host}:{port}"));
    }
    urls
}

/// 阻塞式 GET 一个 URL 的响应体(CLI 模式用,失败返回 Err)。
fn http_get_text(url: &str) -> Result<String, String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .text()
        .map_err(|e| e.to_string())
}

/// Windows 下把控制台附到当前进程,让 `serve` 模式能打印日志。
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        // 失败说明已经有控制台,忽略。
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_console() {}
