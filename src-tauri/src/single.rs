//! 单实例:同一台机器上只允许一个 GUI 实例。
//!
//! - 用一个命名互斥体(mutex)做「是否已有实例」的判据(Windows)。
//! - 已有实例时,新实例通过 `signal_existing()` 触发老实例的命名事件,
//!   **老实例自己**用 Tauri 的 `show()` 显示窗口(不用原生 ShowWindow,
//!   否则 Tauri 内部的可见性状态会与实际不一致,导致窗口再也 hide 不掉),
//!   然后新进程直接退出——避免两个进程抢同一个端口、两个托盘图标。
//! - 非 Windows 平台退化为「PID 文件」软判断(只能判断,不能跨进程唤起窗口)。

#[cfg(not(windows))]
use std::path::PathBuf;

/// 命名互斥体名(Windows named mutex)。
///
/// 不加 `Global\` 前缀:那是跨会话的全局命名空间,普通用户创建会因缺少
/// `SeCreateGlobalPrivilege` 权限失败。桌面应用同会话运行,默认命名空间足够。
/// 改名(Linx Agent)后换新名:与旧版 `AgentGatewayGuiSingleton` 互不干扰,
/// 新旧版本可以并存(各自单实例)。
#[cfg(windows)]
const MUTEX_NAME: &str = "LinxAgentGuiSingleton";

/// 唤起事件名(Windows named event)。
#[cfg(windows)]
const ACTIVATE_EVENT_NAME: &str = "LinxAgentGuiActivate";

/// 配置热重载通知事件名(Windows named event):
/// GUI 保存配置后 SetEvent,serve 模式收到后立即重载配置文件。
#[cfg(windows)]
const CONFIG_RELOAD_EVENT_NAME: &str = "LinxAgentConfigReload";

/// 单实例守卫:持有时代表"我是唯一实例"。
pub struct SingleInstance {
    #[cfg(windows)]
    _handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    _pid_file: PathBuf,
}

impl SingleInstance {
    /// 尝试成为唯一实例。
    ///
    /// 返回 `Ok(guard)` 表示成功(本进程是唯一实例,guard 存活期间持有);
    /// 返回 `Err(())` 表示已经有实例在跑(调用方应唤起它并退出)。
    #[cfg(windows)]
    pub fn acquire() -> Result<Self, ()> {
        Self::acquire_named(MUTEX_NAME)
    }

    /// 用指定名字获取互斥体(测试用独立名字,避免与真实运行中的实例冲突)。
    #[cfg(windows)]
    pub fn acquire_named(name: &str) -> Result<Self, ()> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        unsafe {
            // CreateMutexW:名字已存在时返回已有对象的句柄,并置 ERROR_ALREADY_EXISTS。
            let h = CreateMutexW(std::ptr::null(), 1, wide(name).as_ptr());
            if h.is_null() {
                // 创建失败(权限/策略):不阻塞启动,当作唯一实例处理。
                return Ok(Self { _handle: std::ptr::null_mut() });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                return Err(());
            }
            Ok(Self { _handle: h })
        }
    }

    /// 通知已在运行的实例「把窗口显示出来」。
    ///
    /// 由**已有实例**自己执行 Tauri 的 `show()`;这里只负责发信号。
    #[cfg(windows)]
    pub fn signal_existing() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_ALL_ACCESS};
        unsafe {
            let h = OpenEventW(EVENT_ALL_ACCESS, 0, wide(ACTIVATE_EVENT_NAME).as_ptr());
            if h.is_null() {
                trace(&format!(
                    "signal_existing: OpenEvent 失败 err={}",
                    windows_sys::Win32::Foundation::GetLastError()
                ));
                return;
            }
            let ok = SetEvent(h);
            trace(&format!("signal_existing: SetEvent={ok}"));
            let _ = CloseHandle(h);
        }
    }

    /// 创建「被唤起」的命名事件(由唯一实例创建,供其它实例发信号)。
    #[cfg(windows)]
    pub fn create_activation_event() -> Option<ActivationEvent> {
        use windows_sys::Win32::System::Threading::CreateEventW;
        unsafe {
            // 手动重置事件(bManualReset=1):信号不会因为没有等待者而丢失,
            // 多次唤起会合并成一次唤醒,唤醒后由 ResetEvent 清掉。
            let h = CreateEventW(
                std::ptr::null(),
                1,
                0,
                wide(ACTIVATE_EVENT_NAME).as_ptr(),
            );
            if h.is_null() {
                trace("create_activation_event: CreateEvent 失败");
                return None;
            }
            trace("create_activation_event: 事件已创建");
            Some(ActivationEvent { handle: h })
        }
    }

    #[cfg(not(windows))]
    pub fn acquire() -> Result<Self, ()> {
        // 非 Windows:用 PID 文件做软判断。
        let pid_file = pid_file_path();
        if let Ok(text) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                if pid != 0 && process_alive(pid) {
                    return Err(());
                }
            }
        }
        if let Some(dir) = pid_file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&pid_file, std::process::id().to_string());
        Ok(Self { _pid_file: pid_file })
    }

    #[cfg(not(windows))]
    pub fn signal_existing() {
        // 非 Windows 暂不支持跨进程唤起窗口。
    }

    #[cfg(not(windows))]
    pub fn create_activation_event() -> Option<ActivationEvent> {
        None
    }
}

