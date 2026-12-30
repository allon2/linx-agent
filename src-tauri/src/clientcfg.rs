//! 客户端配置管理:把本网关地址写进 Codex / Claude Code / DeepSeek harness / OpenCode /
//! Antigravity CLI 的配置文件,并支持还原(备份 → 写入 → 还原)。
//!
//! 每个客户端的配置文件路径、格式与要改的键:
//!
//! | 客户端 | 文件 | 格式 | 键 |
//! |---|---|---|---|
//! | Claude Code | `~/.claude/settings.json` | JSON | `env.ANTHROPIC_BASE_URL` / `env.ANTHROPIC_AUTH_TOKEN` |
//! | Codex | `~/.codex/config.toml` | TOML | `[model_providers.<id>]` + 顶层 `model_provider` |
//! | DeepSeek harness | `~/.dsh/settings.yaml` | YAML | `llm-pi-ai.providers.<id>.baseURL` |
//! | OpenCode | `~/.config/opencode/opencode.json` | JSON | `provider.<id>.options.baseURL` |
//! | Antigravity | `~/.gemini/antigravity-cli/settings.json` | JSON | `modelProvider` + `customModelsConfig` + 用户环境变量 |
//!
//! 写入前总是把原文件备份到 `~/.linx-agent/client-backups/<client>/<时间戳>/`,
//! 还原时取最新一份备份写回。

use std::path::PathBuf;

use crate::config::{Config, RouteKind};

/// 支持的客户端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    ClaudeCode,
    Codex,
    DeepseekHarness,
    Opencode,
    Antigravity,
}

impl Client {
    pub const ALL: [Client; 5] = [
        Client::ClaudeCode,
        Client::Codex,
        Client::DeepseekHarness,
        Client::Opencode,
        Client::Antigravity,
    ];

    pub fn key(&self) -> &'static str {
        match self {
            Client::ClaudeCode => "claude",
            Client::Codex => "codex",
            Client::DeepseekHarness => "deepseek",
            Client::Opencode => "opencode",
            Client::Antigravity => "antigravity",
        }
    }

    pub fn display(&self) -> &'static str {
        match self {
            Client::ClaudeCode => "Claude Code",
            Client::Codex => "Codex",
            Client::DeepseekHarness => "DeepSeek harness",
            Client::Opencode => "OpenCode",
            Client::Antigravity => "Antigravity CLI",
        }
    }

    /// 配置文件路径(Windows 与 Unix 各自的家目录约定)。
    ///
    /// **dsh 0.2.x 起配置迁移**(2026-12-30 实测):`~/.dsh/settings.yaml` 被
    /// 废弃——启动时改名 `.imported`、内容迁进 profile 补丁层
    /// (`~/.dsh/profiles/<profile>/cordis.patch.yml` 的 `llm-pi-ai` 条目,
    /// desktop 应用的 profile 固定叫 `desktop`)。这里返回**新路径**;写法
    /// 见 `apply_dsh`(旧 `settings.yaml` 存在时按旧格式兼容写)。
    pub fn config_path(&self) -> Option<PathBuf> {
        let home = home_dir()?;
        Some(match self {
            Client::ClaudeCode => home.join(".claude").join("settings.json"),
            Client::Codex => home.join(".codex").join("config.toml"),
            Client::DeepseekHarness => home
                .join(".dsh")
                .join("profiles")
                .join("desktop")
                .join("cordis.patch.yml"),
            // OpenCode 用 XDG 配置目录,Windows 上也在 ~/.config/opencode。
            Client::Opencode => home.join(".config").join("opencode").join("opencode.json"),
            // Antigravity CLI(agy)的设置文件。
            Client::Antigravity => home
                .join(".gemini")
                .join("antigravity-cli")
                .join("settings.json"),
        })
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 备份根目录:`~/.linx-agent/client-backups/`(旧 `~/.agent-gateway/`
/// 首次运行时随数据目录整体迁移)。
fn backup_root() -> Option<PathBuf> {
    // 测试用线程级覆盖:并行测试各自用独立目录,避免互相抢同一个备份文件。
    #[cfg(test)]
    {
        if let Some(p) = TEST_BACKUP_ROOT.with(|r| r.borrow().clone()) {
            return Some(p);
        }
    }
    Some(crate::config::data_home_dir().join("client-backups"))
}

#[cfg(test)]
thread_local! {
    static TEST_BACKUP_ROOT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// 测试用:把本线程的备份根目录指到临时目录。
#[cfg(test)]
fn set_test_backup_root(path: PathBuf) {
    TEST_BACKUP_ROOT.with(|r| *r.borrow_mut() = Some(path));
}

#[cfg(test)]
thread_local! {
    /// 测试用线程级覆盖:agy settings.json 的注入路径。
    /// `set_antigravity_model` 走 `config_path()`(真实家目录),没有这个
    /// 覆盖的话测试会直接改写用户真实的 antigravity 配置(已发生过)。
    static TEST_ANTIGRAVITY_PATH: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// 测试用:把本线程的 agy settings.json 路径指到临时目录。
#[cfg(test)]
fn set_test_antigravity_path(path: PathBuf) {
    TEST_ANTIGRAVITY_PATH.with(|r| *r.borrow_mut() = Some(path));
}

/// 把某客户端当前配置备份一份,返回备份文件路径。
fn backup_file(client: Client, path: &std::path::Path) -> Result<PathBuf, String> {
    if !path.exists() {
        return Err(format!("{} 配置文件不存在: {}", client.display(), path.display()));
    }
    let dir = backup_root()
        .ok_or("找不到家目录")?
        .join(client.key())
        .join(stamp_now().to_string());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(path.file_name().ok_or("路径没有文件名")?);
    std::fs::copy(path, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// 列出某客户端的备份历史(时间戳目录里与配置同名的文件,旧→新)。
///
/// 「还原备份」弹窗的数据源:每项 `{stamp, path, mtime}`,时间戳是备份目录名
/// (秒);mtime 取文件修改时间兜底展示。`pre-restore/` 子目录不参与(它存的
/// 是还原前的当前态,不是历史备份)。
pub fn list_backups(client: Client) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let Some(path) = client.config_path() else {
        return out;
    };
    let Some(fname) = path.file_name().map(|s| s.to_os_string()) else {
        return out;
    };
    let Some(root) = backup_root().map(|r| r.join(client.key())) else {
        return out;
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return out;
    };
    for entry in rd.flatten() {
        let Ok(stamp) = entry.file_name().to_string_lossy().parse::<u64>() else {
            continue; // pre-restore/ 等非时间戳目录跳过。
        };
        let cand = entry.path().join(&fname);
        if !cand.is_file() {
            continue;
        }
        let mtime = entry
            .metadata()
            .or_else(|_| cand.metadata())
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(stamp);
        out.push(serde_json::json!({
            "stamp": stamp,
            "path": cand.to_string_lossy(),
            "mtime": mtime,
        }));
    }
    out.sort_by_key(|v| v["stamp"].as_u64().unwrap_or(0));
    out
}

/// 还原到指定的某份备份(弹窗里按历史挑选)。
///
/// `stamp` 传 `None` = 兼容旧流程取最新;传具体时间戳 = 还原到那一份。
/// 还原前照旧把当前态另存到 `pre-restore/`,当前态随时可再捞回来。
fn restore_from_backup(
    client: Client,
    path: &std::path::Path,
    stamp: Option<u64>,
) -> Result<PathBuf, String> {
    let root = backup_root()
        .ok_or("找不到家目录")?
        .join(client.key());
    let want_file = path.file_name().ok_or("路径没有文件名")?.to_os_string();
    let mut best: Option<(u64, PathBuf)> = None;
    if let Ok(rd) = std::fs::read_dir(&root) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Ok(s) = name.to_string_lossy().parse::<u64>() else {
                continue;
            };
            // 指定了时间戳只认它;没指定取最新(原有行为)。
            if let Some(want) = stamp {
                if s != want {
                    continue;
                }
            }
            let cand = entry.path().join(&want_file);
            if cand.exists() && best.as_ref().map(|(bs, _)| s > *bs).unwrap_or(true) {
                best = Some((s, cand));
            }
        }
    }
    let src = best.ok_or_else(|| {
        format!(
            "{} 没有可用的备份{}",
            client.display(),
            stamp.map(|s| format!("(时间戳 {s})")).unwrap_or_default()
        )
    })?.1;
    if path.exists() {
        // 还原前先备份当前态:放在 pre-restore/ 下,不参与“最新备份”的选择。
        let dir = root
            .join("pre-restore")
            .join(stamp_now().to_string());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::copy(path, dir.join(&want_file))
            .map_err(|e| e.to_string())?;
    }
    std::fs::copy(&src, path).map_err(|e| e.to_string())?;
    Ok(src)
}

/// 当前时间戳(秒)。
fn stamp_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 网关生效模型的一条清单项。
///
/// - `id`:网关公开名(别名或上游模型名),客户端发请求时用的 slug,不能改;
/// - `provider`:所属 AI 提供商名(来自 `/v1/models` 的 `owned_by`),
///   仅用于 codex 模型目录里的显示名前缀,让 /model 选择器能区分来源。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GatewayModel {
    pub id: String,
    #[serde(default)]
    pub provider: String,
}

impl GatewayModel {
    /// 显示名:有提供商名且 id 尚未带该前缀时,加 `提供商/` 前缀。
    ///
    /// 模型名本身可能已含 `/`(如 `bigcode/starcoder2-15b`),那不影响——
    /// 判断的是是否已以 `{provider}/` 开头,避免重复叠加前缀。
    pub fn display_name(&self) -> String {
        if self.provider.is_empty() || self.id.starts_with(&format!("{}/", self.provider)) {
            self.id.clone()
        } else {
            format!("{}/{}", self.provider, self.id)
        }
    }
}

/// 从任意 JSON 值解析模型清单项(兼容旧格式:纯字符串 = 只有 id)。
pub fn gateway_model_from_json(v: &serde_json::Value) -> Option<GatewayModel> {
    match v {
        serde_json::Value::String(s) => Some(GatewayModel {
            id: s.clone(),
            provider: String::new(),
        }),
        serde_json::Value::Object(_) => Some(GatewayModel {
            id: v.get("id")?.as_str()?.to_string(),
            provider: v
                .get("provider")
                .and_then(|p| p.as_str())
                .unwrap_or_default()
                .to_string(),
        }),
        _ => None,
    }
}

/// 写入网关地址到客户端配置(先备份,再按格式改写)。
/// `models` 供 DeepSeek harness 使用:它的 provider 不在内置目录里时必须显式列出模型。
/// `classifier_model` 为安全分类器模型公开名(Claude Code 写 `CLAUDE_CODE_AUTO_MODE_MODEL`;
/// `None` = 从网关配置自动解析,解析不出则删除该键)。
/// `default_route` 为 Claude Code 启动默认路由名(可空):有值时 Claude Code 的
/// `ANTHROPIC_MODEL` / `ANTHROPIC_DEFAULT_OPUS_MODEL` 写成
/// `<route_prefix>/<路由名>`(请求带该名进来直接命中同名路由),
/// 不设则用生效模型清单的第一个。
pub fn apply_gateway(
    client: Client,
    base_url: &str,
    api_key: &str,
    models: &[GatewayModel],
    classifier_model: Option<&str>,
    default_route: Option<&str>,
    antigravity_model: Option<&str>,
) -> Result<String, String> {
    let path = client
        .config_path()
        .ok_or("找不到家目录")?;
    // 网关的生效模型列表(第一个即默认模型),供各客户端把"用哪个模型"也指到网关,
    // 并让 /model 选择器里能选中这些自定义模型。
    let models = models.to_vec();
    let summary = match client {
        Client::ClaudeCode => {
            apply_claude(&path, base_url, api_key, &models, classifier_model, default_route)?
        }
        Client::Codex => apply_codex(&path, base_url, api_key, &models)?,
        Client::DeepseekHarness => apply_dsh(&path, base_url, api_key, &models)?,
        Client::Opencode => apply_opencode(&path, base_url, api_key, &models)?,
        // Antigravity 的 API key 走用户环境变量(GEMINI_API_KEY,agy 启动硬性要求),
        // settings.json 里没有密钥字段——写入在分发层做,单测只测 settings.json 部分。
        // 显式指定默认模型(antigravity_model)时一并写入顶层 model 键(agy 启动即用它)。
        Client::Antigravity => {
            let s = apply_antigravity(&path, base_url, api_key, &models, antigravity_model)?;
            apply_antigravity_env(base_url, api_key)?;
            format!("{s} + 环境变量 GEMINI_API_KEY/GOOGLE_GEMINI_BASE_URL(新开终端生效)")
        }
    };
    Ok(summary)
}

// ---------- Claude Code (JSON) ----------

fn apply_claude(
    path: &std::path::Path,
    base_url: &str,
    api_key: &str,
    models: &[GatewayModel],
    classifier_model: Option<&str>,
    default_route: Option<&str>,
) -> Result<String, String> {
    backup_file(Client::ClaudeCode, path)?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("settings.json 解析失败: {e}"))?;
    let env = v
        .as_object_mut()
        .ok_or("settings.json 顶层不是对象")?
        .entry("env")
        .or_insert_with(|| serde_json::json!({}));
    let env = env
        .as_object_mut()
        .ok_or("settings.json 的 env 不是对象")?;
    env.insert("ANTHROPIC_BASE_URL".into(), base_url.into());
    // AUTH_TOKEN 不能写空串:Claude Code 见空 token 会视为未登录,直接报
    // "Not logged in · Please run /login"。网关不校验密钥时(api_keys/local_keys
    // 全空)值是什么都行,这里用占位值保证非空。
    let token = if api_key.trim().is_empty() {
        "linx-agent"
    } else {
        api_key
    };
    env.insert("ANTHROPIC_AUTH_TOKEN".into(), token.into());
    // 生效模型:默认请求模型 + /model 选择器三档(opus/sonnet/haiku)映射到网关模型,
    // 不映射的话 /model 里选出来的还是官方模型名,不会经过网关路由。
    // 三档分别取清单里不同的模型(第 1/2/3 个,不足时向后复用第一个),
    // 这样发布的多条路由(如 图片/csii/csii_network)都能出现在 /model 选择器里,
    // 而不是只显示第一条。
    // 设了默认路由(default_route)时,默认模型与 opus 档用
    // `<route_prefix>/<路由名>`——请求带着这个名字进来,网关剥前缀直接命中
    // 同名路由,Claude 启动即走该路由(不再按清单第一个)。
    let route_public_name = default_route
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|rn| {
            let prefix = crate::config::DEFAULT_ROUTE_PUBLIC_PREFIX;
            format!("{prefix}/{rn}")
        });
    let default_model = match &route_public_name {
        Some(rn) => Some(rn.clone()),
        None => models.first().map(|m| m.id.clone()),
    };
    let default_model = default_model.as_deref();
    let pick = |i: usize| -> Option<&str> {
        if models.is_empty() {
            None
        } else {
            Some(models[i.min(models.len() - 1)].id.as_str())
        }
    };
    if let Some(m) = default_model {
        let sonnet = pick(1);
        let haiku = pick(2);
        env.insert("ANTHROPIC_MODEL".into(), m.into());
        env.insert("ANTHROPIC_SMALL_FAST_MODEL".into(), haiku.unwrap_or(m).into());
        // opus 档跟随默认路由(启动默认);sonnet/haiku 仍按清单顺序铺满三档。
        env.insert(
            "ANTHROPIC_DEFAULT_OPUS_MODEL".into(),
            route_public_name.as_deref().unwrap_or(m).into(),
        );
        env.insert("ANTHROPIC_DEFAULT_SONNET_MODEL".into(), sonnet.unwrap_or(m).into());
        env.insert("ANTHROPIC_DEFAULT_HAIKU_MODEL".into(), haiku.unwrap_or(m).into());
    }
    // auto mode 安全分类器模型:**设了默认路由时跟随默认路由**(前缀名)——
    // auto-mode 的分类调用是独立小请求、不带主对话模型前缀,裸名会被高优先级
    // 兜底路由截走;否则用调用方从网关配置解析的分类器模型;都没有则删掉旧键。
    let auto_mode_value: Option<String> = match &route_public_name {
        Some(rn) => Some(rn.clone()),
        None => classifier_model.map(|s| s.to_string()),
    };
    match auto_mode_value {
        Some(m) => env.insert(AUTO_MODE_MODEL_KEY.into(), m.into()),
        None => env.remove(AUTO_MODE_MODEL_KEY),
    };
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(path, out + "\n").map_err(|e| e.to_string())?;
    Ok(if default_model.is_some() {
        "env.ANTHROPIC_BASE_URL / ANTHROPIC_AUTH_TOKEN + 模型映射(默认+opus/sonnet/haiku+auto mode)".into()
    } else {
        "env.ANTHROPIC_BASE_URL / ANTHROPIC_AUTH_TOKEN".into()
    })
}

