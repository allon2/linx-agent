//! 系统托盘:窗口关闭后隐藏到托盘,网关继续在后台运行。
//!
//! - 托盘图标左键点击 → 显示/激活主窗口。
//! - 鼠标悬浮托盘图标 → 弹「今日用量」悬浮卡片(无边框小窗口,见下方
//!   「托盘悬浮用量卡片」注释块)。
//! - 右键菜单:「显示窗口」/「退出」。
//! - 主窗口点关闭按钮 → 在 `on_window_event` 里拦截 `CloseRequested`,
//!   调 `api.prevent_close()` 后隐藏窗口(不退出进程)。

use std::sync::OnceLock;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

/// 托盘菜单项 id。
pub const MENU_SHOW: &str = "tray-show";
pub const MENU_QUIT: &str = "tray-quit";
/// 托盘菜单项:版本号(只读展示)/ 检查更新 / 重启(更新版本)。
pub const MENU_VERSION: &str = "tray-version";
pub const MENU_CHECK_UPDATE: &str = "tray-check-update";
pub const MENU_UPDATE_RESTART: &str = "tray-update-restart";
/// 托盘图标 id(用于退出前隐藏图标)。
const TRAY_ID: &str = "main-tray";
/// 托盘悬浮用量卡片窗口 label。
const TRAY_USAGE_LABEL: &str = "tray-usage";
/// 卡片逻辑尺寸(物理像素按缩放换算;内容紧凑,宽度对齐 Magpie 风格)。
const TRAY_USAGE_W: f64 = 260.0;
const TRAY_USAGE_H: f64 = 96.0;
/// 卡片与托盘图标之间的间距(逻辑 px)。
const TRAY_USAGE_GAP: f64 = 6.0;

/// 「重启(更新版本)」菜单项的全局引用:发现新版本时改文案用。
///
/// 菜单项在 build 时创建,后台检查更新后要改它的文字——按 id 每次重建
/// 太重,存一份 Arc 引用(set_text 是主线程投递 + 等待,线程安全)。
static UPDATE_ITEM: OnceLock<tauri::menu::MenuItem<tauri::Wry>> = OnceLock::new();

/// 按「是否有新版本」刷新托盘菜单文案:
/// 有新版本 →「重启更新版本」;没有 →「重启」。
///
/// 在后台线程调用(update_checker 里检查完就调),set_text 内部自己回主线程。
fn set_update_item_text(has_update: bool) {
    if let Some(item) = UPDATE_ITEM.get() {
        let text = if has_update { "重启更新版本" } else { "重启" };
        let _ = item.set_text(text);
    }
}

/// 托盘菜单改为「正在下载更新…」(探测到新版本、包还没下完的过渡态)。
/// 下载完成后由 start_background_download / 30 秒本地扫描转亮「重启更新版本」。
fn set_menu_downloading() {
    if let Some(item) = UPDATE_ITEM.get() {
        let _ = item.set_text("正在下载更新…");
    }
}

