//! 应用自更新:发现新版本 exe → 校验 → 换文件 → 重启。
//!
//! 文件约定(全部在**启动目录**——快捷方式指向的 `linx-agent.exe` 所在处,
//! 通常是 target\release;`~\.linx-agent\` 下不再放任何 exe):
//! - **启动入口** `linx-agent.exe`(不带版本号):cargo 编译产物,快捷方式指向
//!   它。启动后自搬迁成带版本号副本常驻,自身立即退出——运行中的进程不
//!   占用 cargo 产物,重新编译不需要先杀实例;
//! - **常驻运行版本 = 更新包** `linx-agent-0.0.<编译时间>.exe`(带版本号):
//!   postbuild 生成的产物既是更新包也是常驻文件,更新时直接 spawn 它,
//!   不再复制出第三份。
//! - **下载暂存区** `update\` 子目录:从 URL 下载的更新包先落在这里(不散在
//!   程序目录);应用更新时复制为启动目录的常驻包,子目录里的原文件由启动
//!   清理按「已消费」删除。
//!
//! 改名兼容(旧名 `agent.exe` / `agent-0.0.*.exe`):旧版产物仍按墓碑/过期包
//! 清理,已消费的旧更新包不会误判成新版本;旧入口 exe 由用户下次用新快捷
//! 方式启动,不参与新更新链(旧名不匹配 `is_update_candidate_name`)。
//!
//! 更新流程:扫描目录里的带版本号产物 → 编译时间比当前新 → 刷新启动入口
//! `linx-agent.exe` = 新版本(快捷方式下次启动即新版)→ 直接 spawn 候选包(新
//! 常驻)→ 旧常驻文件(运行中被锁定,删不掉)等新进程下次启动按「编译时间
//! 更旧」清理。
//!
//! 自搬迁:release 构建以不带版本号的 `linx-agent.exe` 启动时,同目录复制自身
//! 为带版本号副本再 spawn 常驻;从旧版运行目录(~\.agent-gateway\app)被
//! 旧版更新器拉起时,按 --from 的目录自愈回启动目录。
//!
//! 版本比较:每个 exe 里都有编译期注入的标记字符串 `agent-build-ts=<unix秒>`
//! (`main.rs::BUILD_STAMP`,沿用旧键名——二进制标记格式,改了新旧包互认失败),
//! 读二进制搜该标记,时间戳更大即更新。
//!
//! 架构校验:候选包映像头(PE/ELF/Mach-O)的目标机器必须与当前进程一致——
//! 早期 CI 两个 Windows job 曾发布同名无后缀规范包,merge-multiple 合并时
//! windows-arm64 覆盖了 x64 包,x64 机器装上后 spawn 报 os error 216
//! (ERROR_EXE_MACHINE_TYPE_MISMATCH)。
//! 本地扫描跳过、下载拒收、应用前兜底取消;识别不了的格式放行(编译标记才是
//! 身份校验,架构校验只拦「解析得出但架构不同」的交叉包)。
//!
//! 换文件(Windows):运行中的 exe 不能覆盖也不能删,但**可以改名**——先把旧
//! exe 改名 `linx-agent.exe.old.*`,再把新 exe 复制到原路径;下次启动清理 .old 残留。

use std::env::current_exe;
use std::io::Read as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// 启动来源 exe 路径(--from 参数):自搬迁/更新重启时传递。
/// 其所在目录是「本地新版本」的默认扫描位置(如 target\release);
/// 若该文件带版本号,新进程起来后把它删掉(只保留不带版本号的运行版本)。
static LAUNCH_FROM: OnceLock<PathBuf> = OnceLock::new();

/// 记录启动来源 exe(仅首次有效)。
pub fn set_launch_from(p: PathBuf) {
    let _ = LAUNCH_FROM.set(p);
}

/// 启动来源 exe 路径。
pub fn launch_from() -> Option<&'static PathBuf> {
    LAUNCH_FROM.get()
}

/// 配置根目录 `~\.linx-agent\`(扫描状态文件放这里;约定:**不放任何 exe**)。
pub fn base_home_dir() -> PathBuf {
    crate::config::data_home_dir()
}

/// 旧版运行目录 `~\.linx-agent\app\`(旧版自搬迁落点,含一个常驻
/// `agent.exe`)。新版启动时清空删除,见 `cleanup_legacy_app_dir()`。
pub fn runtime_dir() -> PathBuf {
    base_home_dir().join("app")
}

/// 当前运行的 exe 是否为带版本号的常驻文件(新约定下的常态)。
pub fn running_versioned() -> bool {
    current_exe()
        .ok()
        .map(|p| is_versioned_exe_file(&p))
        .unwrap_or(false)
}

/// 当前应用的 bin 名(不带扩展名):`linx-agent`。
pub const APP_BIN_NAME: &str = "linx-agent";
/// 改名前的 bin 名(旧入口/旧更新包仍按墓碑与过期包清理)。
pub const LEGACY_BIN_NAME: &str = "agent";

/// 当前版本的版本前缀(`major.minor.`,读 Cargo.toml 前两段,三段式版本
/// 的前两段不写死——改 Cargo.toml 即全局生效)。
fn version_prefix() -> String {
    format!("{}.", crate::version_mm())
}

/// 文件名是否是带版本号的产物名:`linx-agent-<X>.<Y>.<纯数字>[-平台后缀][.exe]`。
///
/// X.Y = major.minor,读 Cargo.toml 推导;扩展名按平台——Windows 必带 `.exe`,
/// macOS/Linux 常驻产物无扩展名(postbuild.mjs 同款约定;带 `.exe` 的历史包也认,
/// 万一被扫到)。**平台后缀变体也认**(`-windows-amd64` / `-macos-arm64` /
/// `-linux-amd64` 等):GitHub 发布资产自 0.0.20261214124239 起统一带平台后缀,
/// 手工下载的发行包落进扫描目录时要能被识别(运行版本判定/按已消费清理);
/// 下载临时名(`.download.tmp`)与 `.old` 墓碑本就被后缀规则排除。另认两类
/// 历史产物(只为按「已消费/过期」清理,不作为更新来源——更新来源见
/// `is_update_candidate_name`):
/// - 旧 bin 名:`agent-<X>.<Y>.<数字>.exe`;
/// - major.minor 已升级后遗留的旧前缀包:`<bin>-<数字>.<数字>.<数字≥8位>.exe`。
/// bin 名始终校验(新名/旧名之一),别的可执行文件不误判。
pub fn is_versioned_exe_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    // Windows 必带 .exe;macOS/Linux 无扩展名(带 .exe 的历史包也认)。
    let ext_ok = cfg!(windows) && lower.ends_with(".exe") || !cfg!(windows);
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if !ext_ok {
        return false;
    }
    // 已知安装包/非本机可执行格式不算(平台后缀场景里是别的平台的产物);
    // NSIS 安装器 `-setup` 名也不算(它没有编译标记,不该出现在带版本号
    // 产物判定里,统一排除)。
    if stem.ends_with(".dmg")
        || stem.ends_with(".deb")
        || stem.ends_with(".appimage")
        || stem.ends_with("-setup")
        || stem.ends_with(".setup")
    {
        return false;
    }
    let mm = version_prefix();
    for bin in [APP_BIN_NAME, LEGACY_BIN_NAME] {
        let Some(rest) = stem.strip_prefix(&format!("{bin}-")) else {
            continue;
        };
        // 当前 major.minor 前缀:时间戳后面允许跟平台后缀(-windows-amd64 等)。
        if let Some(ts) = rest.strip_prefix(&mm) {
            let digits_end = ts.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_end < 8 {
                return false;
            }
            let suffix = &ts[digits_end..];
            return suffix.is_empty() || is_known_platform_suffix(suffix);
        }
        // 历史前缀兜底(bin 名一致、major.minor 不同):三段数字、第三段 ≥8 位。
        let segs: Vec<&str> = rest.split('.').collect();
        return segs.len() == 3
            && segs.iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            && segs[2].len() >= 8;
    }
    false
}

/// 平台后缀变体里的平台段(`-windows` / `-macos` / `-linux`,不含架构)。
/// 与资产命名约定(`asset_matches_platform` 的 platform_asset_tag)同源,
/// 但不按编译平台收敛——判定要跨平台成立(手工下载的异平台发行包也要能
/// 按「已消费/过期」清理)。
fn known_platform_tag(tag: &str) -> bool {
    matches!(tag, "windows" | "macos" | "linux")
}

/// 后缀是否是已知平台后缀:`-<平台>-<架构>`(如 -windows-amd64 / -macos-arm64)。
fn is_known_platform_suffix(suffix: &str) -> bool {
    let Some(rest) = suffix.strip_prefix('-') else {
        return false;
    };
    let mut seg = rest.splitn(2, '-');
    match (seg.next(), seg.next()) {
        (Some(plat), Some(arch)) => known_platform_tag(plat) && !arch.is_empty(),
        _ => false,
    }
}

/// 文件名是否是本应用的更新候选:新名 `linx-agent*` 的可执行文件
/// (Windows `.exe`;macOS/Linux 产物无扩展名——`linx-agent` / `linx-agent-0.0.<ts>`;
/// 带平台后缀的发行包名 `-windows-amd64.exe` 等同样算——GitHub 资产统一带后缀后,
/// 手工下载到扫描目录的发行包就是合法更新候选)。
/// **NSIS 安装器(`*-setup.exe`)不算**——安装包没有编译标记,自更新走
/// 免安装包,不让 setup 出现在更新候选里(无标记的它本也会被
/// `read_build_stamp` 拒掉,这里从名字上就排除,更早更明确)。
/// 旧名 `agent-*.exe` 不算(仅用于清理,不作为更新来源)。
/// 旧名不带版本号的入口 `agent.exe` 不算(那是旧版 cargo 产物,与新版无关)。
fn is_update_candidate_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if !lower.starts_with(APP_BIN_NAME) {
        return false;
    }
    if lower.ends_with(".exe") {
        // NSIS 安装器 `-setup.exe` 不是更新包(无编译标记,自更新走免安装包)。
        return !lower.ends_with("-setup.exe") && !lower.ends_with(".setup.exe");
    }
    // 无扩展名可执行文件(macOS/Linux 编译产物):排除 dmg/deb 等安装包后缀。
    !matches!(lower.rsplit('.').next(), Some("dmg") | Some("deb") | Some("appimage"))
}

/// 文件名是否是改名遗留的旧产物(墓碑/旧更新包/旧入口):
/// `agent*.exe` 及 `agent*.old.*` / `agent*.tmp` 墓碑。新版启动时清理。
fn is_legacy_artifact_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with(LEGACY_BIN_NAME)
}

/// 路径指向的文件是否带版本号名。
pub fn is_versioned_exe_file(p: &Path) -> bool {
    p.file_name()
        .map(|n| is_versioned_exe_name(&n.to_string_lossy()))
        .unwrap_or(false)
}

/// 更新候选扫描目录:**exe 所在目录 + 其 `update` 下载子目录** + 配置的
/// local_dir,全部去重,只保留存在的。
///
/// 不再扫描启动来源目录与历史记忆目录:记忆机制会把开发目录
/// (如 target\release)永久带进扫描范围——测试期记下的目录之后每次
/// 检查更新都会"发现"里面的编译产物,生产机上表现为更新来源不明。
/// 现在更新包只落在 exe 目录(常驻包)或 exe\update(下载包),
/// 跨目录场景用配置的 local_dir 显式声明。
pub fn scan_dirs(config_local_dir: Option<&str>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let mut push = |d: Option<PathBuf>| {
        if let Some(d) = d {
            if d.is_dir() && !v.contains(&d) {
                v.push(d);
            }
        }
    };
    if let Ok(exe) = current_exe() {
        if let Some(parent) = exe.parent() {
            let parent = parent.to_path_buf();
            push(Some(parent.clone()));
            // 下载暂存子目录(exe/update):下载的更新包落在这里,扫描要跟上。
            push(Some(download_dir(&parent)));
        }
    }
    push(
        config_local_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
    );
    v
}

/// release 构建以不带版本号的 `linx-agent.exe`(cargo 产物/快捷方式入口)启动时,
/// 自搬迁为**同目录**的带版本号副本常驻:
/// 复制自身为 `linx-agent-0.0.<自身ts>.exe` → spawn 常驻副本(带 --from 记录来源、
/// --restart-wait-ms 等本进程退出释放互斥体)→ 返回 true(调用方应立即退出)。
///
/// 为什么留在启动目录:`~\.linx-agent\` 下不允许出现 exe;带版本号的文件名
/// 让 cargo 永远只写不带版本号的 `linx-agent.exe`,运行中的常驻文件不会被重编译覆盖。
///
/// 只对 release 生效——`tauri dev` 的 debug 进程不搬(会脱离 dev 会话)。
/// 目标副本已存在(postbuild 产物/上次启动生成)→ 尽力覆盖,失败容忍(被锁 =
/// 同版本实例在跑,spawn 后单实例机制会激活已有窗口)。搬迁失败返回 false,
/// 原址继续(入口 exe 自身运行,少一次复制)。
///
/// 自愈:从旧版运行目录(~\.agent-gateway\app\agent.exe)被旧版更新器拉起时
/// (自身不带版本号且不在 target 目录),改以 `--from` 的目录为目标搬迁,搬回
/// 规范位置;拿不到 --from 时返回 false 原地继续。
pub fn relocate_out_of_target() -> bool {
    if cfg!(debug_assertions) {
        return false;
    }
    let Ok(exe) = current_exe() else {
        return false;
    };
    let versioned_self = is_versioned_exe_file(&exe);
    // 已是带版本号的常驻文件:无事可做(运行版本 = 更新包,常态)。
    if versioned_self {
        return false;
    }
    // 入口不带版本号 → 一律自搬迁(release 构建):target 产物目录(cargo
    // 编出后直接跑)、**安装目录**(NSIS setup 装到 Program Files 后快捷
    // 方式启动——此前只在 target/旧运行目录搬迁,安装目录场景漏掉,目录里
    // 永远只有无版本的 linx-agent.exe,「常驻文件=更新包」的约定失效,
    // 2026-12-18 用户反馈"release 的文件中不包含版本号")、以及任何别处
    // 摆着的入口副本。旧运行目录场景特殊:dest 用 --from 指的启动来源目录
    // (自愈回真正该常驻的地方)。
    let in_legacy_dir = exe.starts_with(runtime_dir());
    // 搬迁目标目录:target 产物目录(常态)/ 旧目录场景 = 启动来源所在目录。
    let dest_dir = if in_legacy_dir {
        let from_dir = launch_from()
            .and_then(|f| f.parent().map(|p| p.to_path_buf()))
            .filter(|d| !d.starts_with(runtime_dir()));
        match from_dir {
            Some(d) => d,
            None => return false,
        }
    } else {
        match exe.parent() {
            Some(d) => d.to_path_buf(),
            None => return false,
        }
    };
    let self_ts = current_build_ts();
    let dest = dest_dir.join(versioned_package_name(self_ts));
    if std::fs::copy(&exe, &dest).is_err() {
        // Windows 上运行中的 exe 拒绝写打开:目标已存在且被同 ts 实例占用时
        // copy 失败,但该副本正是已在跑的同一版本——容忍,直接 spawn 它
        // (单实例机制会激活已有窗口)。目标根本不存在才是真失败。
        if !dest.is_file() {
            return false;
        }
    }
    let mut cmd = crate::netinfo::silent_command(&dest.to_string_lossy());
    // 透传原启动参数(去掉内部用的 --restart-wait-ms / --from),保住 serve/-c 等。
    let mut skip_next = false;
    for a in std::env::args().skip(1) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "--restart-wait-ms" || a == "--from" {
            skip_next = true;
            continue;
        }
        cmd.arg(&a);
    }
    cmd.arg("--restart-wait-ms").arg("1200");
    cmd.arg("--from").arg(&exe);
    if cmd.spawn().is_err() {
        return false;
    }
    true
}

/// 从 exe 二进制里读编译时间戳(unix 秒)。
///
/// 在文件字节里搜 `agent-build-ts=` 标记,取后面的十进制数字。
/// 找不到(老版本 / 文件损坏)返回 None。
pub fn read_build_stamp(path: &Path) -> Option<u64> {
    let data = std::fs::read(path).ok()?;
    read_build_stamp_from_bytes(&data)
}