/// Claude Code 的 auto mode 安全分类器模型环境变量名。
const AUTO_MODE_MODEL_KEY: &str = "CLAUDE_CODE_AUTO_MODE_MODEL";

/// 从网关配置解析安全分类器模型(公开名,发给 Claude Code 用的 slug)。
///
/// 分类器 = 第一条 `kind = classifier` 的路由;取其第一个目标的模型公开名:
/// - `{upstream, models: [模型]}` → 该模型在所属供应商里的公开名(`model_meta.alias`,没有别名用模型名本身);
/// - `{route: 路由名}` → 被引用路由第一个目标里同样解析(只展开一层,嵌套引用尽力而为)。
/// - `server.route_prefix` 命中的同名普通路由由 `model` 侧路由匹配,分类器目标引用它时
///   直接按其目标解析。
/// 解析不出(无分类器路由 / 目标为空 / 引用的路由不存在)返回 `None` = 不写该键。
pub fn classifier_auto_mode_model(cfg: &Config) -> Option<String> {
    let route = cfg
        .routes
        .iter()
        .find(|r| r.kind == Some(RouteKind::Classifier) && r.enabled)?;
    // 逐个目标试:失效的目标跳过,取第一个可用目标解析出的模型公开名。
    route
        .targets
        .iter()
        .find_map(|tg| resolve_target_model(cfg, tg, 0))
}

/// 从单个路由目标解析模型公开名(带一层引用路由展开,深度限制防死循环)。
/// 失效(`enabled = false`)的目标跳过——由调用方给整个 targets 列表逐个试。
fn resolve_target_model(cfg: &Config, tg: &crate::config::RouteTarget, depth: u8) -> Option<String> {
    if depth > 4 {
        return None;
    }
    if !tg.enabled {
        return None;
    }
    // 引用路由:展开被引用路由的第一个目标(失效的被引用路由跳过)。
    if let Some(rn) = tg.route.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let r = cfg
            .routes
            .iter()
            .find(|r| r.enabled && r.name.as_deref() == Some(rn))?;
        return resolve_target_model(cfg, r.targets.first()?, depth + 1);
    }
    let up = cfg
        .upstreams
        .iter()
        .find(|u| u.name == tg.upstream && u.enabled)?;
    // 目标模型列表第一个(空 = 不改写,用上游默认模型)。
    let m = tg
        .effective_models()
        .first()
        .cloned()
        .or_else(|| up.default_model.clone())?;
    Some(public_model_name(up, &m))
}

