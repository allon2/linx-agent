//! 插件系统。
//!
//! 插件是**外部进程**,通过 stdin/stdout 收发 JSON Lines(每行一个 JSON 对象)。
//! 因此插件可以用任意语言编写(Python / Go / Node / Rust …),只要遵守下面的协议。
//!
//! ## 握手
//!
//! 网关启动插件后,先发一条:
//!
//! ```json
//! {"type":"init","gateway":"linx-agent","version":"0.2.0","plugin":{"name":"myplug","kind":"upstream"}}
//! ```
//!
//! 插件应回一条 `{"type":"ready"}`。
//!
//! ## upstream 类型
//!
//! 网关把一个上游的请求交给插件处理:
//!
//! ```json
//! {"type":"request","id":"r1","protocol":"anthropic","method":"POST",
//!  "path":"/v1/messages","url":"https://api.anthropic.com/v1/messages",
//!  "headers":{"x-api-key":"..."},"query":{},"body":{...}}
//! ```
//!
//! 插件完成鉴权/改写后,自己向上游发请求并把结果返回:
//!
//! ```json
//! {"type":"response","id":"r1","status":200,"headers":{"content-type":"application/json"},
//!  "body":{...}}
//! ```
//!
//! 流式响应则返回 `"stream":true`,并逐行推送:
//!
//! ```json
//! {"type":"chunk","id":"r1","data":"data: {...}\n\n"}
//! ```
//!
//! 全部推完后发 `{"type":"end","id":"r1"}`。
//!
//! ## transform 类型
//!
//! ```json
//! {"type":"transform","id":"t1","request":{"model":"...","messages":[...]}}
//! ```
//!
//! 插件返回 `{"type":"transformed","id":"t1","request":{...}}`(可改写)或
//! `{"type":"skip","id":"t1"}`(不改写)。

use crate::config::{Plugin, PluginKind};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

/// 插件发给网关的一条消息。
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PluginMessage {
    pub id: Option<String>,
    pub kind: String,
    pub payload: Value,
}

/// 插件进程句柄。
pub struct PluginProcess {
    #[allow(dead_code)]
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    /// 收到的消息队列(按 id 索引)。
    inbox: Arc<Mutex<HashMap<String, Value>>>,
    /// 收集到的流式分片(按 id 索引)。
    chunks: Arc<Mutex<HashMap<String, Vec<String>>>>,
    /// 已结束的流 id。
    ended: Arc<Mutex<HashSet<String>>>,
    /// 顺序广播,唤醒等待者。
    notify: Arc<tokio::sync::Notify>,
    /// 后台读取线程的结果。
    read_err: Arc<Mutex<Option<String>>>,
}

