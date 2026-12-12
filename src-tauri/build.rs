fn main() {
    // 版本号 = 0.0.<编译时间 yyyymmddhhmmss 编译机本地时间>,每次编译自动更新。
    // build.rs 同时算好本地时间字符串(yyyymmddhhmmss)注入 AGENT_BUILD_TS——
    // 运行时/资源/文件名直接用这个 14 位数字,不再各自换算。
    // unix 秒另注入 AGENT_BUILD_UNIX(GUI「更新」页显示"编译时间"用)。
    // 旧实现注入 unix 秒、运行时按时区偏移换算;时间格式化收敛到 build.rs 一处。
    let build_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tz_offset = local_utc_offset_secs(build_ts);
    let local = format_local_ts(build_ts, tz_offset);
    println!("cargo:rustc-env=AGENT_BUILD_TS={local}");
    println!("cargo:rustc-env=AGENT_BUILD_UNIX={build_ts}");
    // 时区偏移仍注入:运行时把旧版本 exe 标记里的 10 位 unix 秒换算成本地时间。
    println!("cargo:rustc-env=AGENT_TZ_OFFSET={tz_offset}");
    // 源码有改动就重跑(时间戳才会刷新);不写 rerun-if-changed 时 cargo 默认
    // 盯全包,一旦写了就只盯列出的路径,必须把 src 也列上。
    // **必须把 ../ui 也列上**:UI 是纯静态文件(无构建步骤),只改 ui/ 时 src
    // 没变,不列的话时间戳不刷新——自更新器按编译时间戳比新旧,同一个时间戳
    // 的"新包"会被判成"不是新版本",托盘菜单永远不变「重启更新版本」。
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../ui");
    // 把时间戳写给打包后处理脚本(scripts/postbuild.mjs):它把编译产物
    // 复制成带版本号的文件名 agent-0.0.<编译时间>.exe。
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    if !manifest.is_empty() {
        let target_dir = std::path::Path::new(&manifest).join("target");
        let _ = std::fs::create_dir_all(&target_dir);
        let _ = std::fs::write(target_dir.join(".build-ts"), local.clone());
    }
    // Windows 资源(右键属性 → 详细信息)里的文件版本/产品版本:tauri-build 用
    // tauri.conf.json 的 version(静态占位 0.0.0),和运行时版本对不上。
    // 通过 TAURI_CONFIG 环境变量注入 JSON merge 补丁,把动态版本写进资源——
    // tauri-build 在 build() 里读 TAURI_CONFIG 合并配置,资源脚本用合并后的版本。
    // 注:注入的是本地时间 14 位(如 0.0.20261205012151),与文件名/`--version` 同源同值。
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let patch = format!(r#"{{"version":"0.0.{local}"}}"#);
        // 尊重调用方已设的 TAURI_CONFIG:在其 JSON 上再叠一层版本号。
        let merged = match std::env::var("TAURI_CONFIG") {
            Ok(prev) if !prev.trim().is_empty() => {
                let mut obj: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(&prev).unwrap_or_default();
                obj.insert(
                    "version".into(),
                    serde_json::Value::String(format!("0.0.{local}")),
                );
                serde_json::to_string(&obj).unwrap_or(patch)
            }
            _ => patch,
        };
        std::env::set_var("TAURI_CONFIG", merged);
    }
    tauri_build::build()
}

/// 把 unix 秒按给定时区偏移格式化成 `yyyymmddhhmmss`(本地墙上时间)。
///
/// 民用时间换算(Howard Hinnant civil_from_days 算法,负偏移/1970 前同样成立)。
/// 只在 build.rs(编译机原生目标)用,运行时的版本号直接读注入好的字符串。
fn format_local_ts(unix_secs: u64, offset_secs: i64) -> String {
    let local: i64 = unix_secs as i64 + offset_secs;
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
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

/// 编译机的本地时区偏移(本地时间 − UTC,秒;东八区 = +28800)。
///
/// build.rs 在编译机原生目标上跑(target_os == 编译机),直接用平台 API:
/// - Windows:GetTimeZoneInformation 的 Bias(分钟,UTC = 本地 + Bias)。
/// - Unix:libc localtime 的 tm_gmtoff(无 libc 依赖时回退 0 = UTC)。
fn local_utc_offset_secs(_unix_secs: u64) -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct TimeZoneInformation {
            bias_minutes: i32,
            standard_name: [u16; 32],
            standard_date: [u16; 8],
            standard_bias: i32,
            daylight_name: [u16; 32],
            daylight_date: [u16; 8],
            daylight_bias: i32,
        }
        extern "system" {
            fn GetTimeZoneInformation(tzi: *mut TimeZoneInformation) -> u32;
        }
        let mut tzi = TimeZoneInformation {
            bias_minutes: 0,
            standard_name: [0; 32],
            standard_date: [0; 8],
            standard_bias: 0,
            daylight_name: [0; 32],
            daylight_date: [0; 8],
            daylight_bias: 0,
        };
        // 返回值 0/1/2 都带有效 Bias;本地 = UTC − Bias 分钟(夏令时再叠 DaylightBias)。
        unsafe {
            let r = GetTimeZoneInformation(&mut tzi);
            let mut off = -(tzi.bias_minutes as i64) * 60;
            // 正处夏令时(返回 2)时用 daylight_bias(通常 Bias+60 的组合)。
            if r == 2 {
                off -= tzi.daylight_bias as i64 * 60;
            }
            off
        }
    }
    #[cfg(not(windows))]
    {
        // 非 Windows:解析 TZ 环境变量太复杂,尝试用 libc 的 localtime_r(多数
        // 目标有 libc);拿不到就当 UTC(offset 0)。
        #[repr(C)]
        struct Tm {
            tm_sec: i32,
            tm_min: i32,
            tm_hour: i32,
            tm_mday: i32,
            tm_mon: i32,
            tm_year: i32,
            tm_wday: i32,
            tm_yday: i32,
            tm_isdst: i32,
            tm_gmtoff: i64,
            tm_zone: *const i8,
        }
        extern "C" {
            fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
        }
        let mut tm = Tm {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 0,
            tm_mon: 0,
            tm_year: 0,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        let t = _unix_secs as i64;
        unsafe {
            if !localtime_r(&t, &mut tm).is_null() {
                tm.tm_gmtoff
            } else {
                0
            }
        }
    }
}