/// 模型的公开名:`model_meta.alias` 非空用别名,否则用上游模型名本身。
fn public_model_name(
    up: &crate::config::Upstream,
    model: &str,
) -> String {
    up.model_meta
        .get(model)
        .and_then(|mm| mm.alias.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(model)
        .to_string()
}

/// 把 `CLAUDE_CODE_AUTO_MODE_MODEL` 写进 `~/.claude/settings.json`(存在该文件才写)。
///
/// `model` 传 `None` = 删除该键(分类器没配模型时不留旧值)。
/// 直接改文件、不备份不还原:只动 env 里这一个键,其余内容(注释没有,JSON)原样保留。
/// 失败只返回 Err 由调用方决定是否提示,不影响配置本身已保存的事实。
pub fn set_claude_auto_mode_model(model: Option<&str>) -> Result<(), String> {
    let path = Client::ClaudeCode
        .config_path()
        .ok_or("找不到家目录")?;
    if !path.exists() {
        return Ok(()); // Claude Code 还没装,无需写。
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("settings.json 解析失败: {e}"))?;
    // env 块不存在时要写模型则新建一块,删除时无事可做。
    let env = match v
        .as_object_mut()
        .ok_or("settings.json 顶层不是对象")?
        .get_mut("env")
        .and_then(|e| e.as_object_mut())
    {
        Some(env) => env,
        None if model.is_none() => return Ok(()),
        None => {
            v.as_object_mut()
                .ok_or("settings.json 顶层不是对象")?
                .insert("env".into(), serde_json::json!({}));
            v.get_mut("env")
                .and_then(|e| e.as_object_mut())
                .ok_or("env 块创建失败")?
        }
    };
    match model {
        Some(m) => env.insert(AUTO_MODE_MODEL_KEY.into(), m.into()),
        None => env.remove(AUTO_MODE_MODEL_KEY),
    };
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(&path, out + "\n").map_err(|e| e.to_string())?;
    Ok(())
}

/// 把 Claude Code 的启动默认模型改成 `model`(「默认路由」下拉选完即生效)。
///
/// 只动 env 里 `ANTHROPIC_MODEL` 与 `ANTHROPIC_DEFAULT_OPUS_MODEL` 两个键
/// (启动请求与 /model 的 opus 档);sonnet/haiku 档保持 apply 时的清单映射不动。
/// 与 `set_claude_auto_mode_model` 同款:文件不存在跳过,不备份、失败返回 Err。
pub fn set_claude_default_model(model: &str) -> Result<(), String> {
    let path = Client::ClaudeCode
        .config_path()
        .ok_or("找不到家目录")?;
    if !path.exists() {
        return Ok(()); // Claude Code 还没装,无需写。
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("settings.json 解析失败: {e}"))?;
    let env = match v
        .as_object_mut()
        .ok_or("settings.json 顶层不是对象")?
        .get_mut("env")
        .and_then(|e| e.as_object_mut())
    {
        Some(env) => env,
        // env 块不存在:说明没 apply 过,只新建块写默认模型。
        None => {
            v.as_object_mut()
                .ok_or("settings.json 顶层不是对象")?
                .insert("env".into(), serde_json::json!({}));
            v.get_mut("env")
                .and_then(|e| e.as_object_mut())
                .ok_or("env 块创建失败")?
        }
    };
    env.insert("ANTHROPIC_MODEL".into(), model.into());
    env.insert("ANTHROPIC_DEFAULT_OPUS_MODEL".into(), model.into());
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(&path, out + "\n").map_err(|e| e.to_string())?;
    Ok(())
}

/// Antigravity CLI(agy)的启动默认模型(写入 settings.json 顶层 `model` 键)。
/// 与 Claude Code 的 `ANTHROPIC_MODEL` 同理:agy 启动后的首个请求就用这个模型,
/// 值必须是网关公开名(customModels 里的 key),路由靠它匹配。
const ANTIGRAVITY_MODEL_KEY: &str = "model";

/// 把 agy 的启动默认模型写进 `~/.gemini/antigravity-cli/settings.json`(存在该文件才写)。
///
/// 只动顶层 `model` 键,其余内容(modelProvider/customModelsConfig/权限等)原样保留。
/// 与 `set_claude_auto_mode_model` 同款:文件不存在跳过(未 apply 过则没有可改的),
/// 不备份、失败返回 Err 由调用方决定是否提示。
/// `model` 传 `None` = 删除该键(下次 apply 恢复为生效模型清单的第一个)。
pub fn set_antigravity_model(model: Option<&str>) -> Result<(), String> {
    let path = Client::Antigravity
        .config_path()
        .ok_or("找不到家目录")?;
    // 测试用线程级覆盖:测试环境里 config_path 指向真实家目录,绝不许写。
    // (文件不存在跳过;测试另给路径写入与断言。)
    #[cfg(test)]
    {
        if let Some(p) = TEST_ANTIGRAVITY_PATH.with(|r| r.borrow().clone()) {
            return set_antigravity_model_at(&p, model);
        }
    }
    if !path.exists() {
        return Ok(()); // agy 还没装 / 没 apply 过,无需写。
    }
    set_antigravity_model_at(&path, model)
}

/// `set_antigravity_model` 的实际写入逻辑(路径由参数传入,测试可注入)。
fn set_antigravity_model_at(path: &std::path::Path, model: Option<&str>) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    if text.trim().is_empty() && !path.exists() {
        return Ok(()); // 文件不存在:agy 还没装 / 没 apply 过,无需写。
    }
    let mut v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("settings.json 解析失败: {e}"))?;
    let obj = v.as_object_mut().ok_or("settings.json 顶层不是对象")?;
    match model {
        Some(m) => {
            obj.insert(ANTIGRAVITY_MODEL_KEY.into(), m.into());
        }
        None => {
            obj.remove(ANTIGRAVITY_MODEL_KEY);
        }
    }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(path, out + "\n").map_err(|e| e.to_string())?;
    Ok(())
}

// ---------- Codex (TOML) ----------

fn apply_codex(
    path: &std::path::Path,
    base_url: &str,
    api_key: &str,
    models: &[GatewayModel],
) -> Result<String, String> {
    backup_file(Client::Codex, path)?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("config.toml 解析失败: {e}"))?;
    // 保留注释与格式的 TOML 编辑:写 provider 段 + 顶层 model_provider。
    let providers = doc
        .as_table_mut()
        .entry("model_providers")
        .or_insert(toml_edit::Item::Table({
            let mut t = toml_edit::Table::new();
            t.set_implicit(true);
            t
        }));
    let table = providers
        .as_table_mut()
        .ok_or("model_providers 不是表")?
        .entry("agent-gw")
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    let table = table.as_table_mut().ok_or("model_providers.agent-gw 不是表")?;
    table["name"] = toml_edit::value("agent-gateway");
    table["base_url"] = toml_edit::value(format!("{base_url}/v1"));
    // codex 0.172+ 不认 `key` 字段(会报 unrecognized 并忽略),鉴权用 experimental_bearer_token;
    // 密钥为空(网关不校验)时不写,免得发一个空 Bearer 头。
    if !api_key.trim().is_empty() {
        table["experimental_bearer_token"] = toml_edit::value(api_key);
    } else {
        table.remove("experimental_bearer_token");
        table.remove("key");
    }
    table["requires_openai_auth"] = toml_edit::value(false);
    table["wire_api"] = toml_edit::value("responses");
    // 顶层 model_provider:用 as_table_mut().insert,避免索引赋值在键缺失时 panic。
    doc.as_table_mut()
        .insert("model_provider", toml_edit::value("agent-gw"));
    // 模型目录:model_catalog_json 指向的 JSON 会整体替换 codex 内置目录,
    // 所以目录 = 官方模型(内嵌基准,保住 gpt-5.x 等原生条目) + 网关生效模型,
    // 两类都能在 /model 选择器里选。目录文件放 config.toml 同目录(agent-gw-models.json)。
    let mut wrote_catalog = false;
    if !models.is_empty() {
        let catalog_path = path
            .parent()
            .ok_or("config.toml 没有父目录")?
            .join("agent-gw-models.json");
        // 官方基准条目:编译期嵌入的 codex 内置目录(含原始 model_messages 指令模板,
        // 这是 codex 解析目录的硬校验项——每条模型都必须有指令模板)。
        let mut entries: Vec<serde_json::Value> = serde_json::from_slice::<serde_json::Value>(
            include_bytes!("../resources-codex-models.json"),
        )
        .map_err(|e| format!("内嵌模型目录解析失败: {e}"))?
        .get("models")
        .and_then(|m| m.as_array().cloned())
        .ok_or("内嵌模型目录缺少 models 数组")?;
        // 网关模型插在最前(priority 0 < 官方 1..),/model 选择器里自定义模型排顶部。
        // slug 保持网关公开名(路由匹配靠它),display_name 带提供商前缀(选择器里区分来源)。
        let gateway: Vec<serde_json::Value> =
            models.iter().map(|m| codex_catalog_entry(m)).collect();
        let mut all = gateway;
        all.extend(entries);
        entries = all;
        let catalog = serde_json::json!({ "models": entries });
        std::fs::write(
            &catalog_path,
            serde_json::to_string_pretty(&catalog).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        doc.as_table_mut().insert(
            "model_catalog_json",
            toml_edit::value(catalog_path.to_string_lossy().to_string()),
        );
        // 顶层 model:把 codex 默认模型指向网关的生效模型(列表第一个的公开名)。
        doc.as_table_mut()
            .insert("model", toml_edit::value(models[0].id.clone()));
        wrote_catalog = true;
    }
    // 写入可能撞上杀毒软件/其他进程对刚生成文件的瞬时锁(os error 32),短重试 3 次。
    write_with_retry(path, &doc.to_string())?;
    // codex 常驻 app-server daemon 只在启动时读一次 model_catalog_json/模型配置;
    // 写完必须重启 daemon,否则正在跑的 codex 会话 /model 里看不到新模型。
    // 尽力而为:daemon 没装/命令失败都不影响 apply 本身。
    let daemon_note = match restart_codex_daemon() {
        Ok(Some(msg)) => format!(" + codex daemon 重启({msg})"),
        Ok(None) => String::new(),
        Err(_) => String::new(),
    };
    let summary: &str = match wrote_catalog {
        true => "[model_providers.agent-gw] + model_provider + model + model_catalog_json",
        false => "[model_providers.agent-gw] + model_provider",
    };
    Ok(format!("{summary}{daemon_note}"))
}

