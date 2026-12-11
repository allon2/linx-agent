//! 日志:按天切分文件,默认保留 10 天,超期自动删除。
//!
//! - 文件名:`gateway-YYYY-MM-DD.log`,写入日志目录(默认 `~/.linx-agent/logs/`)。
//! - 每条日志一行 JSON(时间、级别、内容),便于解析。
//! - 启动时清理一次过期文件;之后每过一天(写入时发现日期变化)再清理。
//! - 跨平台:目录处理只用 std,无平台专属 API。

use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// 默认保留天数。
#[allow(dead_code)]
pub const DEFAULT_RETENTION_DAYS: u32 = 10;

/// 日志写入器:线程安全,按天切换文件。
pub struct Logger {
    dir: PathBuf,
    retention_days: u32,
    /// 当前打开的文件与对应日期(UNIX 天数)。
    inner: Mutex<Inner>,
    /// 是否同时输出到 stdout(GUI 模式下不打,避免刷屏;CLI 模式下打印)。
    echo_stdout: bool,
}

struct Inner {
    day: u64,
    file: Option<File>,
}

impl Logger {
    /// 创建日志器。目录不存在会自动创建;创建失败则退化为只写 stdout。
    pub fn new(dir: PathBuf, retention_days: u32, echo_stdout: bool) -> Logger {
        let _ = std::fs::create_dir_all(&dir);
        let logger = Logger {
            dir,
            retention_days: retention_days.max(1),
            inner: Mutex::new(Inner {
                day: 0,
                file: None,
            }),
            echo_stdout,
        };
        logger.cleanup_expired();
        logger
    }

    /// 写一条日志(任意 JSON 值;字符串会包成 `{"message": ...}`)。
    pub fn log(&self, level: &str, message: Value) {
        let day = self.today();
        let line = json!({
            "time": iso_now(),
            "level": level,
            "msg": message,
        });
        let text = line.to_string();

        // 检查是否需要换天/清理。
        let need_roll = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.day != day || inner.file.is_none()
        };
        if need_roll {
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.day != day || inner.file.is_none() {
                    // 日期变了:关旧文件,开新文件。
                    inner.file = None;
                    let path = self.dir.join(format!("gateway-{}.log", days_to_date(day)));
                    match OpenOptions::new().create(true).append(true).open(&path) {
                        Ok(f) => {
                            inner.day = day;
                            inner.file = Some(f);
                        }
                        Err(e) => {
                            if self.echo_stdout {
                                eprintln!("[日志] 打开日志文件失败: {e}");
                            }
                            return;
                        }
                    }
                }
            }
            self.cleanup_expired();
        }

        if let Ok(mut inner) = self.inner.lock() {
            if let Some(f) = inner.file.as_mut() {
                let _ = writeln!(f, "{text}");
            }
        }
        if self.echo_stdout {
            println!("[{level}] {text}");
        }
    }

    pub fn info(&self, message: Value) {
        self.log("info", message);
    }

    #[allow(dead_code)]
    pub fn error(&self, message: Value) {
        self.log("error", message);
    }

    /// 今天的 UNIX 天数(UTC)。
    fn today(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 86400)
            .unwrap_or(0)
    }

    /// 删除超过保留期的日志文件。
    fn cleanup_expired(&self) {
        let cutoff = self.today().saturating_sub(self.retention_days as u64);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(date) = name
                .strip_prefix("gateway-")
                .and_then(|s| s.strip_suffix(".log"))
            {
                if let Some(day) = date_to_days(date) {
                    if day < cutoff {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
    }
}

/// UNIX 天数 → `YYYY-MM-DD`(民用算法,无外部依赖)。
pub fn days_to_date(days: u64) -> String {
    // Howard Hinnant 的 civil_from_days。
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DD` → UNIX 天数;格式错误返回 None。
pub fn date_to_days(s: &str) -> Option<u64> {
    let mut it = s.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) as u64)
}

/// 当前 UTC 时间的 ISO 字符串(到秒)。
pub fn iso_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    format!("{}T{h:02}:{mi:02}:{s:02}Z", days_to_date(days))
}

/// 默认日志目录:`~/.linx-agent/logs/`(旧 `~/.agent-gateway/logs/` 首次运行
/// 时随数据目录整体迁移,见 config::data_home_dir)。
pub fn default_log_dir() -> PathBuf {
    crate::config::data_home_dir().join("logs")
}

/// 从日志目录里列出保留期内的日志文件(调试/GUI 用)。
#[allow(dead_code)]
pub fn list_log_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(n) = name.to_str() {
                if n.starts_with("gateway-") && n.ends_with(".log") {
                    out.push(n.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_roundtrip() {
        for &(y, m, d) in &[(2026, 1, 1), (2026, 11, 29), (2024, 2, 29), (1970, 1, 1)] {
            let days = date_to_days(&format!("{y:04}-{m:02}-{d:02}")).unwrap();
            assert_eq!(days_to_date(days), format!("{y:04}-{m:02}-{d:02}"));
        }
    }

    #[test]
    fn epoch_is_1970_01_01() {
        assert_eq!(days_to_date(0), "1970-01-01");
        assert_eq!(date_to_days("1970-01-01"), Some(0));
    }

    #[test]
    fn writes_and_cleans_logs() {
        let dir = std::env::temp_dir().join(format!("agent-gw-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 先放一个过期文件,Logger::new 启动清理时应删除。
        let old = dir.join("gateway-2020-01-01.log");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&old, "{}\n").unwrap();
        let logger = Logger::new(dir.clone(), 2, false);
        logger.info(json!({"event": "test"}));
        assert!(!old.exists(), "过期日志应被删除");
        // 今天有文件。
        let files = list_log_files(&dir);
        assert_eq!(files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