/// 托盘后台更新检查(2026-12-15 重构):**先轻量探测版本(秒回),有新版立即
/// 弹提示,更新包转后台下载**——下载完成菜单才亮「重启更新版本」。
/// 不再像旧流程那样把几十 MB 包下载完才弹框(慢链路下"检查更新"要等几分钟,
/// 超时还报"检查失败")。
///
/// 流程:probe_for_update(几 KB 元数据,秒回)
/// → 无新版:菜单保持「重启」,弹「已是最新」
/// → 本地已有包:直接亮「重启更新版本」,弹「已就绪」
/// → 线上有新版:弹「发现新版本,正在后台下载…」,菜单改「正在下载更新…」,
///   后台 download_update(停滞看门狗 30s,慢链路也能下完),完成后亮
///   「重启更新版本」。
fn check_update_in_background(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let Some((source, url, local_dir, proxy, token, _interval)) =
            crate::tray_update::read_update_settings(&app)
        else {
            crate::tray_update::message_box("检查更新", "网关未就绪,请稍后再试。");
            return;
        };
        // 下载已在进行:不重复发起,提示当前状态即可。
        if crate::updater::is_downloading() {
            crate::tray_update::message_box(
                "检查更新",
                "新版本正在后台下载,完成后菜单会变为「重启更新版本」。",
            );
            return;
        }
        let dirs = crate::updater::scan_dirs(local_dir.as_deref());
        let hit = match crate::updater::probe_for_update(
            source,
            url.as_deref(),
            &dirs,
            proxy.as_deref(),
            token.as_deref(),
        ) {
            Ok(hit) => hit,
            // 探测不支持(普通直链):退回旧的一步到位语义(查版本+下载),
            // 下载走停滞看门狗,慢链路不再误报。
            Err(e) if e.contains(crate::updater::PROBE_UNSUPPORTED_SENTINEL) => {
                match crate::updater::check_for_update(
                    source,
                    url.as_deref(),
                    &dirs,
                    proxy.as_deref(),
                    token.as_deref(),
                ) {
                    Ok(Some(c)) => {
                        set_update_item_text(true);
                        crate::tray_update::message_box(
                            "检查更新",
                            &format!(
                                "发现新版本 {}\n来源: {}\n\n点托盘菜单「重启更新版本」安装。",
                                crate::version_of_ts(c.build_ts),
                                c.source
                            ),
                        );
                    }
                    Ok(None) => {
                        crate::tray_update::message_box("检查更新", "已是最新版本。");
                    }
                    Err(e2) => {
                        crate::tray_update::message_box("检查更新", &format!("检查更新失败:\n{e2}"))
                    }
                }
                return;
            }
            Err(e) => {
                set_update_item_text(false);
                crate::tray_update::message_box("检查更新", &format!("检查更新失败:\n{e}"));
                return;
            }
        };
        let Some(hit) = hit else {
            set_update_item_text(false);
            crate::tray_update::message_box("检查更新", "已是最新版本。");
            return;
        };
        if hit.asset_url.is_empty() {
            // 本地已有下载好的包:无需下载,直接点亮安装入口。
            set_update_item_text(true);
            crate::tray_update::message_box(
                "检查更新",
                &format!(
                    "新版本 {} 已就绪(本机已有更新包)。\n\n点托盘菜单「重启更新版本」安装。",
                    crate::version_of_ts(hit.build_ts)
                ),
            );
            return;
        }
        // 线上有新版:立即弹提示,下载转后台。
        let ver = crate::version_of_ts(hit.build_ts);
        let src = hit.source.clone();
        let asset_url = hit.asset_url;
        set_update_item_text(false);
        crate::tray_update::message_box(
            "检查更新",
            &format!(
                "发现新版本 {ver}\n来源: {src}\n\n正在后台下载,完成后菜单会变为「重启更新版本」。",
            ),
        );
        start_background_download(app, asset_url, proxy, token, ver);
    });
}

/// 后台下载更新包(托盘路径):DOWNLOADING 原子标记防重入;完成/失败都复位,
/// 失败弹窗提示(检查流程已经弹过"正在下载",这里只报坏消息)。
/// 成功后菜单亮「重启更新版本」,30 秒本地扫描监视器也会看到新包。
/// 同时写 GUI 下载状态槽(`UPDATE_DL_STATE`,2026-12-16):用户此刻打开
/// 「更新」页时前端轮询 `update_download_status` 能看到进度/终态——不写的话
/// 托盘发起的下载在 GUI 里是隐形的,下载完轮询也等不到 done。
/// (`app` 暂未用——下载在独立线程,弹窗走 tray_update::message_box 不需要
/// AppHandle;保留参数以免后续要按窗口状态提示时改签名。)
fn start_background_download(
    _app: AppHandle,
    asset_url: String,
    proxy: Option<String>,
    token: Option<String>,
    ver: String,
) {
    if !crate::updater::try_begin_download() {
        return; // 已在下载
    }
    crate::set_dl_state(crate::UpdateDlState::downloading(&ver));
    std::thread::spawn(move || {
        let res = crate::updater::download_update(
            &asset_url,
            proxy.as_deref(),
            token.as_deref(),
        );
        crate::updater::end_download();
        match res {
            Ok(c) => {
                crate::set_dl_state(crate::UpdateDlState::done(crate::version_of_ts(c.build_ts)));
                set_update_item_text(true);
            }
            Err(e) => {
                crate::set_dl_state(crate::UpdateDlState::failed(format!("{ver} 下载失败: {e}")));
                set_update_item_text(false);
                crate::tray_update::message_box(
                    "下载更新失败",
                    &format!("新版本 {ver} 下载失败:\n{e}\n\n可稍后重试「检查更新」。"),
                );
            }
        }
    });
}