/// 重启 codex 常驻 app-server daemon(codex app-server daemon restart)。
/// 返回 Ok(None) 表示没找到 codex 可执行文件(未安装),不算错误。
fn restart_codex_daemon() -> Result<Option<String>, String> {
    // PATH 上的 codex 在 Windows 通常是 npm 的 codex.cmd shim,Rust 的 Command::new
    // 不会解析 .cmd,所以优先用 daemon 包自带的 codex.exe(固定位置),找不到再回退
    // cmd /c codex(走 PATH)。
    let daemon_exe = home_dir()
        .unwrap_or_default()
        .join(".codex/packages/app-server-daemon/current/bin/codex.exe");
    let mut cmd = if daemon_exe.is_file() {
        crate::netinfo::silent_command(&daemon_exe.to_string_lossy())
    } else if let Ok(bin) = std::env::var("CODEX_BIN") {
        if std::path::Path::new(&bin).is_file() {
            crate::netinfo::silent_command(&bin)
        } else {
            let mut c = crate::netinfo::silent_command("cmd");
            c.args(["/c", &bin]);
            c
        }
    } else {
        let mut c = crate::netinfo::silent_command("cmd");
        c.args(["/c", "codex"]);
        c
    };
    cmd.args(["app-server", "daemon", "restart"]);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "codex app-server daemon restart 退出码 {:?}",
            out.status.code()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    // 摘要:抓 managedCodexVersion / process_spawned 之类的关键行,输出太长只留一行。
    let msg = text
        .lines()
        .find(|l| l.contains("outcome") || l.contains("version"))
        .map(|l| l.chars().take(120).collect::<String>())
        .unwrap_or_else(|| "ok".into());
    Ok(Some(msg))
}

/// 带短重试的文件写入:Windows 上刚写入的文件可能被杀毒/索引器瞬时锁定(os error 32)。
fn write_with_retry(path: &std::path::Path, content: &str) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..3 {
        match std::fs::write(path, content) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    Err(last)
}

/// 生成一条 codex 模型目录条目。
/// 字段集对齐 codex ModelInfo 的 serde 必填键(无 default 的):slug/display_name/
/// supported_reasoning_levels/shell_type/visibility/supported_in_api/priority/
/// availability_nux/upgrade/support_verbosity/apply_patch_tool_type/truncation_policy。
/// 另:每条模型必须有 `base_instructions`(或 model_messages.instructions_template),
/// 否则 codex 解析目录直接报错。visibility = "list" 才会出现在 /model 选择器。
fn codex_catalog_entry(model: &GatewayModel) -> serde_json::Value {
    // slug = 网关公开名(客户端发请求用的模型名,网关路由靠它匹配,不能加前缀);
    // display_name/description = 带「提供商/」前缀的显示名,/model 选择器里区分来源。
    let display = model.display_name();
    serde_json::json!({
        "slug": model.id,
        "display_name": display,
        "description": format!("{} (via Linx Agent)", display),
        "base_instructions": "You are Codex, a coding agent running through Linx Agent gateway. Collaborate with the user in the shared workspace: read the codebase first, implement changes, verify with the project's own test and build commands, and keep the user informed of what you did and how you verified it.",
        "default_reasoning_level": "medium",
        "supported_reasoning_levels": [
            { "effort": "low", "description": "Fast responses with lighter reasoning" },
            { "effort": "medium", "description": "Balances speed and reasoning depth for everyday tasks" },
            { "effort": "high", "description": "Greater reasoning depth for complex problems" }
        ],
        "shell_type": "shell_command",
        "visibility": "list",
        "supported_in_api": true,
        "priority": 0,
        "availability_nux": null,
        "upgrade": null,
        "model_messages": null,
        "support_verbosity": false,
        "default_verbosity": null,
        "apply_patch_tool_type": null,
        "truncation_policy": { "mode": "tokens", "limit": 10000 },
        "context_window": 200000,
        "experimental_supported_tools": [],
        "input_modalities": ["text", "image"],
        "supports_search_tool": false,
        "supports_reasoning_summary_parameter": false,
        "default_reasoning_summary": "none"
    })
}

// ---------- DeepSeek harness (YAML) ----------

/// dsh 的 provider 必须自带 `models` 列表:不在内置目录里的 provider 没有模型就不可用。
///
/// **dsh 0.2.x 起写 profile 补丁层**(config_path 已指向
/// `~/.dsh/profiles/desktop/cordis.patch.yml`):文件是 **YAML 数组**(补丁条目,
/// 见 dsh-app-boot `applyPatches`——同 id 条目后写者整体覆盖先写者的同名键,
/// **不做深合并**),provider 配置在 `id: llm-pi-ai` 条目的
/// `config.providers.<名字>`。写入策略 = **读改写**:
/// - 已有 `llm-pi-ai` 条目(如 magpie 写的)→ 把 `providers.agent-gateway`
///   合并进该条目的 providers 映射,magpie 的条目原样保留;
/// - 没有 → 数组尾部追加一条完整条目(带 `name`,与 magpie 的写法一致)。
///
/// 旧版 dsh(< 0.2,`~/.dsh/settings.yaml` 还在)按旧格式直接写——两代互不
/// 干扰:旧文件存在优先按旧格式处理,否则按新补丁层。
fn apply_dsh(
    path: &std::path::Path,
    base_url: &str,
    _api_key: &str,
    models: &[GatewayModel],
) -> Result<String, String> {
    // 旧版兼容:settings.yaml 还在(用户没升级 dsh 或升级后没启动过)→ 按旧
    // 格式写到同目录。path 是新路径(cordis.patch.yml),旧文件是它的曾祖目录。
    let legacy = path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|dsh| dsh.join("settings.yaml"));
    if let Some(legacy) = legacy {
        if legacy.exists() {
            return apply_dsh_legacy(&legacy, base_url, models);
        }
    }
    // ---- 新版:profile 补丁层(YAML 数组)----
    if path.exists() {
        backup_file(Client::DeepseekHarness, path)?;
    } else {
        std::fs::create_dir_all(path.parent().ok_or("路径没有父目录")?)
            .map_err(|e| e.to_string())?;
    }
    let mut entries: Vec<serde_yaml::Value> = if path.exists() {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_yaml::from_str(&text)
            .map_err(|e| format!("cordis.patch.yml 解析失败: {e}"))?
    } else {
        Vec::new()
    };
    // 找已有 llm-pi-ai 条目(整个文件可以有多条同 id?applyPatches 后写覆盖
    // 前写——只该有一条;取最后一条,与 dsh 的生效语义一致)。
    let llm_idx = entries
        .iter()
        .rposition(|e| e.get("id").and_then(|i| i.as_str()) == Some("llm-pi-ai"));
    let gw_provider = dsh_gateway_provider_value(base_url, models);
    match llm_idx {
        Some(i) => {
            // 合并进已有条目的 config.providers(保住 magpie 等其他 provider)。
            let entry = entries
                .get_mut(i)
                .and_then(|e| e.as_mapping_mut())
                .ok_or("llm-pi-ai 条目不是映射")?;
            let cfg = entry
                .entry(serde_yaml::Value::String("config".into()))
                .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
            let cfg = cfg
                .as_mapping_mut()
                .ok_or("llm-pi-ai 条目的 config 不是映射")?;
            let prov = cfg
                .entry(serde_yaml::Value::String("providers".into()))
                .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
            let prov = prov
                .as_mapping_mut()
                .ok_or("llm-pi-ai config.providers 不是映射")?;
            prov.insert(
                serde_yaml::Value::String("agent-gateway".into()),
                gw_provider,
            );
        }
        None => {
            // 追加完整条目(name 与 magpie 写法一致,applyPatches 的 name 校验
            // 靠它对上 bundle;缺了会 warn "name mismatch" 后跳过——实测
            // magpie 条目带 name: "@deepseek-ai/dsh-llm-pi-ai")。
            entries.push(serde_yaml::to_value(serde_json::json!({
                "id": "llm-pi-ai",
                "name": "@deepseek-ai/dsh-llm-pi-ai",
                "config": { "providers": { "agent-gateway": gw_provider } },
            }))
            .map_err(|e| e.to_string())?);
        }
    }
    let out = serde_yaml::to_string(&entries).map_err(|e| e.to_string())?;
    std::fs::write(path, out).map_err(|e| e.to_string())?;
    Ok(format!(
        "llm-pi-ai.providers.agent-gateway → {} ({} 个模型,密钥走 AGENT_GATEWAY_KEY 环境变量)",
        path.display(),
        models.len()
    ))
}

/// agent-gateway provider 的 YAML 值(displayName/apiKeyEnv/api/baseURL/models)。
fn dsh_gateway_provider_value(
    base_url: &str,
    models: &[GatewayModel],
) -> serde_yaml::Value {
    serde_yaml::to_value(serde_json::json!({
        "displayName": "Linx Agent",
        "apiKeyEnv": "AGENT_GATEWAY_KEY",
        "api": "openai-completions",
        "baseURL": format!("{base_url}/v1"),
        // 模型清单:dsh 不认识自定义 provider,没有 models 的 provider 无法提供任何模型。
        // id/name 都用网关公开名(发请求时的 slug);dsh 没有 codex 那样的 display 分离。
        "models": models
            .iter()
            .map(|m| serde_json::json!({
                "id": m.id,
                "name": m.id,
                "contextWindow": 200000,
                "maxTokens": 16384,
                "input": ["text", "image"],
            }))
            .collect::<Vec<_>>(),
    }))
    .unwrap_or(serde_yaml::Value::Null)
}

/// 旧版 dsh(< 0.2):直接写 `~/.dsh/settings.yaml` 的 llm-pi-ai.providers 映射。
fn apply_dsh_legacy(
    path: &std::path::Path,
    base_url: &str,
    models: &[GatewayModel],
) -> Result<String, String> {
    backup_file(Client::DeepseekHarness, path)?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut v: serde_yaml::Value = serde_yaml::from_str(&text)
        .map_err(|e| format!("settings.yaml 解析失败: {e}"))?;
    let prov = v
        .get_mut("llm-pi-ai")
        .ok_or("settings.yaml 缺少 llm-pi-ai 段")?
        .get_mut("providers")
        .ok_or("settings.yaml 缺少 llm-pi-ai.providers 段")?
        .as_mapping_mut()
        .ok_or("llm-pi-ai.providers 不是映射")?;
    prov.insert(
        serde_yaml::Value::String("agent-gateway".into()),
        dsh_gateway_provider_value(base_url, models),
    );
    let out = serde_yaml::to_string(&v).map_err(|e| e.to_string())?;
    std::fs::write(path, out).map_err(|e| e.to_string())?;
    Ok(format!(
        "llm-pi-ai.providers.agent-gateway ({} 个模型,密钥走 AGENT_GATEWAY_KEY 环境变量)",
        models.len()
    ))
}