/// 从字节序列里解析编译标记(读文件与单测共用)。
fn read_build_stamp_from_bytes(data: &[u8]) -> Option<u64> {
    let marker = b"agent-build-ts=";
    let pos = data.windows(marker.len()).position(|w| w == marker)?;
    let rest = &data[pos + marker.len()..];
    let end = rest
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    std::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

/// 可执行文件映像头里的目标机器标识(平台无关的归一化值)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageArch {
    X86_64,
    Arm64,
    X86,
}

/// 当前进程的映像架构(编译期确定,与 `std::env::consts::ARCH` 同源)。
fn current_image_arch() -> ImageArch {
    match std::env::consts::ARCH {
        "x86_64" => ImageArch::X86_64,
        "aarch64" => ImageArch::Arm64,
        "x86" => ImageArch::X86,
        // 其余架构(如 arm)没有对应的打包产物,按「永不匹配」处理:
        // 返回一个所有产物都不会有的值,候选一律跳过(行为与旧版一致——
        // 那些平台上本来也没有更新包)。
        _ => ImageArch::X86,
    }
}

/// 从可执行文件字节里解析映像头的目标机器(PE / ELF / Mach-O 三种格式)。
///
/// 只需文件头部若干字节,不整读文件。返回 None = 识别不了的格式(非 PE/ELF/
/// Mach-O,或文件太短)——调用方对 None 放行(编译标记才是身份校验)。
fn image_arch_from_bytes(data: &[u8]) -> Option<ImageArch> {
    // --- Windows PE:'MZ' → e_lfanew → 'PE\0\0' → machine(LE u16) ---
    if data.len() >= 0x40 && &data[0..2] == b"MZ" {
        let off = u32::from_le_bytes(data[0x3C..0x40].try_into().ok()?) as usize;
        let sig = data.get(off..off + 6)?;
        if &sig[0..4] != b"PE\0\0" {
            return None;
        }
        return match u16::from_le_bytes(sig[4..6].try_into().ok()?) {
            0x8664 => Some(ImageArch::X86_64),
            0xAA64 => Some(ImageArch::Arm64),
            0x014C => Some(ImageArch::X86),
            _ => None,
        };
    }
    // --- ELF:'\x7fELF' → e_ident[EI_CLASS/EI_DATA] → e_machine ---
    if data.len() >= 20 && &data[0..4] == b"\x7fELF" {
        // 只认小端(主流目标);大端 e_machine 字段序不同,识别不了就放行。
        if data.get(5) != Some(&1) {
            return None;
        }
        let (m_off, m_len) = match data[4] {
            1 => (0x12, 2),  // ELF32:e_machine 在第 18 字节,u16
            2 => (0x12, 2),  // ELF64:同偏移同宽度
            _ => return None,
        };
        let raw = data.get(m_off..m_off + m_len)?;
        let m = u16::from_le_bytes(raw.try_into().ok()?);
        return match m {
            62 => Some(ImageArch::X86_64),
            183 => Some(ImageArch::Arm64),
            3 => Some(ImageArch::X86),
            _ => None,
        };
    }
    // --- macOS Mach-O:magic 区分 64 位与字节序,cputype 在偏移 4 ---
    if data.len() >= 8 {
        let m = u32::from_le_bytes(data[0..4].try_into().ok()?);
        let (cputype, le) = match m {
            0xFEEDFACF => (data, true),  // 64 位,本机字节序(小端读)
            0xCFFAEDFE => (data, false), // 64 位,字节序反转
            0xFEEDFACE => (data, true),  // 32 位
            0xCEFAEDFE => (data, false), // 32 位,反转
            _ => return None,
        };
        if cputype.len() < 8 {
            return None;
        }
        let raw: [u8; 4] = cputype[4..8].try_into().ok()?;
        let cpu = if le {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        };
        return match cpu {
            0x0100_0007 => Some(ImageArch::X86_64), // CPU_TYPE_X86_64
            0x0100_000C => Some(ImageArch::Arm64),  // CPU_TYPE_ARM64
            7 => Some(ImageArch::X86),              // CPU_TYPE_X86
            12 => Some(ImageArch::Arm64),           // CPU_TYPE_ARM(按 64 位等价处理)
            _ => None,
        };
    }
    None
}

/// 读文件头部解析映像架构(文件读不出/格式不识别返回 None)。
fn image_arch(path: &Path) -> Option<ImageArch> {
    let mut f = std::fs::File::open(path).ok()?;
    use std::io::Read;
    // 4 KB 足够覆盖三种格式的头部(PE 头偏移通常 < 1 KB;Mach-O 头 32 字节)。
    let mut buf = vec![0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    image_arch_from_bytes(&buf[..n])
}

/// 候选包架构是否与当前进程匹配:映像头解析不出来(非 PE/ELF/Mach-O)放行,
/// 解析得出来则必须一致——交叉架构包(如 ARM64 包在 x64 机器)直接拒绝,
/// 否则换文件成功、spawn 时才报 os error 216,入口 exe 已被污染。
fn arch_matches(path: &Path) -> bool {
    match image_arch(path) {
        // 识别不了:放行(编译标记是身份校验;文本/脚本等非映像产物不拦)。
        None => true,
        Some(a) => a == current_image_arch(),
    }
}

/// 当前版本的编译时间戳(编译期常量)。
pub fn current_build_ts() -> u64 {
    crate::build_ts()
}

/// 候选新版本。
pub struct Candidate {
    /// 新 exe 的本地路径(带版本号的产物,或下载的临时文件)。
    pub path: PathBuf,
    /// 该 exe 的编译时间戳。
    pub build_ts: u64,
    /// 来源描述("下载 URL" / 本地目录),提示用。
    pub source: String,
}

/// 在多个本地目录里找比当前版本新的 exe,返回编译时间最新的一个。
///
/// 每个目录里候选 `linx-agent*.exe`,排除当前运行的文件与 `.old`/`.tmp` 残留。
pub fn find_local_update(dirs: &[PathBuf]) -> Option<Candidate> {
    let cur = current_exe().ok()?;
    let cur_ts = current_build_ts();
    let mut best: Option<Candidate> = None;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p == cur || !p.is_file() {
                continue;
            }
            let name = match p.file_name() {
                Some(n) => n.to_string_lossy().to_lowercase(),
                None => continue,
            };
            // 只认新名 `linx-agent*.exe`;旧名 `agent-0.0.*.exe` 是改名前产物,
            // 由 cleanup_old_files 按过期/墓碑清理,不作为更新来源(其编译
            // 标记同样是旧包格式,误认会覆盖掉新名版本)。
            if !is_update_candidate_name(&name) {
                continue;
            }
            // 排除改名残留(Windows 换文件时旧 exe 改名成 .old)与下载临时文件。
            if name.contains(".old") || name.ends_with(".tmp") {
                continue;
            }
            let Some(ts) = read_build_stamp(&p) else {
                continue;
            };
            if ts <= cur_ts {
                continue;
            }
            // 交叉架构包跳过(历史上 CI 同名无后缀包被 ARM64 覆盖过,x64 机器
            // 装上报 os error 216):编译标记有效但映像架构不同的产物不当候选。
            if !arch_matches(&p) {
                continue;
            }
            if best.as_ref().map(|b| ts > b.build_ts).unwrap_or(true) {
                best = Some(Candidate {
                    path: p,
                    build_ts: ts,
                    source: dir.to_string_lossy().to_string(),
                });
            }
        }
    }
    best
}

/// 下载暂存目录:exe 所在目录下的 `update` 子目录。
/// 从 URL 下载的更新包落在这里(不散在程序目录);应用更新时复制为启动
/// 目录的常驻包后,这里的原文件由启动清理按「已消费」删除。
fn download_dir(exe_dir: &Path) -> PathBuf {
    exe_dir.join("update")
}

/// 下载停滞看门狗秒数:单次 read 超过这个秒数没读到字节 = 连接卡死,判失败。
/// **不是总时长上限**——慢链路(如 CNB ~100 KB/s)只要在出数据就下多久都行。
/// 也作为 HTTP 客户端的 connect/响应超时(连接建立 + 首字节 30s 内必须完成)。
const DOWNLOAD_STALL_SECS: u64 = 30;

/// 后台下载是否正在进行(托盘「检查更新」/静默检查触发后置 true,完成/失败
/// 置回 false)。托盘菜单据此在「检查更新」与「正在下载更新…」之间切换,
/// 避免"检查进行中又点一次"造成重复下载;重启更新判断不受影响(下载完成
/// 才会点亮「重启更新版本」)。
static DOWNLOADING: AtomicBool = AtomicBool::new(false);

/// 后台下载是否进行中。
pub fn is_downloading() -> bool {
    DOWNLOADING.load(Ordering::Relaxed)
}

/// 尝试占用后台下载槽(原子防重入):false = 已有下载在进行。
pub fn try_begin_download() -> bool {
    DOWNLOADING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
}

/// 释放后台下载槽(下载完成/失败后调用)。
pub fn end_download() {
    DOWNLOADING.store(false, Ordering::SeqCst)
}

/// 下载进度(已下载字节数)。**总大小**从 HTTP Content-Length 拿不到时为 0。
/// 原子量:下载线程每读一段就写,GUI 轮询线程随时读,无需加锁。
static DL_RECEIVED: AtomicU64 = AtomicU64::new(0);
static DL_TOTAL: AtomicU64 = AtomicU64::new(0);

/// 开始新一轮下载前清零进度。
fn reset_download_progress() {
    DL_RECEIVED.store(0, Ordering::Relaxed);
    DL_TOTAL.store(0, Ordering::Relaxed);
}

/// 当前下载进度(字节):`(已下载, 总大小)`;总大小 0 = 服务器没给
/// Content-Length(此时只能看已下载字节数,算不了百分比)。
pub fn download_progress() -> (u64, u64) {
    (DL_RECEIVED.load(Ordering::Relaxed), DL_TOTAL.load(Ordering::Relaxed))
}

/// 构造带可选代理的 blocking HTTP 客户端(更新检查用,30s 超时)。
///
/// 代理支持 `http://` / `https://` / `socks5://` / `socks5h://`(reqwest 的
/// `socks` feature)。显式 `.no_proxy()` 关掉环境变量代理(与 server.rs 的
/// `build_http_client` 同一约定):配置了就走配置,没配置就真直连,
/// 避免 `HTTPS_PROXY` 之类的环境变量让行为不可预期。
fn proxy_blocking_client(
    timeout_secs: u64,
    proxy: Option<&str>,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs.max(1)))
        .no_proxy();
    if let Some(p) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
        let proxy = reqwest::Proxy::all(p)
            .map_err(|e| format!("更新代理地址无效 {p}: {e}"))?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|e| e.to_string())
}

/// 从 URL 下载新版本 exe,**流式落盘**成规范的带版本号更新包后返回候选。
///
/// 走配置的更新代理(`proxy`,None/空 = 直连);`token` 为更新源访问令牌
/// (仅对 CNB 域名生效,见 [`attach_bearer`]);失败返回 Err。
///
/// **超时语义(2026-12-15 重构)**:不再用「120s 总超时」整包吞下——CNB 镜像
/// 上传带宽 ~100 KB/s 级,18 MB 包 2 分钟下不完,「检查更新」被整体判死
/// (表现为"检测更新没通过")。改为流式写盘 + **停滞看门狗**:单次 read 超
/// [`DOWNLOAD_STALL_SECS`] 秒没读到任何字节才算失败;只要链路还在出数据,
/// 慢链路下多久都行。手动检查/静默检查都已把下载挪到后台线程,不存在
/// "下载卡住 UI"的回归面。
///
/// 落盘位置:exe 目录下的 `update\` 子目录(见 [`download_dir`])——下载的包
/// 不散在程序目录。临时文件与最终包同目录,保证改名是同盘原子操作。
///
/// 为什么要落盘成 `linx-agent-0.0.<编译时间>.exe` 而不是用临时文件:临时文件名
/// (`.download.tmp`)被 `find_local_update` 排除、被 `cleanup_old_files` 当
/// 墓碑清理——「检查更新」从 URL 下载后若只留临时文件,点「重启更新版本」时
/// 本地扫描不到,只能再从 URL 重新下载一遍;落成规范包后下载一次永久可用,
/// 托盘菜单的「重启更新版本」文案与实际可用性一致。
pub fn download_update(
    url: &str,
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<Candidate, String> {
    let cur_ts = current_build_ts();
    let exe = current_exe().map_err(|e| format!("取自身路径失败: {e}"))?;
    let dir = exe
        .parent()
        .map(download_dir)
        .ok_or_else(|| "取自身所在目录失败".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建下载目录失败: {e}"))?;
    // 临时文件放同目录,保证与目标同盘(改名才是原子操作)。
    // 直接拼后缀不用 with_extension:Unix 常驻名无扩展名但带点(0.0.<ts>),
    // with_extension 会把时间戳段当扩展名替换掉。
    let mut tmp_os = dir.join(versioned_package_name(cur_ts)).into_os_string();
    tmp_os.push(".download.tmp");
    let tmp = PathBuf::from(tmp_os);
    let client = proxy_blocking_client(DOWNLOAD_STALL_SECS, proxy)?;
    let mut req = client.get(url);
    if let Some(v) = attach_bearer(url, token) {
        req = req.header("Authorization", v);
    }
    let mut resp = req
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("下载失败: {e}"))?;
    // 进度上报初始化:总大小取 Content-Length(拿不到 = 0,前端不显示百分比)。
    reset_download_progress();
    if let Some(len) = resp.content_length() {
        DL_TOTAL.store(len, Ordering::Relaxed);
    }
    // 流式写盘:每读到一段就 flush,停滞看门狗按单次 read 生效(client
    // timeout 对 blocking Response 的 Read impl 是**每次 read** 的超时,
    // 不是总时长——只要还在出数据就不会触发)。
    let mut file = std::fs::File::create(&tmp).map_err(|e| format!("创建临时文件失败: {e}"))?;
    let mut total = 0usize;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("下载中断(单次停滞超过 {DOWNLOAD_STALL_SECS}s 或连接错误): {e}")
            })?;
        if n == 0 {
            break;
        }
        total += n;
        DL_RECEIVED.store(total as u64, Ordering::Relaxed);
        file.write_all(&buf[..n])
            .map_err(|e| format!("写临时文件失败: {e}"))?;
    }
    let _ = file.flush();
    drop(file);
    if total < 1024 {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "下载内容太小({total} 字节),不像有效的 exe"
        ));
    }
    let ts = read_build_stamp(&tmp).ok_or_else(|| {
        let _ = std::fs::remove_file(&tmp);
        "下载的文件里没有编译标记,不是本应用的新版本".to_string()
    })?;
    if ts <= cur_ts {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "线上版本(编译时间 {ts})不比当前版本({cur_ts})新"
        ));
    }
    // 架构校验:GitHub 资产挑选按文件名,历史无后缀包可能被交叉架构 job
    // 覆盖(实际发生过:windows-arm64 覆盖 windows-amd64,x64 机器装上后
    // spawn 报 os error 216)。下载后按映像头复核,不匹配拒收并删临时文件。
    if !arch_matches(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(
            "下载的更新包与本机架构不匹配(可能是发布资产的架构标错),已拒收"
                .to_string(),
        );
    }
    // 校验通过:改名为规范的带版本号更新包(与 postbuild.mjs 产物同名格式),
    // 之后它就是普通的本地候选——检查/应用都走 find_local_update 一条路。
    // 同名已存在(上次下载过同一个包)直接覆盖。
    let final_path = versioned_package_path(Some(&dir), ts);
    if final_path != tmp {
        let _ = std::fs::remove_file(&final_path);
        if let Err(e) = rename_download(&tmp, &final_path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("保存更新包失败: {e}"));
        }
    }
    Ok(Candidate {
        path: final_path,
        build_ts: ts,
        source: url.to_string(),
    })
}