/// 启动时静默检查一次更新,之后按配置的检查周期(默认 24 小时)定时复查。
/// 不弹窗:发现新版本只改菜单文案。**同样只探测不下载**(2026-12-15 重构):
/// 探测秒回、流量几 KB;发现新版本后台预下载,下载完成菜单亮「重启更新版本」,
/// 用户点菜单时包已就绪、重启即装。
/// 放后台线程,不阻塞启动;检查周期为 0(关闭自动检查)时只查启动这一次。
fn silent_update_check(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            // 每轮现读配置:用户改了检查周期无需重启即生效。
            let Some((source, url, local_dir, proxy, token, interval)) =
                crate::tray_update::read_update_settings(&app)
            else {
                return;
            };
            let dirs = crate::updater::scan_dirs(local_dir.as_deref());
            match crate::updater::probe_for_update(
                source,
                url.as_deref(),
                &dirs,
                proxy.as_deref(),
                token.as_deref(),
            ) {
                // 本地已有包:直接亮菜单。
                Ok(Some(hit)) if hit.asset_url.is_empty() => set_update_item_text(true),
                // 线上有新版:亮「正在下载更新…」并后台预下载;下载成功期间
                // 30 秒本地扫描监视器会把菜单转亮「重启更新版本」。
                Ok(Some(hit)) => {
                    set_update_item_text(false);
                    set_menu_downloading();
                    let ver = crate::version_of_ts(hit.build_ts);
                    start_background_download(app.clone(), hit.asset_url, proxy, token, ver);
                }
                Ok(None) => {}
                Err(_) => {} // 静默检查:网络失败不打扰用户,下个周期再试
            }
            // 0 = 关闭自动检查:睡到天荒地老(等价只查启动这一次)。
            if interval == 0 {
                std::thread::park();
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    });
}

/// 托盘更新文案定时刷新:每 30 秒扫一次本地目录(只本地扫描,不走网络/不下载),
/// 编译出新的更新包后菜单项自动变「重启更新版本」——不用先点「检查更新」。
///
/// 为什么需要:静默检查只在启动时跑一次,而「npm run build 出新包」常发生在
/// 应用已常驻之后(编译完成 → 点托盘想重启更新,菜单却还是「重启」)。
/// 本地扫描只是 read_dir + 读编译标记,开销可忽略;发现新版本只改文案,
/// 仍由用户点菜单才安装。
fn spawn_update_watcher(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            // 网关未就绪(配置还没加载)时跳过本轮,下轮再试。
            let Some((_source, _url, local_dir, _proxy, _token, _interval)) =
                crate::tray_update::read_update_settings(&app)
            else {
                continue;
            };
            let dirs = crate::updater::scan_dirs(local_dir.as_deref());
            if crate::updater::find_local_update(&dirs).is_some() {
                set_update_item_text(true);
            }
        }
    });
}