// ---------- OpenCode (JSON) ----------

fn apply_opencode(
    path: &std::path::Path,
    base_url: &str,
    api_key: &str,
    models: &[GatewayModel],
) -> Result<String, String> {
    // 首次写入:opencode 没跑过时 opencode.json 可能还不存在,没有旧文件可
    // 备份——直接创建(与下面读文件的缺省分支一致);已存在才备份。
    if path.exists() {
        backup_file(Client::Opencode, path)?;
    } else {
        std::fs::create_dir_all(path.parent().ok_or("路径没有父目录")?)
            .map_err(|e| e.to_string())?;
    }
    let text = if path.exists() {
        std::fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        std::fs::create_dir_all(path.parent().ok_or("路径没有父目录")?)
            .map_err(|e| e.to_string())?;
        "{}".to_string()
    };
    let mut v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("opencode.json 解析失败: {e}"))?;
    let obj = v
        .as_object_mut()
        .ok_or("opencode.json 顶层不是对象")?;
    let prov = obj
        .entry("provider")
        .or_insert_with(|| serde_json::json!({}));
    let prov = prov.as_object_mut().ok_or("provider 不是对象")?;
    let entry = prov
        .entry("agent-gateway")
        .or_insert_with(|| serde_json::json!({}));
    let entry = entry.as_object_mut().ok_or("provider 条目不是对象")?;
    entry.insert(
        "npm".into(),
        serde_json::json!("@ai-sdk/openai-compatible"),
    );
    entry.insert("name".into(), serde_json::json!("Linx Agent"));
    let opts = entry
        .entry("options")
        .or_insert_with(|| serde_json::json!({}));
    opts.as_object_mut()
        .ok_or("options 不是对象")?
        .insert("baseURL".into(), serde_json::json!(format!("{base_url}/v1")));
    entry.insert("apiKey".into(), serde_json::json!(api_key));
    // 生效模型列表:静态列出(省得 opencode 启动时再拉),列表第一个即默认。
    // 键用网关公开名(发请求的 slug),name 加提供商前缀便于识别来源。
    if !models.is_empty() {
        let mut mm = serde_json::Map::new();
        for m in models {
            mm.insert(
                m.id.clone(),
                serde_json::json!({ "name": m.display_name() }),
            );
        }
        entry.insert("models".into(), serde_json::Value::Object(mm));
    }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(path, out + "\n").map_err(|e| e.to_string())?;
    let n = models.len();
    Ok(if n > 0 {
        format!("provider.agent-gateway.options.baseURL + models({n})")
    } else {
        "provider.agent-gateway.options.baseURL".into()
    })
}

// ---------- Antigravity CLI (JSON + 用户环境变量) ----------

/// Antigravity CLI(agy)的 Gemini API key 模式需要两个用户级环境变量:
/// - `GEMINI_API_KEY`:必填(非空即可,CLI 启动只查非空不验真伪)——
///   `modelProvider: "gemini"` 存在而该变量缺失时 CLI 直接退出;
/// - `GOOGLE_GEMINI_BASE_URL`:自定义 Gemini 兼容端点(本网关)。
/// 写进用户环境(Windows = `setx`,Unix = 追加到 ~/.profile / ~/.zshrc)。
/// 环境变量不属于 settings.json,不参与备份/还原。
fn apply_antigravity_env(base_url: &str, api_key: &str) -> Result<(), String> {
    let key = if api_key.trim().is_empty() {
        "linx-agent" // 占位非空值:网关不校验密钥时也能过 CLI 的非空检查。
    } else {
        api_key
    };
    set_user_env("GEMINI_API_KEY", key)?;
    set_user_env("GOOGLE_GEMINI_BASE_URL", base_url)
}

/// 写用户级环境变量(新开的终端/进程可见)。
/// - Windows:`setx VAR value`(写 HKCU\Environment;`setx` 自带广播,无需再发 WM_SETTINGCHANGE);
/// - Unix:往 ~/.profile 与 ~/.zshrc 追加 `export VAR="value"`(已有同名 export 行则整行替换)。
fn set_user_env(name: &str, value: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let out = crate::netinfo::silent_command("setx")
            .arg(name)
            .arg(value)
            .output()
            .map_err(|e| format!("setx {name} 失败: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "setx {name} 退出码 {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let line = format!("export {name}=\"{value}\"");
        let prefix = format!("export {name}=");
        let home = home_dir().ok_or("找不到家目录")?;
        for rc in [".profile", ".zshrc"] {
            let p = home.join(rc);
            let existing = std::fs::read_to_string(&p).unwrap_or_default();
            // 已有同名 export(用户手配的旧值)整行替换,避免重复追加。
            let mut out_lines: Vec<String> = Vec::new();
            let mut replaced = false;
            for l in existing.lines() {
                if l.trim_start().starts_with(&prefix) {
                    if !replaced {
                        out_lines.push(line.clone());
                        replaced = true;
                    }
                } else {
                    out_lines.push(l.to_string());
                }
            }
            if !replaced {
                out_lines.push(line.clone());
            }
            let mut t = out_lines.join("\n");
            t.push('\n');
            std::fs::write(&p, t).map_err(|e| format!("写 ~/{rc} 失败: {e}"))?;
        }
        Ok(())
    }
}

/// Antigravity CLI(agy)配置写入(settings.json 部分):
/// - `modelProvider: "gemini"`(走 Gemini API key 模式,不弹登录);
/// - `customModelsConfig.customModels` = 生效模型清单(每条 `gemini-api://<base>/models/<公开名>`,
///   label 带「提供商/」前缀,`TOOL_FORMATTER_TYPE_NONE` = 端点原生工具调用)。
/// 网关的 Gemini 入口 `POST /v1beta/models/{model}:generateContent` 与 agy 的请求路径天然对齐。
/// 其余键(主题/权限等)原样保留;已存在的网关条目按 key 覆盖。
/// (环境变量由 `apply_gateway` 分发层另行写入,见 `apply_antigravity_env`——
/// 单元测试直接调本函数,不会碰真实用户环境。)
fn apply_antigravity(
    path: &std::path::Path,
    base_url: &str,
    api_key: &str,
    models: &[GatewayModel],
    default_model: Option<&str>,
) -> Result<String, String> {
    let _ = api_key;
    // 首次写入:agy 装好后没改过设置时 settings.json 还不存在,没有可备份的
    // 旧文件——直接创建目录与文件;已存在才按惯例备份。
    if path.exists() {
        backup_file(Client::Antigravity, path)?;
    } else {
        std::fs::create_dir_all(path.parent().ok_or("路径没有父目录")?)
            .map_err(|e| e.to_string())?;
    }
    let text = if path.exists() {
        std::fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        std::fs::create_dir_all(path.parent().ok_or("路径没有父目录")?)
            .map_err(|e| e.to_string())?;
        "{}".to_string()
    };
    let mut v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("settings.json 解析失败: {e}"))?;
    let obj = v.as_object_mut().ok_or("settings.json 顶层不是对象")?;
    // modelProvider = gemini:agy 直接以 GEMINI_API_KEY 调 Gemini 兼容端点,跳过登录。
    obj.insert("modelProvider".into(), serde_json::json!("gemini"));
    // base_url 剥掉尾部斜杠(modelName 里 base_url 后面还要拼 /models/...)。
    let base = base_url.trim_end_matches('/');
    let mut mm = serde_json::Map::new();
    for m in models {
        // key 用网关公开名(请求 slug;agy 按 key 或 label 在 /model 里选中,
        // 实际请求的模型名取 modelName 里的 <model> 段——就是公开名,路由靠它匹配)。
        mm.insert(
            m.id.clone(),
            serde_json::json!({
                "modelName": format!("gemini-api://{base}/models/{}", m.id),
                "label": m.display_name(),
                "maxTokens": 262144,
                "modelFeatures": {
                    "supportsImages": true,
                    "supportsToolCalls": true,
                },
                "toolFormatterType": "TOOL_FORMATTER_TYPE_NONE",
            }),
        );
    }
    obj.insert(
        "customModelsConfig".into(),
        serde_json::json!({ "customModels": mm }),
    );
    // 启动默认模型:显式指定(Agent 页「默认模型」下拉)优先,但必须是清单里的
    // key——指定的模型已被删时回退清单第一个(不留旧值);清单为空不写。
    let explicit = default_model
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let agy_default = explicit
        .filter(|m| models.iter().any(|x| x.id == *m))
        .or_else(|| models.first().map(|m| m.id.as_str()));
    match agy_default {
        Some(m) => {
            obj.insert(ANTIGRAVITY_MODEL_KEY.into(), serde_json::json!(m));
        }
        None => {
            obj.remove(ANTIGRAVITY_MODEL_KEY);
        }
    }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(path, out + "\n").map_err(|e| e.to_string())?;
    let n = models.len();
    Ok(if n > 0 {
        format!("modelProvider + customModels({n})")
    } else {
        "modelProvider".into()
    })
}

// ---------- 命令封装 ----------

/// 各客户端配置状态(路径 / 是否存在 / 当前指向)。
pub fn client_status() -> Vec<serde_json::Value> {
    Client::ALL
        .iter()
        .map(|c| {
            let path = c.config_path();
            let exists = path.as_ref().map(|p| p.exists()).unwrap_or(false);
            let base = path.as_ref().and_then(|p| read_base_url(*c, p));
            // agy 额外读顶层 model(启动默认模型,「默认模型」下拉回显用)。
            let current_model = match c {
                Client::Antigravity => path
                    .as_ref()
                    .and_then(|p| read_antigravity_model(p)),
                _ => None,
            };
            let mut item = serde_json::json!({
                "key": c.key(),
                "display": c.display(),
                "path": path.as_ref().map(|p| p.to_string_lossy()),
                "exists": exists,
                "base_url": base,
            });
            if let Some(m) = current_model {
                item["current_model"] = serde_json::json!(m);
            }
            item
        })
        .collect()
}

/// 从 agy settings.json 读顶层 `model` 键(启动默认模型,读不出返回 None)。
fn read_antigravity_model(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get(ANTIGRAVITY_MODEL_KEY)?
        .as_str()
        .map(String::from)
}

/// 从配置文件里读当前 base_url(尽力而为,读不出就返回 None)。
fn read_base_url(client: Client, path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    match client {
        Client::ClaudeCode => {
            let v: serde_json::Value = serde_json::from_str(&text).ok()?;
            v.get("env")?
                .get("ANTHROPIC_BASE_URL")?
                .as_str()
                .map(String::from)
        }
        Client::Codex => {
            let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
            // 不能用 doc["model_provider"] 索引:键不存在时 toml_edit 会 panic。
            let name = doc
                .get("model_provider")
                .and_then(|i| i.as_str())?;
            // 顺着 provider 名找到它实际指向的 base_url。
            doc.get("model_providers")
                .and_then(|p| p.get(name))
                .and_then(|p| p.get("base_url"))
                .and_then(|b| b.as_str())
                .map(String::from)
        }
        Client::DeepseekHarness => {
            // 新版 dsh(0.2+):profile 补丁层 YAML **数组**,条目
            // `{id: "llm-pi-ai", config: {providers: {agent-gateway: {...}}}}`。
            let v: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
            if let Some(seq) = v.as_sequence() {
                for e in seq.iter().rev() {
                    if e.get("id").and_then(|i| i.as_str()) != Some("llm-pi-ai") {
                        continue;
                    }
                    if let Some(u) = e
                        .get("config")
                        .and_then(|c| c.get("providers"))
                        .and_then(|p| p.get("agent-gateway"))
                        .and_then(|g| g.get("baseURL"))
                        .and_then(|b| b.as_str())
                    {
                        return Some(String::from(u));
                    }
                }
                return None;
            }
            // 旧版 settings.yaml:llm-pi-ai.providers.agent-gateway.baseURL。
            v.get("llm-pi-ai")?
                .get("providers")?
                .get("agent-gateway")?
                .get("baseURL")?
                .as_str()
                .map(String::from)
        }
        Client::Opencode => {
            let v: serde_json::Value = serde_json::from_str(&text).ok()?;
            v.get("provider")?
                .get("agent-gateway")?
                .get("options")?
                .get("baseURL")?
                .as_str()
                .map(String::from)
        }
        // Antigravity:从第一条自定义模型的 modelName(gemini-api://<base>/models/...)还原 base_url。
        Client::Antigravity => {
            let v: serde_json::Value = serde_json::from_str(&text).ok()?;
            let models = v
                .get("customModelsConfig")?
                .get("customModels")?
                .as_object()?;
            models.values().find_map(|m| {
                let url = m.get("modelName")?.as_str()?;
                url.strip_prefix("gemini-api://")?
                    .split_once("/models/")
                    .map(|(base, _)| base.to_string())
            })
        }
    }
}

/// 应用网关配置到指定客户端。
pub fn apply(
    client_key: &str,
    base_url: &str,
    api_key: &str,
    models: &[serde_json::Value],
) -> Result<String, String> {
    let client = parse_client(client_key)?;
    let models: Vec<GatewayModel> = models.iter().filter_map(gateway_model_from_json).collect();
    // 分类器模型、默认路由与 agy 默认模型都从磁盘网关配置解析(命令行 apply 不会显式传)。
    let (classifier, default_route) = from_config_extras();
    apply_gateway(
        client,
        base_url,
        api_key,
        &models,
        classifier.as_deref(),
        default_route.as_deref(),
        None,
    )
}

/// GUI 命令封装:分类器模型与默认路由由调用方(网关内存配置)显式传入。
/// `antigravity_model` 为 agy 启动默认模型公开名(可空:None 用生效清单第一个)。
pub fn apply_client(
    client_key: &str,
    base_url: &str,
    api_key: &str,
    models: &[serde_json::Value],
    classifier_model: Option<&str>,
    default_route: Option<&str>,
    antigravity_model: Option<&str>,
) -> Result<String, String> {
    let client = parse_client(client_key)?;
    let models: Vec<GatewayModel> = models.iter().filter_map(gateway_model_from_json).collect();
    apply_gateway(
        client,
        base_url,
        api_key,
        &models,
        classifier_model,
        default_route,
        antigravity_model,
    )
}

/// 从磁盘网关配置解析 apply 附加项:(安全分类器模型公开名, 默认路由名)。
fn from_config_extras() -> (Option<String>, Option<String>) {
    match Config::load(&crate::config::default_config_path()) {
        Ok(cfg) => (
            classifier_auto_mode_model(&cfg),
            cfg.server.default_route.clone(),
        ),
        Err(_) => (None, None),
    }
}

/// 读取某份备份文件的内容(「查看配置」弹窗)。
/// 返回 `{path, bytes, content}`;文件名与原配置同名(时间戳目录里)。
pub fn read_backup(client: Client, stamp: u64) -> Result<serde_json::Value, String> {
    let path = client.config_path().ok_or("找不到家目录")?;
    let fname = path.file_name().ok_or("路径没有文件名")?;
    let root = backup_root()
        .ok_or("找不到家目录")?
        .join(client.key());
    let file = root.join(stamp.to_string()).join(fname);
    if !file.is_file() {
        return Err(format!("备份不存在: {}", file.display()));
    }
    let content = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "path": file.to_string_lossy(),
        "bytes": content.len(),
        "content": content,
    }))
}