/// 带版本号更新包的规范落盘路径(当前平台格式):
/// Windows = `<bin>-<mm>.<ts>.exe`;macOS/Linux = `<bin>-<mm>.<ts>`(无扩展名)。
/// mm = major.minor(读 Cargo.toml);dir 为 None 时返回裸文件名(调用方自行兜底)。
fn versioned_package_path(dir: Option<&Path>, ts: u64) -> PathBuf {
    let name = versioned_package_name(ts);
    dir.map(|d| d.join(&name)).unwrap_or_else(|| PathBuf::from(name))
}

/// 当前平台的带版本号更新包文件名(major.minor 从 Cargo.toml 推导,不写死)。
fn versioned_package_name(ts: u64) -> String {
    let mm = version_prefix();
    if cfg!(windows) {
        format!("{APP_BIN_NAME}-{mm}{ts}.exe")
    } else {
        format!("{APP_BIN_NAME}-{mm}{ts}")
    }
}

/// 下载文件落盘改名;非 Windows 上给下载产物补可执行权限(dmg/裸二进制
/// 从 HTTP 下载后没有 +x,直接 spawn 会 Permission denied)。
#[cfg(not(windows))]
fn rename_download(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(to) {
            let mut perm = meta.permissions();
            perm.set_mode(perm.mode() | 0o755);
            let _ = std::fs::set_permissions(to, perm);
        }
    }
    Ok(())
}

/// Windows 版改名(无需补权限)。
#[cfg(windows)]
fn rename_download(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

/// 当前平台对应的 GitHub Release 资产名平台标识(不含架构):
/// 资产命名约定见 release.yml——`<bin>-<mm>.<ts>[-platform].<扩展名>`(mm 读 Cargo.toml)。
/// Windows 历史发布曾用无后缀规范包(本机本地更新包仍是该格式,由
/// `asset_matches_platform` 的 `stem.is_empty()` 分支放行);0.0.20261214124239
/// 起发布资产统一带平台后缀。
fn platform_asset_tag() -> &'static str {
    match std::env::consts::OS {
        "windows" => "-windows",
        "macos" => "-macos",
        "linux" => "-linux",
        other => other,
    }
}

/// 当前机器架构在资产名里的写法。
fn arch_asset_tag() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// 判断 URL 是否是 GitHub Releases 页面地址(用户把 releases 页/仓库 releases
/// 链接填进「下载 URL」的场景):
/// `https://github.com/<owner>/<repo>/releases` 或 `.../releases/latest`(允许
/// 尾随斜杠;不认 `.../releases/tag/vXX`——那是具体某个版本,没有"最新"语义)。
pub fn is_github_releases_url(url: &str) -> bool {
    let u = url.trim().trim_end_matches('/');
    let Some(rest) = u.strip_prefix("https://github.com/") else {
        return false;
    };
    // 至少要有 owner/repo 两段,再跟 releases(或 releases/latest)。
    let mut seg = rest.split('/');
    let owner = seg.next().unwrap_or("");
    let repo = seg.next().unwrap_or("");
    if owner.is_empty() || repo.is_empty() {
        return false;
    }
    match (seg.next(), seg.next()) {
        (Some("releases"), None) => true,
        (Some("releases"), Some("latest")) => seg.next().is_none(),
        _ => false,
    }
}

/// 从 GitHub Releases 页面地址推导 API 地址(`.../releases[/latest]` →
/// `api.github.com/repos/<owner>/<repo>/releases/latest`)。
fn github_api_url(page_url: &str) -> String {
    let u = page_url.trim().trim_end_matches('/');
    let rest = u.strip_prefix("https://github.com/").unwrap_or(u);
    let mut seg = rest.split('/');
    let owner = seg.next().unwrap_or("");
    let repo = seg.next().unwrap_or("");
    format!("https://api.github.com/repos/{owner}/{repo}/releases/latest")
}

/// 判断 URL 是否是 CNB Releases 页面地址(国内镜像源,cnb.cool):
/// `https://cnb.cool/<owner>/<repo>[/-/releases[/latest]]`(允许尾随斜杠)。
/// CNB 的 REST API(api.cnb.cool)一律要求 Bearer 令牌(公开仓库匿名也 401),
/// 但 release 页面数据(页面内嵌 `__NEXT_DATA__`)与发布资产下载匿名可用——
/// 无令牌走网页通道(`cnb_web_latest_asset`),令牌只作 API 通道/私有仓库用。
pub fn is_cnb_releases_url(url: &str) -> bool {
    let u = url.trim().trim_end_matches('/');
    let Some(rest) = u.strip_prefix("https://cnb.cool/") else {
        return false;
    };
    // 排除插件等非仓库路径:仓库路径就是 owner/repo(+ 可选 /-/releases[/latest])。
    let mut seg = rest.split('/');
    let owner = seg.next().unwrap_or("");
    let repo = seg.next().unwrap_or("");
    if owner.is_empty() || repo.is_empty() {
        return false;
    }
    match (seg.next(), seg.next(), seg.next()) {
        (None, _, _) => true,
        // owner/repo/-/releases 或 owner/repo/-/releases/latest
        (Some("-"), Some("releases"), None) => true,
        (Some("-"), Some("releases"), Some("latest")) => seg.next().is_none(),
        _ => false,
    }
}

/// 从 CNB Releases 页面地址推导 REST API 地址(`cnb.cool/<owner>/<repo>[/-/releases[/latest]]`
/// → `api.cnb.cool/<owner>/<repo>/-/releases/latest`)。响应结构与 GitHub API
/// 兼容(assets[].name / assets[].browser_download_url),资产挑选逻辑复用。
/// 注意:该 API 匿名访问一律 401(公开仓库也一样)——只在配了令牌时用,
/// 无令牌走 `cnb_web_latest_asset` 的网页数据通道。
fn cnb_api_url(page_url: &str) -> String {
    let u = page_url.trim().trim_end_matches('/');
    let rest = u.strip_prefix("https://cnb.cool/").unwrap_or(u);
    let mut seg = rest.split('/');
    let owner = seg.next().unwrap_or("");
    let repo = seg.next().unwrap_or("");
    format!("https://api.cnb.cool/{owner}/{repo}/-/releases/latest")
}

/// 更新源访问令牌是否应对该 URL 生效:只对 CNB 域名附带 Bearer——GitHub
/// 无需令牌,也不该把配置里的 CNB 令牌发给别处(防止令牌随请求泄漏到第三方)。
/// CNB 下载链本身匿名可用,令牌只用于 API 查询通道(私有仓库必需)。
fn attach_bearer(url: &str, token: Option<&str>) -> Option<String> {
    let t = token.map(str::trim).filter(|s| !s.is_empty())?;
    if is_cnb_releases_url(url) || url.trim().starts_with("https://api.cnb.cool/") || url.trim().starts_with("https://cnb.cool/") {
        Some(format!("Bearer {t}"))
    } else {
        None
    }
}

/// URL 是否指向 CNB(cnb.cool / api.cnb.cool):CNB API 有严格内容协商,
/// Accept 头要按域名各给各的(见 `latest_asset`)。
fn is_cnb_url(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("https://cnb.cool/") || u.starts_with("https://api.cnb.cool/")
}

/// 从 release 资产名里解析平台后缀是否与当前平台匹配:
/// `<bin>-<mm>.<ts>[-platform].<ext>`(mm = major.minor,读 Cargo.toml)→
/// 版本号取**前导数字**,剩下的是平台后缀 + 扩展名。带本平台后缀
/// (`-windows-amd64` / `-macos-arm64` 等)放行;无后缀也放行——历史发布与
/// 本机本地更新包都是该格式。
fn asset_matches_platform(name: &str) -> bool {
    let lower = name.to_lowercase();
    let prefix = format!("{APP_BIN_NAME}-");
    let Some(rest) = lower.strip_prefix(&prefix) else {
        return false;
    };
    // 平台后缀(含架构,如 -windows-amd64)与扩展名照常匹配;**版本号段可
    // 选**(2026-12-18 起发布资产名不含版本号,版本从 release tag 解析;
    // 历史发布/本地包仍带 `0.0.<数字>` 段)——版本段与平台后缀之间只可能
    // 是数字和点,把后缀之前的部分整体校验为「空或纯数字点串」即可同时
    // 认两种格式,不需要逐字符猜版本段的边界。
    let plat = platform_asset_tag();
    let arch = arch_asset_tag();
    let full = format!("{plat}-{arch}");
    let ext = match std::env::consts::OS {
        "windows" => ".exe",
        "macos" => ".dmg",
        "linux" => ".appimage",
        _ => return false,
    };
    // stem = 后缀+扩展名之前的部分:
    //   新格式 "windows-amd64-setup" / 旧格式 "0.0.2026...-windows-amd64"
    //   历史无后缀规范包 "0.0.2026..."(stem 全数字点)。没有扩展名后缀 → 不匹配。
    let Some(stem) = rest.strip_suffix(ext) else {
        return false;
    };
    let stem = stem.to_string();
    if stem.is_empty() {
        return false;
    }
    // 无平台后缀(历史规范包):stem 必须纯数字点("0.0.<ts>")。
    // 带平台后缀:以 "-<plat>" 结尾(或 "-<plat>-setup" 等)。stem 去掉版本
    // 段后可能是 "windows-amd64"(平台标签自带的 '-' 已随 suffix 剥掉)。
    if stem == full || stem == full.trim_start_matches('-') {
        return true;
    }
    let full_l = full.to_string();
    if let Some(head) = stem
        .strip_suffix(&full_l)
        .or_else(|| stem.strip_suffix(full_l.trim_start_matches('-')))
    {
        // setup 变体/纯后缀;head = 版本段(可空)。
        let head = head.strip_suffix('-').unwrap_or(head);
        return head.is_empty() || head.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    }
    // 无平台后缀的 stem:纯数字点 = 历史规范包(同架构)。
    stem.bytes().all(|b| b.is_ascii_digit() || b == b'.') && !stem.is_empty()
}

/// 查 GitHub 最新 Release 并返回当前平台的更新资产(URL + 文件名 + 版本时间戳)。
///
/// 资产选取:名字匹配 `<bin>-<mm>.<数字>[平台后缀].<平台扩展名>`(mm 读 Cargo.toml);
/// 多个匹配取编译时间最新的,同时间戳优先带本机架构后缀的变体。
/// 版本时间戳直接从资产名取(下载后还要按二进制标记复核,名字只是预筛——
/// 免得每个版本都下几十 MB 才发现不比当前新)。
///
/// 线上有本平台资产但都不比当前新时,返回带 [`NO_NEWER_SENTINEL`] 前缀的
/// Err——语义是「已是最新」而非查询故障,`check_for_update` 据此转成
/// `Ok(None)`(其余错误=网络/API 故障,照旧上抛给 UI 显示)。
const NO_NEWER_SENTINEL: &str = "NO_NEWER_VERSION:";

/// 「该地址不支持轻量版本探测」的哨兵前缀:普通直链没有独立的元数据接口,
/// 探测即下载。`resolve_update_probe` 用它标记,`resolve_update_from_url`
/// 据此退回直接下载(语义与拆分前完全一致);`check_for_update`/托盘路径
/// 收到它按查询故障处理(直链场景用户走「更新并重启」一步到位)。
pub const PROBE_UNSUPPORTED_SENTINEL: &str = "PROBE_UNSUPPORTED:";

fn latest_asset(
    api_url: &str,
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<(String, String, (u64, bool)), String> {
    let cur_ts = current_build_ts();
    let client = proxy_blocking_client(30, proxy)?;
    // CNB API 有严格内容协商:Accept 只认 application/json 或
    // application/vnd.cnb.api+json,GitHub 的 vendor 类型会被 406 拒绝
    // (错误文本 "either of 'application/json' or
    // 'application/vnd.cnb.api+json' content type supported");GitHub 侧
    // 两者都不挑(Accept: application/json 同样工作),按域名各给各的。
    let accept = if is_cnb_url(api_url) {
        "application/vnd.cnb.api+json"
    } else {
        "application/vnd.github+json"
    };
    let mut req = client
        .get(api_url)
        .header("User-Agent", format!("{APP_BIN_NAME}-updater"))
        .header("Accept", accept);
    // CNB API 一律要求认证(公开仓库匿名也 401)——无令牌时该头不加,
    // 由 cnb_web_latest_asset 走网页通道;attach_bearer 内部已按域名过滤,
    // 令牌不会发给 GitHub 等其他源。
    if let Some(v) = attach_bearer(api_url, token) {
        req = req.header("Authorization", v);
    }
    let resp = req
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("查询最新版本失败: {e}"))?;
    let rel: serde_json::Value = resp
        .json()
        .map_err(|e| format!("解析版本信息失败: {e}"))?;
    // 版本时间戳从 **release tag**(v0.0.<14位编译时间>)解析——发布资产名
    // 已不含版本号(2026-12-18),tag 是版本唯一来源。旧 tag/无法解析的
    // tag 按无新版处理(拿不到版本就无从比较,不能盲目下载)。
    let tag = rel.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
    let tag_ts = tag_build_ts(tag).ok_or_else(|| format!("release tag 里没有版本时间戳: {tag}"))?;
    let assets = rel
        .get("assets")
        .and_then(|a| a.as_array())
        .ok_or_else(|| "版本信息里没有资产列表".to_string())?;
    let list: Vec<(&str, &str)> = assets
        .iter()
        .filter_map(|a| {
            let name = a.get("name").and_then(|v| v.as_str())?;
            let url = a.get("browser_download_url").and_then(|v| v.as_str())?;
            Some((name, url))
        })
        .collect();
    match pick_asset(cur_ts, tag_ts, &list) {
        Some((url, name)) => Ok((url.to_string(), name.to_string(), (tag_ts, true))),
        None => {
            // 有本平台资产但版本不比当前新 = 已是最新,不是错误
            // (NO_NEWER_SENTINEL,check_for_update 转成 Ok(None));
            // 连平台资产都没有才是真错误(发布不完整)。
            if has_platform_asset(&list) {
                Err(format!("{NO_NEWER_SENTINEL}线上版本不比当前版本新"))
            } else {
                Err("线上没有当前平台的更新产物".to_string())
            }
        }
    }
}

/// 从 release tag(`v0.0.<14位编译时间>` / 兼容无 v 前缀与 build- 前缀)
/// 解析编译时间戳:在 tag 里找**第一个恰好 14 位**的连续数字段(两侧都不是
/// 数字,避免把 v0.0.20261218150333 里的 "0" 与时间戳连读)。
fn tag_build_ts(tag: &str) -> Option<u64> {
    let b = tag.as_bytes();
    let mut i = 0;
    while i + 14 <= b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        // 找到数字起点:向后数连续数字长度。
        let mut j = i;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j - i == 14 {
            return tag[i..j].parse().ok();
        }
        i = j; // 连续数字段不是 14 位,跳到下一段
    }
    None
}

/// 资产列表里是否存在本平台的更新包样式(不带时间戳新旧判断):
/// `<bin>[版本段][-<平台>[-<任意架构>]]<平台扩展名>`(版本段可选;架构
/// 不限——跨架构资产存在同样说明 release 是完整的;setup 安装包排除——
/// 它不是自更新载体)。
fn has_platform_asset(assets: &[(&str, &str)]) -> bool {
    let plat = platform_asset_tag();
    let ext = match std::env::consts::OS {
        "windows" => ".exe",
        "macos" => ".dmg",
        "linux" => ".appimage",
        _ => return false,
    };
    assets.iter().any(|(name, _)| {
        let lower = name.to_lowercase();
        let Some(rest) = lower.strip_prefix(&format!("{APP_BIN_NAME}-")) else {
            return false;
        };
        lower.ends_with(ext)
            && !lower.contains("-setup")
            && {
                let stem = &rest[..rest.len() - ext.len()];
                // 去掉版本段(纯数字点串,可空)后 = 空 / "<plat>" / "<plat>-<arch>"。
                let head = stem
                    .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.')
                    .trim_start_matches('-');
                let plat_name = plat.trim_start_matches('-');
                head.is_empty()
                    || head == plat_name
                    || head.starts_with(&format!("{plat_name}-"))
            }
    })
}