/// 创建托盘图标并挂到应用上(在 setup 里调用)。
/// 本项目只用默认 runtime(Wry),AppHandle 即 AppHandle<Wry>。
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let show_item = tauri::menu::MenuItem::with_id(app, MENU_SHOW, "显示窗口", true, None::<&str>)?;
    // 版本号项:只读展示(禁用状态,点不出事件)。
    let version_item = tauri::menu::MenuItem::with_id(
        app,
        MENU_VERSION,
        format!("版本 v{}", crate::version_string()),
        false,
        None::<&str>,
    )?;
    let check_item = tauri::menu::MenuItem::with_id(
        app,
        MENU_CHECK_UPDATE,
        "检查更新",
        true,
        None::<&str>,
    )?;
    // 初始文案「重启」:启动时后台静默检查一次更新,发现新版本会改成
    // 「重启更新版本」(没有则保持「重启」,点它就是普通重启应用)。
    let update_item = tauri::menu::MenuItem::with_id(app, MENU_UPDATE_RESTART, "重启", true, None::<&str>)?;
    let _ = UPDATE_ITEM.set(update_item.clone());
    let quit_item = tauri::menu::MenuItem::with_id(app, MENU_QUIT, "退出", true, None::<&str>)?;
    let sep = tauri::menu::PredefinedMenuItem::separator(app)?;
    let sep2 = tauri::menu::PredefinedMenuItem::separator(app)?;
    let menu = tauri::menu::Menu::with_items(
        app,
        &[
            &show_item,
            &sep,
            &version_item,
            &check_item,
            &update_item,
            &sep2,
            &quit_item,
        ],
    )?;

    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| tauri::Error::AssetNotFound("默认窗口图标缺失".into()))?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        // tooltip 显示**固定名** linx-agent.exe(不拼版本号):带编译时间戳的
        // 版本串又长又每天变,鼠标扫过只读得眼花;完整版本号在托盘菜单的
        // 只读「版本」项与「更新」页都有(自更新比对读 exe 内嵌 build-ts,
        // 不依赖 tooltip 文案,删版本号不伤更新链路)。
        .tooltip("linx-agent.exe")
        .menu(&menu)
        // 左键不弹菜单:左键直接激活窗口,菜单走右键。
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_SHOW => show_main_window(app),
            MENU_CHECK_UPDATE => {
                // 点「检查更新」:后台检查 + 弹窗告知结果,同时刷新菜单文案。
                check_update_in_background(app);
            }
            MENU_UPDATE_RESTART => {
                // 菜单文案为「重启更新版本」时(说明已发现新版本)执行更新重启;
                // 为「正在下载更新…」时不动作(包还没下完,download_and_restart
                // 里没有可用候选,弹错框反而困惑);为「重启」时只重启应用。
                if is_menu_downloading() {
                    crate::tray_update::message_box(
                        "更新",
                        "新版本正在后台下载,完成后菜单会变为「重启更新版本」。",
                    );
                } else if is_update_available(app) {
                    crate::tray_update::download_and_restart(app);
                } else {
                    restart_app(app);
                }
            }
            MENU_QUIT => {
                // 退出前先把托盘图标藏起来,避免残留"幽灵图标"。
                hide_tray(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                // 点图标:先收掉悬浮卡片再开主窗口,避免卡片盖在窗口上面。
                hide_usage_popup(tray.app_handle());
                show_main_window(tray.app_handle());
            }
            // 悬浮:弹出用量卡片(渲染完成后再定位显示,见 tray-usage-ready)。
            TrayIconEvent::Enter { .. } => {
                show_usage_popup(tray.app_handle());
            }
            // 移动中:卡片已可见就直接跳过(悬浮期间图标 rect 不变,无需重发);
            // 未可见(首次进入、页面还在渲染)时补发显示请求兜底。
            TrayIconEvent::Move { .. } => {
                show_usage_popup(tray.app_handle());
            }
            // 离开:隐藏卡片(tray-icon 在 Windows 上用 15ms 定时器探测离开,
            // 图标被隐藏/锁屏等场景也会可靠触发)。
            TrayIconEvent::Leave { .. } => {
                hide_usage_popup(tray.app_handle());
            }
            _ => {}
        })
        .build(app)?;

    // 启动后静默检查一次更新:有新版本把菜单项改成「重启更新版本」。
    silent_update_check(app);
    // 之后每 30 秒扫一次本地目录:编译出新的更新包后菜单自动变「重启更新版本」。
    spawn_update_watcher(app);

    Ok(())
}

/// 当前是否发现了未安装的新版本(菜单项文案是「重启更新版本」)。
fn is_update_available(_app: &AppHandle) -> bool {
    UPDATE_ITEM
        .get()
        .and_then(|item| item.text().ok())
        .map(|t| t.contains("更新版本"))
        .unwrap_or(false)
}

/// 菜单是否处于「正在下载更新…」过渡态(探测到新版本、包还没下完)。
fn is_menu_downloading() -> bool {
    UPDATE_ITEM
        .get()
        .and_then(|item| item.text().ok())
        .map(|t| t.contains("正在下载"))
        .unwrap_or(false)
}