/// 还原指定客户端配置(`stamp` = 备份目录时间戳;`None` = 最新一份)。
pub fn restore(client_key: &str, stamp: Option<u64>) -> Result<String, String> {
    let client = parse_client(client_key)?;
    let path = client.config_path().ok_or("找不到家目录")?;
    let src = restore_from_backup(client, &path, stamp)?;
    Ok(format!(
        "{} 配置已从 {} 还原",
        client.display(),
        src.display()
    ))
}

fn parse_client(key: &str) -> Result<Client, String> {
    Client::ALL
        .iter()
        .copied()
        .find(|c| c.key() == key)
        .ok_or_else(|| format!("未知客户端: {key}"))
}

/// GUI 命令封装:解析客户端 key(非法 key 返回 Err)。
pub fn parse_client_pub(key: &str) -> Result<Client, String> {
    parse_client(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Protocol;

    // 用临时目录验证备份/还原与各格式改写逻辑(路径由参数传入的内部函数)。
    /// 每个测试一个独立临时目录(测试并行跑,不能共用)。
    fn test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-cfgtest-{}-{}-{}",
            std::process::id(),
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn claude_json_roundtrip_preserves_other_keys() {
        let dir = test_dir("claude");
        // apply 前隔离备份目录,避免测试写入真实家目录。
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"env":{"OTHER":"keep"},"permissions":{"allow":["Bash(git*)"]}}"#,
        )
        .unwrap();
        apply_claude(
            &path,
            "http://127.0.0.1:8787",
            "test-key",
            &[gm("m-1", ""), gm("m-2", "")],
            Some("Linx/csii_network"),
            None,
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:8787");
        assert_eq!(v["env"]["ANTHROPIC_AUTH_TOKEN"], "test-key");
        // 默认模型 + /model 三档映射都写入;三档取清单里不同的模型(1/2/3 个,不足复用第一个)。
        assert_eq!(v["env"]["ANTHROPIC_MODEL"], "m-1");
        assert_eq!(v["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "m-1");
        assert_eq!(v["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"], "m-2");
        assert_eq!(v["env"]["ANTHROPIC_SMALL_FAST_MODEL"], "m-2");
        // 安全分类器模型(显式传入)写入 CLAUDE_CODE_AUTO_MODE_MODEL。
        assert_eq!(
            v["env"]["CLAUDE_CODE_AUTO_MODE_MODEL"],
            "Linx/csii_network"
        );
        assert_eq!(v["env"]["OTHER"], "keep");
        assert_eq!(v["permissions"]["allow"][0], "Bash(git*)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_apply_classifier_none_removes_key() {
        // 显式传 None(没配分类器模型)时,删除已有的 CLAUDE_CODE_AUTO_MODE_MODEL 旧值。
        let dir = test_dir("claude-nocls");
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"env":{"CLAUDE_CODE_AUTO_MODE_MODEL":"stale/model","OTHER":"keep"}}"#,
        )
        .unwrap();
        apply_claude(&path, "http://127.0.0.1:8787", "k", &[gm("m-1", "")], None, None).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(v["env"].get("CLAUDE_CODE_AUTO_MODE_MODEL").is_none());
        assert_eq!(v["env"]["OTHER"], "keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_apply_default_route_overrides_auto_mode_model() {
        // 设了默认路由时,CLAUDE_CODE_AUTO_MODE_MODEL 跟随默认路由(前缀名),
        // 不被分类器路由解析出的裸名覆盖——auto-mode 的分类调用是独立小请求,
        // 不带主对话模型前缀,裸名会被高优先级兜底路由截走。
        let dir = test_dir("claude-drt-am");
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"env":{}}"#).unwrap();
        apply_claude(
            &path,
            "http://127.0.0.1:8787",
            "k",
            &[gm("m-1", "")],
            Some("glm-5.3-flash"),
            Some("csii_network"),
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // 主对话模型与 auto-mode 分类模型都是默认路由的公开前缀名。
        assert_eq!(v["env"]["ANTHROPIC_MODEL"], "Linx/csii_network");
        assert_eq!(
            v["env"]["CLAUDE_CODE_AUTO_MODE_MODEL"],
            "Linx/csii_network"
        );
        // 没设默认路由时维持原行为:用传入的分类器模型(裸名)。
        apply_claude(&path, "http://127.0.0.1:8787", "k", &[gm("m-1", "")], Some("glm-5.3-flash"), None).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["env"]["CLAUDE_CODE_AUTO_MODE_MODEL"], "glm-5.3-flash");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classifier_auto_mode_model_resolves_alias_and_route_ref() {
        // 分类器模型解析:别名优先;引用路由展开一层;无分类器路由返回 None。
        let mut cfg = Config::default();
        let mut up = crate::config::Upstream {
            name: "up1".into(),
            protocol: Protocol::Openai,
            base_url: "https://x".into(),
            ..Default::default()
        };
        up.models = vec!["raw-model".into()];
        up.model_meta.insert(
            "raw-model".into(),
            crate::config::ModelMeta {
                alias: Some("pub-model".into()),
                ..Default::default()
            },
        );
        cfg.upstreams.push(up);
        // 普通路由 + 分类器路由引用它。
        let mut normal = crate::config::Route::default();
        normal.name = Some("r1".into());
        normal.targets = vec![crate::config::RouteTarget::new("up1", Some("raw-model".into()))];
        cfg.routes.push(normal);
        let mut cls = crate::config::Route::default();
        cls.kind = Some(RouteKind::Classifier);
        cls.targets = vec![crate::config::RouteTarget::referencing("r1")];
        cfg.routes.push(cls.clone());
        // 引用路由 → 普通路由目标 → 模型公开名(别名)。
        assert_eq!(
            classifier_auto_mode_model(&cfg).as_deref(),
            Some("pub-model")
        );
        // 直接目标也解析成公开名。
        cls.targets = vec![crate::config::RouteTarget::new("up1", Some("raw-model".into()))];
        *cfg.routes.last_mut().unwrap() = cls;
        assert_eq!(
            classifier_auto_mode_model(&cfg).as_deref(),
            Some("pub-model")
        );
        // 没有分类器路由 → None。
        cfg.routes.clear();
        assert_eq!(classifier_auto_mode_model(&cfg), None);
    }

    #[test]
    fn restore_returns_to_original_and_is_idempotent() {
        // 还原必须回到原始内容;重复还原不能把“还原前的当前态”当成最新备份。
        let dir = test_dir("restore");
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("settings.json");
        let original = r#"{"env":{"A":"1"}}"#;
        std::fs::write(&path, original).unwrap();
        // 备份一次原始内容,再写入改动(模拟 apply)。
        let backup_dir = backup_root()
            .unwrap()
            .join("claude")
            .join(stamp_now().to_string());
        std::fs::create_dir_all(&backup_dir).unwrap();
        std::fs::copy(&path, backup_dir.join("settings.json")).unwrap();
        std::fs::write(&path, r#"{"env":{"A":"2"}}"#).unwrap();
        // 还原:应回到原始内容。
        let src = restore_from_backup(Client::ClaudeCode, &path, None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(src.to_string_lossy().contains("backups"));
        // 再还原一次:内容不变(不会被“还原前当前态”污染)。
        restore_from_backup(Client::ClaudeCode, &path, None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_backups_and_restore_to_specific_stamp() {
        // 备份历史:两份不同时间戳的备份都能列出(旧→新),还原可指定其中一份;
        // pre-restore/ 目录不算备份。
        let dir = test_dir("backups-list");
        set_test_backup_root(dir.join("backups"));
        // OpenCode 的配置文件名是 opencode.json(备份文件名与原配置同名)。
        let path = dir.join("opencode.json");
        std::fs::write(&path, r#"{"v":1}"#).unwrap();
        let root = backup_root().unwrap().join("opencode");
        let old_dir = root.join("1000000000");
        let new_dir = root.join("2000000000");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(old_dir.join("opencode.json"), r#"{"v":1}"#).unwrap();
        std::fs::write(new_dir.join("opencode.json"), r#"{"v":2}"#).unwrap();
        std::fs::create_dir_all(root.join("pre-restore")).unwrap();
        std::fs::write(root.join("pre-restore").join("x"), "y").unwrap();

        let c = Client::Opencode;
        let list = list_backups(c);
        assert_eq!(list.len(), 2, "pre-restore 不算: {list:?}");
        assert_eq!(list[0]["stamp"].as_u64(), Some(1000000000));
        assert_eq!(list[1]["stamp"].as_u64(), Some(2000000000));
        assert!(list[1]["path"].as_str().unwrap().contains("2000000000"));

        // 还原到指定时间戳:写入改动后还原到旧份(v:1)。
        std::fs::write(&path, r#"{"v":3}"#).unwrap();
        restore_from_backup(c, &path, Some(1000000000)).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["v"], 1);
        // 还原到另一份(v:2)。
        restore_from_backup(c, &path, Some(2000000000)).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["v"], 2);
        // 不存在的时间戳报错。
        assert!(restore_from_backup(c, &path, Some(999)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_read_base_url_no_panic_when_missing() {        // 没有 model_provider 键的 config.toml 不能让状态读取 panic(此前会)。
        let dir = test_dir("codex2");
        let path = dir.join("config.toml");
        std::fs::write(&path, "approval_policy = \"never\"\n").unwrap();
        assert_eq!(read_base_url(Client::Codex, &path), None);
        // 有 provider 指向时读到 base_url(model_provider 必须在顶层)。
        std::fs::write(
            &path,
            "model_provider = \"agent-gw\"\n[model_providers.agent-gw]\nbase_url = \"http://127.0.0.1:8787/v1\"\n",
        )
        .unwrap();
        assert_eq!(
            read_base_url(Client::Codex, &path).as_deref(),
            Some("http://127.0.0.1:8787/v1")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_toml_edit_preserves_comments() {
        let dir = test_dir("codex");
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "# 顶部注释\napproval_policy = \"never\"\n[model_providers.old]\nbase_url = \"http://x\"\n",
        )
        .unwrap();
        apply_codex(
            &path,
            "http://127.0.0.1:8787",
            "k",
            &[gm("m-1", "prov-a"), gm("m-2", "")],
        )
        .unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains("# 顶部注释"));
        assert!(out.contains("[model_providers.old]"));
        assert!(out.contains("base_url = \"http://127.0.0.1:8787/v1\""));
        let doc = out.parse::<toml_edit::DocumentMut>().unwrap();
        assert_eq!(
            doc.get("model_provider").and_then(|i| i.as_str()),
            Some("agent-gw")
        );
        // 顶层 model = 生效模型(默认模型),model_catalog_json 指向同目录目录文件。
        assert_eq!(doc.get("model").and_then(|i| i.as_str()), Some("m-1"));
        let catalog_ref = doc
            .get("model_catalog_json")
            .and_then(|i| i.as_str())
            .unwrap();
        let catalog: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(catalog_ref).unwrap()).unwrap();
        // 目录 = 官方模型(内嵌基准,14 条 gpt-* 系列) + 网关模型追加在尾部。
        let slugs: Vec<&str> = catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["slug"].as_str().unwrap())
            .collect();
        assert!(slugs.contains(&"gpt-5.5"), "官方模型保留: {slugs:?}");
        assert!(slugs.contains(&"m-1"), "网关模型写入: {slugs:?}");
        assert!(slugs.contains(&"m-2"));
        // 网关模型条目 visibility = list 才会出现在 /model 选择器。
        let m1 = catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["slug"] == "m-1")
            .unwrap();
        assert_eq!(m1["visibility"], "list");
        // slug 保持公开名;display_name 带「提供商/」前缀(有 provider 名时)。
        assert_eq!(m1["display_name"], "prov-a/m-1");
        assert_eq!(
            m1["description"],
            "prov-a/m-1 (via Linx Agent)"
        );
        // 无 provider 名的条目显示名就是公开名,不画蛇添足。
        let m2 = catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["slug"] == "m-2")
            .unwrap();
        assert_eq!(m2["display_name"], "m-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_without_models_leaves_model_untouched() {
        // 拉不到模型列表时(空列表)不写 model,避免覆盖用户已有的默认模型。
        let dir = test_dir("codex-nomodel");
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("config.toml");
        std::fs::write(&path, "model = \"gpt-5\"\n").unwrap();
        apply_codex(&path, "http://127.0.0.1:8787", "k", &[]).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        let doc = out.parse::<toml_edit::DocumentMut>().unwrap();
        assert_eq!(
            doc.get("model").and_then(|i| i.as_str()),
            Some("gpt-5")
        );
        // 空模型列表时不写 model_catalog_json(不覆盖用户目录)。
        assert!(doc.get("model_catalog_json").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_yaml_creates_provider() {
        let dir = test_dir("dsh");
        set_test_backup_root(dir.join("backups"));
        // 新版 dsh(0.2+):写 profile 补丁层(cordis.patch.yml,YAML 数组),
        // 已有 magpie 的 llm-pi-ai 条目时合并进它的 providers,不整条覆盖。
        let dir2 = dir.join("profiles").join("desktop");
        std::fs::create_dir_all(&dir2).unwrap();
        let path = dir2.join("cordis.patch.yml");
        std::fs::write(
            &path,
            "- id: llm-pi-ai # magpie\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      magpie:\n        displayName: Magpie\n        baseURL: http://127.0.0.1:3425/v1\n",
        )
        .unwrap();
        let applied = apply_dsh(
            &path,
            "http://127.0.0.1:8787",
            "k",
            &[gm("a/b", ""), gm("c/d", "")],
        )
        .unwrap();
        assert!(applied.contains("cordis.patch.yml"), "{applied}");
        let v: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let entries = v.as_sequence().unwrap();
        assert_eq!(entries.len(), 1, "不新增条目,合并进已有 llm-pi-ai");
        let gw = &entries[0]["config"]["providers"]["agent-gateway"];
        assert_eq!(gw["baseURL"], "http://127.0.0.1:8787/v1");
        assert_eq!(gw["displayName"], "Linx Agent");
        // 模型清单写入且可被 dsh 解析(dsh 的 provider 必须自带 models)。
        assert_eq!(gw["models"][0]["id"], "a/b");
        assert_eq!(gw["models"][1]["name"], "c/d");
        // 已有 provider(magpie)保留。
        assert_eq!(
            entries[0]["config"]["providers"]["magpie"]["baseURL"],
            "http://127.0.0.1:3425/v1"
        );
        // 条目自带 name(applyPatches 的 name 校验需要)。
        assert_eq!(
            entries[0]["name"],
            "@deepseek-ai/dsh-llm-pi-ai"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_patch_appends_entry_when_absent() {
        let dir = test_dir("dsh-append");
        set_test_backup_root(dir.join("backups"));
        let dir2 = dir.join("profiles").join("desktop");
        std::fs::create_dir_all(&dir2).unwrap();
        let path = dir2.join("cordis.patch.yml");
        // 只有不相关的补丁条目:agent-gateway 条目不存在 → 数组尾部追加。
        std::fs::write(&path, "- id: ui-settings\n  config:\n    enabled: true\n").unwrap();
        apply_dsh(&path, "http://127.0.0.1:8787", "", &[gm("a/b", "")]).unwrap();
        let v: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let entries = v.as_sequence().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1]["id"], "llm-pi-ai");
        assert_eq!(entries[1]["name"], "@deepseek-ai/dsh-llm-pi-ai");
        assert_eq!(
            entries[1]["config"]["providers"]["agent-gateway"]["baseURL"],
            "http://127.0.0.1:8787/v1"
        );
        // 原有条目原样保留。
        assert_eq!(entries[0]["id"], "ui-settings");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_legacy_settings_yaml_still_supported() {
        // 旧版 dsh(< 0.2):`~/.dsh/settings.yaml` 存在 → 按旧格式写它,
        // 不碰 profile 补丁层。
        let dir = test_dir("dsh-legacy");
        set_test_backup_root(dir.join("backups"));
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("settings.yaml");
        std::fs::write(
            &legacy,
            "llm-pi-ai:\n  providers:\n    existing:\n      baseURL: http://a\n",
        )
        .unwrap();
        let patch = dir.join("profiles").join("desktop").join("cordis.patch.yml");
        std::fs::create_dir_all(patch.parent().unwrap()).unwrap();
        std::fs::write(&patch, "[]").unwrap();
        apply_dsh(
            &patch,
            "http://127.0.0.1:8787",
            "k",
            &[gm("a/b", ""), gm("c/d", "")],
        )
        .unwrap();
        // 旧文件被写入,补丁层未动。
        let v: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&legacy).unwrap()).unwrap();
        let gw = &v["llm-pi-ai"]["providers"]["agent-gateway"];
        assert_eq!(gw["baseURL"], "http://127.0.0.1:8787/v1");
        assert_eq!(gw["models"][0]["id"], "a/b");
        assert_eq!(
            v["llm-pi-ai"]["providers"]["existing"]["baseURL"],
            "http://a"
        );
        assert_eq!(std::fs::read_to_string(&patch).unwrap(), "[]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opencode_json_creates_provider() {
        let dir = test_dir("opencode");
        set_test_backup_root(dir.join("backups"));
        let path = dir.join("opencode.json");
        std::fs::write(&path, r#"{"mcp":{"x":{"enabled":true}}}"#).unwrap();
        apply_opencode(
            &path,
            "http://127.0.0.1:8787",
            "k",
            &[gm("m-1", "prov-b"), gm("m-2", "")],
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            v["provider"]["agent-gateway"]["options"]["baseURL"],
            "http://127.0.0.1:8787/v1"
        );
        // 生效模型静态写入 models 映射;键 = 公开名,name 带提供商前缀。
        assert_eq!(
            v["provider"]["agent-gateway"]["models"]["m-1"]["name"],
            "prov-b/m-1"
        );
        assert_eq!(v["provider"]["agent-gateway"]["models"]["m-2"]["name"], "m-2");
        assert_eq!(v["mcp"]["x"]["enabled"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_json_sets_provider_and_models() {
        let dir = test_dir("antigravity");
        set_test_backup_root(dir.join("backups"));
        let path = dir
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // 已有用户配置(主题等)原样保留。
        std::fs::write(&path, r#"{"colorScheme":"dark","customModelsConfig":{"customModels":{"stale-old":{"modelName":"gemini-api://http://old/models/x","label":"Old"}}}}"#).unwrap();
        apply_antigravity(
            &path,
            "http://127.0.0.1:8787/",
            "k",
            &[gm("m-1", "prov-a"), gm("Linx/route-1", "")],
            None,
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // modelProvider = gemini(Gemini API key 模式)。
        assert_eq!(v["modelProvider"], "gemini");
        // 生效模型写入 customModels:key = 公开名,正确 modelName/label/原生工具调用。
        let cm = &v["customModelsConfig"]["customModels"];
        let e1 = &cm["m-1"];
        assert_eq!(
            e1["modelName"],
            "gemini-api://http://127.0.0.1:8787/models/m-1"
        );
        assert_eq!(e1["label"], "prov-a/m-1");
        assert_eq!(e1["toolFormatterType"], "TOOL_FORMATTER_TYPE_NONE");
        assert_eq!(e1["modelFeatures"]["supportsToolCalls"], true);
        let e2 = &cm["Linx/route-1"];
        assert_eq!(
            e2["modelName"],
            "gemini-api://http://127.0.0.1:8787/models/Linx/route-1"
        );
        assert_eq!(e2["label"], "Linx/route-1");
        // base_url 尾部斜杠已剥掉;已有用户键保留;非网关旧条目被清掉(整表重建)。
        assert!(!cm.get("stale-old").is_some());
        assert_eq!(v["colorScheme"], "dark");
        // 未显式指定默认模型时,顶层 model = 生效模型清单第一个。
        assert_eq!(v["model"], "m-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_default_model_explicit_and_fallback() {
        // 显式指定默认模型(「默认模型」下拉)写入顶层 model;
        // 指定的模型不在清单里(已被删)时回退清单第一个;清单为空不写。
        let dir = test_dir("antigravity-dm");
        set_test_backup_root(dir.join("backups"));
        let path = dir
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"model":"stale/old"}"#).unwrap();
        // set_antigravity_model 走 config_path(真实家目录),测试必须注入临时路径,
        // 否则会改写用户真实的 agy settings.json(发生过:真实文件 model 被清)。
        set_test_antigravity_path(path.clone());
        // 显式指定 route-2(清单里有)。
        apply_antigravity(
            &path,
            "http://127.0.0.1:8787",
            "k",
            &[gm("route-1", ""), gm("route-2", "")],
            Some("route-2"),
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["model"], "route-2");
        // 显式指定但不在清单里:回退清单第一个,不留旧值。
        apply_antigravity(
            &path,
            "http://127.0.0.1:8787",
            "k",
            &[gm("route-1", "")],
            Some("route-2"),
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["model"], "route-1");
        // 清单为空:不写 model 键。
        apply_antigravity(&path, "http://127.0.0.1:8787", "k", &[], None).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(v.get("model").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_set_model_updates_only_model_key() {
        // set_antigravity_model:只动顶层 model 键,其余内容原样保留;
        // None = 删键;文件不存在 = 静默跳过。
        let dir = test_dir("antigravity-set");
        let path = dir
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"modelProvider":"gemini","model":"old","customModelsConfig":{"customModels":{"m":{}}}}"#,
        )
        .unwrap();
        // 注入临时路径:绝不写真实家目录的 settings.json。
        set_test_antigravity_path(path.clone());
        set_antigravity_model(Some("Linx/r1")).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["model"], "Linx/r1");
        assert_eq!(v["modelProvider"], "gemini");
        assert!(v["customModelsConfig"]["customModels"]["m"].is_object());
        // None = 删键(下次 apply 恢复清单第一个)。
        set_antigravity_model(None).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(v.get("model").is_none());
        assert_eq!(v["modelProvider"], "gemini");
        // 文件不存在:静默跳过不报错。
        let missing = dir.join(".gemini").join("antigravity-cli").join("nope.json");
        set_antigravity_model(Some("x")).ok();
        assert!(!missing.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_read_base_url_roundtrip() {
        // 从 modelName 还原 base_url(状态展示用);无 customModels 时 None 不 panic。
        let dir = test_dir("antigravity-ru");
        let path = dir
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(read_base_url(Client::Antigravity, &path), None);
        std::fs::write(
            &path,
            r#"{"customModelsConfig":{"customModels":{"m":{"modelName":"gemini-api://http://127.0.0.1:8787/models/m-1"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            read_base_url(Client::Antigravity, &path).as_deref(),
            Some("http://127.0.0.1:8787")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_first_write_creates_file_without_backup() {
        // 首次写入:settings.json 不存在(装了 agy 没改过设置)也能写入,
        // 不再报「配置文件不存在」(备份只对已存在的文件做)。
        let dir = test_dir("antigravity-first");
        set_test_backup_root(dir.join("backups"));
        let path = dir
            .join(".gemini")
            .join("antigravity-cli")
            .join("settings.json");
        assert!(!path.exists());
        apply_antigravity(&path, "http://127.0.0.1:8787", "k", &[gm("m-1", "")], None).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["modelProvider"], "gemini");
        assert_eq!(
            v["customModelsConfig"]["customModels"]["m-1"]["modelName"],
            "gemini-api://http://127.0.0.1:8787/models/m-1"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 测试辅助:构造一条网关模型清单项。
    fn gm(id: &str, provider: &str) -> GatewayModel {
        GatewayModel {
            id: id.to_string(),
            provider: provider.to_string(),
        }
    }

    #[test]
    fn display_name_prefix_rules() {
        // 有提供商名 → 加前缀。
        assert_eq!(gm("m-1", "csii").display_name(), "csii/m-1");
        // 无提供商名 → 原样。
        assert_eq!(gm("m-1", "").display_name(), "m-1");
        // id 已以「提供商/」开头 → 不重复叠加。
        assert_eq!(gm("csii/m-1", "csii").display_name(), "csii/m-1");
        // 模型名自带其它前缀(bigcode/xxx)不误判。
        assert_eq!(
            gm("bigcode/starcoder2-15b", "new-1").display_name(),
            "new-1/bigcode/starcoder2-15b"
        );
    }

    #[test]
    fn gateway_model_from_json_compat() {
        // 新格式:{id, provider}。
        let m = gateway_model_from_json(&serde_json::json!({"id": "m-1", "provider": "csii"}))
            .unwrap();
        assert_eq!(m, gm("m-1", "csii"));
        // 旧格式:纯字符串 = 只有 id。
        let m = gateway_model_from_json(&serde_json::json!("m-2")).unwrap();
        assert_eq!(m, gm("m-2", ""));
        // {id} 无 provider 也合法。
        let m = gateway_model_from_json(&serde_json::json!({"id": "m-3"})).unwrap();
        assert_eq!(m, gm("m-3", ""));
        // 非字符串非对象 → None。
        assert!(gateway_model_from_json(&serde_json::json!(42)).is_none());
    }
}