/// 从资产列表里挑当前平台的更新包:(url, name, (编译时间, 是否显式架构变体))。
///
/// 规则:名字匹配当前平台(`<bin>-<mm>.<数字>[平台后缀].<扩展名>`)且编译时间
/// 比当前新;多个匹配取时间最新的,**同时间戳优先带本机架构后缀的变体**(如
/// `-windows-amd64`),无后缀包只作兜底(历史发布/本地包格式;早期 CI 曾因
/// 同名规范包互相覆盖装错架构,下载后的映像头校验是第二道防线)。
/// 从资产列表里挑当前平台的更新包:(url, name)。
///
/// 规则:名字匹配当前平台(`linx-agent[版本段][平台后缀].<平台扩展名>`,
/// 版本段可选——2026-12-18 起发布资产名不含版本号)。**新旧比较不再看资产
/// 名**(发布名无版本;历史名里的时间戳也只是同名同版本的重复产物),
/// 由调用方从 release tag 解析出编译时间戳传入 `tag_ts`,与当前版本比较。
/// 多个匹配优先带本机架构后缀的变体(如 `-windows-amd64`),无后缀包只作
/// 兜底(历史发布/本地包格式;下载后的映像头校验是第二道防线)。
fn pick_asset<'a>(
    cur_ts: u64,
    tag_ts: u64,
    assets: &[(&'a str, &'a str)],
) -> Option<(&'a str, &'a str)> {
    if tag_ts <= cur_ts {
        return None;
    }
    let plat = platform_asset_tag();
    let arch = arch_asset_tag();
    let explicit_tag = format!("{plat}-{arch}");
    let mut best: Option<(&str, &str, bool)> = None;
    for (name, url) in assets {
        if name.is_empty() || url.is_empty() || !asset_matches_platform(name) {
            continue;
        }
        // setup 安装包不用于自更新(免安装包优先;NSIS 装的入口自己会搬迁)。
        if name.to_lowercase().contains("-setup") {
            continue;
        }
        let explicit_arch = name.to_lowercase().contains(&explicit_tag);
        let better = match best.as_ref() {
            None => true,
            Some((_, _, b_explicit)) => explicit_arch && !*b_explicit,
        };
        if better {
            best = Some((url, name, explicit_arch));
        }
    }
    best.map(|(url, name, _)| (url, name))
}

/// 处理配置的更新地址:GitHub Releases / CNB Releases 页面地址 → 查最新发布
/// 挑当前平台资产下载;普通 URL → 直接下载。返回候选(无新版返回 Ok(None))。
///
/// GitHub 路径允许「暂时查不到(API 限流/断网)」降级为 Ok(None)还是报错?
/// —— 报错:用户显式点了「检查更新」,静默的 None 会显示「已是最新版本」,
/// 掩盖网络问题;托盘静默检查那边自己把 Err 当「无更新」处理。
/// 例外:线上有本平台资产但都不比当前新(NO_NEWER_SENTINEL)不是故障,
/// 是「已是最新」的正常结论,由 check_for_update 转成 Ok(None)。
pub fn resolve_update_from_url(
    url: &str,
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<Option<Candidate>, String> {
    match resolve_update_probe(url, proxy, token) {
        // GitHub/CNB 页面地址:探测已挑好资产,下载它。
        Ok(Some((asset_url, asset_name, kind, _ts))) => {
            let mut c = download_update(&asset_url, proxy, token)?;
            c.source = format!("{kind}: {asset_name}");
            Ok(Some(c))
        }
        // 已是最新。
        Ok(None) => Ok(None),
        // 探测不支持(普通直链)= 探测即下载,退回旧行为直接下载整个 URL。
        Err(e) if e.starts_with(PROBE_UNSUPPORTED_SENTINEL) => {
            download_update(url, proxy, token).map(Some)
        }
        Err(e) => Err(e),
    }
}

/// 轻量探测线上最新版本(不下载):解析更新源地址,挑出当前平台的资产,
/// 返回 (资产 URL, 资产名, 来源标签, 版本时间戳)。无新版返回 Ok(None)。
///
/// 与 [`resolve_update_from_url`] 的差别:只查元数据(GitHub API / CNB 页面
/// 数据都是几 KB 的请求,秒回),不触发几十 MB 的资产下载——「检查更新」
/// 先用它快速给出结论,发现新版本再由调用方决定何时下载。
///
/// 版本时间戳 = **release tag 的编译时间**(`latest_asset`/`cnb_web_latest_asset`
/// 内部已从 tag 解析过,顺手带回;2026-12-18 起发布资产名不含版本号,名字里
/// 解析时间戳的旧逻辑只作历史资产的兜底)。普通直链没有独立的元数据接口,
/// 探测 = 下载本身:返回带 [`PROBE_UNSUPPORTED_SENTINEL`] 前缀的 Err,
/// `resolve_update_from_url` 据此退回直接下载(调用方也可据此走「一步到位」路径)。
pub fn resolve_update_probe(
    url: &str,
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<Option<(String, String, &'static str, u64)>, String> {
    if is_github_releases_url(url) {
        let api = github_api_url(url);
        let (asset_url, asset_name, (tag_ts, _)) = latest_asset(&api, proxy, token)?;
        Ok(Some((asset_url, asset_name, "GitHub Release", tag_ts)))
    } else if is_cnb_releases_url(url) {
        // 令牌可选:公开仓库的页面数据与资产下载都匿名可用(实测 307→200
        // 拿全量 release JSON、`/-/releases/download/...` 直接 200/206)。
        // 配了令牌优先走 api.cnb.cool(私有仓库只有这条路),失败退回网页
        // 通道;没配令牌直接走网页通道,不再报「需要访问令牌」。
        let (asset_url, asset_name, tag_ts) = cnb_resolve_with_fallback(url, proxy, token)?;
        Ok(Some((asset_url, asset_name, "CNB Release", tag_ts)))
    } else {
        // 普通直链:没有独立元数据,探测即下载——哨兵标记「不支持探测」,
        // 由 resolve_update_from_url 退回直接下载,不算查询故障。
        Err(format!(
            "{PROBE_UNSUPPORTED_SENTINEL}该地址不支持版本探测,直接下载"
        ))
    }
}

/// CNB 最新版本解析:配了令牌先走 REST API(私有仓库只有这条路),API 失败
/// (401/网络/无资产)再退网页通道;没配令牌直接走网页通道。
/// 返回 (资产 URL, 资产名, release tag 的版本时间戳)。
fn cnb_resolve_with_fallback(
    page_url: &str,
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<(String, String, u64), String> {
    let has_token = token.map(str::trim).filter(|s| !s.is_empty()).is_some();
    if has_token {
        let api = cnb_api_url(page_url);
        match latest_asset(&api, proxy, token) {
            Ok((url, name, (ts, _))) => return Ok((url, name, ts)),
            Err(api_err) => {
                // API 通道失败(私有仓库令牌失效/网络问题),退网页通道兜底;
                // 网页也失败时两边错误一起报。
                if let Ok(triple) = cnb_web_latest_asset(page_url, proxy) {
                    return Ok(triple);
                }
                return Err(api_err);
            }
        }
    }
    cnb_web_latest_asset(page_url, proxy)
}

/// CNB 网页数据通道解析最新 release(匿名可用,无需令牌):
/// 请求 releases **列表页** HTML,页面内嵌
/// `<script id="__NEXT_DATA__" type="application/json">` 的 SSR 数据,其中
/// `props.pageProps.initialState.slug.repo.index.releasesInfo` =
/// {releases[], release_count, tag_count},每条 release 带 snake_case 的
/// `tag_ref` / `assets[]`(name + path + size_in_byte;注意详情页是
/// camelCase,两套结构并存,这里只用列表页)。资产下载 URL 直接拼
/// `https://cnb.cool<path>`(该下载链匿名可用,实测 307 →
/// asset.cnb.cool 预签名地址)。
///
/// 用列表页而非 latest 详情页的理由:被中断的发布(如 CI 取消)会留下
/// assets 为空的 release 占住 latest,详情页一条数据就会误报「没有产物」;
/// 列表页一次拿到全部 release,从最新一条**带平台资产**的挑,天然跳过空
/// release,也顺带覆盖 CI 尚未传完产物的窗口期。列表按发布时间新→旧排列。
///
/// 走这条路的理由:CNB 的 REST API(api.cnb.cool)对匿名请求一律 401
/// (公开仓库也如此),而页面/下载链不设卡;页面被改版时 API 通道
/// (配令牌)仍是兜底。资产挑选/NO_NEWER 逻辑复用(格式与 `latest_asset`
/// 对齐:assets[].name → (name, url) 列表)。
/// 返回 (资产 URL, 资产名, release tag 的版本时间戳)。
fn cnb_web_latest_asset(
    page_url: &str,
    proxy: Option<&str>,
) -> Result<(String, String, u64), String> {
    let cur_ts = current_build_ts();
    // 拿 releases 列表页 HTML(`.../releases` 本身就是列表;裸仓库地址补路径)。
    let u = page_url.trim().trim_end_matches('/');
    let list_url = if u.ends_with("/-/releases") || u.ends_with("/-/releases/latest") {
        u.trim_end_matches("/latest").to_string()
    } else {
        // owner/repo 裸仓库地址同样指向 release 列表页。
        format!("{u}/-/releases")
    };
    let client = proxy_blocking_client(30, proxy)?;
    let resp = client
        .get(&list_url)
        .header("User-Agent", format!("{APP_BIN_NAME}-updater"))
        .header("Accept", "text/html")
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("访问 CNB release 页面失败: {e}"))?;
    let html = resp
        .text()
        .map_err(|e| format!("读取 CNB release 页面失败: {e}"))?;
    let data = cnb_next_data(&html)
        .ok_or_else(|| "CNB release 页面里没有 __NEXT_DATA__ 数据(页面可能改版)".to_string())?;
    let releases = data
        .pointer("/props/pageProps/initialState/slug/repo/index/releasesInfo/releases")
        .and_then(|a| a.as_array())
        .ok_or_else(|| "CNB 页面数据里没有 release 列表(页面可能改版)".to_string())?;
    // 列表页是 snake_case(tag_ref/size_in_byte),详情页是 camelCase——只用列表页。
    // **逐 release 处理**(2026-12-18 起资产名不含版本号,版本从各自 tag_ref
    // 解析,不能再把所有 release 的资产摊平混在一起):按列表顺序(新→旧)
    // 找第一条**带本平台资产**的 release,用它的 tag_ref 解析版本时间戳,
    // 在该 release 的资产里挑本平台的更新包。
    let mut saw_platform_asset = false;
    for rel in releases {
        let Some(assets) = rel.get("assets").and_then(|a| a.as_array()) else {
            continue;
        };
        let list: Vec<(&str, &str)> = assets
            .iter()
            .filter_map(|a| {
                let name = a.get("name").and_then(|v| v.as_str())?;
                let path = a.get("path").and_then(|v| v.as_str())?;
                // path 是站点绝对路径(/owner/repo/-/releases/download/...),拼站点根。
                path.starts_with('/').then(|| (name, path))
            })
            .collect();
        if list.iter().any(|(name, _)| asset_matches_platform(name)) {
            saw_platform_asset = true;
        } else {
            // 空资产/没有本平台资产:被中断的发布占住 latest 时跳过它继续往前翻。
            if !list.is_empty() {
                continue;
            }
            continue;
        }
        let tag_ref = rel.get("tag_ref").and_then(|v| v.as_str()).unwrap_or("");
        let Some(tag_ts) = tag_build_ts(tag_ref) else {
            continue; // tag 无版本号(异常 release),看下一条
        };
        if tag_ts <= cur_ts {
            // 这条不比当前新:列表按新→旧排,后面只会更旧——直接按"已是最新"收。
            return Err(format!("{NO_NEWER_SENTINEL}线上版本不比当前版本新"));
        }
        if let Some((path, name)) = pick_asset(cur_ts, tag_ts, &list) {
            return Ok((format!("https://cnb.cool{path}"), name.to_string(), tag_ts));
        }
    }
    if saw_platform_asset {
        Err(format!("{NO_NEWER_SENTINEL}线上版本不比当前版本新"))
    } else {
        Err("线上没有当前平台的更新产物".to_string())
    }
}

/// 从 CNB 页面 HTML 里提取 `__NEXT_DATA__` 的 JSON(SSR 数据通道)。
/// 定位含 `id="__NEXT_DATA__"` 的 script 标签体(属性顺序可能有出入,直接搜
/// id 值再取其后第一个 `>` 与 `</script>` 之间),解析失败返回 None。
fn cnb_next_data(html: &str) -> Option<serde_json::Value> {
    let marker = "__NEXT_DATA__";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let gt = rest.find('>')?;
    let body = &rest[gt + 1..];
    let end = body.find("</script>")?;
    serde_json::from_str(body[..end].trim()).ok()
}

/// CNB 镜像更新源(GitHub 失败时自动模式的兜底;与内置 GitHub 默认源是
/// 同一项目,CI 把 main/tags/产物同步过去,见 .github/workflows/sync-cnb.yml
/// 与 release.yml 的 sync-cnb job)。
pub(crate) fn default_cnb_update_url() -> &'static str {
    "https://cnb.cool/allon2-2026/linx-agent/-/releases"
}

/// 内置默认 GitHub 更新源(自动模式的默认/GitHub 模式/自定义留空的兜底)。
pub(crate) fn default_github_update_url() -> &'static str {
    "https://github.com/allon2/linx-agent/releases"
}

/// 更新源模式(配置 `update.source` / GUI「更新源」下拉)。
///
/// - `Auto`(缺省:`None`/空/未识别值):GitHub 优先,查询/下载失败自动转
///   CNB 镜像;显式填了 URL 时以 URL 为准(是 GitHub Releases 地址则保留
///   回退,其余不回退)——与「下拉框出现之前只有 url 字段」的老配置完全兼容。
///   老配置存过的 `custom` 与 Auto 的解析分支本就相同(URL 原值 + GitHub
///   地址保留回退),选项删除后 parse 把 `custom` 归入 Auto,行为零变化。
/// - `Github`:只用内置 GitHub Releases 地址,失败不回退(排除 CNB 因素排查)。
/// - `Cnb`:只用内置 CNB 镜像地址(匿名即可用,令牌可选),没有第二跳。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSource {
    Auto,
    Github,
    Cnb,
}

impl UpdateSource {
    /// 从配置/表单字符串解析;`None`/空/未识别值都回退 `Auto`(老配置无
    /// `source` 字段 = 自动模式)。大小写不敏感,容忍首尾空白。
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) if v.eq_ignore_ascii_case("github") => Self::Github,
            Some(v) if v.eq_ignore_ascii_case("cnb") => Self::Cnb,
            // `custom` 是已删除的旧选项,与 Auto 行为等价,归 Auto。
            _ => Self::Auto,
        }
    }
}

/// 按模式解析出实际使用的下载地址与「失败后是否回退 CNB 镜像」。
/// 返回 `(url, allow_fallback)`;`check_for_update` 据此发起请求与容灾。
fn resolve_source(source: UpdateSource, url: Option<&str>) -> (String, bool) {
    // 自定义地址:trim 后非空才算填了(表单空串与 None 同义)。
    let custom = url.map(str::trim).filter(|s| !s.is_empty());
    match source {
        // GitHub 模式:忽略 URL 字段,固定内置地址,不回退。
        UpdateSource::Github => (default_github_update_url().to_string(), false),
        // CNB 模式:同上,固定内置镜像(匿名网页通道可用,令牌可选)。
        UpdateSource::Cnb => (default_cnb_update_url().to_string(), false),
        // 自动模式:填了 URL 以 URL 为准(原值,GitHub 地址保留回退——与老
        // 行为/已删的 custom 选项一致),否则内置 GitHub + 回退。
        UpdateSource::Auto => match custom {
            Some(u) => (u.to_string(), should_fallback_to_cnb(u)),
            None => (default_github_update_url().to_string(), true),
        },
    }
}

/// 自动模式判定:该 URL 失败后是否应转 CNB 镜像重试。
/// GitHub Releases 地址(含留空 = 内置默认的语义,由调用方先补默认)→ 是;
/// 显式 CNB 地址(已在镜像上,没有第二跳)与普通直链 → 否。
fn should_fallback_to_cnb(url: &str) -> bool {
    is_github_releases_url(url)
}