/// 托盘菜单「重启」:正常重启应用(无更新时的行为)。
///
/// spawn 自身 `--restart-wait-ms 2500`(新进程等本进程退出释放端口/互斥体,
/// 托盘隐藏是主线程投递,退出要等它跑完;接班进程醒来后顺带清理过时版本残留)
/// → 本进程隐藏托盘图标 → exit(0)。与「更新」页「重启应用」按钮一致。
fn restart_app(app: &AppHandle) {
    // spawn 自身要在拿到 exe 路径后进行;失败则只退出(用户可手动再启)。
    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = crate::netinfo::silent_command(&exe.to_string_lossy());
        cmd.arg("--restart-wait-ms").arg("2500");
        let _ = cmd.spawn();
    }
    hide_tray(app);
    app.exit(0);
}

/// 隐藏托盘图标(退出/重启前调用,避免残留"幽灵图标")。
pub fn hide_tray(app: &AppHandle) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_visible(false);
    }
}

// ---- 托盘悬浮用量卡片 ----
//
// 鼠标悬浮托盘图标 → 弹一张「今日用量」小卡片(Magpie 风格):
//   Linx Agent
//   今天: 62M token (输入 61M · 输出 1.0M)
//   ≈$7.71 · 767 个请求
//
// 实现要点:
// - 独立无边框 WebviewWindow(原生 tooltip 塞不下富内容);鼠标穿透
//   (set_ignore_cursor_events),不抢焦点(focusable(false)),永远置顶。
// - Enter/Move 里只发「显示请求」事件,数据由页面自己 invoke
//   `get_tray_usage`(前端给本地零点,时区零误差),渲染完回发
//   `tray-usage-ready` 才定位显示——避免空白卡片闪一下。
// - 页面加载完后窗口常驻内存只 show/hide,Enter 第二次起零创建开销。

/// 请求显示悬浮卡片(页面加载完后调用有效;页面没就绪时页面启动逻辑会兜底)。
fn show_usage_popup(app: &AppHandle) {
    // 标记「想要显示」:Leave 时清除。页面加载完成的重发/回执都要过这道门——
    // 否则 Enter(创建窗口,页面还没加载)→ 立刻 Leave → 页面加载完重发,
    // 鼠标早离开卡片却弹出来挂住。
    crate::TRAY_USAGE_WANTED.store(true, std::sync::atomic::Ordering::Release);
    // 已在显示中:Move 高频触发,直接跳过(位置已对;悬浮期间图标 rect 不变,
    // 任务栏自动隐藏的展开发生在鼠标进入图标之前)。
    if let Some(win) = app.get_webview_window(TRAY_USAGE_LABEL) {
        if win.is_visible().unwrap_or(false) {
            return;
        }
    }
    // 首次悬浮:窗口还没建,先建(不可见、不抢焦点、鼠标穿透、置顶)。
    if app.get_webview_window(TRAY_USAGE_LABEL).is_none() {
        let builder = tauri::webview::WebviewWindowBuilder::new(
            app,
            TRAY_USAGE_LABEL,
            tauri::WebviewUrl::App("tray-usage.html".into()),
        )
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .focusable(false)
        .focused(false)
        .visible(false)
        .transparent(true)
        .shadow(false)
        .inner_size(TRAY_USAGE_W, TRAY_USAGE_H)
        // 页面加载完成:重发当前代次。Enter 可能发生在页面加载前
        // (emit 落空,页面还没注册 listen),此后鼠标静止就再无 Move 事件,
        // 不重发的话卡片永远弹不出来。
        .on_page_load(|win, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                let gen = crate::TRAY_USAGE_GEN.load(std::sync::atomic::Ordering::Acquire);
                if gen > 0 {
                    let _ = win
                        .app_handle()
                        .emit_to(TRAY_USAGE_LABEL, "tray-usage-show", gen);
                }
            }
        });
        if let Err(e) = builder.build() {
            eprintln!("[tray] 创建悬浮用量卡片失败: {e}");
            return;
        }
        // 鼠标穿透:卡片不挡鼠标,悬浮链路不会因指针落在卡片上而中断
        // (否则卡片恰好盖住托盘图标时 Move/Leave 时序会乱)。
        if let Some(win) = app.get_webview_window(TRAY_USAGE_LABEL) {
            let _ = win.set_ignore_cursor_events(true);
        }
    }
    // 页面就绪后收到 show 事件会自己渲染数据并回发 ready;这里只投递「要显示」。
    // 带上代次:每次 show 自增,页面回执 tray_usage_ready(gen) 与当前代次比对,
    // 慢渲染的旧代次不覆盖新定位。
    let gen = crate::TRAY_USAGE_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    let _ = app.emit_to(TRAY_USAGE_LABEL, "tray-usage-show", gen);
}

