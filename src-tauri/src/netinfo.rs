//! 网络环境探测:客户端 IP、当前无线网络名(SSID)、请求是否含图片。
//!
//! 用途:路由可以按「客户端来自哪个 IP / 当前连的是哪个无线网络」来选路。
//!
//! - 客户端 IP:优先取 `X-Forwarded-For` 的第一段(网关前面还有反代时有效),
//!   其次 `X-Real-IP`,最后退回本机看到的直连地址(无法拿到时为 None)。
//! - 无线网络名(SSID):Windows 用 `netsh wlan show interfaces` 解析;
//!   macOS 用 `networksetup -getairportnetwork`;Linux 读 `/proc/net/wireless` 不可靠,
//!   退回到 `nmcli` 输出的当前连接名。取不到时返回 None(路由按网络匹配的条件不命中)。

use serde_json::Value;
use std::process::Command;

/// 静默启动一个子进程:GUI 程序起控制台进程(如 netsh/ipconfig)时,
/// Windows 默认会弹出一个 cmd 黑窗口;加 CREATE_NO_WINDOW 抑制。
/// 非 Windows 平台原样返回。
pub fn silent_command(program: &str) -> Command {
    let cmd = Command::new(program);
    #[cfg(windows)]
    let cmd = {
        // CREATE_NO_WINDOW = 0x08000000(见 Win32PROCESS_CREATION_FLAGS)。
        use std::os::windows::process::CommandExt;
        let mut c = cmd;
        c.creation_flags(0x0800_0000);
        c
    };
    cmd
}

/// 从请求头里取客户端 IP。
///
/// 依次尝试:`X-Forwarded-For` 第一段 → `X-Real-IP` → `CF-Connecting-IP`。
pub fn client_ip_from_headers(headers: &std::collections::BTreeMap<String, String>) -> Option<String> {
    for key in ["x-forwarded-for", "x-real-ip", "cf-connecting-ip"] {
        let hit = headers
            .iter()
            .find(|(hk, _)| hk.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim().to_string());
        let Some(v) = hit else { continue };
        if v.is_empty() {
            continue;
        }
        // X-Forwarded-For 可能是 "client, proxy1, proxy2",取第一段。
        let first = v.split(',').next().unwrap_or("").trim();
        if !first.is_empty() {
            return Some(first.to_string());
        }
    }
    None
}

/// 请求体里是否含图片(base64 data URL / image 类型块 / OpenAI 的 image_url)。
///
/// 全量扫描整个请求体。**路由匹配请用 [`current_turn_contains_image`]**:
/// 历史消息里的图片不应算进当前请求。
pub fn body_contains_image(body: &Value) -> bool {
    let mut found = false;
    walk_json(body, &mut |v| {
        if !found && value_has_image(v) {
            found = true;
        }
    });
    found
}

/// 单个 JSON 节点是否是图片块。
fn value_has_image(v: &Value) -> bool {
    // Anthropic: {"type":"image","source":{...}} / OpenAI: {"type":"image_url",...}
    // / OpenAI Responses: {"type":"input_image",...}
    if let Some(t) = v.get("type").and_then(Value::as_str) {
        if t.eq_ignore_ascii_case("image")
            || t.eq_ignore_ascii_case("image_url")
            || t.eq_ignore_ascii_case("input_image")
        {
            return true;
        }
    }
    // Gemini: {"inline_data":{"mime_type":"image/...",...}}(同时认 camelCase
    // inlineData/fileData,后者旧的全量扫描漏判)。
    for key in ["inline_data", "inlineData", "file_data", "fileData"] {
        let mime = v
            .get(key)
            .and_then(|d| d.get("mime_type").or_else(|| d.get("mimeType")))
            .and_then(Value::as_str);
        if let Some(m) = mime {
            if m.starts_with("image/") {
                return true;
            }
        }
    }
    // 任何 data URL:image/...
    if let Some(s) = v.as_str() {
        if s.starts_with("data:image/") {
            return true;
        }
    }
    false
}