impl PluginProcess {
    /// 启动插件进程。
    pub fn start(plugin: &Plugin) -> Result<Arc<PluginProcess>, String> {
        let mut cmd = crate::netinfo::silent_command(&plugin.command);
        cmd.args(&plugin.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &plugin.env {
            cmd.env(k, v);
        }
        if let Some(cwd) = &plugin.cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().map_err(|e| {
            format!("启动插件 {} 失败 ({}): {e}", plugin.name, plugin.command)
        })?;
        let stdin = child.stdin.take().ok_or("无法获取插件 stdin")?;
        let stdout = child.stdout.take().ok_or("无法获取插件 stdout")?;
        let stderr = child.stderr.take();

        let proc = Arc::new(PluginProcess {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            inbox: Arc::new(Mutex::new(HashMap::new())),
            chunks: Arc::new(Mutex::new(HashMap::new())),
            ended: Arc::new(Mutex::new(HashSet::new())),
            notify: Arc::new(tokio::sync::Notify::new()),
            read_err: Arc::new(Mutex::new(None)),
        });

        // 后台读 stdout。
        {
            let inbox = proc.inbox.clone();
            let chunks = proc.chunks.clone();
            let ended = proc.ended.clone();
            let notify = proc.notify.clone();
            let read_err = proc.read_err.clone();
            let name = plugin.name.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue; // 非 JSON 行忽略(插件可以往 stdout 打调试信息)
                    };
                    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
                    match ty {
                        "chunk" => {
                            if let Some(id) = v.get("id").and_then(Value::as_str) {
                                let data = v.get("data").and_then(Value::as_str).unwrap_or("");
                                if let Ok(mut c) = chunks.lock() {
                                    c.entry(id.to_string()).or_default().push(data.to_string());
                                }
                            }
                            notify.notify_waiters();
                        }
                        "end" => {
                            if let Some(id) = v.get("id").and_then(Value::as_str) {
                                if let Ok(mut e) = ended.lock() {
                                    e.insert(id.to_string());
                                }
                            }
                            notify.notify_waiters();
                        }
                        _ => {
                            if let Some(id) = v.get("id").and_then(Value::as_str) {
                                if let Ok(mut m) = inbox.lock() {
                                    m.insert(id.to_string(), v.clone());
                                }
                            } else {
                                // 无 id 的消息(ready 等)直接落到一个全局桶。
                                if let Ok(mut m) = inbox.lock() {
                                    m.insert(format!("__global__{}", name), v.clone());
                                }
                            }
                            notify.notify_waiters();
                        }
                    }
                }
                if let Ok(mut e) = read_err.lock() {
                    *e = Some("插件输出流已关闭".into());
                }
                notify.notify_waiters();
            });
        }

        // 后台读 stderr,只留最后若干行用于报错。
        if let Some(stderr) = stderr {
            let name = plugin.name.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                let mut tail: Vec<String> = Vec::new();
                for line in reader.lines().map_while(Result::ok) {
                    tail.push(line);
                    if tail.len() > 20 {
                        tail.remove(0);
                    }
                }
                if !tail.is_empty() {
                    eprintln!("[插件 {name}] {}", tail.join("\n"));
                }
            });
        }

        // 握手。
        let init = json!({
            "type": "init",
            "gateway": "linx-agent",
            "version": env!("CARGO_PKG_VERSION"),
            "plugin": {
                "name": plugin.name,
                "kind": match plugin.kind {
                    PluginKind::Upstream => "upstream",
                    PluginKind::Transform => "transform",
                },
            },
        });
        proc.send_line(&init.to_string())?;
        Ok(proc)
    }

    /// 往插件写一行 JSON。
    pub fn send_line(&self, line: &str) -> Result<(), String> {
        let mut stdin = self.stdin.lock().map_err(|_| "插件 stdin 锁失败".to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("写插件失败: {e}"))
    }

    /// 发请求并等回应(带超时)。
    pub async fn request(
        &self,
        id: &str,
        message: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        self.send_line(&message.to_string())?;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(m) = self.inbox.lock() {
                if let Some(v) = m.get(id) {
                    return Ok(v.clone());
                }
            }
            if let Ok(e) = self.read_err.lock() {
                if let Some(err) = e.clone() {
                    return Err(format!("插件通信失败: {err}"));
                }
            }
            let wait = self.notify.notified();
            if tokio::time::timeout(std::time::Duration::from_millis(50), wait)
                .await
                .is_err()
            {
                if tokio::time::Instant::now() > deadline {
                    return Err("插件响应超时".into());
                }
            }
        }
    }

    /// 取流式分片(不移除)。
    pub fn peek_chunks(&self, id: &str) -> Vec<String> {
        self.chunks
            .lock()
            .ok()
            .and_then(|c| c.get(id).cloned())
            .unwrap_or_default()
    }

    /// 该流是否已结束。
    pub fn is_ended(&self, id: &str) -> bool {
        self.ended
            .lock()
            .ok()
            .map(|e| e.contains(id))
            .unwrap_or(false)
    }

    /// 清理流状态。
    pub fn clear_stream(&self, id: &str) {
        if let Ok(mut c) = self.chunks.lock() {
            c.remove(id);
        }
        if let Ok(mut e) = self.ended.lock() {
            e.remove(id);
        }
    }

    /// 取流式分片。
    #[allow(dead_code)]
    pub fn take_chunks(&self, id: &str) -> Vec<String> {
        self.chunks
            .lock()
            .ok()
            .and_then(|mut c| c.remove(id))
            .unwrap_or_default()
    }

    /// 结束插件进程。
    #[allow(dead_code)]
    pub fn shutdown(&self) {
        let _ = self.send_line(&json!({"type": "shutdown"}).to_string());
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
    }
}