/// 隐藏悬浮卡片(不销毁窗口,Enter 再来直接复用)。
fn hide_usage_popup(app: &AppHandle) {
    // 清「想要显示」:此时若有在途的渲染回执,position_and_show 会拒绝显示。
    crate::TRAY_USAGE_WANTED.store(false, std::sync::atomic::Ordering::Release);
    if let Some(win) = app.get_webview_window(TRAY_USAGE_LABEL) {
        let _ = win.hide();
    }
}

/// 悬浮卡片页面回发「渲染完成」:计算位置并显示。
///
/// 位置规则:卡片出现在托盘图标 rect 垂直居中一侧(任务栏在下方→卡片在上,
/// 在上方→卡片在下;任务栏在左右→卡片在图标右侧),再夹到所在显示器的工作
/// 区内。托盘 rect 与事件坐标都是物理像素,与 set_position(Physical) 同单位。
pub fn position_and_show_usage_popup(app: &AppHandle) {
    // Leave 已发生(Enter→Leave 竞态):不再显示。
    if !crate::TRAY_USAGE_WANTED.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let Some(win) = app.get_webview_window(TRAY_USAGE_LABEL) else {
        return;
    };
    // 图标 rect:tauri 的 Rect.position/size 是逻辑/物理双型枚举,先统一
    // 解成物理像素(tray 的 rect 本来就是物理值,to_physical 不丢精度)。
    let Some(rect) = app
        .tray_by_id(TRAY_ID)
        .and_then(|t| t.rect().ok())
        .flatten()
    else {
        return;
    };
    // 先按 1.0 拿原始物理值;scale 后面从显示器再取(tray rect 不带 scale)。
    let rect_pos = rect.position.to_physical::<f64>(1.0);
    let rect_size = rect.size.to_physical::<f64>(1.0);
    let icon_cx = rect_pos.x + rect_size.width / 2.0;
    let icon_cy = rect_pos.y + rect_size.height / 2.0;
    // 所在显示器的工作区(排除任务栏),多显示器/DPI 都按物理像素处理。
    let monitor = app
        .monitor_from_point(icon_cx, icon_cy)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    let wa = monitor.as_ref().map(|m| m.work_area());
    // 窗口物理尺寸:按显示器缩放把逻辑尺寸换算成物理(拿不到 scale 用 1.0)。
    let scale = monitor.as_ref().map(|m| m.scale_factor()).unwrap_or(1.0);
    let w = TRAY_USAGE_W * scale;
    let h = TRAY_USAGE_H * scale;

    // 工作区各边(f64,物理像素)。
    let (wa_l, wa_t, wa_r, wa_b) = match wa {
        Some(w) => (
            w.position.x as f64,
            w.position.y as f64,
            w.position.x as f64 + w.size.width as f64,
            w.position.y as f64 + w.size.height as f64,
        ),
        None => (0.0, 0.0, 0.0, 0.0),
    };

    // 卡片放哪一侧:任务栏在屏幕底部→放图标上方;顶部→下方;左/右→图标右侧。
    let (mut x, mut y) = if wa.is_some() {
        let above_taskbar = icon_cy > (wa_t + wa_b) / 2.0;
        let taskbar_at_bottom = (rect_pos.y + rect_size.height) >= wa_b - 2.0;
        let taskbar_at_top = rect_pos.y <= wa_t + 2.0;
        if taskbar_at_bottom && above_taskbar {
            // 底部任务栏:卡片底部对齐图标顶部上方 GAP 处。
            (icon_cx - w / 2.0, rect_pos.y - TRAY_USAGE_GAP * scale - h)
        } else if taskbar_at_top {
            (
                icon_cx - w / 2.0,
                rect_pos.y + rect_size.height + TRAY_USAGE_GAP * scale,
            )
        } else {
            // 左右任务栏:放图标右侧,垂直居中。
            (
                rect_pos.x + rect_size.width + TRAY_USAGE_GAP * scale,
                icon_cy - h / 2.0,
            )
        }
    } else {
        (icon_cx - w / 2.0, rect_pos.y - TRAY_USAGE_GAP * scale - h)
    };

    // 夹到工作区内(留 4px 边距)。
    if wa.is_some() {
        let margin = 4.0;
        let left = wa_l + margin;
        let right = wa_r - margin - w;
        let top = wa_t + margin;
        let bottom = wa_b - margin - h;
        if right > left {
            x = x.clamp(left, right);
        }
        if bottom > top {
            y = y.clamp(top, bottom);
        }
    }

    let _ = win.set_position(tauri::PhysicalPosition::new(x.round() as i32, y.round() as i32));
    let _ = win.show();
}