/// 检查更新:先查本地目录,再按更新源模式请求,返回比当前新的候选。
///
/// 本地有更新的编译产物时优先用本地(不依赖网络);否则按 `source` 模式解析
/// 实际地址(`resolve_source`):
/// - `Auto`(缺省)/`Custom`:URL 字段原值(留空 = 内置 GitHub 地址)——
///   GitHub Releases 页面地址调 API 查最新发布、按平台挑资产、按资产名里的
///   编译时间预筛再下载;CNB Releases 页面地址走 CNB 通道(配令牌走 REST API,
///   无令牌走匿名网页数据通道);普通直链直接下载(仅 CNB 域名附带令牌)。
/// - `Github`/`Cnb`:忽略 URL 字段,固定内置地址(GitHub / CNB 镜像)。
/// `url` 为空/下载失败不影响本地检测。
///
/// **自动回退(GitHub → CNB 容灾)**:`Auto`/`Custom` 模式下 URL 解析为
/// GitHub Releases 地址时,GitHub 查询/下载失败(网络不通/限流/5xx/下载损坏)
/// 自动转 CNB 镜像重试一遍;GitHub 返回「已是最新」(NO_NEWER)不转——那是源
/// 的正常结论,没有新版本,转 CNB 只会白等一次超时。CNB 也失败时两边错误一起
/// 报(用户能看到 GitHub 挂了之外的真实原因)。`Github`
/// 模式不回退(排除 CNB 因素排查);`Cnb` 模式本身就在镜像上,没有第二跳。
///
/// `proxy` 为检查/下载走的出站代理(http/https/socks5,已做 `${ENV}` 插值;
/// 留空直连)——GitHub 在部分网络环境直连不通,由用户在设置里配置。
/// `token` 为更新源访问令牌(可选:CNB 公开仓库匿名可用,令牌只用于私有
/// 仓库或 API 通道优先;支持 `${ENV}` 插值)。
pub fn check_for_update(
    source: UpdateSource,
    url: Option<&str>,
    dirs: &[PathBuf],
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<Option<Candidate>, String> {
    let mut errors: Vec<String> = Vec::new();
    if let Some(c) = find_local_update(dirs) {
        return Ok(Some(c));
    }
    let (u, allow_fallback) = resolve_source(source, url);
    match resolve_update_from_url(&u, proxy, token) {
        Ok(c) => return Ok(c),
        // 「线上版本不比当前新」= 已是最新(正常结论),不是查询故障。
        Err(e) if e.starts_with(NO_NEWER_SENTINEL) => return Ok(None),
        Err(e) => {
            // 自动容灾:GitHub 源失败 → 转 CNB 镜像重试(见函数注释)。
            if allow_fallback {
                errors.push(format!("GitHub: {e}"));
                match resolve_update_from_url(default_cnb_update_url(), proxy, token) {
                    // CNB 可达且无新版 → 同样视为「已是最新」(CI 同步延迟
                    // 只有分钟级;此时 GitHub 挂了而 CNB 正常,这个结论
                    // 比"检查失败"更接近事实)。
                    Ok(c) => return Ok(c),
                    Err(e2) if e2.starts_with(NO_NEWER_SENTINEL) => return Ok(None),
                    Err(e2) => errors.push(format!("CNB 镜像: {e2}")),
                }
            } else {
                errors.push(e);
            }
        }
    }
    if errors.is_empty() {
        Ok(None)
    } else {
        Err(errors.join("; "))
    }
}

/// 轻量检查更新(不下载)的结果:发现的新版本待办。
#[derive(Debug, Clone)]
pub struct ProbeHit {
    /// 新版本编译时间戳(本地候选 = 包内标记;线上候选 = 资产名里的时间戳)。
    pub build_ts: u64,
    /// 来源描述("GitHub Release: <资产名>" / 本地目录)。
    pub source: String,
    /// 待下载的资产 URL;**空串 = 本地已有包,无需下载**(菜单直接亮
    /// 「重启更新版本」)。
    pub asset_url: String,
}

/// 轻量检查更新(不下载):先扫本地目录,再按更新源模式**只查版本元数据**,
/// 返回待办([`ProbeHit`])。
///
/// 与 [`check_for_update`] 的差别:线上路径走 [`resolve_update_probe`](几 KB
/// 元数据请求,秒回),不做几十 MB 的资产下载——托盘「检查更新」/静默检查用
/// 它快速给出结论,发现新版本后立即弹提示,下载转后台进行
/// ([`download_update`] 的停滞看门狗保证慢链路也能下完)。
pub fn probe_for_update(
    source: UpdateSource,
    url: Option<&str>,
    dirs: &[PathBuf],
    proxy: Option<&str>,
    token: Option<&str>,
) -> Result<Option<ProbeHit>, String> {
    let _ = (proxy, token); // 探测本身已用;下载由调用方用原参数发起
    // 本地已下载的包优先(与 check_for_update 同语义)。
    if let Some(c) = find_local_update(dirs) {
        return Ok(Some(ProbeHit {
            build_ts: c.build_ts,
            source: c.source,
            asset_url: String::new(),
        }));
    }
    let (u, allow_fallback) = resolve_source(source, url);
    let mut errors: Vec<String> = Vec::new();
    match resolve_update_probe(&u, proxy, token) {
        Ok(Some((asset_url, asset_name, kind, ts))) => {
            return Ok(Some(ProbeHit {
                // 版本时间戳优先取探测带回的 release tag 值(2026-12-18 起资产
                // 名不含版本号);tag 值异常(0)时退回从资产名解析——兼容
                // 历史带版本段资产与手工发布的包。
                build_ts: if ts > 0 {
                    ts
                } else {
                    probe_ts_from_name(&asset_name)?
                },
                source: format!("{kind}: {asset_name}"),
                asset_url,
            }));
        }
        Ok(None) => return Ok(None),
        // 「线上版本不比当前新」= 已是最新(正常结论),不是查询故障。
        Err(e) if e.starts_with(NO_NEWER_SENTINEL) => return Ok(None),
        Err(e) => {
            // 自动容灾:GitHub 源失败 → 转 CNB 镜像重试(语义同 check_for_update)。
            if allow_fallback {
                errors.push(format!("GitHub: {e}"));
                match resolve_update_probe(default_cnb_update_url(), proxy, token) {
                    Ok(Some((asset_url, asset_name, kind, ts))) => {
                        return Ok(Some(ProbeHit {
                            build_ts: if ts > 0 {
                                ts
                            } else {
                                probe_ts_from_name(&asset_name)?
                            },
                            source: format!("{kind}: {asset_name}"),
                            asset_url,
                        }));
                    }
                    Ok(None) => return Ok(None),
                    Err(e2) if e2.starts_with(NO_NEWER_SENTINEL) => return Ok(None),
                    Err(e2) => errors.push(format!("CNB 镜像: {e2}")),
                }
            } else {
                errors.push(e);
            }
        }
    }
    if errors.is_empty() {
        Ok(None)
    } else {
        Err(errors.join("; "))
    }
}

/// 从资产名解析版本时间戳(探测结果给 UI 显示版本号用)。
/// 资产名 = `<bin>-<mm>.<数字>[平台后缀]<扩展名>`,数字段即编译时间。
/// 仅作兜底:2026-12-18 起发布资产名不含版本号,主路径版本来自 release tag
/// (probe_for_update 优先用探测带回的 tag 时间戳,只在它缺失时走到这里)。
#[allow(dead_code)]
fn probe_ts_from_name(asset_name: &str) -> Result<u64, String> {
    let prefix = format!("{APP_BIN_NAME}-{}", version_prefix());
    let lower = asset_name.to_lowercase();
    let digits: String = lower[prefix.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits
        .parse::<u64>()
        .map_err(|_| format!("资产名里没有版本时间戳: {asset_name}"))
}

/// 应用更新:用候选替换正在运行的版本,然后重启。
///
/// 新约定下常驻运行文件就是带版本号的候选(运行版本 = 更新包合一):
/// - **运行版本带版本号**(常态):候选不在 exe 目录时先复制为 exe 目录的
///   带版本号常驻包(下载暂存在 `update\` 子目录,见 `apply_update_versioned`);
///   刷新启动入口 `linx-agent.exe` = 新版本(Windows 下被锁则先改名 `.old`
///   腾路径;保证快捷方式下次启动即新版)→ **直接 spawn 候选包**(它就是新的
///   常驻文件)→ 退出。旧常驻文件运行中被锁,留给新进程下次启动按「编译时间
///   更旧」清理。
/// - **运行版本不带版本号**(入口搬迁失败的兜底):走旧的改名/复制流程——
///   旧 exe 改名 `.old` → 候选复制为不带版本号 `linx-agent.exe`(成为新的入口)
///   → 删除候选原文件 → spawn 新入口。
///
/// spawn 都带 `--restart-wait-ms 2500`(等旧进程退出释放端口/互斥体/文件锁
/// ——退出流程里托盘隐藏 + AppHandle::exit 有最长 2 秒兜底睡眠,1.5s 等不到,
/// 接班进程会抢锁失败退化成"唤醒已有窗口"或 serve 绑端口失败)+ `--from`
/// (候选目录继续作为扫描位置)。成功时进程退出不返回;失败返回 Err(旧 exe 已还原)。
pub fn apply_update_and_restart(
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    // 最后一道防线:本地扫描的候选也可能架构不对(手工拷错文件/旧版扫描
    // 记录),换文件前再验一次——换文件中途发现就要还原,入口可能已被刷。
    if !arch_matches(&candidate.path) {
        return Err(format!(
            "更新包与本机架构不匹配,已取消安装:{}",
            candidate.path.display()
        ));
    }
    let exe = current_exe().map_err(|e| format!("取自身路径失败: {e}"))?;
    if !running_versioned() {
        apply_update_unversioned(exe, candidate, app)
    } else {
        apply_update_versioned(exe, candidate, app)
    }
}

/// 常态:运行版本带版本号。刷新入口 + 直接 spawn 候选包。
///
/// 候选不在 exe 目录(下载暂存在 `update\` 子目录、local_dir 等外部位置)时,
/// 先**复制为 exe 目录的带版本号常驻包**再 spawn——常驻运行版本必须落在启动
/// 目录(约定:运行版本 = 更新包合一,接班进程的清理/扫描推导都基于它);
/// 复制失败退回直接 spawn 原候选(能装上,只是暂存文件换个清理时机)。
/// 候选已在 exe 目录(postbuild 产物/上次的常驻包)则直接 spawn 不复制。
fn apply_update_versioned(
    exe: PathBuf,
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    // 先 spawn 候选包:它就是新的常驻文件(运行版本 = 更新包合一)。注意不能
    // spawn 旧运行文件——那会把旧版本再拉起来。spawn 成功前**不碰入口**:
    // 顺序反了的话 spawn 失败(如架构不匹配报 216)入口已被刷成坏包。
    // --from 仍传原始候选路径:接班进程记住它的目录作扫描位置(update 子目录
    // 与外部目录里的暂存包由启动清理按「已消费」删除)。
    let mut spawn_path = candidate.path.clone();
    let exe_dir = exe.parent();
    let in_exe_dir = exe_dir.map(|d| candidate.path.parent() == Some(d)).unwrap_or(false);
    if !in_exe_dir {
        if let Some(d) = exe_dir {
            let dest = d.join(versioned_package_name(candidate.build_ts));
            // 同名已被占用(恰有同版本实例在跑)时 copy 失败:那份文件就是
            // 同一版本,直接 spawn 它等价。
            match std::fs::copy(&candidate.path, &dest) {
                Ok(_) => spawn_path = dest,
                Err(_) if dest.is_file() => spawn_path = dest,
                Err(_) => {} // 其他失败:退回 spawn 原候选,别拦着更新。
            }
        }
    }
    spawn_successor(&spawn_path.to_string_lossy(), candidate)?;
    // 入口 linx-agent.exe 在运行文件同目录;刷新失败不阻断更新(仅影响下次
    // 快捷方式启动的版本,常驻已是新版)。
    if let Some(entry) = exe_dir.map(|d| d.join(format!("{APP_BIN_NAME}.exe"))) {
        let _ = refresh_entry_exe(&entry, candidate);
    }
    finish_update_exit(app)
}

/// 刷新启动入口 exe 为新版本(尽力而为):
/// - 入口不存在(cargo clean 等删掉了)→ 直接复制重建;
/// - 存在 → 先直接覆盖,被锁(旧版入口实例在跑)则改名 `.old` 腾路径再复制,
///   复制失败把旧入口改回来。
#[cfg(windows)]
fn refresh_entry_exe(entry: &Path, candidate: &Candidate) -> Result<(), String> {
    if !entry.is_file() {
        return std::fs::copy(&candidate.path, entry)
            .map(|_| ())
            .map_err(|e| format!("重建启动入口失败: {e}"));
    }
    if std::fs::copy(&candidate.path, entry).is_ok() {
        return Ok(());
    }
    let old = entry.with_extension(format!("exe.old.{}", candidate.build_ts));
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(entry, &old).is_ok() {
        if std::fs::copy(&candidate.path, entry).is_err() {
            // 复制失败把旧入口改回来,别让入口消失。
            let _ = std::fs::rename(&old, entry);
            return Err("复制新 exe 到启动入口失败(入口保持旧版)".to_string());
        }
    }
    Ok(())
}

/// Unix 版:文件可原子替换,直接写临时文件再 rename。
/// 拼后缀不用 with_extension:入口名可能是 `linx-agent-0.0.<ts>`(带版本号常驻
/// 被刷新为入口的场景)或无扩展名,with_extension 会误替换最后一段。
#[cfg(not(windows))]
fn refresh_entry_exe(entry: &Path, candidate: &Candidate) -> Result<(), String> {
    let mut tmp_os = entry.as_os_str().to_os_string();
    tmp_os.push(".new");
    let tmp = PathBuf::from(tmp_os);
    std::fs::copy(&candidate.path, &tmp).map_err(|e| format!("复制新 exe 失败: {e}"))?;
    std::fs::rename(&tmp, entry).map_err(|e| format!("替换启动入口失败: {e}"))?;
    Ok(())
}

/// spawn 新常驻进程(带等待与来源记录)。**只 spawn 不退出**——收尾(刷入口/
/// 隐藏托盘/退出)由调用方在自己流程里做,保证 spawn 失败时入口等文件未被改动。
/// 等待 2500ms:本进程退出流程有最长 2 秒兜底睡眠(托盘隐藏等待),接班进程
/// 要等它彻底退干净(互斥体/端口/旧常驻文件的锁全部释放)才能接管 + 清理。
/// spawn 失败返回 Err。
fn spawn_successor(new_exe: &str, candidate: &Candidate) -> Result<(), String> {
    let mut cmd = crate::netinfo::silent_command(new_exe);
    cmd.arg("--restart-wait-ms").arg("2500");
    cmd.arg("--from").arg(&candidate.path);
    if let Err(e) = cmd.spawn() {
        return Err(format!("启动新进程失败: {e}"));
    }
    Ok(())
}

/// 隐藏托盘图标再退出,避免残留"幽灵图标"(鼠标扫过托盘才消失)。
///
/// 不能只 `run_on_main_thread(hide_tray)` + 立即 `process::exit`:那个调用
/// 只是**投递**消息就返回,真正的隐藏要等主线程事件循环下一轮才执行;
/// process::exit 抢在前面,图标就留下。这里用 channel 阻塞等隐藏跑完
/// (托盘 UI 操作必须回主线程,所以是等它而不是直接调)。
fn finish_update_exit(app: Option<&tauri::AppHandle>) -> Result<(), String> {
    if let Some(h) = app {
        let h2 = h.clone();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let sent = h.run_on_main_thread(move || {
            crate::tray::hide_tray(&h2);
            let _ = tx.send(());
        });
        // 投递成功且等到了隐藏完成(最多 2 秒兜底,主线程卡死时不无限等)。
        if sent.is_ok() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
        }
    }
    // 走 AppHandle::exit:触发 Tauri 的正常退出流程(清理托盘/菜单/窗口资源)。
    // request_exit 是向事件循环投递退出请求,事件循环会先跑完 RunEvent::Exit
    // 回调(tauri 内部 cleanup_before_exit 会清掉托盘图标),再结束进程;
    // 直接 std::process::exit 会跳过这些清理,托盘图标残留到下次鼠标扫过。
    if let Some(h) = app {
        h.exit(0);
        // exit 内部是异步投递,极端情况下事件循环可能不响应;2 秒后强退兜底。
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    std::process::exit(0);
}

/// 兜底:运行版本是不带版本号的 `linx-agent.exe`(入口自搬迁失败等场景)。
/// 保留旧版换文件流程:旧 exe 改名 `.old` → 候选复制为运行版本 → 删除候选
/// 原文件 → spawn 运行版本。失败时旧 exe 已还原。
#[cfg_attr(windows, allow(unused_mut))]
fn apply_update_unversioned(
    exe: PathBuf,
    candidate: &Candidate,
    app: Option<&tauri::AppHandle>,
) -> Result<(), String> {
    #[cfg(windows)]
    let old_path: Option<PathBuf> = {
        // Windows:运行中的 exe 不能覆盖,先改名腾出路径。
        let old = exe.with_extension(format!("exe.old.{}", candidate.build_ts));
        // 上次更新残留的 .old 同名时先删(改过名的旧 exe 不再被锁定)。
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).map_err(|e| format!("改名旧 exe 失败: {e}"))?;
        if let Err(e) = std::fs::copy(&candidate.path, &exe) {
            // 复制失败要把旧 exe 改回来,别让应用直接没了。
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("复制新 exe 失败: {e}"));
        }
        Some(old)
    };
    #[cfg(not(windows))]
    let old_path: Option<PathBuf> = {
        // Unix:运行中的文件可直接原子替换(写临时文件再 rename)。
        // 拼后缀不用 with_extension(入口名带点会被误替换,同 refresh_entry_exe);
        // clone:exe 后面 spawn_successor 还要用。
        let mut tmp_os = exe.clone().into_os_string();
        tmp_os.push(".new");
        let tmp = PathBuf::from(tmp_os);
        std::fs::copy(&candidate.path, &tmp).map_err(|e| format!("复制新 exe 失败: {e}"))?;
        std::fs::rename(&tmp, &exe).map_err(|e| format!("替换 exe 失败: {e}"))?;
        None
    };
    // 删除带版本号的候选文件(下载的临时文件也一并清理):
    // 「只保留文件名没有版本号的」成为正在运行的正式版本。
    let _ = std::fs::remove_file(&candidate.path);
    let spawned = spawn_successor(&exe.to_string_lossy(), candidate);
    if spawned.is_err() {
        // 拉起失败:还原旧 exe,报错(应用本体没坏)。
        #[cfg(windows)]
        if let Some(old) = old_path {
            let _ = std::fs::remove_file(&exe);
            let _ = std::fs::rename(&old, &exe);
        }
        #[cfg(not(windows))]
        let _ = old_path;
        return spawned;
    }
    finish_update_exit(app)
}