/// 插件管理器:按名字管理插件进程。
pub struct PluginManager {
    plugins: HashMap<String, Arc<PluginProcess>>,
}

impl Default for PluginManager {
    fn default() -> Self {
        Self {
            plugins: HashMap::new(),
        }
    }
}

impl PluginManager {
    /// 启动(或复用)插件。
    pub fn ensure(&mut self, plugin: &Plugin) -> Result<Arc<PluginProcess>, String> {
        if let Some(p) = self.plugins.get(&plugin.name) {
            return Ok(p.clone());
        }
        let proc = PluginProcess::start(plugin)?;
        self.plugins.insert(plugin.name.clone(), proc.clone());
        Ok(proc)
    }

    /// 取插件进程(不启动)。
    #[allow(dead_code)]
    pub fn get(&self, name: &str) -> Option<Arc<PluginProcess>> {
        self.plugins.get(name).cloned()
    }

    /// 只保留 `keep` 列出的插件进程,其余关闭并移除(配置热重载时用:
    /// 新配置里删掉的插件,其常驻进程要一并回收)。
    pub fn retain(&mut self, keep: &dyn Fn(&str) -> bool) {
        let stale: Vec<String> = self
            .plugins
            .keys()
            .filter(|n| !keep(n))
            .cloned()
            .collect();
        for name in stale {
            if let Some(p) = self.plugins.remove(&name) {
                p.shutdown();
            }
        }
    }

    /// 关闭全部插件。
    #[allow(dead_code)]
    pub fn shutdown_all(&self) {
        for p in self.plugins.values() {
            p.shutdown();
        }
    }
}

/// 发请求并返回 (进程句柄, 请求 id, 响应)。响应可能是 `response`(一次性)
/// 或 `stream`(流式开始,后续用 `wait_for_chunk` 逐块取)。
pub async fn call_plugin_raw(
    manager: &Arc<Mutex<PluginManager>>,
    plugin: &Plugin,
    message: Value,
    timeout_secs: u64,
) -> Result<(Arc<PluginProcess>, String, Value), String> {
    let proc = {
        let mut m = manager.lock().map_err(|_| "插件管理器锁失败".to_string())?;
        m.ensure(plugin)?
    };
    let id = format!("r{}", std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0));
    let mut msg = message;
    msg["id"] = json!(id);
    let resp = proc
        .request(&id, msg, std::time::Duration::from_secs(timeout_secs.max(1)))
        .await?;
    Ok((proc, id, resp))
}

/// 等待 oneshot 的辅助(预留:插件内部可主动回推)。
pub fn _unused(_tx: oneshot::Sender<Value>) {}

/// 等待插件推送下一块数据。
///
/// 返回 `Some(chunk)` 表示有数据;`None` 表示流已结束;`Err` 表示超时或通信失败。
pub async fn wait_for_chunk(
    proc: &Arc<PluginProcess>,
    id: &str,
    seen: &mut usize,
    timeout_secs: u64,
) -> Result<Option<String>, String> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs.max(1));
    loop {
        let chunks = proc.peek_chunks(id);
        if chunks.len() > *seen {
            let c = chunks[*seen].clone();
            *seen += 1;
            return Ok(Some(c));
        }
        if proc.is_ended(id) {
            return Ok(None);
        }
        let wait = proc.notify.notified();
        if tokio::time::timeout(std::time::Duration::from_millis(50), wait)
            .await
            .is_err()
            && tokio::time::Instant::now() > deadline
        {
            return Err("插件流式响应超时".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_message() {
        let m = json!({"type": "request", "id": "r1"});
        assert_eq!(m["type"], "request");
    }
}