/// 显示并激活主窗口(从托盘恢复时用)。
///
/// 窗口还在(只是隐藏)→ 直接显示;窗口已被销毁(隐藏到托盘时释放内存,
/// 见 main.rs 的 CloseRequested 处理)→ 重建:先按不可见创建,**等页面加载
/// 完成(on_page_load Finished)再显示**,避免重建后短暂白屏。
pub fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
        return;
    }
    // 窗口不存在:重建(不可见),页面渲染好再显示。
    let builder = tauri::webview::WebviewWindowBuilder::new(
        app,
        "main",
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("Linx Agent")
    .inner_size(1000.0, 750.0)
    .maximized(true)
    .visible(false)
    // 页面加载完成(渲染好)才显示——托盘重新打开不闪白屏。
    .on_page_load(|win, payload| {
        if payload.event() == tauri::webview::PageLoadEvent::Finished {
            let _ = win.show();
            let _ = win.set_focus();
        }
    });
    if let Err(e) = builder.build() {
        eprintln!("[tray] 重建主窗口失败: {e}");
    }
}

#[cfg(test)]
mod tests {
    /// 菜单项 id 不与内置 id 冲突,且与 main.rs 的引用一致。
    #[test]
    fn menu_ids_are_distinct() {
        assert_ne!(super::MENU_SHOW, super::MENU_QUIT);
        assert_ne!(super::MENU_SHOW, super::MENU_VERSION);
        assert_ne!(super::MENU_VERSION, super::MENU_CHECK_UPDATE);
        assert_ne!(super::MENU_CHECK_UPDATE, super::MENU_UPDATE_RESTART);
        for id in [
            super::MENU_SHOW,
            super::MENU_QUIT,
            super::MENU_VERSION,
            super::MENU_CHECK_UPDATE,
            super::MENU_UPDATE_RESTART,
        ] {
            assert!(!id.is_empty());
        }
    }

    /// 托盘图标 id 常量稳定(退出时按它查找图标)。
    #[test]
    fn tray_id_is_stable() {
        assert_eq!(super::TRAY_ID, "main-tray");
    }

    /// 悬浮卡片窗口 label 与 capabilities/default.json 里的授权列表一致
    /// (窗口不在授权列表里,页面 invoke/event 会静默失败)。
    #[test]
    fn tray_usage_label_matches_capability() {
        assert_eq!(super::TRAY_USAGE_LABEL, "tray-usage");
        let caps = include_str!("../capabilities/default.json");
        assert!(
            caps.contains(&format!("\"{}\"", super::TRAY_USAGE_LABEL)),
            "capabilities/default.json 应包含 \"tray-usage\" 窗口"
        );
    }

    /// 卡片尺寸为正、间距非负(位置计算的输入假设)。
    #[test]
    fn tray_usage_geometry_positive() {
        assert!(super::TRAY_USAGE_W > 0.0 && super::TRAY_USAGE_H > 0.0);
        assert!(super::TRAY_USAGE_GAP >= 0.0);
    }
}