/// 当前轮是否含图片:只看最后一条用户消息,历史消息里的图片不算。
///
/// 客户端(Claude Code/Codex 等)发新消息时会把历史多模态内容原样带回请求体,
/// 全量扫描会把历史图片误判成「当前请求带图」,导致图片路由在纯文本轮也被命中
/// (表现为:上一轮发过图,之后所有纯文本请求都走图片路由)。这里按协议取
/// 最后一条 `role = user` 消息的内容扫描:
/// - Anthropic / OpenAI Chat:`messages[]` 的 `content`;
/// - Gemini:`contents[]` 的 `parts`;
/// - OpenAI Responses:`input[]` 的 `content`(字符串 input 必不含图);
/// - 都不是(未知结构):退回全量扫描,漏判比误判更难查。
pub fn current_turn_contains_image(body: &Value) -> bool {
    // Anthropic / OpenAI Chat Completions:messages[]。
    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        return last_user_field(msgs, "content").is_some_and(contains_image_in_content);
    }
    // Gemini:contents[](role=user,内容在 parts)。
    if let Some(contents) = body.get("contents").and_then(Value::as_array) {
        return last_user_field(contents, "parts").is_some_and(contains_image_in_content);
    }
    // OpenAI Responses:input 是消息项数组(字符串 input 是纯文本,必不含图)。
    if let Some(items) = body.get("input").and_then(Value::as_array) {
        return last_user_field(items, "content").is_some_and(contains_image_in_content);
    }
    body_contains_image(body)
}

/// 取消息数组里最后一条 `role = user` 的指定字段(如 content/parts)。
fn last_user_field<'a>(items: &'a [Value], field: &str) -> Option<&'a Value> {
    items
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get(field))
}

/// 一条消息的内容里是否含图片。字符串内容(纯文本)必不含图。
fn contains_image_in_content(content: &Value) -> bool {
    match content {
        Value::String(_) => false,
        other => {
            let mut found = false;
            walk_json(other, &mut |v| {
                if !found && value_has_image(v) {
                    found = true;
                }
            });
            found
        }
    }
}

/// 深度遍历 JSON,对每个对象/数组节点调用 `f`。
fn walk_json(v: &Value, f: &mut impl FnMut(&Value)) {
    f(v);
    match v {
        Value::Object(map) => {
            for (_, val) in map {
                walk_json(val, f);
            }
        }
        Value::Array(arr) => {
            for val in arr {
                walk_json(val, f);
            }
        }
        _ => {}
    }
}

/// 取本机当前连接的无线网络名(SSID)。取不到返回 None。
///
/// 结果缓存 5 秒:路由匹配每个请求都要问一次,不能每次都起进程。
pub fn current_ssid() -> Option<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
    let mut guard = CACHE.lock().ok()?;
    if let Some((at, val)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return val.clone();
        }
    }
    let val = detect_ssid();
    *guard = Some((Instant::now(), val.clone()));
    val
}

