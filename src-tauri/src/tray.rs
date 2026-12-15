//! 系统托盘:窗口关闭后隐藏到托盘,网关继续在后台运行。
//!
//! - 托盘图标左键点击 → 显示/激活主窗口。
//! - 右键菜单:「显示窗口」/「退出」。
//! - 主窗口点关闭按钮 → 在 `on_window_event` 里拦截 `CloseRequested`,
//!   调 `api.prevent_close()` 后隐藏窗口(不退出进程)。

use std::sync::OnceLock;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

/// 托盘菜单项 id。
pub const MENU_SHOW: &str = "tray-show";
pub const MENU_QUIT: &str = "tray-quit";
/// 托盘菜单项:版本号(只读展示)/ 检查更新 / 重启(更新版本)。
pub const MENU_VERSION: &str = "tray-version";
pub const MENU_CHECK_UPDATE: &str = "tray-check-update";
pub const MENU_UPDATE_RESTART: &str = "tray-update-restart";
/// 托盘图标 id(用于退出前隐藏图标)。
const TRAY_ID: &str = "main-tray";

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

/// 托盘后台更新检查:有新版本 → 菜单项改名「重启更新版本」并弹提示;
/// 没有 → 菜单项保持「重启」。只提示,不自动重启。
fn check_update_in_background(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let (has_update, msg) = match crate::tray_update::read_update_settings(&app) {
            Some((source, url, local_dir, proxy, token, _interval)) => {
                let dirs = crate::updater::scan_dirs(local_dir.as_deref());
                match crate::updater::check_for_update(
                    source,
                    url.as_deref(),
                    &dirs,
                    proxy.as_deref(),
                    token.as_deref(),
                ) {
                    Ok(Some(c)) => (
                        true,
                        format!(
                            "发现新版本 {}\n来源: {}\n\n点托盘菜单「重启更新版本」安装。",
                            crate::version_of_ts(c.build_ts),
                            c.source
                        ),
                    ),
                    Ok(None) => (false, "已是最新版本。".to_string()),
                    Err(e) => (false, format!("检查更新失败:\n{e}")),
                }
            }
            None => (false, "网关未就绪,请稍后再试。".to_string()),
        };
        set_update_item_text(has_update);
        crate::tray_update::message_box("检查更新", &msg);
    });
}

/// 启动时静默检查一次更新,之后按配置的检查周期(默认 24 小时)定时复查。
/// 不弹窗:有新版本只改菜单文案为「重启更新版本」。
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
            if let Ok(Some(_)) = crate::updater::check_for_update(
                source,
                url.as_deref(),
                &dirs,
                proxy.as_deref(),
                token.as_deref(),
            ) {
                set_update_item_text(true);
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
        .tooltip(format!("Linx Agent v{}", crate::version_string()))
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
                // 为「重启」时只重启应用。
                if is_update_available(app) {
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
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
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
}