/// 清理更新残留(exe 目录 + 其 `update` 下载子目录 + extra_dir):
/// - `agent*.old.*` / `*.tmp`(Windows 换文件时的旧版本墓碑、下载临时文件);
/// - 编译时间不大于当前版本的带版本号产物(已被消费/过期的更新包);
/// - 旧名不带版本号的入口 exe(旧版 cargo 产物)。
///
/// 编译时间更新的带版本号产物是待安装的更新包,**保留**。
/// `extra_dir` 是配置的 `update.local_dir`(用户自设的下载/扫描目录)——
/// 下载落盘的规范包消费后也留在这里,不纳入清理会越积越多。
/// 另外清理旧版运行目录 `~\.agent-gateway\app\`(旧状态文件 update-scan.json
/// 直接删除——扫描目录记忆机制已废弃;整目录删除,新版常驻文件在启动目录)。
///
/// 在**单实例接管成功之后**调用:更新接班的进程此刻旧实例已退出,
/// 旧常驻文件的锁已释放,过时版本一次删净(清理放在 acquire 之前时,
/// 旧文件还被旧实例锁着,只能靠"下次启动"再删,永远慢一拍)。
pub fn cleanup_old_files(extra_dir: Option<&str>) {
    cleanup_legacy_app_dir();
    let Ok(exe) = current_exe() else { return };
    let cur_ts = current_build_ts();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = exe.parent() {
        let d = d.to_path_buf();
        dirs.push(d.clone());
        // 下载暂存子目录:消费后的下载包(update/<带版本号包>)按「已消费」
        // 删除,不纳入清理会越积越多。
        let dl = download_dir(&d);
        if !dirs.contains(&dl) {
            dirs.push(dl);
        }
    }
    if let Some(d) = extra_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
    {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p == exe || !p.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            // 新名(linx-agent*)与旧名(agent*)都算自家产物:旧名是改名前
            // 遗留,全部按墓碑/过期包清理;新名只在墓碑或已被消费时清理。
            let looks_agent =
                name.starts_with(APP_BIN_NAME) || is_legacy_artifact_name(&name);
            let is_tombstone = looks_agent
                && (name.contains(".old") || name.ends_with(".tmp") || name.contains(".download.tmp"));
            // 已消费 = 带版本号且编译时间不比当前新(旧名产物天然属于此类:
            // 新版总是编译时间更新,旧名包不会误删待安装的新名更新包)。
            let is_consumed = looks_agent
                && is_versioned_exe_name(&name)
                .then(|| read_build_stamp(&p))
                .flatten()
                .map(|ts| ts <= cur_ts)
                .unwrap_or(false);
            // 旧名不带版本号的入口 exe(旧版 cargo 产物/快捷方式目标)也清理:
            // 新版入口叫 linx-agent.exe,旧 agent.exe 不再被任何流程引用。
            let is_legacy_entry = is_legacy_artifact_name(&name)
                && name.ends_with(".exe")
                && !name.contains(".old")
                && !name.ends_with(".tmp");
            if is_tombstone || is_consumed || is_legacy_entry {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// 清理旧版运行目录 `~\.linx-agent\app\`(或迁移前的 `~\.agent-gateway\app\`):
/// 旧状态文件 update-scan.json 直接删除(扫描目录记忆机制已废弃——它会把
/// 开发目录永久带进扫描范围),删掉旧常驻 agent.exe 与带版本号产物,
/// 最后删除空目录。每次启动尽力而为、静默失败(文件被旧实例锁定时
/// 下下次启动再试)。
fn cleanup_legacy_app_dir() {
    let app_dir = runtime_dir();
    if !app_dir.is_dir() {
        return;
    }
    // 旧状态文件直接删(不再迁移:记忆扫描目录的机制已移除)。
    let _ = std::fs::remove_file(app_dir.join("update-scan.json"));
    // 删旧 exe:常驻 agent.exe(无实例运行时必不锁)+ 带版本号产物 + 墓碑。
    if let Ok(entries) = std::fs::read_dir(&app_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with(LEGACY_BIN_NAME) && name.ends_with(".exe") {
                let _ = std::fs::remove_file(&p);
            } else if name == "update-scan.json" {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    // 目录空了才删;还有别的残留文件时保留目录(下次启动再试)。
    let _ = std::fs::remove_dir(&app_dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编译标记字符串在二进制常量里存在(BUILD_STAMP 的格式契约)。
    /// 时间戳是 14 位本地时间 yyyymmddhhmmss(单调递增,可直接比较大小);
    /// 10 位 unix 秒是旧版本格式,同样允许(旧 exe 也能被识别和比较)。
    #[test]
    fn build_stamp_format() {
        let stamp = crate::BUILD_STAMP;
        assert!(stamp.starts_with("agent-build-ts="));
        let ts: u64 = stamp["agent-build-ts=".len()..]
            .parse()
            .expect("BUILD_STAMP 时间戳应为十进制数字");
        assert!(ts > 1_600_000_000, "时间戳应是合理的编译时间数字");
    }

    /// 读不存在的文件返回 None(不 panic)。
    #[test]
    fn read_missing_file_is_none() {
        assert!(read_build_stamp(Path::new("Z:/no/such/file.exe")).is_none());
    }

    /// 从字节序列解析标记:正常解析、无标记、空数字各一条。
    #[test]
    fn parse_stamp_from_bytes() {
        let ok = b"prefix agent-build-ts=1733300000 trailing";
        assert_eq!(read_build_stamp_from_bytes(ok), Some(1733300000));
        let tail = b"agent-build-ts=123";
        assert_eq!(read_build_stamp_from_bytes(tail), Some(123));
        assert_eq!(read_build_stamp_from_bytes(b"no marker here"), None);
        assert_eq!(read_build_stamp_from_bytes(b"agent-build-ts="), None);
    }

    /// 构造最小 PE 头(e_lfanew 指向 0x80,'PE\0\0' + machine)。
    fn pe_header(machine: u16) -> Vec<u8> {
        let mut d = vec![0u8; 0x86];
        d[0] = b'M';
        d[1] = b'Z';
        d[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        d[0x80..0x84].copy_from_slice(b"PE\0\0");
        d[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        d
    }

    /// 构造最小 ELF 头(64 位小端 + e_machine)。
    fn elf_header(machine: u16) -> Vec<u8> {
        let mut d = vec![0u8; 0x20];
        d[0..4].copy_from_slice(b"\x7fELF");
        d[4] = 2; // ELFCLASS64
        d[5] = 1; // ELFDATA2LSB
        d[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
        d
    }

    /// 构造最小 Mach-O 64 位头(cputype 在偏移 4)。
    fn macho_header(cputype: u32) -> Vec<u8> {
        let mut d = vec![0u8; 16];
        d[0..4].copy_from_slice(&0xFEEDFACFu32.to_le_bytes());
        d[4..8].copy_from_slice(&cputype.to_le_bytes());
        d
    }

    /// 映像架构解析:PE(x64/arm64/x86)、ELF、Mach-O 都认;垃圾字节/坏魔数
    /// 返回 None(放行,不拦)。当前进程架构由 current_image_arch 决定,断言
    /// 「本机架构匹配、其他架构不匹配」用相对关系表达,不写死平台。
    #[test]
    fn image_arch_parsing() {
        let (own, other) = match current_image_arch() {
            ImageArch::X86_64 => (0x8664u16, 0xAA64u16),
            ImageArch::Arm64 => (0xAA64, 0x8664),
            ImageArch::X86 => (0x014C, 0x8664),
        };
        // PE:本机架构认出来且匹配;交叉架构认出来但不匹配。
        assert_eq!(image_arch_from_bytes(&pe_header(own)), Some(current_image_arch()));
        assert!(image_arch_from_bytes(&pe_header(other)).is_some());
        assert_ne!(image_arch_from_bytes(&pe_header(other)), Some(current_image_arch()));
        // PE 签名被截断应返回 None。
        assert_eq!(image_arch_from_bytes(&pe_header(own)[..0x82]), None);
        // ELF / Mach-O 本机架构。
        let elf_own = match current_image_arch() {
            ImageArch::X86_64 => 62u16,
            ImageArch::Arm64 => 183,
            ImageArch::X86 => 3,
        };
        assert_eq!(image_arch_from_bytes(&elf_header(elf_own)), Some(current_image_arch()));
        let macho_own: u32 = match current_image_arch() {
            ImageArch::X86_64 => 0x0100_0007,
            ImageArch::Arm64 => 0x0100_000C,
            ImageArch::X86 => 7,
        };
        assert_eq!(
            image_arch_from_bytes(&macho_header(macho_own)),
            Some(current_image_arch())
        );
        // 大端 Mach-O(字节序反转魔数)也能读。
        let mut be = macho_header(macho_own);
        be[0..4].copy_from_slice(&0xCFFAEDFEu32.to_le_bytes());
        be[4..8].copy_from_slice(&macho_own.to_be_bytes());
        assert_eq!(image_arch_from_bytes(&be), Some(current_image_arch()));
        // 识别不了:垃圾/空/纯文本 → None(调用方放行)。
        assert_eq!(image_arch_from_bytes(b"garbage bytes"), None);
        assert_eq!(image_arch_from_bytes(b""), None);
        assert_eq!(image_arch_from_bytes(b"#!/bin/sh\nexit 0\n"), None);
        // MZ 但 PE 偏移越界 → None。
        assert_eq!(image_arch_from_bytes(b"MZ\x00\x00"), None);
    }

    /// arch_matches:本机产物(当前测试进程自身的映像)必匹配——顺带验证
    /// 端到端读文件路径;垃圾文件(解析不出)放行。
    #[test]
    fn arch_matches_self_and_garbage() {
        assert!(arch_matches(
            &std::env::current_exe().expect("测试进程自身路径")
        ));
        let tmp = std::env::temp_dir().join("linx-agent-archtest-garbage.tmp");
        std::fs::write(&tmp, b"not an image").unwrap();
        assert!(arch_matches(&tmp), "解析不出的格式放行");
        let _ = std::fs::remove_file(&tmp);
    }

    /// 带版本号文件名判定:`<bin>-<major.minor>.<数字>[.exe]`(major.minor 读
    /// Cargo.toml 推导,不写死;扩展名按平台——Windows 必带 .exe,Unix 无扩展名、
    /// .exe 的历史包也认;旧名 `agent-*` 与历史前缀的旧包也认,用于把改名前/
    /// 升级前的过期包按已消费清理)。
    #[test]
    fn versioned_name_detection() {
        let mm = version_prefix(); // 如 "0.0."
        let cur = if cfg!(windows) {
            format!("linx-agent-{mm}20261204133025.exe")
        } else {
            format!("linx-agent-{mm}20261204133025")
        };
        assert!(is_versioned_exe_name(&cur));
        assert!(is_versioned_exe_name(&cur.to_uppercase()));
        // 跨平台扩展名兜底:非 Windows 上带 .exe 的同款名也是本应用产物
        // (Windows 规范包被扫到的场景;Windows 上无扩展名不算——其常驻必有 .exe)。
        if cfg!(windows) {
            assert!(!is_versioned_exe_name(&format!(
                "linx-agent-{mm}20261204133025"
            )));
        } else {
            assert!(is_versioned_exe_name(&format!(
                "linx-agent-{mm}20261204133025.exe"
            )));
        }
        // 旧名兼容:已消费的旧更新包仍要能识别出来清理。
        assert!(is_versioned_exe_name("agent-0.0.20261204133025.exe"));
        // 历史前缀(major.minor 已升级)的旧包:通用格式兜底识别。
        assert!(is_versioned_exe_name("linx-agent-9.9.20261204133025.exe"));
        assert!(!is_versioned_exe_name("linx-agent.exe"));
        assert!(!is_versioned_exe_name("agent.exe"));
        assert!(!is_versioned_exe_name(&format!("linx-agent-{mm}abc.exe")));
        assert!(!is_versioned_exe_name(&format!("linx-agent-{mm}")));
        assert!(!is_versioned_exe_name("linx-agent.exe.old.123"));
        // 时间戳段不足 8 位不认(避免把随机名当版本包)。
        assert!(!is_versioned_exe_name("linx-agent-1.2.1234567.exe"));
        // 平台后缀变体:GitHub 发行包统一带平台后缀后,手工下载的发行包
        // 也按带版本号产物识别(异平台安装包仍不认)。
        assert!(is_versioned_exe_name(&format!(
            "linx-agent-{mm}20261213120000-windows-amd64.exe"
        )));
        assert!(is_versioned_exe_name(&format!(
            "linx-agent-{mm}20261213120000-windows-arm64.exe"
        )));
        if !cfg!(windows) {
            // 无扩展名的平台后缀变体(Unix 发行/常驻格式;Windows 上无 .exe 不认)。
            assert!(is_versioned_exe_name(&format!(
                "linx-agent-{mm}20261213120000-macos-arm64"
            )));
            assert!(is_versioned_exe_name(&format!(
                "linx-agent-{mm}20261213120000-linux-amd64"
            )));
        }
        assert!(!is_versioned_exe_name(&format!(
            "linx-agent-{mm}20261213120000-macos-arm64.dmg"
        )));
        // NSIS 安装包:带 -setup 名不算带版本号产物(安装包无编译标记,
        // 不进自更新链)。
        assert!(!is_versioned_exe_name(&format!(
            "linx-agent-{mm}20261213120000-windows-amd64-setup.exe"
        )));
        assert!(is_versioned_exe_file(&PathBuf::from(format!("C:/x/{cur}"))));
        assert!(!is_versioned_exe_file(Path::new("C:/x/linx-agent.exe")));
        assert!(!is_versioned_exe_file(Path::new("C:/x/agent.exe")));
    }

    /// 版本前缀与 Cargo.toml 同源(三段式版本前两段不写死的契约):
    /// version_mm 取 CARGO_PKG_VERSION 前两段,version_string 拼 AGENT_BUILD_TS。
    #[test]
    fn version_prefix_follows_manifest() {
        let pkg = env!("CARGO_PKG_VERSION");
        let mut seg = pkg.split('.');
        let expect = format!("{}.{}.", seg.next().unwrap(), seg.next().unwrap());
        assert_eq!(version_prefix(), expect);
        assert_eq!(crate::version_string(), format!("{}{}", expect, crate::AGENT_BUILD_TS));
        // version_of_ts:候选版本展示也走同一前缀。
        assert_eq!(
            crate::version_of_ts(20_261_212_184_250),
            format!("{expect}20261212184250")
        );
    }

    /// 更新候选名只认新 bin 名的可执行文件(Windows .exe;Unix 无扩展名产物、
    /// 排除 dmg/deb/AppImage 安装包):旧名 agent-0.0.* 不作为更新来源(由
    /// cleanup_old_files 按过期包清理),避免旧包覆盖新名版本。
    #[test]
    fn update_candidate_names() {
        let mm = version_prefix();
        assert!(is_update_candidate_name("linx-agent.exe"));
        assert!(is_update_candidate_name(&format!("linx-agent-{mm}20261204133025.exe")));
        assert!(is_update_candidate_name(&format!("Linx-Agent-{mm}20261204133025.EXE")));
        assert!(!is_update_candidate_name("agent.exe"));
        assert!(!is_update_candidate_name("agent-0.0.20261204133025.exe"));
        assert!(!is_update_candidate_name("notepad.exe"));
        // macOS/Linux 产物无扩展名:常驻包/入口都算候选,安装包不算;
        // Windows 发行包(带 -windows-amd64 后缀)也算候选。
        assert!(is_update_candidate_name(&format!("linx-agent-{mm}20261204133025")));
        assert!(is_update_candidate_name("linx-agent"));
        assert!(is_update_candidate_name(&format!(
            "linx-agent-{mm}20261204133025-windows-amd64.exe"
        )));
        assert!(!is_update_candidate_name(&format!(
            "linx-agent-{mm}20261204133025-macos-arm64.dmg"
        )));
        assert!(!is_update_candidate_name(&format!(
            "linx-agent-{mm}20261204133025-linux-amd64.deb"
        )));
        assert!(!is_update_candidate_name(&format!(
            "linx-agent-{mm}20261204133025-linux-amd64.AppImage"
        )));
        // NSIS 安装包不算更新候选(自更新走免安装包,安装包无编译标记)。
        assert!(!is_update_candidate_name(&format!(
            "linx-agent-{mm}20261204133025-windows-amd64-setup.exe"
        )));
        assert!(!is_update_candidate_name("linx-agent_0.0.1_x64-setup.exe"));
    }

    /// 旧名产物识别:旧入口/旧更新包/墓碑都归入改名遗留,启动时清理。
    #[test]
    fn legacy_artifact_names() {
        assert!(is_legacy_artifact_name("agent.exe"));
        assert!(is_legacy_artifact_name("agent-0.0.20261204133025.exe"));
        assert!(is_legacy_artifact_name("agent.exe.old.123"));
        assert!(is_legacy_artifact_name("agent.exe.download.tmp"));
        assert!(!is_legacy_artifact_name("linx-agent.exe"));
        assert!(!is_legacy_artifact_name("lint.exe"));
    }

    /// 清理 extra_dir(配置的 update.local_dir):过时(编译时间不大于当前)
    /// 的带版本号包删除,比当前新的更新包保留,墓碑删除。在临时目录构造,
    /// 不碰真实启动目录。
    #[test]
    fn cleanup_consumes_stale_packages_in_extra_dir() {
        let mm = version_prefix();
        let cur = current_build_ts();
        let dir = std::env::temp_dir().join(format!(
            "linx-agent-cleanup-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mk = |name: &str, stamp: Option<u64>| -> PathBuf {
            let p = dir.join(name);
            let mut body = b"MZ fake exe body\n".to_vec();
            if let Some(ts) = stamp {
                body.extend_from_slice(format!("agent-build-ts={ts}",).as_bytes());
            }
            std::fs::write(&p, &body).unwrap();
            p
        };
        // 过时包(比当前旧)与墓碑:应被删。
        let stale = mk(&format!("linx-agent-{mm}{}.exe", cur - 1), Some(cur - 1));
        let tomb = mk("linx-agent.exe.old.999", None);
        // 比当前新的包:保留(待安装的更新包)。
        let fresh = mk(&format!("linx-agent-{mm}{}.exe", cur + 1), Some(cur + 1));
        // 与本应用无关的文件:不动。
        let other = mk("readme.txt", None);

        cleanup_old_files(Some(dir.to_str().unwrap()));

        assert!(!stale.exists(), "过时更新包应被清理");
        assert!(!tomb.exists(), "墓碑应被清理");
        assert!(fresh.exists(), "比当前新的更新包应保留");
        assert!(other.exists(), "无关文件不动");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 新约定:常驻运行文件 = 带版本号副本;入口 linx-agent[.exe] 永不被 spawn
    /// 锁定(relocate 的目标名必须带版本号,cargo 才能重写入口)。
    /// 这里验证搬迁目标名的推导逻辑(纯函数部分)。
    #[test]
    fn relocate_dest_name_is_versioned() {
        let dest = PathBuf::from(versioned_package_name(20_261_207_000_000));
        assert!(is_versioned_exe_file(&dest));
        assert!(!is_versioned_exe_file(Path::new("linx-agent.exe")));
        assert!(!is_versioned_exe_file(Path::new("agent.exe")));
    }

    /// GitHub Releases 页面地址识别:页面/latest/尾斜杠认,tag 页与
    /// 非 GitHub 地址不认(releases/tag 是具体版本,没有"最新"语义)。
    #[test]
    fn github_releases_url_detection() {
        assert!(is_github_releases_url(
            "https://github.com/allon2/linx-agent/releases"
        ));
        assert!(is_github_releases_url(
            "https://github.com/allon2/linx-agent/releases/"
        ));
        assert!(is_github_releases_url(
            "https://github.com/allon2/linx-agent/releases/latest"
        ));
        assert!(is_github_releases_url(
            " https://github.com/allon2/linx-agent/releases "
        ));
        assert!(!is_github_releases_url(
            "https://github.com/allon2/linx-agent/releases/tag/v1.2.3"
        ));
        assert!(!is_github_releases_url(
            "https://github.com/allon2/linx-agent"
        ));
        assert!(!is_github_releases_url(
            "https://api.github.com/repos/allon2/linx-agent/releases/latest"
        ));
        assert!(!is_github_releases_url("https://example.com/a/b/releases"));
        assert!(!is_github_releases_url("https://github.com/only-owner/releases"));
    }

    /// API 地址推导:页面/latest 都归一成 repos/<owner>/<repo>/releases/latest。
    #[test]
    fn github_api_url_derivation() {
        assert_eq!(
            github_api_url("https://github.com/allon2/linx-agent/releases"),
            "https://api.github.com/repos/allon2/linx-agent/releases/latest"
        );
        assert_eq!(
            github_api_url("https://github.com/allon2/linx-agent/releases/latest/"),
            "https://api.github.com/repos/allon2/linx-agent/releases/latest"
        );
    }

    /// CNB Releases 页面地址识别:仓库根 / `/-/releases` / `/-/releases/latest`
    /// 都认;插件等更深层路径、tag 页、其他域名不认。
    #[test]
    fn cnb_releases_url_detection() {
        assert!(is_cnb_releases_url("https://cnb.cool/allon2-2026/linx-agent"));
        assert!(is_cnb_releases_url(
            "https://cnb.cool/allon2-2026/linx-agent/"
        ));
        assert!(is_cnb_releases_url(
            "https://cnb.cool/allon2-2026/linx-agent/-/releases"
        ));
        assert!(is_cnb_releases_url(
            "https://cnb.cool/allon2-2026/linx-agent/-/releases/latest"
        ));
        assert!(is_cnb_releases_url(
            " https://cnb.cool/allon2-2026/linx-agent/-/releases/latest "
        ));
        assert!(!is_cnb_releases_url(
            "https://cnb.cool/allon2-2026/linx-agent/-/releases/tag/v1"
        ));
        assert!(!is_cnb_releases_url("https://cnb.cool/only-owner"));
        assert!(!is_cnb_releases_url(
            "https://cnb.cool/allon2-2026/linx-agent/-/git/tree/main"
        ));
        assert!(!is_cnb_releases_url(
            "https://api.cnb.cool/allon2-2026/linx-agent/-/releases/latest"
        ));
        assert!(!is_cnb_releases_url(
            "https://github.com/allon2/linx-agent/releases"
        ));
    }

    /// CNB API 地址推导:仓库根 / releases 页 / latest 都归一成
    /// api.cnb.cool/<owner>/<repo>/-/releases/latest。
    #[test]
    fn cnb_api_url_derivation() {
        assert_eq!(
            cnb_api_url("https://cnb.cool/allon2-2026/linx-agent"),
            "https://api.cnb.cool/allon2-2026/linx-agent/-/releases/latest"
        );
        assert_eq!(
            cnb_api_url("https://cnb.cool/allon2-2026/linx-agent/-/releases"),
            "https://api.cnb.cool/allon2-2026/linx-agent/-/releases/latest"
        );
        assert_eq!(
            cnb_api_url("https://cnb.cool/allon2-2026/linx-agent/-/releases/latest/"),
            "https://api.cnb.cool/allon2-2026/linx-agent/-/releases/latest"
        );
    }

    /// CNB 严格内容协商:api.cnb.cool 的 Accept 要用 vnd.cnb.api+json
    /// (GitHub 的 vendor 类型被 406 拒);GitHub 地址与下载直链保持原样。
    #[test]
    fn cnb_accept_header_selection() {
        assert!(is_cnb_url(
            "https://api.cnb.cool/allon2-2026/linx-agent/-/releases/latest"
        ));
        assert!(is_cnb_url("https://cnb.cool/allon2-2026/linx-agent/-/releases"));
        assert!(!is_cnb_url("https://api.github.com/repos/a/b/releases/latest"));
        assert!(!is_cnb_url("https://example.com/pkg.exe"));
    }

    /// CNB 页面 `__NEXT_DATA__` 提取:标准属性顺序、属性换序、前后噪声都认;
    /// 没有该 script 时返回 None。
    #[test]
    fn cnb_next_data_extraction() {
        let payload = r#"{"props":{"pageProps":{"releasesDetailData":{"release":{"tagRef":"v1","assets":[]}}}}}"#;
        // 标准属性顺序。
        let html1 = format!(
            r#"<html><body><div>x</div><script id="__NEXT_DATA__" type="application/json">{payload}</script></body></html>"#
        );
        let v1 = cnb_next_data(&html1).expect("标准页面应能提取");
        assert_eq!(
            v1.pointer("/props/pageProps/releasesDetailData/release/tagRef")
                .and_then(|s| s.as_str()),
            Some("v1")
        );
        // 属性换序(type 在前)+ 前后内容。
        let html2 = format!(
            r#"<script type="application/json" id="__NEXT_DATA__">{payload}</script><script>other()</script>"#
        );
        assert!(cnb_next_data(&html2).is_some(), "属性换序也应能提取");
        assert!(cnb_next_data("<html>没有数据</html>").is_none());
        // script 体不是合法 JSON → None(不 panic)。
        assert!(cnb_next_data(
            r#"<script id="__NEXT_DATA__" type="application/json">{broken</script>"#
        )
        .is_none());
    }

    /// CNB releases 列表页 SSR 数据的资产收集(实测结构快照):snake_case
    /// 键(tag_ref/size_in_byte),latest release 可能 assets=[](被中断的
    /// 发布占位),要能从旧 release 里收齐资产。
    #[test]
    fn cnb_list_page_asset_collection() {
        let mm = version_prefix();
        let cur = current_build_ts();
        // 资产名按**当前平台**拼(pick_asset 只挑本平台格式,跨平台 CI 都能跑),
        // 再配一条异平台资产验证收集不过滤、挑选才过滤。
        let plat = platform_asset_tag();
        let arch = arch_asset_tag();
        let ext = match std::env::consts::OS {
            "windows" => ".exe",
            "macos" => ".dmg",
            _ => ".appimage",
        };
        let other_plat = match std::env::consts::OS {
            "windows" => "-linux",
            _ => "-windows",
        };
        let other_ext = match std::env::consts::OS {
            "windows" => ".appimage",
            _ => ".exe",
        };
        // 场景:CI 被取消留下 assets=[] 的 latest release(比当前新),
        // 旧一条 release 带真实资产(也比当前新,如发布回滚/补传产物)。
        let new = cur + 100;
        let old = cur + 50;
        let own = format!("linx-agent-{mm}{old}{plat}-{arch}{ext}");
        let other = format!("linx-agent-{mm}{old}{other_plat}-{arch}{other_ext}");
        let payload = serde_json::json!({
            "props": { "pageProps": { "initialState": { "slug": { "repo": { "index": {
                "releasesInfo": {
                    "releases": [
                        {
                            "tag_ref": format!("refs/tags/v0.0.{new}"),
                            "is_latest": true,
                            "assets": []
                        },
                        {
                            "tag_ref": format!("refs/tags/v0.0.{old}"),
                            "is_latest": false,
                            "assets": [
                                {
                                    "name": own,
                                    "path": format!("/o/r/-/releases/download/v0.0.{old}/{own}"),
                                    "size_in_byte": 15624704
                                },
                                {
                                    "name": other,
                                    "path": format!("/o/r/-/releases/download/v0.0.{old}/{other}")
                                }
                            ]
                        }
                    ],
                    "release_count": 2,
                    "tag_count": 2
                }
            } } } } } }
        })
        .to_string();
        let data: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let releases = data
            .pointer("/props/pageProps/initialState/slug/repo/index/releasesInfo/releases")
            .and_then(|a| a.as_array())
            .expect("实测指针路径应能取到 releases");
        // 模拟 cnb_web_latest_asset 的逐 release 处理:空 release 跳过,
        // 带平台资产的 release 用各自 tag_ref 解析 ts。
        let mut list: Vec<(&str, &str)> = Vec::new();
        let mut tag_ts = None;
        for rel in releases {
            let Some(assets) = rel.get("assets").and_then(|a| a.as_array()) else {
                continue;
            };
            let collected: Vec<(&str, &str)> = assets
                .iter()
                .filter_map(|a| {
                    let name = a.get("name").and_then(|v| v.as_str())?;
                    let path = a.get("path").and_then(|v| v.as_str())?;
                    path.starts_with('/').then(|| (name, path))
                })
                .collect();
            if collected.is_empty() {
                continue;
            }
            let tref = rel.get("tag_ref").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(ts) = tag_build_ts(tref) {
                tag_ts = Some(ts);
                list = collected;
                break;
            }
        }
        assert_eq!(list.len(), 2, "空 release 跳过,两条资产都收集");
        assert_eq!(tag_ts, Some(old));
        // pick_asset 从收集列表里能挑出比当前新的包;URL 拼站点根由
        // cnb_web_latest_asset 做(联网逻辑不在单测覆盖),这里验证 path 原样。
        let pick = pick_asset(cur, old, &list).expect("应有可选资产");
        assert!(
            pick.0.starts_with("/o/r/-/releases/download/"),
            "path 应是站点绝对路径,实际 {}",
            pick.0
        );
    }

    #[test]
    fn bearer_only_for_cnb() {
        let t = Some("tok-123");
        assert_eq!(
            attach_bearer("https://cnb.cool/allon2-2026/linx-agent/-/releases", t),
            Some("Bearer tok-123".to_string())
        );
        assert_eq!(
            attach_bearer(
                "https://cnb.cool/allon2-2026/linx-agent/-/releases/download/v1/linx-agent-0.0.1.exe",
                t
            ),
            Some("Bearer tok-123".to_string())
        );
        assert_eq!(
            attach_bearer("https://api.cnb.cool/allon2-2026/linx-agent/-/releases/latest", t),
            Some("Bearer tok-123".to_string())
        );
        assert_eq!(attach_bearer("https://github.com/a/b/releases", t), None);
        assert_eq!(
            attach_bearer("https://api.github.com/repos/a/b/releases/latest", t),
            None
        );
        assert_eq!(attach_bearer("https://example.com/x", t), None);
        // 空白/空令牌不附带。
        assert_eq!(attach_bearer("https://cnb.cool/a/b", Some("  ")), None);
        assert_eq!(attach_bearer("https://cnb.cool/a/b", None), None);
    }

    /// 自动模式(GitHub → CNB 容灾)的回退判定:GitHub Releases 地址(含
    /// 带 latest/尾斜杠变体)要回退;CNB 地址自身与普通直链不回退(没有第二跳)。
    #[test]
    fn auto_fallback_decision() {
        assert!(should_fallback_to_cnb(
            "https://github.com/allon2/linx-agent/releases"
        ));
        assert!(should_fallback_to_cnb(
            "https://github.com/allon2/linx-agent/releases/latest/"
        ));
        assert!(!should_fallback_to_cnb(default_cnb_update_url()));
        assert!(!should_fallback_to_cnb("https://example.com/pkg.exe"));
    }

    /// 更新源模式解析:大小写/空白容忍,空/None/未识别回退 Auto(老配置
    /// 无 source 字段 = 自动模式);`custom` 是已删选项,归 Auto(行为等价)。
    #[test]
    fn update_source_parse() {
        assert_eq!(UpdateSource::parse(None), UpdateSource::Auto);
        assert_eq!(UpdateSource::parse(Some("")), UpdateSource::Auto);
        assert_eq!(UpdateSource::parse(Some("  ")), UpdateSource::Auto);
        assert_eq!(UpdateSource::parse(Some("nonsense")), UpdateSource::Auto);
        assert_eq!(UpdateSource::parse(Some("auto")), UpdateSource::Auto);
        assert_eq!(UpdateSource::parse(Some(" GitHub ")), UpdateSource::Github);
        assert_eq!(UpdateSource::parse(Some("CNB")), UpdateSource::Cnb);
        assert_eq!(UpdateSource::parse(Some("Custom")), UpdateSource::Auto);
    }

    /// 按模式解析实际地址与回退开关:Github/Cnb 忽略 URL 字段固定内置地址、
    /// 不回退;Auto 用 URL 原值(GitHub 地址保留回退),留空 = 内置 GitHub +
    /// 回退(老 custom 选项已并入 Auto,两分支本就同代码)。
    #[test]
    fn resolve_source_by_mode() {
        // GitHub 模式:URL 字段被忽略,固定内置地址,不回退。
        assert_eq!(
            resolve_source(UpdateSource::Github, Some("https://example.com/x")),
            (default_github_update_url().to_string(), false)
        );
        // CNB 模式:同上。
        assert_eq!(
            resolve_source(UpdateSource::Cnb, None),
            (default_cnb_update_url().to_string(), false)
        );
        // Auto:填了 URL 以 URL 为准(原值;GitHub 地址保留回退,直链/CNB 地址不回退)。
        assert_eq!(
            resolve_source(UpdateSource::Auto, Some("https://github.com/a/b/releases")),
            (
                "https://github.com/a/b/releases".to_string(),
                true
            )
        );
        assert_eq!(
            resolve_source(UpdateSource::Auto, Some(" https://example.com/pkg.exe ")),
            ("https://example.com/pkg.exe".to_string(), false)
        );
        // Auto 留空(None/空串):内置 GitHub + 回退。
        assert_eq!(
            resolve_source(UpdateSource::Auto, None),
            (default_github_update_url().to_string(), true)
        );
        assert_eq!(
            resolve_source(UpdateSource::Auto, Some("  ")),
            (default_github_update_url().to_string(), true)
        );
        // Auto:显式 CNB 地址不回退(已在镜像上)。
        assert_eq!(
            resolve_source(UpdateSource::Auto, Some(default_cnb_update_url())),
            (default_cnb_update_url().to_string(), false)
        );
    }

    /// 平台资产匹配:本平台带后缀包与无后缀包(历史发布/本地包格式)都认,
    /// 其他平台/其他扩展名/旧 bin 名不认(测试跑在本机平台,逐一对照平台常量
    /// 断言;版本时间戳用占位数字, major.minor 从 version_prefix() 推导,不写死)。
    #[test]
    fn platform_asset_matching() {
        let ok = |name: &str| asset_matches_platform(name);
        let pkg = |suffix: &str| format!("linx-agent-{}20261212184250{suffix}", version_prefix());
        let arch = arch_asset_tag();
        let other_arch = if arch == "amd64" { "arm64" } else { "amd64" };
        if cfg!(windows) {
            // 无后缀包(历史发布/本地包格式)+ 本机架构包。
            assert!(ok(&pkg(".exe")));
            assert!(ok(&pkg(&format!("-windows-{arch}.exe"))));
            // 其他架构/其他平台/旧名。
            assert!(!ok(&pkg(&format!("-windows-{other_arch}.exe"))));
            assert!(!ok(&pkg("-macos-arm64.dmg")));
            assert!(!ok(&pkg("-linux-amd64.AppImage")));
            assert!(!ok(&format!("agent-{}20261212184250.exe", version_prefix())));
        } else if cfg!(target_os = "macos") {
            assert!(ok(&pkg(&format!("-macos-{arch}.dmg"))));
            assert!(!ok(&pkg(&format!("-macos-{other_arch}.dmg"))));
            assert!(!ok(&pkg(".exe")));
        } else if cfg!(target_os = "linux") {
            assert!(ok(&pkg(&format!("-linux-{arch}.AppImage"))));
            assert!(!ok(&pkg(&format!("-linux-{other_arch}.AppImage"))));
            assert!(!ok(&pkg("-linux-amd64.deb")));
            assert!(!ok(&pkg(".exe")));
        }
        // 通用反例:非本应用 / 版本号非数字 / 无扩展名。
        // (不能用固定平台反例如 "-macos-arm64.dmg":测试跑在各平台宿主上,
        // 它在 macos-arm64 机器上恰好是本平台资产。用确定异于本机的组合。)
        assert!(!ok(&format!("notepad-{}20261212184250.exe", version_prefix())));
        assert!(!ok(&format!("linx-agent-{}abc.exe", version_prefix())));
        assert!(!ok(&format!("linx-agent-{}20261212184250", version_prefix())));
        let other_plat = match std::env::consts::OS {
            "windows" => "-macos",
            "macos" => "-linux",
            _ => "-windows",
        };
        let other_ext = match std::env::consts::OS {
            "windows" => ".dmg",
            "macos" => ".AppImage",
            _ => ".exe",
        };
        assert!(!ok(&pkg(&format!("{other_plat}-{arch}{other_ext}"))));
    }

    /// 带版本号更新包路径按平台命名(Windows 带 .exe,Unix 无扩展名),
    /// major.minor 段与 Cargo.toml 推导的前缀一致。
    #[test]
    fn versioned_package_naming() {
        let ts = 20_261_212_184_250_u64;
        let p = versioned_package_path(Some(Path::new("/tmp/x")), ts);
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let expect = versioned_package_name(ts);
        assert_eq!(name, expect);
        if cfg!(windows) {
            assert!(name.starts_with(&format!("linx-agent-{}", version_prefix())));
            assert!(name.ends_with(".exe"));
            assert!(is_versioned_exe_file(&p));
        } else {
            assert!(!name.ends_with(".exe"));
        }
    }

    /// 下载暂存目录 = exe 目录下的 `update` 子目录。
    #[test]
    fn download_dir_is_exe_update_subdir() {
        let d = download_dir(Path::new("C:/app"));
        assert_eq!(d, PathBuf::from("C:/app/update"));
        let d2 = download_dir(Path::new("/opt/linx"));
        assert_eq!(d2, PathBuf::from("/opt/linx/update"));
    }

    /// 清理覆盖下载暂存子目录(exe/update):消费后的下载包(编译时间不大于
    /// 当前)删除,比当前新的待安装包保留。在临时目录构造,不碰真实启动目录。
    #[test]
    fn cleanup_consumes_downloaded_packages_in_update_subdir() {
        let mm = version_prefix();
        let cur = current_build_ts();
        let dir = std::env::temp_dir().join(format!(
            "linx-agent-dl-clean-test-{}",
            std::process::id()
        ));
        let dl = download_dir(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dl).unwrap();
        let mk = |dir: &Path, name: &str, stamp: Option<u64>| -> PathBuf {
            let p = dir.join(name);
            let mut body = b"MZ fake exe body\n".to_vec();
            if let Some(ts) = stamp {
                body.extend_from_slice(format!("agent-build-ts={ts}",).as_bytes());
            }
            std::fs::write(&p, &body).unwrap();
            p
        };
        // update 子目录里:已消费的下载包(比当前旧)删,新的留,墓碑删。
        let stale = mk(&dl, &format!("linx-agent-{mm}{}.exe", cur - 1), Some(cur - 1));
        let fresh = mk(&dl, &format!("linx-agent-{mm}{}.exe", cur + 1), Some(cur + 1));
        let tomb = mk(&dl, "linx-agent-0.0.1.exe.download.tmp", None);

        // 借 cleanup_old_files 的目录遍历逻辑:它扫 exe 目录 + update 子目录,
        // 这里直接验证 download_dir 推导 + 清理行为,用 extra_dir 参数指向
        // update 子目录等效(同一条清理规则),不依赖 current_exe 的真实位置。
        cleanup_old_files(dl.to_str());

        assert!(!stale.exists(), "update 子目录里已消费的下载包应被清理");
        assert!(!tomb.exists(), "下载临时文件应被清理");
        assert!(fresh.exists(), "比当前新的下载包应保留(待安装)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GitHub 资产挑选:只认本平台(tag 时间戳比当前新);同 tag 内优先
    /// 显式架构变体(无后缀规范包曾被交叉架构 job 覆盖)。非本平台资产、
    /// setup 安装包一律不挑。2026-12-18 起发布资产名不含版本号,版本从
    /// release tag 传参。
    #[test]
    fn pick_asset_prefers_explicit_arch() {
        fn refs<'a>(v: &'a [(String, &'a str)]) -> Vec<(&'a str, &'a str)> {
            v.iter().map(|(n, u)| (n.as_ref(), *u)).collect()
        }
        let cur = 20_261_212_000_000_u64;
        let new = 20_261_212_184_250_u64;
        let plat = match std::env::consts::OS {
            "windows" => "-windows",
            "macos" => "-macos",
            _ => "-linux",
        };
        let arch = arch_asset_tag();
        let ext = match std::env::consts::OS {
            "windows" => ".exe",
            "macos" => ".dmg",
            _ => ".appimage",
        };
        // 复现实际事故:无后缀包(实为交叉架构产物)与显式架构变体同 tag。
        // **新版资产名无版本段**;带版本段的旧格式也认(历史发布)。
        let assets: Vec<(String, &str)> = vec![
            (
                format!("linx-agent-{new}{plat}-{arch}{ext}"),
                "https://x/variant",
            ),
            (format!("linx-agent-{new}{ext}"), "https://x/plain"),
        ];
        let pick = pick_asset(cur, new, &refs(&assets)).expect("应有候选");
        assert_eq!(pick.1, format!("linx-agent-{new}{plat}-{arch}{ext}"));

        // 只有无后缀包时也挑它(兜底)。
        let only_plain: Vec<(String, &str)> =
            vec![(format!("linx-agent-{new}{ext}"), "https://x/plain")];
        let pick2 = pick_asset(cur, new, &refs(&only_plain)).expect("无后缀包兜底也应挑中");
        assert_eq!(pick2.1, format!("linx-agent-{new}{ext}"));

        // 异构架构变体(-<plat>-<other-arch>)不挑。
        let other_arch = if arch == "amd64" { "arm64" } else { "amd64" };
        let wrong: Vec<(String, &str)> = vec![(
            format!("linx-agent-{new}{plat}-{other_arch}{ext}"),
            "https://x/wrong",
        )];
        assert!(pick_asset(cur, new, &refs(&wrong)).is_none());

        // setup 安装包不挑(自更新用免安装包;NSIS 是给用户手动装的)。
        let setup: Vec<(String, &str)> = vec![(
            format!("linx-agent-{new}{plat}-{arch}-setup{ext}"),
            "https://x/setup",
        )];
        assert!(pick_asset(cur, new, &refs(&setup)).is_none());

        // tag 时间戳不比当前新的不挑。
        let old: Vec<(String, &str)> = vec![(format!("linx-agent-{new}{ext}"), "https://x/old")];
        assert!(pick_asset(cur, cur, &refs(&old)).is_none());

        // 同 tag 里显式架构变体 beats 无后缀兜底(同版本时)。
        let both: Vec<(String, &str)> = vec![
            (format!("linx-agent-{new}{ext}"), "https://x/plain"),
            (
                format!("linx-agent-{new}{plat}-{arch}{ext}"),
                "https://x/variant",
            ),
        ];
        let pick3 = pick_asset(cur, new, &refs(&both)).expect("应有候选");
        assert_eq!(pick3.1, format!("linx-agent-{new}{plat}-{arch}{ext}"));

        // **带版本段的历史资产名也认**(兼容旧 release)。
        let mm = version_prefix();
        let legacy: Vec<(String, &str)> = vec![(
            format!("linx-agent-{mm}{new}{plat}-{arch}{ext}"),
            "https://x/legacy",
        )];
        let pick4 = pick_asset(cur, new, &refs(&legacy)).expect("历史格式也应挑中");
        assert_eq!(pick4.1, format!("linx-agent-{mm}{new}{plat}-{arch}{ext}"));
    }

    /// release tag 解析版本时间戳:v0.0.<14位>(含 refs/tags/ 前缀、无 v、
    /// build- 前缀都能取到 14 位段);非 14 位数字返回 None。
    #[test]
    fn tag_ts_parsing() {
        assert_eq!(tag_build_ts("v0.0.20261218150333"), Some(20261218150333));
        assert_eq!(
            tag_build_ts("refs/tags/v0.0.20261218150333"),
            Some(20261218150333)
        );
        assert_eq!(tag_build_ts("0.0.20261218150333"), Some(20261218150333));
        assert_eq!(tag_build_ts("v1.2.3"), None);
        assert_eq!(tag_build_ts("v0.0.2026121"), None); // 不足 14 位
        assert_eq!(tag_build_ts(""), None);
    }

    /// 平台资产存在性(「已是最新」与「发布不完整」的区分依据):
    /// 无版本号发布名(新)/无后缀历史包/带平台后缀的变体都算;别的平台、
    /// 安装包、别的 bin 名不算。
    #[test]
    fn platform_asset_presence() {
        let plat = platform_asset_tag();
        let arch = arch_asset_tag();
        let ext = match std::env::consts::OS {
            "windows" => ".exe",
            "macos" => ".dmg",
            _ => ".appimage",
        };
        let ok = |n: &str| has_platform_asset(&[(n, "https://x")]);
        // 新发布名(无版本号)与显式平台变体都算本平台资产。
        assert!(ok(&format!("linx-agent{plat}-{arch}{ext}")));
        assert!(ok(&format!("linx-agent{plat}-arm64{ext}")));
        // 带版本段的历史发布名也算。
        assert!(ok(&format!(
            "linx-agent-0.0.20261213120000{plat}-{arch}{ext}"
        )));
        assert!(ok(&format!("linx-agent-0.0.20261213120000{ext}")));
        // setup 安装包不算(自更新不用它)。
        assert!(!ok(&format!("linx-agent{plat}-{arch}-setup{ext}")));
        // 别的平台(扩展名不同)不算。
        let wrong_ext = match std::env::consts::OS {
            "windows" => ".dmg",
            "macos" => ".appimage",
            _ => ".exe",
        };
        assert!(!ok(&format!("linx-agent{wrong_ext}")));
        // 别的 bin 名 / 完全不相关文件不算。
        assert!(!ok("agent-0.0.20261213120000.exe"));
        assert!(!ok("readme.txt"));
        // 空列表不算。
        assert!(!has_platform_asset(&[]));
    }
}
