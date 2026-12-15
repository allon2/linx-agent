//! 托盘更新动作:重启更新版本(检查 + 换文件 + 重启)。
//!
//! 菜单点击后开后台线程执行(下载可能耗时几秒,不能阻塞主线程/菜单)。
//! 检查更新本身(含结果提示)在 tray.rs 里;「检查更新」菜单项也走那边,
//! 因为它还要按结果改「重启(更新版本)」菜单项的文案。

use tauri::AppHandle;

/// 托盘「重启更新版本」:后台线程检查 + 应用更新(成功则进程退出重启)。
pub fn download_and_restart(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let Some((source, url, local_dir, proxy, token, _interval)) = read_update_settings(&app) else {
            message_box("更新", "网关未就绪,请稍后再试。");
            return;
        };
        let dirs = crate::updater::scan_dirs(local_dir.as_deref());
        match crate::updater::check_for_update(
            source,
            url.as_deref(),
            &dirs,
            proxy.as_deref(),
            token.as_deref(),
        ) {
            Ok(Some(c)) => {
                if let Err(e) = crate::updater::apply_update_and_restart(&c, Some(&app)) {
                    message_box("更新失败", &e);
                }
                // 成功时 apply_update_and_restart 内部已退出进程。
            }
            Ok(None) => message_box("更新", "已是最新版本,无需更新。"),
            Err(e) => message_box("更新失败", &e),
        }
    });
}

/// 读更新设置(更新源模式 / 下载 URL / 额外扫描目录 / 出站代理 / 更新源令牌 / 自动检查周期秒数);状态未就绪返回 None。
///
/// 模式解析与 GUI 命令(resolve_update_source)一致:配置空/未识别 = auto。
/// URL 不再在读取侧补默认——空 URL 的「用内置 GitHub 地址」回退在
/// `updater::resolve_source`(check_for_update 内)按模式统一处理,托盘与
/// GUI 命令共用同一兜底,不会再出现两处语义漂移。
///
/// 代理与令牌的 `${ENV}` 插值与空值清理与 GUI 命令(update_proxy/update_token)一致。
pub fn read_update_settings(
    app: &AppHandle,
) -> Option<(crate::updater::UpdateSource, Option<String>, Option<String>, Option<String>, Option<String>, u64)> {
    use tauri::Manager;
    let state: tauri::State<crate::AppState> = app.state();
    let cfg = state.gateway.config.lock().ok()?;
    let source = crate::updater::UpdateSource::parse(
        cfg.update.source.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    );
    let proxy = cfg
        .update
        .proxy
        .clone()
        .map(|p| crate::config::expand_env_str(p.trim()).trim().to_string())
        .filter(|p| !p.is_empty());
    let token = cfg
        .update
        .token
        .clone()
        .map(|t| crate::config::expand_env_str(t.trim()).trim().to_string())
        .filter(|t| !t.is_empty());
    Some((
        source,
        cfg.update.url.clone(),
        cfg.update.local_dir.clone(),
        proxy,
        token,
        cfg.update.check_interval_secs(),
    ))
}

/// Windows 消息框(托盘场景提示用;非 Windows 打日志)。
#[cfg(windows)]
pub fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONINFORMATION, MB_OK,
    };
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text_w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// 非 Windows:打日志(托盘场景没有控制台,尽力而为)。
#[cfg(not(windows))]
pub fn message_box(title: &str, text: &str) {
    eprintln!("[{title}] {text}");
}