/// GUI 保存配置后通知 serve 模式重载(尽力而为,失败静默——serve 有 mtime 轮询兜底)。
#[cfg(windows)]
pub fn notify_config_reload() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
    unsafe {
        // EVENT_MODIFY_STATE 就够(SetEvent 不需要全部权限;serve 端创建的事件
        // 与本进程同会话,普通用户可打开)。
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide(CONFIG_RELOAD_EVENT_NAME).as_ptr());
        if h.is_null() {
            return; // serve 没在跑(事件不存在),不用通知。
        }
        SetEvent(h);
        let _ = CloseHandle(h);
    }
}

/// 非 Windows:没有命名事件,静默(轮询兜底)。
#[cfg(not(windows))]
pub fn notify_config_reload() {}

/// serve 模式创建「配置重载」等待句柄:收到 GUI 的 SetEvent 后 wait 返回 true。
/// 事件不存在(创建失败)时返回 None,调用方只靠轮询。
#[cfg(windows)]
pub fn create_config_reload_event() -> Option<ActivationEvent> {
    use windows_sys::Win32::System::Threading::CreateEventW;
    unsafe {
        // 手动重置(bManualReset=1):保存多次也只触发一次重载,信号不丢。
        let h = CreateEventW(std::ptr::null(), 1, 0, wide(CONFIG_RELOAD_EVENT_NAME).as_ptr());
        if h.is_null() {
            trace("create_config_reload_event: CreateEvent 失败");
            return None;
        }
        Some(ActivationEvent { handle: h })
    }
}

/// 非 Windows:无命名事件。
#[cfg(not(windows))]
pub fn create_config_reload_event() -> Option<ActivationEvent> {
    None
}

/// 阻塞等待「配置重载」事件(serve 模式后台线程用;每次返回表示收到一次通知)。
/// 非 Windows(无命名事件)或事件创建失败时,永久阻塞——轮询通道兜底。
pub fn wait_config_reload_forever() {
    #[cfg(windows)]
    {
        match create_config_reload_event() {
            Some(ev) => {
                ev.wait();
            }
            None => loop {
                std::thread::park();
            },
        }
    }
    #[cfg(not(windows))]
    {
        loop {
            std::thread::park();
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            if !self._handle.is_null() {
                unsafe {
                    let _ = CloseHandle(self._handle);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = std::fs::remove_file(&self._pid_file);
        }
    }
}

/// 命名事件的等待句柄(Windows)。
#[cfg(windows)]
pub struct ActivationEvent {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// HANDLE 是裸指针,本身不是 Send;但它只在本模块内部使用(等待线程),
// 且句柄由 Windows 内核管理,跨线程使用是安全的。
#[cfg(windows)]
unsafe impl Send for ActivationEvent {}
#[cfg(windows)]
unsafe impl Sync for ActivationEvent {}

#[cfg(windows)]
impl ActivationEvent {
    /// 阻塞等待「被唤起」信号;收到后返回 true(并重置事件)。
    pub fn wait(&self) -> bool {
        use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
        unsafe {
            let r = WaitForSingleObject(self.handle, INFINITE);
            if r == 0 {
                // 手动重置事件:手动清掉信号,下轮继续等。
                let _ = windows_sys::Win32::System::Threading::ResetEvent(self.handle);
                true
            } else {
                trace(&format!("activation wait 返回 {r}(非 0),继续等"));
                false
            }
        }
    }
}

#[cfg(not(windows))]
pub struct ActivationEvent;

#[cfg(not(windows))]
impl ActivationEvent {
    pub fn wait(&self) -> bool {
        false
    }
}

/// 把 Rust 字符串转成 UTF-16(Windows 宽字符 API 用)。
#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 诊断日志(写到 stderr)。
fn trace(msg: &str) {
    eprintln!("[single] {msg}");
}

/// PID 文件路径(非 Windows 平台的软判据)。
#[cfg(not(windows))]
fn pid_file_path() -> PathBuf {
    crate::config::data_home_dir().join("gui.pid")
}

/// 进程是否还活着(/proc 存在即认为活着)。
#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    PathBuf::from(format!("/proc/{pid}")).exists()
}

#[cfg(test)]
mod tests {
    /// 互斥体名不能为空,且不能带 `Global\` 前缀(普通用户无权限创建)。
    #[cfg(windows)]
    #[test]
    fn mutex_name_is_session_scoped() {
        assert!(!super::MUTEX_NAME.is_empty());
        assert!(!super::MUTEX_NAME.starts_with("Global\\"));
        // 新名与旧版(AgentGatewayGuiSingleton)不同:新旧版本并存时互不抢锁。
        assert_ne!(super::MUTEX_NAME, "AgentGatewayGuiSingleton");
    }

    /// 同一线程里第二次 acquire 必须失败(证明互斥体真的生效)。
    /// 用独立测试名,不受真实运行中的实例持有的 MUTEX_NAME 影响。
    #[cfg(windows)]
    #[test]
    fn second_acquire_fails() {
        let name = "LinxAgentGuiSingletonTestOnly";
        let first = super::SingleInstance::acquire_named(name);
        assert!(first.is_ok(), "首次 acquire 应成功");
        // 持有 first 的同时再 acquire 一次。
        let second = super::SingleInstance::acquire_named(name);
        assert!(second.is_err(), "第二次 acquire 应失败(已有实例)");
    }

    /// 事件句柄能创建出来(单实例的第二条通路)。
    #[cfg(windows)]
    #[test]
    fn activation_event_can_be_created() {
        let ev = super::SingleInstance::create_activation_event();
        assert!(ev.is_some(), "应能创建唤起事件");
    }
}