/// 按平台探测当前 SSID。
#[cfg(windows)]
fn detect_ssid() -> Option<String> {
    let out = silent_command("netsh")
        .args(["wlan", "show", "interfaces"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    parse_netsh_ssid(&text)
}

/// 解析 `netsh wlan show interfaces` 的输出,取第一个无线接口的 SSID。
/// 注意:netsh 输出里 `State` 行在 `SSID` 行**之前**,不能靠「Description…State」
/// 圈定块再找 SSID(那样 SSID 永远落在块外);直接找首个以 `SSID` 开头的行取值。
#[cfg(windows)]
fn parse_netsh_ssid(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        // BSSID 也以 "SSID" 结尾但不以 "SSID" 开头,StartsWith 天然排除;显式判断更稳。
        if t.starts_with("SSID") && !t.starts_with("BSSID") {
            let v = t["SSID".len()..].trim().trim_start_matches(':').trim();
            // 未连接时该行为空;多个无线接口时,第一个非空的 SSID 即可。
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn detect_ssid() -> Option<String> {
    let out = silent_command("networksetup")
        .args(["-getairportnetwork", "en0"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    // 输出形如:Current Wi-Fi Network: MyNet
    let v = text
        .split(':')
        .nth(1)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "You are not associated with an AirPort network.")?;
    Some(v)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn detect_ssid() -> Option<String> {
    // nmcli 的连接名通常就是 SSID;取当前活动的无线连接。
    let out = silent_command("nmcli")
        .args(["-t", "-f", "NAME,TYPE", "connection", "show", "--active"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    for line in text.lines() {
        let mut parts = line.split(':');
        let name = parts.next().unwrap_or("").trim();
        let kind = parts.next().unwrap_or("").trim();
        if kind.contains("wireless") && !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

#[cfg(not(any(windows, unix)))]
fn detect_ssid() -> Option<String> {
    None
}

/// 本机可见 / 已保存 / 已连接的无线网络名(SSID)列表。
///
/// 供 GUI 的路由匹配条件里下拉勾选,不用手工敲名字。
/// 结果缓存 10 秒:扫描 Wi-Fi 比较慢。
pub fn list_wifi_networks() -> Vec<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let mut guard = match CACHE.lock() {
        Ok(g) => g,
        Err(_) => return Vec::new(),
    };
    if let Some((at, vals)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(10) {
            return vals.clone();
        }
    }
    let vals = detect_wifi_networks();
    *guard = Some((Instant::now(), vals.clone()));
    vals
}

/// 往列表里追加一个不重复的 SSID。
fn push_ssid(list: &mut Vec<String>, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    if !list.iter().any(|s| s == name) {
        list.push(name.to_string());
    }
}

/// Windows:可见网络 + 已保存的配置文件 + 当前连接。
#[cfg(windows)]
fn detect_wifi_networks() -> Vec<String> {
    let mut out = Vec::new();
    // 可见网络:netsh wlan show networks mode=bssid
    if let Ok(o) = silent_command("netsh")
        .args(["wlan", "show", "networks", "mode=bssid"])
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        for line in text.lines() {
            let t = line.trim();
            // 行形如 "SSID 1 : MyNet"(BSSID 行以 BSSID 开头,不会命中)。
            let Some(rest) = t.strip_prefix("SSID") else {
                continue;
            };
            let Some(idx) = rest.find(':') else { continue };
            push_ssid(&mut out, &rest[idx + 1..]);
        }
    }
    // 已保存的配置文件:netsh wlan show profiles
    if let Ok(o) = silent_command("netsh")
        .args(["wlan", "show", "profiles"])
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        for line in text.lines() {
            let t = line.trim();
            if !(t.contains("Profile") || t.contains("配置文件")) {
                continue;
            }
            let Some(idx) = t.find(':') else { continue };
            push_ssid(&mut out, &t[idx + 1..]);
        }
    }
    // 当前连接的。
    if let Some(cur) = detect_ssid() {
        push_ssid(&mut out, &cur);
    }
    out
}

/// macOS:首选(已保存)网络 + 当前连接。
#[cfg(target_os = "macos")]
fn detect_wifi_networks() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(o) = silent_command("networksetup")
        .args(["-listpreferredwirelessnetworks", "en0"])
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        for line in text.lines() {
            let t = line.trim();
            // 首行是 "Preferred networks on en0:"(标题行,不是网络名)。
            if t.is_empty() || t.ends_with(':') {
                continue;
            }
            push_ssid(&mut out, t);
        }
    }
    if let Some(cur) = detect_ssid() {
        push_ssid(&mut out, &cur);
    }
    out
}

/// Linux:已保存的无线连接 + 当前可见的 Wi-Fi。
#[cfg(all(unix, not(target_os = "macos")))]
fn detect_wifi_networks() -> Vec<String> {
    let mut out = Vec::new();
    // 已保存的无线连接。
    if let Ok(o) = silent_command("nmcli")
        .args(["-t", "-f", "NAME,TYPE", "connection", "show"])
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        for line in text.lines() {
            let mut parts = line.split(':');
            let name = parts.next().unwrap_or("").trim();
            let kind = parts.next().unwrap_or("").trim();
            if kind.contains("wireless") {
                push_ssid(&mut out, name);
            }
        }
    }
    // 当前可见的 Wi-Fi。
    if let Ok(o) = silent_command("nmcli")
        .args(["-t", "-f", "SSID", "device", "wifi", "list"])
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        for line in text.lines() {
            push_ssid(&mut out, line.trim());
        }
    }
    if let Some(cur) = detect_ssid() {
        push_ssid(&mut out, &cur);
    }
    out
}

#[cfg(not(any(windows, unix)))]
fn detect_wifi_networks() -> Vec<String> {
    Vec::new()
}

/// 本机的 IPv4 地址(局域网内其它设备访问网关时用)。
///
/// 取第一个非回环的 IPv4;取不到返回 None。
pub fn local_ipv4() -> Option<String> {
    let out = silent_command("ipconfig").output().ok()?;
    parse_ipconfig_ipv4(&String::from_utf8_lossy(&out.stdout)).or_else(|| local_ipv4_via_socket())
}

/// 解析 `ipconfig` 输出里的第一个非回环 IPv4。
///
/// 输出形如:
/// ```text
///   IPv4 地址. . . . . . . . . . . . : 192.168.1.23
/// ```
#[cfg(windows)]
fn parse_ipconfig_ipv4(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        // 匹配 "IPv4 地址. . . : 192.168.1.23" 或 "IPv4 Address. . . : 192.168.1.23"
        let Some(idx) = line.find(':') else { continue };
        let (label, rest) = line.split_at(idx);
        if !label.contains("IPv4") {
            continue;
        }
        let ip = rest[1..].trim();
        if ip.is_empty() || ip.starts_with("127.") || ip == "0.0.0.0" {
            continue;
        }
        if ip.parse::<std::net::Ipv4Addr>().is_ok() {
            return Some(ip.to_string());
        }
    }
    None
}

#[cfg(not(windows))]
fn parse_ipconfig_ipv4(_text: &str) -> Option<String> {
    None
}

/// 退回方案:连一个外部地址,看本机 socket 用的源 IP(不实际发包)。
fn local_ipv4_via_socket() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    let addr = sock.local_addr().ok()?;
    let ip = addr.ip();
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    Some(ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn picks_first_forwarded_ip() {
        let mut h = BTreeMap::new();
        h.insert("x-forwarded-for".into(), "10.0.0.5, 10.0.0.9".into());
        assert_eq!(client_ip_from_headers(&h), Some("10.0.0.5".into()));
    }

    #[test]
    fn no_ip_headers_means_none() {
        let h = BTreeMap::new();
        assert_eq!(client_ip_from_headers(&h), None);
    }

    #[test]
    fn detects_anthropic_image_block() {
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "看这个"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "..."}}
            ]}]
        });
        assert!(body_contains_image(&body));
    }

    #[test]
    fn detects_openai_image_url() {
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
            ]}]
        });
        assert!(body_contains_image(&body));
    }

    #[test]
    fn text_only_is_not_image() {
        let body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hello"}]
        });
        assert!(!body_contains_image(&body));
    }

    #[test]
    fn current_turn_image_in_last_user_message() {
        // 最后一条 user 消息带图:当前轮含图。
        let body = json!({
            "messages": [
                {"role": "user", "content": " earlier"},
                {"role": "assistant", "content": "hi"},
                {"role": "user", "content": [
                    {"type": "text", "text": "看这个"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "..."}}
                ]}
            ]
        });
        assert!(current_turn_contains_image(&body));
    }

    #[test]
    fn current_turn_ignores_history_image() {
        // 图片在历史消息里、最后一条 user 是纯文本:当前轮不算含图
        // (此前全量扫描会误判,导致纯文本轮也走图片路由)。
        let body = json!({
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "看这个"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "..."}}
                ]},
                {"role": "assistant", "content": "好的,我看到了"},
                {"role": "user", "content": "继续,不用图了"}
            ]
        });
        assert!(body_contains_image(&body)); // 全量扫描仍能找到(工具用途)
        assert!(!current_turn_contains_image(&body));
    }

    #[test]
    fn current_turn_openai_image_url_in_last_message() {
        let body = json!({
            "messages": [
                {"role": "user", "content": [
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
                ]},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "文字继续"}
            ]
        });
        assert!(!current_turn_contains_image(&body));

        let with_image = json!({
            "messages": [
                {"role": "user", "content": [
                    {"type": "image_url", "image_url": {"url": "https://example.com/a.png"}}
                ]}
            ]
        });
        assert!(current_turn_contains_image(&with_image));
    }

    #[test]
    fn current_turn_gemini_parts() {
        // Gemini:contents[].parts,最后一条 user 的 parts 含 inline_data。
        let history_image = json!({
            "contents": [
                {"role": "user", "parts": [
                    {"text": "看图"},
                    {"inline_data": {"mime_type": "image/png", "data": "AAA"}}
                ]},
                {"role": "model", "parts": [{"text": "ok"}]},
                {"role": "user", "parts": [{"text": "继续"}]}
            ]
        });
        assert!(!current_turn_contains_image(&history_image));

        let camel_case = json!({
            "contents": [
                {"role": "user", "parts": [
                    {"inlineData": {"mimeType": "image/png", "data": "AAA"}}
                ]}
            ]
        });
        assert!(current_turn_contains_image(&camel_case));
    }

    #[test]
    fn current_turn_responses_input_array() {
        // OpenAI Responses:input[] 消息项;图片在历史项里不算。
        let body = json!({
            "input": [
                {"role": "user", "content": [
                    {"type": "input_image", "image_url": "https://example.com/a.png"}
                ]},
                {"role": "assistant", "content": [{"type": "output_text", "text": "ok"}]},
                {"role": "user", "content": [{"type": "input_text", "text": "继续"}]}
            ]
        });
        assert!(!current_turn_contains_image(&body));
    }

    #[test]
    fn current_turn_no_user_message_falls_back_to_false() {
        // 没有 user 消息(system-only / 全是 assistant):按无图处理。
        let body = json!({
            "messages": [
                {"role": "system", "content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}]}
            ]
        });
        assert!(!current_turn_contains_image(&body));
    }

    #[test]
    #[cfg(windows)]
    fn parses_netsh_ssid() {
        // 真实 netsh 输出顺序:State 行在 SSID 行之前。
        let text = "    Name                   : WLAN\n    Description            : Intel(R) Dual Band Wireless-AC 8265\n    State                  : connected\n    SSID                   : MyHomeNet\n    BSSID                  : 00:11:22:33:44:55\n";
        assert_eq!(parse_netsh_ssid(text), Some("MyHomeNet".into()));
    }

    #[test]
    #[cfg(windows)]
    fn netsh_ssid_empty_when_disconnected() {
        // 未连接时 SSID 行值为空(BSSID 行不能误当成 SSID)。
        let text = "    State                  : disconnected\n    SSID                   :\n    BSSID                  :\n";
        assert_eq!(parse_netsh_ssid(text), None);
    }

    #[test]
    fn push_ssid_dedups_and_skips_empty() {
        let mut v: Vec<String> = Vec::new();
        push_ssid(&mut v, " NetA ");
        push_ssid(&mut v, "NetA");
        push_ssid(&mut v, "");
        push_ssid(&mut v, "  ");
        push_ssid(&mut v, "NetB");
        assert_eq!(v, vec!["NetA".to_string(), "NetB".to_string()]);
    }

    #[cfg(windows)]
    #[test]
    fn parses_netsh_networks() {
        let text = "\nInterface name : Wi-Fi\nThere are 2 networks currently visible.\n\nSSID 1 : HomeNet\n    Authentication : WPA2-Personal\n    BSSID 1 : aa:bb:cc:dd:ee:ff\n\nSSID 2 : Office\n    Authentication : Open\n";
        let mut out: Vec<String> = Vec::new();
        for line in text.lines() {
            let t = line.trim();
            let Some(rest) = t.strip_prefix("SSID") else { continue };
            let Some(idx) = rest.find(':') else { continue };
            super::push_ssid(&mut out, &rest[idx + 1..]);
        }
        assert_eq!(out, vec!["HomeNet".to_string(), "Office".to_string()]);
    }
}
