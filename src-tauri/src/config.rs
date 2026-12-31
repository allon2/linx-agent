//! 网关配置:上游、路由规则、插件、服务参数。
//!
//! 配置文件是 JSON,支持 `${ENV_VAR}` 插值(读取配置时展开),便于不把密钥写进文件。

use crate::protocol::Protocol;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 指定配置文件路径的环境变量(旧名 AGENT_GATEWAY_CONFIG 仍兼容)。
pub const CONFIG_ENV: &str = "LINX_AGENT_CONFIG";
/// 覆盖监听端口的环境变量(旧名 AGENT_GATEWAY_PORT 仍兼容)。
pub const PORT_ENV: &str = "LINX_AGENT_PORT";
/// 覆盖监听地址的环境变量(旧名 AGENT_GATEWAY_HOST 仍兼容)。
pub const HOST_ENV: &str = "LINX_AGENT_HOST";
/// 安全分类器路由的默认名称(旧配置块迁移过来时用这个名字)。
pub const CLASSIFIER_ROUTE_NAME: &str = "安全分类器";

/// 旧名兼容:改名前的环境变量(优先级低于新名,新名未设置时回退旧名)。
pub const LEGACY_ENV_FALLBACKS: [(&str, &str); 3] = [
    ("LINX_AGENT_CONFIG", "AGENT_GATEWAY_CONFIG"),
    ("LINX_AGENT_PORT", "AGENT_GATEWAY_PORT"),
    ("LINX_AGENT_HOST", "AGENT_GATEWAY_HOST"),
];

/// 读环境变量:先查新名(LINX_AGENT_*),未设置时回退旧名(AGENT_GATEWAY_*)。
pub fn env_var(key: &str) -> Option<String> {
    if let Ok(v) = std::env::var(key) {
        return Some(v);
    }
    LEGACY_ENV_FALLBACKS
        .iter()
        .find(|(new, _)| *new == key)
        .and_then(|(_, old)| std::env::var(old).ok())
}

/// 数据根目录默认子目录名:安装目录下 `data\`。
pub const DATA_SUBDIR_NAME: &str = "data";
/// 安装目录指针文件名:内容 = 自定义数据目录绝对路径(设置页写入)。
pub const DATA_DIR_POINTER_FILE: &str = "data-dir.txt";
/// 指定数据根目录的环境变量(最高优先级,便携/多实例场景)。
pub const DATA_DIR_ENV: &str = "LINX_AGENT_DATA_DIR";
/// 改名前的数据目录名(首启动时把它的内容整体迁移到新目录)。
pub const LEGACY_DATA_DIR_NAME: &str = ".agent-gateway";

/// 安装目录 = 当前 exe 所在目录(取不到回落当前目录)。
pub fn install_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 旧的用户主目录位置:`~/.linx-agent/`(2026-12-17 之前的默认数据目录;
/// 首次运行新布局时整体迁移到安装目录下 `data\`)。
pub fn legacy_home_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let new_dir = home.join(format!(".{}", env!("CARGO_PKG_NAME")));
    let legacy_dir = home.join(LEGACY_DATA_DIR_NAME);
    if !new_dir.exists() && legacy_dir.is_dir() {
        // 尽力而为的整目录 rename:同盘原子;失败(旧目录被进程占用/权限不足)
        // 静默,本次沿用旧目录,下次启动再试。
        if std::fs::rename(&legacy_dir, &new_dir).is_ok() {
            return new_dir;
        }
        return legacy_dir;
    }
    new_dir
}

/// 数据根目录(配置/日志/用量/备份的根),按优先级解析:
///
/// 1. 环境变量 `LINX_AGENT_DATA_DIR`(便携/多实例场景,最高优先级);
/// 2. 安装目录指针文件 `<exe目录>/data-dir.txt`:内容 = 自定义数据目录绝对
///    路径(设置页「数据目录」保存时写入;读路径 trim + 非空才认);
/// 3. **默认 = 安装目录下 `data\` 子目录**(`D:\programs\linx-agent\data\`
///    这类,与程序同盘同处,卸载/备份一目了然);
/// 4. 兼容旧位置:默认 `data\` 尚不存在而旧目录 `~/.linx-agent/` 已有数据时,
///    把旧目录**整体迁移**到 `data\`(同盘 rename 原子;失败——被占用/权限
///    不足/跨盘——沿用旧目录,下次启动再试)。
pub fn data_home_dir() -> PathBuf {
    // 1) 环境变量。
    if let Some(p) = env_var(DATA_DIR_ENV).filter(|p| !p.trim().is_empty()) {
        return PathBuf::from(p.trim());
    }
    // 2) 安装目录指针文件。
    let pointer = install_dir().join(DATA_DIR_POINTER_FILE);
    if let Ok(text) = std::fs::read_to_string(&pointer) {
        let p = text.trim();
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    // 3) 默认:安装目录下 data\。
    let default_dir = install_dir().join(DATA_SUBDIR_NAME);
    if default_dir.is_dir() {
        return default_dir;
    }
    // 4) 旧目录整体迁移(仅默认位尚未建立时;迁移失败沿用旧位,下次再试)。
    let old_dir = legacy_home_dir();
    if old_dir.is_dir() {
        if let Some(parent) = default_dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::rename(&old_dir, &default_dir).is_ok() {
            return default_dir;
        }
        return old_dir;
    }
    default_dir
}

/// 写/清安装目录指针文件(设置页「数据目录」保存时调用)。
///
/// `dir = None` 或空串 = 恢复默认(删除指针文件);Some = 写入绝对路径。
/// 返回指针文件路径,便于界面提示。写失败返回 Err。
pub fn set_data_dir_pointer(dir: Option<&str>) -> Result<PathBuf, String> {
    let pointer = install_dir().join(DATA_DIR_POINTER_FILE);
    match dir.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            if pointer.exists() {
                std::fs::remove_file(&pointer)
                    .map_err(|e| format!("删除指针文件失败: {e}"))?;
            }
        }
        Some(p) => {
            // 只写绝对路径:相对路径解析依赖进程 CWD,不可靠。
            let abs = PathBuf::from(p);
            let abs = if abs.is_absolute() {
                abs
            } else {
                std::env::current_dir()
                    .map(|c| c.join(&abs))
                    .unwrap_or(abs)
            };
            std::fs::write(&pointer, abs.to_string_lossy().as_bytes())
                .map_err(|e| format!("写入指针文件失败: {e}"))?;
        }
    }
    Ok(pointer)
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}
fn default_port() -> u16 {
    8787
}
fn default_timeout() -> u64 {
    600
}
fn default_log_lines() -> usize {
    500
}
fn default_true() -> bool {
    true
}

/// 网关整体配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 服务监听参数。
    pub server: ServerConfig,
    /// 上游(可接入多家大模型)。
    pub upstreams: Vec<Upstream>,
    /// 路由规则,按顺序匹配,第一条命中即生效。
    pub routes: Vec<Route>,
    /// 插件定义。
    pub plugins: Vec<Plugin>,
    /// 日志参数。
    pub logging: LoggingConfig,
    /// 旧版独立安全分类器配置块(兼容保留;新配置里分类器是
    /// `kind = classifier` 的特殊路由,见 [`RouteKind::Classifier`])。
    pub classifier: ClassifierConfig,
    /// GUI 行为参数(启动方式等)。
    pub gui: GuiConfig,
    /// 自更新设置(托盘/更新页更新功能用)。
    pub update: UpdateConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            upstreams: Vec::new(),
            routes: Vec::new(),
            plugins: Vec::new(),
            logging: LoggingConfig::default(),
            classifier: ClassifierConfig::default(),
            gui: GuiConfig::default(),
            update: UpdateConfig::default(),
        }
    }
}

/// GUI 行为参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiConfig {
    /// 启动时是否只显示托盘图标、不显示主窗口。
    /// 默认 true:网关常驻后台,不弹窗打扰。
    pub start_minimized: bool,
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self { start_minimized: true }
    }
}

/// 自更新设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// 更新源模式:`auto`(缺省,GitHub 优先失败转 CNB 镜像)/`github`(只用
    /// GitHub)/`cnb`(只用 CNB 镜像)。`None`/空/未识别值 = `auto`,与下拉框
    /// 出现之前的老配置完全兼容(旧选项 `custom` 与 auto 行为等价,删除后
    /// parse 归 auto)。
    pub source: Option<String>,
    /// 新版本 exe 的下载 URL(自动模式下作为自定义地址使用:GitHub Releases
    /// 地址保留失败转 CNB 的回退;选 GitHub/CNB 固定源时留作备用,切回自动还在)。
    pub url: Option<String>,
    /// 额外的更新包扫描目录(如 `F:/pythonlogs/agent/src-tauri/target/release`);
    /// 留空 = 只扫 exe 所在目录与启动来源目录。
    pub local_dir: Option<String>,
    /// 自动检查更新的周期(小时;默认 24,0 = 关闭自动检查)。
    /// 驱动托盘的定时检查(启动时查一次,之后每过一个周期再查)。
    pub check_interval_hours: Option<u32>,
    /// 检查更新与下载更新包走的出站代理(http/https/socks5,支持 `${ENV}` 插值);
    /// 留空直连。GitHub 在部分网络环境直连失败,配置代理后检查(GitHub API)
    /// 与下载(releases 资产)都经它发出。
    pub proxy: Option<String>,
    /// 更新源访问令牌(Bearer)。CNB(cnb.cool)的 release API 一律要求认证
    /// (公开仓库匿名也 401,实测),「更新源」选 CNB/自动模式时需在此填 CNB
    /// 访问令牌(个人设置→访问令牌,勾 repo-contents 读);只用 GitHub 无需
    /// 令牌,留空即可。支持 `${ENV}` 插值。
    pub token: Option<String>,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { source: None, url: None, local_dir: None, check_interval_hours: None, proxy: None, token: None }
    }
}

impl UpdateConfig {
    /// 自动检查周期(秒):默认 24 小时;0 = 关闭自动检查;非法值回退默认。
    pub fn check_interval_secs(&self) -> u64 {
        const DEFAULT_HOURS: u32 = 24;
        const MAX_HOURS: u32 = 24 * 30;
        match self.check_interval_hours {
            None => DEFAULT_HOURS as u64 * 3600,
            Some(0) => 0,
            Some(h) => h.clamp(1, MAX_HOURS) as u64 * 3600,
        }
    }
}

/// 服务端参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// 监听地址,默认只监听本机。
    pub host: String,
    /// 监听端口。
    pub port: u16,
    /// 客户端必须携带的密钥(放在 `Authorization: Bearer` 或 `x-api-key`)。留空表示不校验。
    pub api_keys: Vec<String>,
    /// 本机密钥管理:多条具名密钥(`name` 便于识别,`key` 是真实值)。
    /// 与 `api_keys` 同时生效:任一命中即通过鉴权。
    pub local_keys: Vec<LocalKey>,
    /// 上游请求超时(秒)。
    pub request_timeout_secs: u64,
    /// 上游失败(网络错误/5xx)重试次数。
    pub max_retries: u32,
    /// 转换到 Anthropic 协议时,max_tokens 缺省的填充值。
    pub default_max_tokens: u32,
    /// 是否允许把强制 tool_choice(any/tool)降级成 auto。
    /// Claude Opus 5.5 / Sonnet 5.5 / Fable 5.x 上 `any`/`tool` 会直接 400。
    pub relax_forced_tool_choice: bool,
    /// 全局默认出站代理(如 `http://127.0.0.1:7890`、`socks5://127.0.0.1:1080`)。
    /// 上游未单独配置 `proxy` 时用它;支持 `${ENV}` 插值。
    pub proxy: Option<String>,
    /// 路由发布为「模型」时对外的统一前缀(客户端 /model 里看到
    /// `<route_prefix>/<路由名>`)。留空用内置默认 `Linx`。
    pub route_prefix: Option<String>,
    /// 发布模型的内容:AI 提供商的模型 / 路由,至少选一个(默认只发布路由)。
    pub publish_models: PublishModels,
    /// 默认压缩上下文长度(token):模型未配置 `context_window` 但勾了「压缩」时,
    /// 用这个值作为窗口阈值(默认 200K)。模型自己配了窗口的仍优先用模型的。
    pub default_compact_window: u64,
    /// Claude Code 启动默认路由(路由名):apply / Agent 页「默认路由」下拉
    /// 选完即生效时,把 `ANTHROPIC_MODEL` / `ANTHROPIC_DEFAULT_OPUS_MODEL`
    /// 写成 `<route_prefix>/<路由名>`,请求带着这个名字进来直接命中该路由。
    /// `None` = 不指定,Claude Code 默认模型用生效模型清单的第一个。
    pub default_route: Option<String>,
}

/// 发布模型的内容(apply 到客户端时写哪些条目)。默认只发布路由。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PublishModels {
    /// 发布各 AI 提供商的有效模型。
    pub providers: bool,
    /// 发布普通路由(以 `<route_prefix>/<路由名>` 形式)。
    pub routes: bool,
}

impl Default for PublishModels {
    fn default() -> Self {
        Self {
            providers: false,
            routes: true,
        }
    }
}

impl PublishModels {
    /// 生效值:两项全关时按默认处理(只发布路由)——「至少选一个」由 GUI 强制,
    /// 手改配置文件写到全关也不能让 /v1/models 变成空列表。
    pub fn effective(&self) -> (bool, bool) {
        if !self.providers && !self.routes {
            return (false, true);
        }
        (self.providers, self.routes)
    }
}

/// 本机密钥(客户端访问网关用的 API key,可配多条并命名)。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalKey {
    /// 密钥名(便于识别发给谁/哪个设备,仅展示用)。
    pub name: String,
    /// 密钥值。留空 = 该条无效。
    pub key: String,
    /// 是否启用。
    pub enabled: bool,
}

impl Default for LocalKey {
    fn default() -> Self {
        Self {
            name: String::new(),
            key: String::new(),
            enabled: true,
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            api_keys: Vec::new(),
            local_keys: Vec::new(),
            request_timeout_secs: default_timeout(),
            max_retries: 2,
            default_max_tokens: 8192,
            relax_forced_tool_choice: true,
            proxy: None,
            route_prefix: None,
            publish_models: PublishModels::default(),
            default_compact_window: 200_000,
            default_route: None,
        }
    }
}

impl ServerConfig {
    /// 所有生效的客户端密钥(旧的 `api_keys` + 新的具名 `local_keys`,已启用且非空)。
    pub fn effective_api_keys(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .api_keys
            .iter()
            .filter(|k| !k.trim().is_empty())
            .cloned()
            .collect();
        for lk in &self.local_keys {
            if lk.enabled && !lk.key.trim().is_empty() && !out.contains(&lk.key) {
                out.push(lk.key.clone());
            }
        }
        out
    }
}

/// 模型的附加信息(拉取模型时自动填充,也可手动编辑)。
///
/// 键为上游模型名。旧的 `context_windows` 字段会在加载时迁移到这里。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelMeta {
    /// 公开名(别名)。为空则公开名 = 上游模型名。
    pub alias: Option<String>,
    /// 上下文窗口(token 数)。
    pub context_window: Option<u64>,
    /// 是否有效。false 时该模型不对外暴露,也不参与路由。
    pub valid: bool,
    /// 是否免费模型(由上游列表接口的定价信息推断)。
    pub free: bool,
    /// 是否支持图片输入(图像)。拉取模型时由上游列表接口推断，也可手动勾选。
    pub image: bool,
    /// 是否支持多模态输入(图像/音频/视频)。拉取模型时由上游列表接口
    /// 推断(如 OpenRouter `architecture.modality`),也可手动勾选。
    pub multimodal: bool,
    /// 是否启用上下文压缩:请求超过阈值时网关自动截断旧消息,
    /// 把早期对话摘要化,防止超出该模型的上下文窗口被上游 400。
    pub compact: bool,
    /// 输入单价(每百万 token,美元)。留空用内置默认价表。
    pub input_price: Option<f64>,
    /// 输出单价(每百万 token,美元)。留空用内置默认价表。
    pub output_price: Option<f64>,
}

impl ModelMeta {
    /// 该模型的有效单价(每百万 token,美元):显式配置优先;免费模型记 (0, 0);
    /// 都没有则回退内置默认价表([`builtin_price`])。`None` = 查不到价,
    /// 记账时该条请求按「未计价」统计。
    pub fn resolve_price(&self, model: &str) -> Option<(f64, f64)> {
        if self.free {
            return Some((0.0, 0.0));
        }
        if self.input_price.is_some() || self.output_price.is_some() {
            return Some((
                self.input_price.unwrap_or(0.0),
                self.output_price.unwrap_or(0.0),
            ));
        }
        builtin_price(model)
    }
}

/// 内置模型单价表(每百万 token,美元):`(输入价, 输出价)`。
///
/// 按模型名包含匹配,**先专后泛**(`claude-opus-5-5` 必须排在 `claude-opus-5`
/// 前面,否则被泛条目抢走);价格是各厂商官方第一方 API 公开价,会过时——
/// 模型元数据里显式配置的价格永远优先,厂商调价后在这里改或直接在 GUI 填。
pub fn builtin_price(model: &str) -> Option<(f64, f64)> {
    let m = model.to_ascii_lowercase();
    let has = |k: &str| m.contains(k);
    // --- Anthropic ---
    if has("claude-fable-5-2") || has("claude-mythos-5-2") {
        return Some((8.0, 40.0));
    }
    if has("claude-fable-5-1") || has("claude-fable-5") {
        return Some((10.0, 50.0));
    }
    if has("claude-opus-5-5") {
        return Some((4.0, 20.0));
    }
    if has("claude-opus-5") || has("claude-opus-4-8") || has("claude-opus-4-7") || has("claude-opus-4-6") {
        return Some((5.0, 25.0));
    }
    if has("claude-opus-4-1") || has("claude-opus-4") || has("claude-3-opus") {
        return Some((15.0, 75.0));
    }
    if has("claude-sonnet-5-5") || has("claude-sonnet-5") {
        return Some((2.0, 10.0));
    }
    if has("claude-sonnet-4-6")
        || has("claude-sonnet-4-5")
        || has("claude-3-7-sonnet")
        || has("claude-3-5-sonnet")
    {
        return Some((3.0, 15.0));
    }
    if has("claude-haiku-5-5") {
        return Some((0.10, 0.50));
    }
    if has("claude-haiku-4-5") {
        return Some((1.0, 5.0));
    }
    if has("claude-3-5-haiku") {
        return Some((0.80, 4.0));
    }
    if has("claude-3-haiku") {
        return Some((0.25, 1.25));
    }
    // --- OpenAI ---
    if has("gpt-5-nano") {
        return Some((0.05, 0.40));
    }
    if has("gpt-5-mini") {
        return Some((0.25, 2.0));
    }
    if has("gpt-5") {
        return Some((1.25, 10.0));
    }
    if has("gpt-4.1-nano") {
        return Some((0.10, 0.40));
    }
    if has("gpt-4.1-mini") {
        return Some((0.40, 1.60));
    }
    if has("gpt-4.1") {
        return Some((2.0, 8.0));
    }
    if has("gpt-4o-mini") {
        return Some((0.15, 0.60));
    }
    if has("gpt-4o") {
        return Some((2.5, 10.0));
    }
    if has("o4-mini") || has("o3-mini") {
        return Some((1.10, 4.40));
    }
    if has("o3") || has("o1") {
        return Some((2.0, 8.0));
    }
    if has("gpt-4-turbo") {
        return Some((10.0, 30.0));
    }
    if has("gpt-4-") || has("gpt-4") {
        return Some((30.0, 60.0));
    }
    if has("gpt-3.5") {
        return Some((0.50, 1.50));
    }
    // --- Google Gemini ---
    if has("gemini-2.5-flash-lite") || has("gemini-2.0-flash-lite") {
        return Some((0.10, 0.40));
    }
    if has("gemini-2.5-flash") || has("gemini-2.0-flash") || has("gemini-1.5-flash") {
        return Some((0.30, 2.50));
    }
    if has("gemini-2.5-pro") || has("gemini-2.0-pro") || has("gemini-1.5-pro") {
        return Some((1.25, 10.0));
    }
    // --- DeepSeek ---
    if has("deepseek") {
        return Some((0.27, 1.10));
    }
    // --- 智谱 GLM(csii 内网常见;按智谱官方 USD 价作内部核算参考)---
    if has("glm-4.7") || has("glm-5") || has("glm-4-plus") {
        return Some((0.6, 2.2));
    }
    if has("glm-4-flash") || has("glm-4-air") {
        return Some((0.01, 0.05));
    }
    if has("glm") {
        return Some((0.6, 2.2));
    }
    // --- MiniMax(官方 USD 价)---
    if has("minimax") || has("mini-max") || has("abab") {
        return Some((0.3, 1.2));
    }
    None
}

impl Default for ModelMeta {
    fn default() -> Self {
        Self {
            alias: None,
            context_window: None,
            valid: true,
            free: false,
            image: false,
            multimodal: false,
            compact: false,
            input_price: None,
            output_price: None,
        }
    }
}

/// 一个上游(一家厂商 / 一个模型服务)。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Upstream {
    /// 上游名,路由规则按名字引用。
    pub name: String,
    /// 是否生效。失效的提供商会跳过路由,也不对外暴露模型。
    pub enabled: bool,
    /// 上游使用的协议。
    pub protocol: Protocol,
    /// 上游根地址,例如 `https://api.anthropic.com`。
    pub base_url: String,
    /// 访问密钥,支持 `${ENV}` 插值。
    pub api_key: String,
    /// 附加请求头。
    pub headers: BTreeMap<String, String>,
    /// 附加 query 参数(例如 Gemini 的 `alt=sse`)。
    pub query: BTreeMap<String, String>,
    /// 选中的模型列表(存上游模型名)。
    /// 兼容旧格式 `"公开名=上游名"`,加载时会迁移到 `model_meta.alias`。
    pub models: Vec<String>,
    /// 每个模型的附加信息,键为上游模型名。
    pub model_meta: BTreeMap<String, ModelMeta>,
    /// 旧字段:模型上下文窗口。加载时迁移到 `model_meta.context_window`。
    pub context_windows: BTreeMap<String, u64>,
    /// 未指定模型时的默认上游模型名。
    pub default_model: Option<String>,
    /// 该上游的单独超时(秒),0 表示用全局。
    pub timeout_secs: u64,
    /// 由哪个插件接管该上游的 HTTP 转发(可选)。
    pub plugin: Option<String>,
    /// 该上游的出站代理,如 `http://127.0.0.1:7890`、`socks5://127.0.0.1:1080`。
    /// 留空则用全局默认代理;两者都没有则直连。支持 `${ENV}` 插值。
    pub proxy: Option<String>,
    /// 合并进请求体的额外字段。
    pub extra_body: Map<String, Value>,
    /// 上游报错时返回给客户端的错误类型名。
    pub error_type: Option<String>,
}

impl Default for Upstream {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            protocol: Protocol::Anthropic,
            base_url: String::new(),
            api_key: String::new(),
            headers: BTreeMap::new(),
            query: BTreeMap::new(),
            models: Vec::new(),
            model_meta: BTreeMap::new(),
            context_windows: BTreeMap::new(),
            default_model: None,
            timeout_secs: 0,
            plugin: None,
            proxy: None,
            extra_body: Map::new(),
            error_type: None,
        }
    }
}

impl Upstream {
    /// 某模型的公开名(别名);没设别名就是上游模型名。
    pub fn public_name(&self, model: &str) -> String {
        self.model_meta
            .get(model)
            .and_then(|m| m.alias.as_ref())
            .filter(|a| !a.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| model.to_string())
    }

    /// 客户端传来的模型名 → 上游模型名。命中别名才改写,否则原样返回。
    pub fn upstream_model_for(&self, name: &str) -> Option<String> {
        self.models.iter().find_map(|m| {
            if self.public_name(m) == name {
                Some(m.clone())
            } else {
                None
            }
        })
    }

    /// 该模型是否对外有效(存在、标记为有效)。
    pub fn model_valid(&self, model: &str) -> bool {
        self.models.iter().any(|m| m == model)
            && self
                .model_meta
                .get(model)
                .map(|m| m.valid)
                .unwrap_or(true)
    }

    /// 把旧格式配置迁移到新结构:
    /// - `models` 里的 `"公开名=上游名"` 拆成上游名 + `model_meta.alias`;
    /// - 旧的 `context_windows` 迁到 `model_meta.context_window`。
    pub fn migrate_legacy(&mut self) {
        let mut models = Vec::with_capacity(self.models.len());
        for entry in std::mem::take(&mut self.models) {
            match entry.split_once('=') {
                Some((alias, upstream)) if !alias.trim().is_empty() && !upstream.trim().is_empty() => {
                    let upstream = upstream.to_string();
                    let meta = self.model_meta.entry(upstream.clone()).or_default();
                    if meta.alias.is_none() {
                        meta.alias = Some(alias.to_string());
                    }
                    models.push(upstream);
                }
                _ => models.push(entry),
            }
        }
        self.models = models;
        // 旧的上下文窗口字段迁移过来。
        let old = std::mem::take(&mut self.context_windows);
        for (model, ctx) in old {
            let meta = self.model_meta.entry(model).or_default();
            if meta.context_window.is_none() {
                meta.context_window = Some(ctx);
            }
        }
    }
}

/// 路由目标:命中规则后按顺序尝试的一个「提供商 + 模型集合」组合。
///
/// 一个路由可配置多个目标做多供应商容灾:第一个目标不可用(提供商失效/请求 5xx/429)
/// 时自动切到下一个。一个目标里可以选多个模型(都归这个提供商管)。
///
/// 目标也可以**引用另一个已保存的路由**(`route` 字段):此时用被引用路由的目标,
/// 实现路由复用/嵌套(最多嵌套 4 层,防止互相引用死循环)。
///
/// 目标可自带**匹配条件**(`match` 字段,可选):设置了条件时,请求满足才使用
/// 该目标,不满足直接跳过(容灾到下一个目标)——同一组目标按条件分流,
/// 例如「WiFi-A 走引用路由 X,其它走提供商 Y」。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RouteTarget {
    /// 上游名。
    pub upstream: String,
    /// 该目标负责的模型列表(上游模型名或公开名)。
    /// 空 = 不限制模型,按请求原样转发;只有一个 = 改写成它;多个 = 按请求的模型匹配。
    /// 这是容灾链(顺序 = 尝试顺序);GUI 勾选时按 `model_order` 里的已选子序列重建。
    pub models: Vec<String>,
    /// GUI 显示顺序(上游全部模型,已选+未选混排;可选,旧配置没有)。
    /// 仅 GUI 表格行序用,路由匹配不读它;勾选集合仍由 `models` 决定。
    /// 缺省 = 按 `models` 在前、其余模型按上游列表顺序排后。
    #[serde(default)]
    pub model_order: Vec<String>,
    /// 旧字段:单个改写模型名。加载时迁移到 `models`。
    pub model: Option<String>,
    /// 引用的已保存路由名(可选)。非空时优先于 `upstream`。
    pub route: Option<String>,
    /// 目标级匹配条件(可选)。`None` = 无条件,总是可用;
    /// 条件的模型字段按**客户端请求的模型名**匹配(与路由级条件同语义)。
    pub r#match: Option<MatchRule>,
    /// 目标是否生效。`false` = 失效:路由展开时直接跳过(普通目标与引用路由
    /// 的目标都一样),相当于临时把它从容灾链里摘掉,配置仍保留。
    /// 缺省/`true` = 生效(旧配置没有该字段,反序列化默认 true)。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for RouteTarget {
    fn default() -> Self {
        Self {
            upstream: String::new(),
            models: Vec::new(),
            model_order: Vec::new(),
            model: None,
            route: None,
            r#match: None,
            enabled: true,
        }
    }
}

impl RouteTarget {
    pub fn new(upstream: &str, model: Option<String>) -> Self {
        Self {
            upstream: upstream.to_string(),
            models: model.iter().cloned().collect(),
            model_order: Vec::new(),
            model,
            route: None,
            r#match: None,
            enabled: true,
        }
    }

    /// 生效的模型列表:优先 `models`,否则退回旧字段 `model`。
    pub fn effective_models(&self) -> Vec<String> {
        if !self.models.is_empty() {
            self.models.clone()
        } else {
            self.model.iter().cloned().collect()
        }
    }

    /// 构造一个「引用已保存路由」的目标(目前仅测试使用)。
    #[allow(dead_code)]
    pub fn referencing(route: &str) -> Self {
        Self {
            upstream: String::new(),
            models: Vec::new(),
            model_order: Vec::new(),
            model: None,
            route: Some(route.to_string()),
            r#match: None,
            enabled: true,
        }
    }

    /// 目标是否对当前请求可用:无条件(默认)总是可用;
    /// 有条件时按与路由级相同的语义匹配(模型的匹配按客户端请求名)。
    pub fn available_for(&self, model: &str, ctx: &RequestContext) -> bool {
        match &self.r#match {
            None => true,
            Some(m) => m.matches(model, ctx),
        }
    }
}

/// 路由规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Route {
    /// 规则名(可选,便于日志里识别)。
    pub name: Option<String>,
    /// 匹配条件,全为空表示兜底规则。
    pub r#match: MatchRule,
    /// 目标列表(按顺序尝试)。旧字段 `upstream`/`model` 加载时迁移为单目标。
    pub targets: Vec<RouteTarget>,
    /// 旧字段:命中的上游名(迁移用,加载后与 targets[0] 保持一致)。
    pub upstream: String,
    /// 旧字段:命中后改写的模型名(写到上游时用)。
    pub model: Option<String>,
    /// 覆盖上游协议(用于上游其实是多协议网关的情况)。
    pub protocol: Option<Protocol>,
    /// 规则优先级,数值大的先匹配。
    pub priority: i32,
    /// 主路由:本路由被其他路由引用时,这里填引用方的主路由名(可选)。
    /// 命中本路由后,若设了主路由,目标解析失败时回退到主路由的目标。
    pub master: Option<String>,
    /// 路由种类:`None`/`Normal` = 普通转发路由;`Classifier` = 安全分类器路由
    /// (特殊路由:命中关键词时拦截请求,或改发给本路由目标里的分类模型判断)。
    pub kind: Option<RouteKind>,
    /// 分类器关键词(仅 `kind = classifier` 时有意义):请求文本命中任一关键词即视为不安全。
    pub keywords: Vec<String>,
    /// 分类器命中后的动作(仅 `kind = classifier` 时有意义)。
    pub action: ClassifierAction,
    /// `action = model` 时发给分类模型的提示词(留空用内置默认)。
    pub prompt: Option<String>,
    /// 路由整体是否生效。失效的路由跳过普通转发匹配、不发布到 `/v1/models`,
    /// 被引用/主路由回退时同样跳过(配置保留,GUI 滑动开关切换)。
    /// 缺省/`true` = 生效(旧配置没有该字段,反序列化默认 true)。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 路由种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// 普通转发路由(默认)。
    Normal,
    /// 安全分类器路由:请求文本命中关键词时拦截,或改发给分类模型判断。
    Classifier,
}

impl Route {
    /// 是否为安全分类器路由。
    pub fn is_classifier(&self) -> bool {
        self.kind == Some(RouteKind::Classifier)
    }

    /// 分类器是否真正生效:是分类器路由且有关键词(有关键词才算启用分类)。
    pub fn classifier_active(&self) -> bool {
        self.is_classifier() && self.keywords.iter().any(|k| !k.trim().is_empty())
    }

    /// 文本是否命中分类器关键词(大小写不敏感的子串匹配)。
    pub fn classifier_hit(&self, text: &str) -> bool {
        let lower = text.to_lowercase();
        self.keywords
            .iter()
            .filter(|k| !k.trim().is_empty())
            .any(|k| lower.contains(&k.trim().to_lowercase()))
    }
}

impl Default for Route {
    fn default() -> Self {
        Self {
            name: None,
            r#match: MatchRule::default(),
            targets: Vec::new(),
            upstream: String::new(),
            model: None,
            protocol: None,
            priority: 0,
            master: None,
            kind: None,
            keywords: Vec::new(),
            action: ClassifierAction::Block,
            prompt: None,
            enabled: true,
        }
    }
}

/// 路由发布为「模型」时对外的默认前缀(可被 `server.route_prefix` 配置覆盖):
/// 客户端 /model 里看到的是 `<前缀>/<路由名>`,请求带着这个名字进来时
/// 剥离前缀命中同名路由。
pub const DEFAULT_ROUTE_PUBLIC_PREFIX: &str = "Linx";

/// 剥离路由公开名前缀:`<前缀>/<路由名>` → `Some(<路由名>)`。
/// `prefix` 传空用内置默认;不带前缀的名字返回 `None`。
pub fn strip_route_public_prefix<'a>(model: &'a str, prefix: &str) -> Option<&'a str> {
    let p = if prefix.trim().is_empty() {
        DEFAULT_ROUTE_PUBLIC_PREFIX
    } else {
        prefix.trim()
    };
    model
        .strip_prefix(p)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rn| !rn.is_empty())
}

impl ServerConfig {
    /// 生效的路由公开前缀(空配置回退到内置默认)。
    pub fn route_public_prefix(&self) -> &str {
        self.route_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ROUTE_PUBLIC_PREFIX)
    }
}

/// 路由匹配条件。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchRule {
    /// 模型名精确匹配。
    pub model: Option<String>,
    /// 模型名前缀,命中任意一个即可。
    pub model_prefix: Vec<String>,
    /// 客户端使用的协议(客户端协议与上游协议不同时需要翻译)。
    pub client_protocol: Option<Protocol>,
    /// 请求头匹配 `name=value`。
    pub header: Option<String>,
    /// 客户端 IP 匹配:支持精确 IP、CIDR 网段(`192.168.1.0/24`)与通配
    /// (`192.168.1.*`)。多个任一命中即可。
    pub client_ip: Vec<String>,
    /// 连接的无线网络名(SSID)匹配:多个任一命中即可(大小写不敏感)。
    pub network: Vec<String>,
    /// 只匹配含图片 / 不含图片的请求。`None` = 不限制。
    pub has_image: Option<bool>,
}

/// 路由匹配需要的请求侧信息。
#[derive(Debug, Clone)]
pub struct RequestContext<'a> {
    /// 客户端使用的协议。
    pub client: Protocol,
    /// 客户端请求头。
    pub headers: &'a BTreeMap<String, String>,
    /// 客户端 IP(字符串形式)。
    pub client_ip: Option<&'a str>,
    /// 本机当前连接的无线网络名(SSID)。
    pub network: Option<&'a str>,
    /// 请求里是否包含图片。
    pub has_image: bool,
}

impl MatchRule {
    /// 判断规则是否匹配。`model` 是客户端请求的模型名(可能是别名)。
    pub fn matches(&self, model: &str, ctx: &RequestContext) -> bool {
        let mut any = false;
        if let Some(m) = &self.model {
            any = true;
            if m != model {
                return false;
            }
        }
        if !self.model_prefix.is_empty() {
            any = true;
            if !self.model_prefix.iter().any(|p| model.starts_with(p.as_str())) {
                return false;
            }
        }
        if let Some(p) = self.client_protocol {
            any = true;
            if p != ctx.client {
                return false;
            }
        }
        if let Some(h) = &self.header {
            any = true;
            let (k, v) = match h.split_once('=') {
                Some(kv) => kv,
                None => return false,
            };
            let got = ctx
                .headers
                .iter()
                .find(|(hk, _)| hk.eq_ignore_ascii_case(k))
                .map(|(_, hv)| hv.as_str())
                .unwrap_or("");
            if got != v {
                return false;
            }
        }
        if !self.client_ip.is_empty() {
            any = true;
            let ip = ctx.client_ip.unwrap_or("");
            if !self.client_ip.iter().any(|pat| ip_match(ip, pat)) {
                return false;
            }
        }
        if !self.network.is_empty() {
            any = true;
            let net = ctx.network.unwrap_or("");
            if !self
                .network
                .iter()
                .any(|n| n.eq_ignore_ascii_case(net))
            {
                return false;
            }
        }
        if let Some(want) = self.has_image {
            any = true;
            if want != ctx.has_image {
                return false;
            }
        }
        // 一个条件都没写 → 兜底规则,匹配一切。
        any || true
    }
}

/// IP 匹配:支持精确 IP、CIDR(`192.168.1.0/24`)与通配(`192.168.1.*`)。
pub fn ip_match(ip: &str, pattern: &str) -> bool {
    let ip = ip.trim();
    let pattern = pattern.trim();
    if ip.is_empty() || pattern.is_empty() {
        return false;
    }
    if let Some((net, len)) = pattern.split_once('/') {
        let (Ok(a), Ok(b)) = (ip.parse::<std::net::IpAddr>(), net.parse::<std::net::IpAddr>()) else {
            return false;
        };
        let Ok(len) = len.parse::<u32>() else {
            return false;
        };
        return cidr_match(a, b, len);
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return ip.starts_with(prefix);
    }
    ip == pattern
}

/// CIDR 网段匹配。
fn cidr_match(ip: std::net::IpAddr, net: std::net::IpAddr, len: u32) -> bool {
    use std::net::IpAddr;
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            if len > 32 {
                return false;
            }
            let mask = if len == 0 {
                0u32
            } else {
                u32::MAX << (32 - len)
            };
            (u32::from(a) & mask) == (u32::from(b) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            if len > 128 {
                return false;
            }
            let (ab, bb) = (a.octets(), b.octets());
            let full = (len / 8) as usize;
            let rem = len % 8;
            if ab[..full] != bb[..full] {
                return false;
            }
            if rem == 0 {
                return true;
            }
            let mask = 0xffu8 << (8 - rem);
            (ab[full] & mask) == (bb[full] & mask)
        }
        _ => false,
    }
}

/// 安全分类器命中后的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClassifierAction {
    /// 直接拦截:返回错误给客户端,不发给任何模型。
    Block,
    /// 改发给「适配安全分类器的模型」(如 Llama-Guard)处理。
    Model,
}

impl Default for ClassifierAction {
    fn default() -> Self {
        ClassifierAction::Block
    }
}

/// 安全分类器配置(旧版独立配置块,已迁移为**安全分类器路由**)。
///
/// 兼容保留:加载旧配置时,若该块启用,`migrate_legacy` 会把它转换成
/// 一条 `kind = classifier` 的路由(见 [`RouteKind::Classifier`])。
/// 新配置里分类器直接在路由列表中以特殊路由的形式配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClassifierConfig {
    /// 是否启用安全分类。
    pub enabled: bool,
    /// 命中即视为不安全的关键词(大小写不敏感,子串匹配)。
    pub block_keywords: Vec<String>,
    /// 命中后的动作。
    pub action: ClassifierAction,
    /// `action = model` 时使用的 AI 提供商名。
    pub upstream: Option<String>,
    /// `action = model` 时使用的模型名。
    pub model: Option<String>,
    /// 发给分类模型的提示词(留空用内置默认)。
    pub prompt: Option<String>,
}

impl Default for ClassifierConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            block_keywords: Vec::new(),
            action: ClassifierAction::Block,
            upstream: None,
            model: None,
            prompt: None,
        }
    }
}

/// 插件定义。
///
/// 插件是外部进程,通过 stdin/stdout 收发 JSON Lines 通信,详见 `plugin.rs`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Plugin {
    /// 插件名,上游用 `plugin` 字段引用。
    pub name: String,
    /// 插件种类。
    pub kind: PluginKind,
    /// 可执行命令(不含参数)。
    pub command: String,
    /// 命令参数。
    pub args: Vec<String>,
    /// 附加环境变量。
    pub env: BTreeMap<String, String>,
    /// 工作目录。
    pub cwd: Option<String>,
    /// 插件自身使用的协议(仅 `upstream` 类型有意义)。
    pub protocol: Option<Protocol>,
    /// 单次调用超时(秒)。
    pub timeout_secs: u64,
    /// 插件描述(仅展示用)。
    pub description: Option<String>,
}

impl Default for Plugin {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: PluginKind::Upstream,
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            protocol: None,
            timeout_secs: 120,
            description: None,
        }
    }
}

/// 插件种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    /// 接管某个上游的 HTTP 转发:插件收到上游请求,负责鉴权/改写并返回响应。
    Upstream,
    /// 请求前置变换:插件收到规范化请求,返回(可能改写后的)规范化请求。
    Transform,
}

/// 日志参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// 是否记录请求日志。
    pub enabled: bool,
    /// 内存中保留的日志条数(仅 GUI 模式;CLI 模式不分配内存缓冲)。
    pub keep_lines: usize,
    /// 是否把日志写入按天切分的文件(默认开启,保留 10 天)。
    pub file_enabled: bool,
    /// 日志目录(默认 `~/.linx-agent/logs/`)。
    pub dir: Option<String>,
    /// 日志文件保留天数(按天,默认 10)。
    pub retention_days: u32,
    /// 日志里是否记录完整请求/响应体。
    pub log_bodies: bool,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            keep_lines: default_log_lines(),
            file_enabled: true,
            dir: None,
            retention_days: 10,
            log_bodies: false,
        }
    }
}

impl Config {
    /// 读取配置文件;文件不存在时返回默认配置。
    pub fn load(path: &Path) -> Result<Config, String> {
        let raw = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut c = Config::default();
                c.expand_env();
                return Ok(c);
            }
            Err(e) => return Err(format!("读取配置 {} 失败: {e}", path.display())),
        };
        let mut cfg: Config = serde_json::from_str(&raw)
            .map_err(|e| format!("解析配置 {} 失败: {e}", path.display()))?;
        cfg.migrate_legacy();
        cfg.expand_env();
        Ok(cfg)
    }

    /// 写回配置文件。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("创建目录 {} 失败: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        std::fs::write(path, text).map_err(|e| format!("写入配置 {} 失败: {e}", path.display()))
    }

    /// 把旧格式配置迁移到新结构(见 `Upstream::migrate_legacy`)。
    pub fn migrate_legacy(&mut self) {
        for u in &mut self.upstreams {
            u.migrate_legacy();
        }
        // 旧路由格式(upstream/model 字段)迁移为 targets 单目标。
        for r in &mut self.routes {
            if r.targets.is_empty() && !r.upstream.is_empty() {
                r.targets.push(RouteTarget::new(&r.upstream, r.model.clone()));
            }
            // 目标里旧的 `model` 字段迁移到 `models` 列表。
            for t in &mut r.targets {
                if t.models.is_empty() {
                    if let Some(m) = t.model.take() {
                        t.models.push(m);
                    }
                }
            }
            // targets 非空时把第一个目标同步回旧字段,旧读取方(若有)仍可用。
            if let Some(t) = r.targets.first() {
                if t.route.is_none() {
                    r.upstream = t.upstream.clone();
                    r.model = t.models.first().cloned().or(t.model.clone());
                }
            }
        }
        // 旧的独立分类器配置块迁移为一条安全分类器路由(特殊路由)。
        self.migrate_classifier_route();
    }

    /// 旧版独立 `classifier` 配置块 → `kind = classifier` 的特殊路由。
    ///
    /// 启用且有配置内容时生成/同步一条名为「安全分类器」的路由:
    /// - 关键词/动作/提示词写到路由上;
    /// - `action = model` 时,提供商+模型写成路由的第一个目标;
    /// - 路由已存在(同名)时更新而不是重复添加。
    fn migrate_classifier_route(&mut self) {
        // 已经有分类器路由了(用户在 GUI 里配的):不再用旧配置块覆盖它。
        if self.routes.iter().any(|r| r.is_classifier()) {
            return;
        }
        let cl = &self.classifier;
        let has_content = cl.enabled
            || cl.block_keywords.iter().any(|k| !k.trim().is_empty())
            || cl.upstream.is_some();
        if !has_content {
            return;
        }
        let mut targets = Vec::new();
        if let (Some(u), Some(m)) = (cl.upstream.clone(), cl.model.clone()) {
            if !u.trim().is_empty() && !m.trim().is_empty() {
                targets.push(RouteTarget::new(&u, Some(m)));
            }
        }
        let route = Route {
            name: Some(CLASSIFIER_ROUTE_NAME.to_string()),
            r#match: MatchRule::default(),
            targets,
            upstream: String::new(),
            model: None,
            protocol: None,
            priority: 0,
            master: None,
            kind: Some(RouteKind::Classifier),
            keywords: cl.block_keywords.clone(),
            action: cl.action,
            prompt: cl.prompt.clone(),
            enabled: true,
        };
        self.routes.push(route);
    }

    /// 把 self 里所有含 `****` 掩码的密钥按 `old`(磁盘/内存里的现行配置)还原成真实值。
    ///
    /// 整份配置保存前必须调用:GUI/HTTP 提交的密钥是脱敏回显值,不加保护会把
    /// 掩码写进配置——之后每次"还原"还原出的还是掩码,密钥等于永久丢失。
    /// 覆盖上游密钥、具名本机密钥(local_keys,按名匹配)与旧 api_keys(按下标)。
    pub fn restore_masked_keys_from(&mut self, old: &Config) {
        for u in self.upstreams.iter_mut() {
            if u.api_key.contains("****") {
                u.api_key = old.resolve_masked_key(&u.name, &u.api_key);
            }
        }
        for k in self.server.local_keys.iter_mut() {
            if k.key.contains("****") {
                if let Some(o) = old.server.local_keys.iter().find(|x| x.name == k.name) {
                    if !o.key.is_empty() {
                        k.key = o.key.clone();
                    }
                }
            }
        }
        for (i, k) in self.server.api_keys.iter_mut().enumerate() {
            if k.contains("****") {
                if let Some(o) = old.server.api_keys.get(i) {
                    if !o.is_empty() {
                        *k = o.clone();
                    }
                }
            }
        }
    }

    /// 把配置里的 `${VAR}` 展开成环境变量值。
    pub fn expand_env(&mut self) {
        self.server.proxy = self.server.proxy.as_ref().map(|p| expand_env_str(p));
        // 更新代理同样支持 ${ENV} 插值(如 ${HTTPS_PROXY} 不落配置文件)。
        self.update.proxy = self.update.proxy.as_ref().map(|p| expand_env_str(p));
        // 本机密钥也支持 ${ENV} 插值:CI 场景(GitHub Actions 里跑 serve)把
        // 网关鉴权密钥放 repo Secrets,配置文件里写 ${LINX_GATEWAY_KEY},
        // 密钥明文只存在于环境变量,不落配置文件。
        for lk in &mut self.server.local_keys {
            lk.key = expand_env_str(&lk.key);
        }
        for k in &mut self.server.api_keys {
            *k = expand_env_str(k);
        }
        for u in &mut self.upstreams {
            u.api_key = expand_env_str(&u.api_key);
            u.proxy = u.proxy.as_ref().map(|p| expand_env_str(p));
            for v in u.headers.values_mut() {
                *v = expand_env_str(v);
            }
        }
        for p in &mut self.plugins {
            for v in p.env.values_mut() {
                *v = expand_env_str(v);
            }
        }
    }

    /// 解析某个上游应使用的代理 URL:上游自带 > 全局默认 > 直连。
    pub fn proxy_for(&self, upstream: &Upstream) -> Option<String> {
        upstream
            .proxy
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.server.proxy.clone().filter(|s| !s.trim().is_empty()))
    }

    /// 按名字找上游。
    pub fn upstream(&self, name: &str) -> Option<&Upstream> {
        self.upstreams.iter().find(|u| u.name == name)
    }

    /// 提交上来的密钥是 GUI 脱敏值(`abcd****wxyz`)时,还原成配置里的真实密钥。
    ///
    /// GUI `get_status` 返回的密钥都是脱敏值,编辑弹窗原样提交回来——直接拿去
    /// 请求上游必然 401,写进配置更是把掩码永久化(之后每次"还原"还原出的还是
    /// 掩码,密钥等于丢了)。还原规则:
    /// 1. 同名条目的**非掩码**密钥优先(供应商未改名的常规场景;同名条目自己
    ///    存的就是掩码 = 配置已被污染,跳过它落回头尾匹配);
    /// 2. 按掩码头尾匹配(`nvap****gTS_` 唯一命中 `nvapi-…gTS_`)——同名找不到
    ///    (供应商改过名)或同名被污染时也能还原;
    /// 3. 提交的不是掩码(新供应商/用户重新输入)原样返回;找不到原值时
    ///    也原样返回(空串或掩码本身,由调用方决定报错或保留)。
    pub fn resolve_masked_key(&self, name: &str, api_key: &str) -> String {
        if !api_key.contains("****") {
            return api_key.to_string();
        }
        // 同名条目的**非掩码**密钥优先(供应商未改名的常规场景)。
        // 配置本身被污染过(同名条目存的就是掩码)时不能拿它当真实值——
        // 那正是"批量测试永远 401"的死循环来源,落回头尾匹配再试一次。
        if let Some(real) = self
            .upstreams
            .iter()
            .find(|u| u.name == name)
            .map(|u| u.api_key.as_str())
            .filter(|k| !k.is_empty() && !k.contains("****"))
        {
            return real.to_string();
        }
        // 掩码格式 `head****tail`:头尾都与真实密钥吻合且唯一命中才还原。
        let (head, tail) = match api_key.split_once("****") {
            Some((h, t)) => (h, t),
            None => return api_key.to_string(),
        };
        if head.is_empty() || tail.is_empty() {
            return api_key.to_string();
        }
        let matches: Vec<&str> = self
            .upstreams
            .iter()
            .map(|u| u.api_key.as_str())
            .filter(|k| {
                !k.is_empty()
                    && !k.contains("****")
                    && k.starts_with(head)
                    && k.ends_with(tail)
            })
            .collect();
        if matches.len() == 1 {
            return matches[0].to_string();
        }
        api_key.to_string()
    }

    /// 新增或按名字更新单个上游(`upsert`)。
    ///
    /// 用于 GUI 的单提供商保存:只替换这一个提供商,其余配置原样保留。
    /// 提交的密钥含 `****`(脱敏值)时保留原密钥——同名找旧条目(旧条目自己
    /// 也是掩码 = 配置被污染,落回头尾匹配);改名场景(旧条目已被改名,提交的
    /// 新名查不到)同样按掩码头尾匹配兜底;都找不到时保留掩码原样
    /// (新供应商场景,用户会自己填真实密钥)。
    pub fn upsert_upstream(&mut self, mut u: Upstream) {
        if u.api_key.contains("****") {
            // 还原顺序:同名槽位的真实密钥优先(槽位本身也是掩码 = 配置被污染,
            // 跳过),否则按掩码头尾匹配全表唯一真实密钥;都找不到保留掩码原样
            // (新供应商场景,用户会自己填真实密钥)。
            let same_slot_real = self
                .upstreams
                .iter()
                .find(|x| x.name == u.name)
                .map(|x| x.api_key.clone())
                .filter(|k| !k.is_empty() && !k.contains("****"));
            if let Some(real) = same_slot_real.or_else(|| self.find_key_by_mask(&u.api_key)) {
                u.api_key = real;
            }
        }
        if let Some(slot) = self.upstreams.iter_mut().find(|x| x.name == u.name) {
            *slot = u;
        } else {
            self.upstreams.push(u);
        }
    }

    /// 按掩码 `head****tail` 在当前上游列表里找唯一头尾吻合的**真实密钥**。
    /// 零条或多条命中都返回 None(不猜);掩码头或尾为空也返回 None
    /// (`****`/`abc****` 太宽,匹配没有意义)。
    fn find_key_by_mask(&self, masked: &str) -> Option<String> {
        let (head, tail) = masked.split_once("****")?;
        if head.is_empty() || tail.is_empty() {
            return None;
        }
        let matches: Vec<&str> = self
            .upstreams
            .iter()
            .map(|u| u.api_key.as_str())
            .filter(|k| {
                !k.is_empty()
                    && !k.contains("****")
                    && k.starts_with(head)
                    && k.ends_with(tail)
            })
            .collect();
        if matches.len() == 1 {
            Some(matches[0].to_string())
        } else {
            None
        }
    }

    /// 按名字找插件。
    pub fn plugin(&self, name: &str) -> Option<&Plugin> {
        self.plugins.iter().find(|p| p.name == name)
    }

    /// 选出要使用的上游与最终模型名(只取第一个可用目标)。
    ///
    /// 转发路径用的是 [`Config::resolve_all`],这里供只需要单目标的调用方/测试使用。
    #[allow(dead_code)]
    pub fn resolve(&self, model: &str, ctx: &RequestContext) -> Option<(Upstream, String)> {
        self.resolve_all(model, ctx).into_iter().next()
    }

    /// 解析路由的所有可用目标(按优先级与目标顺序)。
    ///
    /// 返回的每一项是 `(上游, 上游模型名)`。转发方按顺序尝试:当前目标请求失败
    /// (5xx/429)或提供商失效时切到下一项,实现多供应商容灾。
    ///
    /// 安全分类器路由(`kind = classifier`)不参与这里的解析:它在请求进入时
    /// 单独判定(见 [`Config::classifier_routes`]),但它的目标可在那里解析出来。
    ///
    /// 目标的模型集合语义:
    /// - 空 = 该目标接管这个路由的所有请求,模型名按请求原样(或别名映射)转发;
    /// - 恰好 1 个 = 改写模型:无论客户端请求什么模型,都发这一个;
    /// - 多个 = 该提供商下的候选模型:客户端请求的模型(或其别名映射)在集合里
    ///   就用请求的模型名,不在集合里则用集合第一个模型。
    ///
    /// 命中规则但目标全不可用时,若该规则设了 `master`(主路由),回退到主路由的目标。
    pub fn resolve_all(&self, model: &str, ctx: &RequestContext) -> Vec<(Upstream, String)> {
        self.resolve_all_with_route(model, ctx)
            .into_iter()
            .map(|(u, m, _)| (u, m))
            .collect()
    }

    /// 同 [`Config::resolve_all`],但每项多带命中的路由名(数据流转图/日志用)。
    pub fn resolve_all_with_route(
        &self,
        model: &str,
        ctx: &RequestContext,
    ) -> Vec<(Upstream, String, Option<String>)> {
        let mut candidates: Vec<&Route> = self.routes.iter().collect();
        candidates.sort_by(|a, b| b.priority.cmp(&a.priority));
        // 请求带「<route_prefix>/<路由名>」前缀 = 用户在客户端 /model 里明确选中了
        // 某条发布路由:直接命中同名路由展开目标,不再被优先级更高的其它路由
        // (如按协议匹配的宽规则)截走。
        let prefix = self.server.route_public_prefix();
        let stripped = strip_route_public_prefix(model, prefix);
        if let Some(rn) = stripped {
            if let Some(r) = candidates.iter().find(|r| {
                !r.is_classifier() && r.enabled && r.name.as_deref() == Some(rn)
            }) {
                let route_name = r.name.clone();
                let mut out = Vec::new();
                self.expand_route_targets(r, rn, ctx, &mut out, &mut Vec::new(), 0);
                if !out.is_empty() {
                    return out
                        .into_iter()
                        .map(|(u, m)| (u, m, route_name.clone()))
                        .collect();
                }
                // 同名路由的目标全不可用:走主路由回退(失效的主路由跳过),再不行才落回普通匹配。
                if let Some(master) = r.master.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    if let Some(m) = self
                        .routes
                        .iter()
                        .find(|x| x.enabled && x.name.as_deref() == Some(master))
                    {
                        let mut mout = Vec::new();
                        self.expand_route_targets(m, rn, ctx, &mut mout, &mut Vec::new(), 0);
                        if !mout.is_empty() {
                            return mout
                                .into_iter()
                                .map(|(u, m2)| (u, m2, route_name.clone()))
                                .collect();
                        }
                    }
                }
            }
        }
        for r in candidates {
            // 安全分类器路由不参与普通转发(它在请求进入时单独判定)。
            if r.is_classifier() {
                continue;
            }
            // 失效的路由整体跳过(配置保留、不参与匹配,与失效提供商/目标同语义)。
            if !r.enabled {
                continue;
            }
            // 客户端请求的可能是别名(公开名):路由匹配时用别名对应的真实模型名再试一次。
            // (带路由前缀的请求在上面已直接命中同名路由,这里处理普通模型名。)
            let matched = r.r#match.matches(model, ctx)
                || self.upstreams.iter().any(|u| {
                    u.enabled
                        && u.upstream_model_for(model)
                            .map(|real| real != model && r.r#match.matches(&real, ctx))
                            .unwrap_or(false)
                });
            if !matched {
                continue;
            }
            // 命中第一条规则:把它的所有目标(可用提供商/引用的路由)按顺序展开。
            // 带路由前缀的请求(前缀名没命中同名路由,落回普通匹配)用剥离后的
            // 名字展开目标,免得把前缀名发给上游。
            let expand_model = stripped.unwrap_or(model);
            let route_name = r.name.clone();
            let mut out = Vec::new();
            self.expand_route_targets(r, expand_model, ctx, &mut out, &mut Vec::new(), 0);
            if !out.is_empty() {
                return out
                    .into_iter()
                    .map(|(u, m)| (u, m, route_name.clone()))
                    .collect();
            }
            // 目标全不可用:若设了主路由,回退到主路由的目标(失效的主路由跳过)。
            if let Some(master) = r.master.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(m) = self
                    .routes
                    .iter()
                    .find(|x| x.enabled && x.name.as_deref() == Some(master))
                {
                    let mut mout = Vec::new();
                    self.expand_route_targets(m, expand_model, ctx, &mut mout, &mut Vec::new(), 0);
                    if !mout.is_empty() {
                        return mout
                            .into_iter()
                            .map(|(u, m2)| (u, m2, route_name.clone()))
                            .collect();
                    }
                }
            }
            // 该规则的所有目标都不可用:继续尝试下一条规则。
        }
        Vec::new()
    }

    /// 全部安全分类器路由(特殊路由),按优先级从高到低。
    ///
    /// 每条分类器路由自带关键词/动作/提示词;命中关键词时按动作处理:
    /// `block` = 直接拦截,`model` = 改发给该路由目标里的分类模型判断。
    pub fn classifier_routes(&self) -> Vec<&Route> {
        let mut rs: Vec<&Route> = self.routes.iter().filter(|r| r.is_classifier()).collect();
        rs.sort_by(|a, b| b.priority.cmp(&a.priority));
        rs
    }

    /// 解析某条分类器路由的目标(分类模型所在的提供商 + 模型)。
    pub fn classifier_targets(&self, route: &Route, model: &str, ctx: &RequestContext) -> Vec<(Upstream, String)> {
        let mut out = Vec::new();
        self.expand_route_targets(route, model, ctx, &mut out, &mut Vec::new(), 0);
        out
    }

    /// 展开一条路由的所有目标到 `out`(含路由引用的递归展开)。
    ///
    /// - 目标带 `route` 字段时引用另一个已保存的路由:内联展开被引用路由的目标;
    /// - `visited` 记录展开链上已出现的路由名,防止互相引用死循环;
    /// - `depth` 限制嵌套最多 4 层。
    fn expand_route_targets(
        &self,
        route: &Route,
        model: &str,
        ctx: &RequestContext,
        out: &mut Vec<(Upstream, String)>,
        visited: &mut Vec<String>,
        depth: usize,
    ) {
        for t in &route.targets {
            // 失效的目标直接跳过(容灾到下一个):普通目标与引用路由的目标都支持
            // 「生效/失效」,失效时配置保留但不再参与路由。
            if !t.enabled {
                continue;
            }
            // 目标级条件:设置了条件但请求不满足 → 跳过该目标(容灾到下一个)。
            if !t.available_for(model, ctx) {
                continue;
            }
            // 路由引用:优先于 upstream 字段。失效的被引用路由跳过(容灾到下一目标)。
            if let Some(rn) = t.route.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if depth >= 4 || visited.iter().any(|v| v == rn) {
                    continue; // 嵌套过深或互相引用:跳过这个目标。
                }
                if let Some(inner) = self
                    .routes
                    .iter()
                    .find(|x| x.enabled && x.name.as_deref() == Some(rn))
                {
                    visited.push(rn.to_string());
                    self.expand_route_targets(inner, model, ctx, out, visited, depth + 1);
                    visited.pop();
                }
                continue;
            }
            let Some(u) = self.upstream(&t.upstream) else { continue };
            if !u.enabled {
                continue; // 失效的提供商跳过,尝试下一目标。
            }
            let mut u = u.clone();
            if let Some(p) = route.protocol {
                u.protocol = p;
            }
            let raw_models = t.effective_models();
            // 标记无效(valid=false)或已从提供商删除的模型不参与路由选型:
            // 从候选集合里剔除。「目标配了模型但全被剔除」= 该目标不可用,
            // 直接跳过(容灾到下一个目标/下一条路由),而不是把请求发给已判死的模型。
            let models: Vec<String> = raw_models
                .iter()
                .filter(|m| u.model_valid(m))
                .cloned()
                .collect();
            if !raw_models.is_empty() && models.is_empty() {
                continue;
            }
            let target_model = match models.len() {
                0 => {
                    // 目标没配模型:按请求原样(或别名映射)转发;请求的模型
                    // 在该提供商里被标记无效时同样跳过该目标。
                    match u.upstream_model_for(model).filter(|s| !s.is_empty()) {
                        Some(real) if !u.model_valid(&real) => continue,
                        Some(real) => real,
                        None if model.trim().is_empty() => u
                            .default_model
                            .clone()
                            .unwrap_or_else(|| model.to_string()),
                        None => model.to_string(),
                    }
                }
                1 => models.into_iter().next().unwrap(), // 单模型 = 改写。
                _ => {
                    // 多模型:请求的模型在集合里(含别名)用请求名,否则用第一个。
                    let alias_real = u.upstream_model_for(model);
                    if models.iter().any(|mm| mm == model) || alias_real.as_deref() == Some(model)
                    {
                        model.to_string()
                    } else if alias_real
                        .as_ref()
                        .map(|real| models.iter().any(|mm| mm == real))
                        .unwrap_or(false)
                    {
                        alias_real.unwrap()
                    } else {
                        models[0].clone()
                    }
                }
            };
            out.push((u, target_model));
        }
    }
}

/// 展开 `${VAR}`。
pub fn expand_env_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '$' && i + 1 < bytes.len() && bytes[i + 1] == '{' {
            if let Some(end) = bytes[i + 2..].iter().position(|c| *c == '}') {
                let name: String = bytes[i + 2..i + 2 + end].iter().collect();
                let val = std::env::var(&name).unwrap_or_default();
                out.push_str(&val);
                i = i + 2 + end + 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// 默认配置文件路径:`%USERPROFILE%\.linx-agent\config.json`(Windows)或 `~/.linx-agent/config.json`。
pub fn default_config_path() -> PathBuf {
    if let Some(p) = env_var(CONFIG_ENV).filter(|p| !p.trim().is_empty()) {
        return PathBuf::from(p);
    }
    data_home_dir().join("config.json")
}

/// 生成一份带示例上游的初始配置。
pub fn sample_config() -> Config {
    let mut c = Config::default();
    c.upstreams.push(Upstream {
        name: "anthropic".into(),
        protocol: Protocol::Anthropic,
        base_url: "https://api.anthropic.com".into(),
        api_key: "${ANTHROPIC_API_KEY}".into(),
        models: vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into()],
        context_windows: BTreeMap::from([
            ("claude-opus-5-5".to_string(), 200_000u64),
            ("claude-sonnet-5-5".to_string(), 200_000u64),
        ]),
        default_model: Some("claude-opus-5-5".into()),
        ..Default::default()
    });
    c.upstreams.push(Upstream {
        name: "deepseek".into(),
        protocol: Protocol::Openai,
        base_url: "https://api.deepseek.com".into(),
        api_key: "${DEEPSEEK_API_KEY}".into(),
        models: vec!["deepseek-chat".into(), "deepseek-reasoner".into()],
        default_model: Some("deepseek-chat".into()),
        ..Default::default()
    });
    c.upstreams.push(Upstream {
        name: "google".into(),
        protocol: Protocol::Gemini,
        base_url: "https://generativelanguage.googleapis.com".into(),
        api_key: "${GEMINI_API_KEY}".into(),
        models: vec!["gemini-2.5-pro".into()],
        default_model: Some("gemini-2.5-pro".into()),
        ..Default::default()
    });
    c.routes.push(Route {
        name: Some("Claude 系走 Anthropic".into()),
        r#match: MatchRule {
            model_prefix: vec!["claude-".into()],
            ..Default::default()
        },
        targets: vec![RouteTarget::new("anthropic", None)],
        ..Default::default()
    });
    c.routes.push(Route {
        name: Some("Gemini 系走 Google".into()),
        r#match: MatchRule {
            model_prefix: vec!["gemini-".into()],
            ..Default::default()
        },
        targets: vec![RouteTarget::new("google", None)],
        ..Default::default()
    });
    c.routes.push(Route {
        name: Some("DeepSeek 系走 DeepSeek".into()),
        r#match: MatchRule {
            model_prefix: vec!["deepseek-".into()],
            ..Default::default()
        },
        targets: vec![RouteTarget::new("deepseek", None)],
        ..Default::default()
    });
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个测试用的请求上下文(空请求头、无 IP/网络、不含图片)。
    fn ctx(client: Protocol) -> RequestContext<'static> {
        RequestContext {
            client,
            headers: Box::leak(Box::new(BTreeMap::new())),
            client_ip: None,
            network: None,
            has_image: false,
        }
    }

    /// 构造一个带请求头的测试上下文。
    #[allow(dead_code)]
    fn ctx_with_headers(client: Protocol, headers: BTreeMap<String, String>) -> RequestContext<'static> {
        RequestContext {
            client,
            headers: Box::leak(Box::new(headers)),
            client_ip: None,
            network: None,
            has_image: false,
        }
    }

    #[test]
    fn expands_env() {
        std::env::set_var("AGENT_TEST_KEY", "secret");
        assert_eq!(expand_env_str("Bearer ${AGENT_TEST_KEY}"), "Bearer secret");
        assert_eq!(expand_env_str("no vars"), "no vars");
        assert_eq!(expand_env_str("${AGENT_TEST_MISSING}"), "");
    }

    /// 内置价表:专条目必须压过泛条目(claude-opus-5-5 排在 claude-opus-5 前),
    /// 查不到价返回 None。
    #[test]
    fn builtin_price_specific_before_generic() {
        assert_eq!(builtin_price("claude-opus-5-5"), Some((4.0, 20.0)));
        assert_eq!(builtin_price("claude-opus-5"), Some((5.0, 25.0)));
        assert_eq!(builtin_price("claude-sonnet-5-5"), Some((2.0, 10.0)));
        assert_eq!(builtin_price("claude-haiku-5-5"), Some((0.10, 0.50)));
        assert_eq!(builtin_price("gemini-2.5-flash"), Some((0.30, 2.50)));
        assert_eq!(builtin_price("deepseek-chat"), Some((0.27, 1.10)));
        assert_eq!(builtin_price("unknown-model-xyz"), None);
        // 名字带日期后缀同样命中(网关转发的是上游真实模型名)。
        assert_eq!(
            builtin_price("claude-sonnet-5-5-20261201"),
            Some((2.0, 10.0))
        );
    }

    /// 单价解析:显式配置优先,免费模型记 (0, 0),无配置回退默认价表。
    #[test]
    fn meta_resolve_price_precedence() {
        // 显式价格优先于内置表。
        let m = ModelMeta {
            input_price: Some(9.9),
            ..Default::default()
        };
        assert_eq!(m.resolve_price("claude-opus-5-5"), Some((9.9, 0.0)));
        // 免费模型:显式价格与内置表都不看。
        let free = ModelMeta {
            free: true,
            input_price: Some(1.0),
            output_price: Some(2.0),
            ..Default::default()
        };
        assert_eq!(free.resolve_price("whatever"), Some((0.0, 0.0)));
        // 未配置任何价格:回退内置表。
        let bare = ModelMeta::default();
        assert_eq!(bare.resolve_price("gpt-4o"), Some((2.5, 10.0)));
        // 内置表也查不到:None(记账时按未计价统计)。
        assert_eq!(bare.resolve_price("csii_network"), None);
    }

    /// server.local_keys / api_keys 里的 ${ENV} 加载时展开(CI 把网关鉴权密钥
    /// 放环境变量,配置文件只写占位符,明文不落盘)。
    #[test]
    fn expands_local_keys_env() {
        std::env::set_var("AGENT_TEST_GATEWAY_KEY", "gw-secret-123");
        let raw = r#"{
            "server": {
                "local_keys": [{"name": "ci", "key": "${AGENT_TEST_GATEWAY_KEY}", "enabled": true}],
                "api_keys": ["${AGENT_TEST_GATEWAY_KEY}"]
            }
        }"#;
        let cfg: Config = serde_json::from_str(raw).expect("应能解析");
        let mut cfg = cfg;
        cfg.expand_env();
        assert_eq!(cfg.server.local_keys[0].key, "gw-secret-123");
        assert_eq!(cfg.server.api_keys[0], "gw-secret-123");
        let keys = cfg.server.effective_api_keys();
        assert!(keys.contains(&"gw-secret-123".to_string()));
    }

    /// 默认启动方式是「仅托盘」(不弹窗口)。
    #[test]
    fn gui_defaults_to_tray_only() {
        assert!(Config::default().gui.start_minimized);
        assert!(sample_config().gui.start_minimized);
    }

    /// 旧配置文件里没有 gui 段时,解析后用默认值(仅托盘)而不是报错。
    #[test]
    fn gui_section_missing_falls_back_to_default() {
        let raw = r#"{"server":{"host":"127.0.0.1","port":8787}}"#;
        let cfg: Config = serde_json::from_str(raw).expect("旧配置应能解析");
        assert!(cfg.gui.start_minimized);
    }

    /// gui.start_minimized 能正常读写并往返 JSON。
    #[test]
    fn gui_start_minimized_roundtrips() {
        let mut cfg = Config::default();
        cfg.gui.start_minimized = false;
        let text = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&text).unwrap();
        assert!(!back.gui.start_minimized);
    }

    /// 发布模型开关:默认只发布路由;两项全关按「只发布路由」兜底(至少一项)。
    #[test]
    fn publish_models_defaults_and_floor() {
        // 默认:只路由。
        let cfg = Config::default();
        assert_eq!(cfg.server.publish_models.effective(), (false, true));
        // 两项全开。
        let mut cfg2 = Config::default();
        cfg2.server.publish_models.providers = true;
        assert_eq!(cfg2.server.publish_models.effective(), (true, true));
        // 只提供商。
        let mut cfg3 = Config::default();
        cfg3.server.publish_models.routes = false;
        cfg3.server.publish_models.providers = true;
        assert_eq!(cfg3.server.publish_models.effective(), (true, false));
        // 全关(手改配置文件)→ 兜底成只路由,/v1/models 不会变成空。
        let cfg4 = Config::default();
        let mut pm = cfg4.server.publish_models.clone();
        pm.providers = false;
        pm.routes = false;
        assert_eq!(pm.effective(), (false, true));
        // 旧配置文件没有 publish_models 段 → 解析成默认(只路由)。
        let raw = r#"{"server":{"host":"127.0.0.1","port":8787}}"#;
        let cfg5: Config = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg5.server.publish_models.effective(), (false, true));
    }

    /// 路由公开前缀:留空/缺省回退 Linx,可自定义。
    #[test]
    fn route_prefix_default_and_custom() {        let cfg = Config::default();
        assert_eq!(cfg.server.route_public_prefix(), "Linx");
        let mut cfg2 = Config::default();
        cfg2.server.route_prefix = Some("MyProxy".into());
        assert_eq!(cfg2.server.route_public_prefix(), "MyProxy");
        // 前缀剥离:自定义前缀与默认前缀都要能剥,不带前缀返回 None。
        assert_eq!(strip_route_public_prefix("MyProxy/路由A", "MyProxy"), Some("路由A"));
        assert_eq!(
            strip_route_public_prefix("Linx/r1", ""),
            Some("r1")
        );
        assert_eq!(strip_route_public_prefix("plain-model", "MyProxy"), None);
        assert_eq!(strip_route_public_prefix("MyProxy/", "MyProxy"), None);
    }

    /// 带「<前缀>/<路由名>」的请求直接命中同名路由,并把剥离后的名字用于目标展开
    /// (不指定模型的目标按路由名转发,而不是把前缀名发给上游)。
    #[test]
    fn prefixed_route_name_hits_named_route() {
        let mut cfg = Config::default();
        cfg.upstreams.push(Upstream {
            name: "u1".into(),
            protocol: Protocol::Openai,
            base_url: "https://x/v1".into(),
            models: vec!["m-a".into()],
            ..Default::default()
        });
        cfg.routes.push(Route {
            name: Some("r1".into()),
            // 该路由自身没有模型匹配条件(例如按协议/兜底命中的路由)。
            targets: vec![RouteTarget::new("u1", None)],
            ..Default::default()
        });
        let c = ctx(Protocol::Openai);
        // 前缀名命中 r1,且目标展开用剥离后的「r1」……不,r1 不是模型——
        // 目标不指定模型时按请求名转发,这里验证剥离后不会带上前缀。
        let out = cfg.resolve_all("Linx/r1", &c);
        assert_eq!(out.len(), 1, "前缀路由名应命中同名路由: {out:?}");
        assert_eq!(out[0].1, "r1");
        // 自定义前缀同样生效。
        cfg.server.route_prefix = Some("MyProxy".into());
        let out = cfg.resolve_all("MyProxy/r1", &c);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, "r1");
        // 普通模型名不走路由名匹配:裸路由名按普通模型处理,该路由无其它
        // 匹配条件,但 MatchRule 全空 = 兜底规则,会命中并把请求名原样转发——
        // 这里只断言转发名不带前缀(前缀剥离是本特性的核心)。
        let out = cfg.resolve_all("r1", &c);
        assert_eq!(out.len(), 1, "兜底路由应命中: {out:?}");
        assert_eq!(out[0].1, "r1");
        // 带未注册路由名的前缀请求不命中任何东西时,兜底也不该把前缀名发给上游。
        let out = cfg.resolve_all("MyProxy/no-such-route", &c);
        assert_eq!(out[0].1, "no-such-route", "剥离前缀后再转发: {out:?}");
    }

    /// 路由级「生效/失效」:失效的路由——
    /// 1) 前缀直击不命中(剥前缀后落回普通匹配/其它路由);
    /// 2) 普通匹配整体跳过(兜底路由失效时请求落到下一条);
    /// 3) 被其它路由引用时跳过该目标(容灾到下一个目标)。
    #[test]
    fn disabled_route_skipped_everywhere() {
        let mut cfg = Config::default();
        cfg.upstreams.push(Upstream {
            name: "u1".into(),
            protocol: Protocol::Openai,
            base_url: "https://x/v1".into(),
            models: vec!["m-a".into()],
            ..Default::default()
        });
        cfg.routes.push(Route {
            name: Some("r1".into()),
            targets: vec![RouteTarget::new("u1", None)],
            ..Default::default()
        });
        cfg.routes.push(Route {
            name: Some("r2".into()),
            targets: vec![RouteTarget::new("u1", Some("m-a".into()))],
            priority: -1,
            ..Default::default()
        });
        let c = ctx(Protocol::Openai);
        // 基线:两条路由都生效时前缀直击 r1。
        let out = cfg.resolve_all("Linx/r1", &c);
        assert_eq!(out.len(), 1, "r1 生效时应命中: {out:?}");
        // 失效 r1:前缀直击不再命中,展开不了目标 → 落回普通匹配(兜底 r2 命中)。
        cfg.routes[0].enabled = false;
        let out = cfg.resolve_all("Linx/r1", &c);
        assert!(!out.is_empty(), "失效路由的前缀名应落回普通匹配,不能无路由可用");
        // 普通匹配也跳过失效的 r1(它是更高优先级的兜底,失效后 r2 接管)。
        let out = cfg.resolve_all("m-a", &c);
        assert_eq!(out.len(), 1, "失效的兜底路由应被跳过,由下一条接管: {out:?}");
        assert_eq!(out[0].1, "m-a", "应命中 r2 的改写模型,而不是失效 r1 的目标");
        // 被引用:把 r2 的目标改成引用 r1(失效)——该目标跳过,r2 不可用。
        cfg.routes[1].targets = vec![RouteTarget {
            route: Some("r1".into()),
            ..RouteTarget::new("u1", None)
        }];
        assert!(cfg.resolve_all("m-a", &c).is_empty(), "引用失效路由的目标应跳过");
    }

    #[test]
    fn upsert_keeps_real_key_when_masked_submitted() {
        let mut cfg = Config::default();
        cfg.upsert_upstream(Upstream {
            name: "a".into(),
            enabled: true,
            protocol: Protocol::Openai,
            base_url: "https://x/v1".into(),
            api_key: "real-key-1234".into(),
            headers: Default::default(),
            query: Default::default(),
            models: vec![],
            model_meta: Default::default(),
            default_model: None,
            timeout_secs: 0,
            plugin: None,
            proxy: None,
            extra_body: Default::default(),
            context_windows: Default::default(),
            error_type: None,
        });
        // GUI 未改动密钥时提交的是脱敏值,应保留原密钥而不是写回掩码。
        cfg.upsert_upstream(Upstream {
            name: "a".into(),
            api_key: "real****1234".into(),
            ..cfg.upstreams[0].clone()
        });
        assert_eq!(cfg.upstreams[0].api_key, "real-key-1234");
        // 新上游即使带掩码也原样保存(没有原值可保留)。
        cfg.upsert_upstream(Upstream {
            name: "b".into(),
            api_key: "****".into(),
            ..cfg.upstreams[0].clone()
        });
        let b = cfg.upstream("b").unwrap();
        assert_eq!(b.api_key, "****");
    }

    #[test]
    fn resolve_masked_key_recovers_by_head_tail() {
        let mut cfg = Config::default();
        cfg.upsert_upstream(Upstream {
            name: "nvidia".into(),
            api_key: "nvapi-HelloWorld".into(),
            ..Upstream::default()
        });
        // 同名直接还原。
        assert_eq!(cfg.resolve_masked_key("nvidia", "nvap****orld"), "nvapi-HelloWorld");
        // 改名后同名找不到:头尾吻合也能还原(掩码 abcd****wxyz 来自真实密钥)。
        cfg.upstreams[0].name = "NVIDIA NIM".into();
        assert_eq!(cfg.resolve_masked_key("nvidia", "nvap****orld"), "nvapi-HelloWorld");
        // 头尾不吻合:原样返回(不猜)。
        assert_eq!(cfg.resolve_masked_key("nvidia", "xxxx****yyyy"), "xxxx****yyyy");
        // 非掩码:原样返回。
        assert_eq!(cfg.resolve_masked_key("nvidia", "brand-new-key"), "brand-new-key");
        // 同名条目密钥为空:原样返回掩码(调用方决定怎么处理),不返回空串。
        cfg.upsert_upstream(Upstream {
            name: "empty".into(),
            api_key: String::new(),
            ..Upstream::default()
        });
        assert_eq!(cfg.resolve_masked_key("empty", "abcd****wxyz"), "abcd****wxyz");
        // 回归(事故 2026-12-14):同名条目自己存的就是掩码(配置被污染)时,
        // 不能拿掩码当"真实值"返回——那正是"批量测试永远 401"的死循环;
        // 应跳过掩码、落回头尾匹配还原。
        cfg.upsert_upstream(Upstream {
            name: "dirty".into(),
            api_key: "nvap****gTS_".into(),
            ..Upstream::default()
        });
        // 污染库里另有一条头尾吻合的真实密钥(比如从备份恢复过一次)。
        cfg.upsert_upstream(Upstream {
            name: "dirty-bak".into(),
            api_key: "nvapi-RealKeygTS_".into(),
            ..Upstream::default()
        });
        assert_eq!(cfg.resolve_masked_key("dirty", "nvap****gTS_"), "nvapi-RealKeygTS_");
        // 头尾吻合但命中多条(二义):不猜,原样返回。
        cfg.upsert_upstream(Upstream {
            name: "dup1".into(),
            api_key: "same-head-unique-tail".into(),
            ..Upstream::default()
        });
        cfg.upsert_upstream(Upstream {
            name: "dup2".into(),
            api_key: "same-head-unique-tail".into(),
            ..Upstream::default()
        });
        assert_eq!(
            cfg.resolve_masked_key("ghost", "same****tail"),
            "same****tail"
        );
    }

    #[test]
    fn upsert_renames_upstream_keeps_real_key_via_head_tail() {
        // 回归:供应商改名后提交(密钥仍是脱敏回显),掩码不能落盘。
        let mut cfg = Config::default();
        cfg.upsert_upstream(Upstream {
            name: "nvidia".into(),
            api_key: "nvapi-RealKeyTail".into(),
            ..Upstream::default()
        });
        // 模拟 GUI 改名:旧条目换成新名(真实密钥保留),然后提交新名 + 掩码。
        cfg.upstreams[0].name = "NVIDIA".into();
        cfg.upsert_upstream(Upstream {
            name: "NVIDIA".into(),
            api_key: "nvap****Tail".into(),
            ..cfg.upstreams[0].clone()
        });
        // 同名命中,掩码换回真实密钥。
        assert_eq!(cfg.upstream("NVIDIA").unwrap().api_key, "nvapi-RealKeyTail");
    }

    #[test]
    fn upsert_dirty_slot_falls_back_to_head_tail() {
        // 回归(事故 2026-12-14):配置里同名槽位存的就是掩码(曾被污染),
        // 再次提交掩码时不能"保留"掩码——落回头尾匹配找真实密钥。
        let mut cfg = Config::default();
        cfg.upsert_upstream(Upstream {
            name: "nvidia".into(),
            api_key: "nvap****gTS_".into(), // 已被污染的槽位
            ..Upstream::default()
        });
        cfg.upsert_upstream(Upstream {
            name: "nvidia-bak".into(),
            api_key: "nvapi-RealKeygTS_".into(), // 头尾吻合的真实密钥
            ..Upstream::default()
        });
        cfg.upsert_upstream(Upstream {
            name: "nvidia".into(),
            api_key: "nvap****gTS_".into(), // GUI 原样回传的掩码
            ..cfg.upstream("nvidia").unwrap().clone()
        });
        assert_eq!(cfg.upstream("nvidia").unwrap().api_key, "nvapi-RealKeygTS_");
    }

    #[test]
    fn find_key_by_mask_rejects_empty_ambiguous() {
        let mut cfg = Config::default();
        cfg.upsert_upstream(Upstream {
            name: "a".into(),
            api_key: "head-unique-tail".into(),
            ..Upstream::default()
        });
        // 头/尾为空的掩码太宽,不匹配。
        assert_eq!(cfg.find_key_by_mask("****"), None);
        assert_eq!(cfg.find_key_by_mask("head****"), None);
        assert_eq!(cfg.find_key_by_mask("****tail"), None);
        // 唯一命中。
        assert_eq!(
            cfg.find_key_by_mask("head****tail"),
            Some("head-unique-tail".into())
        );
        // 二义(两条同密钥):不猜。
        cfg.upsert_upstream(Upstream {
            name: "b".into(),
            api_key: "head-unique-tail".into(),
            ..Upstream::default()
        });
        assert_eq!(cfg.find_key_by_mask("head****tail"), None);
    }

    #[test]
    fn restore_masked_keys_from_restores_all_key_kinds() {
        let mut old = Config::default();
        old.upsert_upstream(Upstream {
            name: "a".into(),
            api_key: "real-a".into(),
            ..Upstream::default()
        });
        old.server.local_keys.push(crate::config::LocalKey {
            name: "k1".into(),
            key: "real-local".into(),
            enabled: true,
        });
        old.server.api_keys.push("real-legacy".into());

        let mut new = Config::default();
        new.upsert_upstream(Upstream {
            name: "a".into(),
            api_key: "real****al-a".into(),
            ..Upstream::default()
        });
        new.server.local_keys.push(crate::config::LocalKey {
            name: "k1".into(),
            key: "real****ocal".into(),
            enabled: true,
        });
        new.server.api_keys.push("real****acy".into());
        new.restore_masked_keys_from(&old);
        assert_eq!(new.upstreams[0].api_key, "real-a");
        assert_eq!(new.server.local_keys[0].key, "real-local");
        assert_eq!(new.server.api_keys[0], "real-legacy");
    }

    #[test]
    fn resolves_by_prefix() {
        let cfg = sample_config();
        let (u, m) = cfg.resolve("claude-opus-5-5", &ctx(Protocol::Anthropic)).unwrap();
        assert_eq!(u.name, "anthropic");
        assert_eq!(m, "claude-opus-5-5");
        let (u, _) = cfg.resolve("gemini-2.5-pro", &ctx(Protocol::Anthropic)).unwrap();
        assert_eq!(u.name, "google");
    }

    #[test]
    fn rule_without_conditions_matches_all() {
        let r = MatchRule::default();
        assert!(r.matches("whatever", &ctx(Protocol::Openai)));
    }

    #[test]
    fn route_prefix_model_hits_named_route_despite_higher_priority_rule() {
        let mut cfg = sample_config();
        // 高优先级的宽规则:按协议匹配一切(用户遇到的场景——codex 路由按
        // client_protocol=responses 抢走 Linx/<其它路由> 的请求)。
        cfg.routes.insert(
            0,
            Route {
                name: Some("宽协议规则".into()),
                priority: 100,
                r#match: MatchRule {
                    client_protocol: Some(Protocol::Openai),
                    ..Default::default()
                },
                targets: vec![RouteTarget::new("anthropic", Some("claude-opus-5-5".into()))],
                ..Default::default()
            },
        );
        // 请求带路由前缀指向低优先级路由「Gemini 系走 Google」:
        // 应直接命中同名路由,不被宽协议规则截走。
        let all = cfg.resolve_all_with_route("Linx/Gemini 系走 Google", &ctx(Protocol::Openai));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "google");
        assert_eq!(all[0].2.as_deref(), Some("Gemini 系走 Google"));
        // 不带前缀的普通模型仍按优先级走宽规则。
        let all2 = cfg.resolve_all_with_route("whatever-model", &ctx(Protocol::Openai));
        assert_eq!(all2[0].0.name, "anthropic");
    }

    #[test]
    fn migrates_legacy_alias_and_context() {
        let mut u = Upstream {
            models: vec!["my-gpt=deepseek-chat".into(), "plain-model".into()],
            context_windows: BTreeMap::from([("deepseek-chat".to_string(), 128_000u64)]),
            ..Default::default()
        };
        u.migrate_legacy();
        // models 里存上游名,别名进 model_meta。
        assert_eq!(u.models, vec!["deepseek-chat".to_string(), "plain-model".to_string()]);
        assert_eq!(u.public_name("deepseek-chat"), "my-gpt");
        assert_eq!(u.public_name("plain-model"), "plain-model");
        assert_eq!(
            u.model_meta.get("deepseek-chat").unwrap().context_window,
            Some(128_000)
        );
    }

    #[test]
    fn resolves_alias_to_upstream_model() {
        let mut cfg = sample_config();
        cfg.upstreams[0].models = vec!["opus=claude-opus-5-5".into()];
        cfg.upstreams[0].migrate_legacy();
        let (u, m) = cfg.resolve("opus", &ctx(Protocol::Anthropic)).unwrap();
        assert_eq!(u.name, "anthropic");
        assert_eq!(m, "claude-opus-5-5");
    }

    #[test]
    fn disabled_upstream_is_skipped() {
        let mut cfg = sample_config();
        cfg.upstreams[0].enabled = false;
        // anthropic 被禁用,claude- 前缀的规则应跳过它(无其他匹配)。
        assert!(cfg.resolve("claude-opus-5-5", &ctx(Protocol::Anthropic)).is_none());
    }

    #[test]
    fn route_with_multiple_targets_returns_all_in_order() {
        let mut cfg = sample_config();
        // 一个路由指向两个提供商的不同模型。
        cfg.routes[0].targets = vec![
            RouteTarget::new("anthropic", Some("claude-opus-5-5".into())),
            RouteTarget::new("deepseek", Some("deepseek-chat".into())),
        ];
        let all = cfg.resolve_all("claude-opus-5-5", &ctx(Protocol::Anthropic));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0.name, "anthropic");
        assert_eq!(all[0].1, "claude-opus-5-5");
        assert_eq!(all[1].0.name, "deepseek");
        assert_eq!(all[1].1, "deepseek-chat");
    }

    #[test]
    fn target_with_multiple_models_matches_requested_model() {
        let mut cfg = sample_config();
        // 一个目标里勾选了多个模型:请求的模型在集合里 → 用请求的模型名。
        cfg.routes[0].targets = vec![RouteTarget {
            upstream: "anthropic".into(),
            models: vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into()],
            model_order: vec![],
            model: None,
            route: None,
            r#match: None,
            enabled: true,
        }];
        let all = cfg.resolve_all("claude-sonnet-5-5", &ctx(Protocol::Anthropic));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1, "claude-sonnet-5-5");
    }

    #[test]
    fn target_with_multiple_models_falls_back_to_first() {
        let mut cfg = sample_config();
        cfg.routes[0].targets = vec![RouteTarget {
            upstream: "anthropic".into(),
            models: vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into()],
            model_order: vec![],
            model: None,
            route: None,
            r#match: None,
            enabled: true,
        }];
        // 请求的模型不在集合里 → 用集合第一个。
        let all = cfg.resolve_all("claude-haiku-4-5", &ctx(Protocol::Anthropic));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1, "claude-opus-5-5");
    }

    #[test]
    fn disabled_target_is_skipped_in_failover() {
        let mut cfg = sample_config();
        cfg.routes[0].targets = vec![
            RouteTarget::new("anthropic", None),
            RouteTarget::new("deepseek", None),
        ];
        // 第一个目标失效 → 只剩第二个可用。
        cfg.upstreams[0].enabled = false;
        let all = cfg.resolve_all("claude-opus-5-5", &ctx(Protocol::Anthropic));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "deepseek");
    }

    #[test]
    fn target_enabled_false_is_skipped_and_defaults_to_true() {
        let mut cfg = sample_config();
        cfg.routes[0].targets = vec![
            RouteTarget::new("anthropic", Some("claude-opus-5-5".into())),
            RouteTarget::new("deepseek", Some("deepseek-chat".into())),
        ];
        // 第一个目标标记失效 → 跳过它,落到第二个目标(配置仍保留)。
        cfg.routes[0].targets[0].enabled = false;
        let all = cfg.resolve_all("claude-opus-5-5", &ctx(Protocol::Anthropic));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "deepseek");
        // 全部失效 → 无可用目标。
        cfg.routes[0].targets[1].enabled = false;
        assert!(cfg
            .resolve_all("claude-opus-5-5", &ctx(Protocol::Anthropic))
            .is_empty());
        // 旧配置没有 enabled 字段:反序列化默认生效。
        let parsed: RouteTarget = serde_json::from_str(
            r#"{"upstream":"anthropic","models":["claude-opus-5-5"],"model":null,"route":null}"#,
        )
        .unwrap();
        assert!(parsed.enabled);
    }

    #[test]
    fn disabled_route_reference_target_is_skipped() {
        let mut cfg = sample_config();
        // 被引用的路由 "base" 指向 deepseek。
        cfg.routes[0].name = Some("base".into());
        cfg.routes[0].targets = vec![RouteTarget::new("deepseek", Some("deepseek-chat".into()))];
        // 新路由引用 "base",但这个引用目标被标记失效。
        cfg.routes.push(Route {
            name: Some("ref".into()),
            r#match: MatchRule::default(),
            targets: vec![{
                let mut t = RouteTarget::referencing("base");
                t.enabled = false;
                t
            }],
            ..Default::default()
        });
        // 引用目标失效 → 不展开被引用路由,无可用目标。
        let all = cfg.resolve_all("anything", &ctx(Protocol::Anthropic));
        assert!(all.iter().all(|(u, _)| u.name != "deepseek"));
    }

    #[test]
    fn legacy_route_migrates_to_targets() {
        let mut cfg = sample_config();
        // 旧格式:只有 upstream/model 字段。
        cfg.routes[0].targets.clear();
        cfg.routes[0].upstream = "deepseek".into();
        cfg.routes[0].model = Some("deepseek-chat".into());
        cfg.migrate_legacy();
        assert_eq!(cfg.routes[0].targets.len(), 1);
        assert_eq!(cfg.routes[0].targets[0].upstream, "deepseek");
        assert_eq!(cfg.routes[0].targets[0].models, vec!["deepseek-chat".to_string()]);
    }

    #[test]
    fn legacy_target_model_migrates_to_models_list() {
        let mut cfg = sample_config();
        cfg.routes[0].targets = vec![RouteTarget {
            upstream: "anthropic".into(),
            models: vec![],
            model_order: vec![],
            model: Some("claude-opus-5-5".into()),
            route: None,
            r#match: None,
            enabled: true,
        }];
        cfg.migrate_legacy();
        assert_eq!(cfg.routes[0].targets[0].models, vec!["claude-opus-5-5".to_string()]);
    }

    #[test]
    fn route_target_can_reference_saved_route() {
        let mut cfg = sample_config();
        // 被引用的路由:名字为 "base",指向 deepseek。
        cfg.routes[0].name = Some("base".into());
        cfg.routes[0].targets = vec![RouteTarget::new("deepseek", Some("deepseek-chat".into()))];
        // 新路由引用它。
        cfg.routes.push(Route {
            name: Some("derived".into()),
            r#match: MatchRule {
                model_prefix: vec!["gpt-".into()],
                ..Default::default()
            },
            targets: vec![RouteTarget::referencing("base")],
            ..Default::default()
        });
        let all = cfg.resolve_all("gpt-4o", &ctx(Protocol::Openai));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "deepseek");
        assert_eq!(all[0].1, "deepseek-chat");
    }

    #[test]
    fn target_condition_selects_target_by_context() {
        let mut cfg = sample_config();
        // 兜底路由,两个目标各带条件:anthropic 协议走 anthropic,其它走 deepseek。
        cfg.routes[0].r#match = MatchRule::default(); // 兜底
        cfg.routes[0].targets = vec![
            RouteTarget {
                upstream: "anthropic".into(),
                models: vec!["claude-opus-5-5".into()],
                model_order: vec![],
                model: None,
                route: None,
                r#match: Some(MatchRule {
                    client_protocol: Some(Protocol::Anthropic),
                    ..Default::default()
                }),
                enabled: true,
            },
            RouteTarget {
                upstream: "deepseek".into(),
                models: vec!["deepseek-chat".into()],
                model_order: vec![],
                model: None,
                route: None,
                r#match: Some(MatchRule {
                    client_protocol: Some(Protocol::Openai),
                    ..Default::default()
                }),
                enabled: true,
            },
        ];
        // anthropic 协议 → 第一个目标命中(deepseek 目标条件不满足被跳过)。
        let all = cfg.resolve_all("whatever", &ctx(Protocol::Anthropic));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "anthropic");
        // openai 协议 → 第二个目标。
        let all2 = cfg.resolve_all("whatever", &ctx(Protocol::Openai));
        assert_eq!(all2.len(), 1);
        assert_eq!(all2[0].0.name, "deepseek");
        // gemini 协议 → 两个目标条件都不满足 → 无可用目标。
        let all3 = cfg.resolve_all("whatever", &ctx(Protocol::Gemini));
        assert!(all3.is_empty());
    }

    #[test]
    fn target_without_condition_always_available() {
        let mut cfg = sample_config();
        // 无条件目标排在带条件的目标前面:无条件目标总是命中,条件目标永远轮不到。
        cfg.routes[0].r#match = MatchRule::default();
        cfg.routes[0].targets = vec![
            RouteTarget::new("deepseek", Some("deepseek-chat".into())),
            RouteTarget {
                upstream: "anthropic".into(),
                models: vec![],
                model_order: vec![],
                model: None,
                route: None,
                r#match: Some(MatchRule {
                    client_protocol: Some(Protocol::Anthropic),
                    ..Default::default()
                }),
                enabled: true,
            },
        ];
        let all = cfg.resolve_all("whatever", &ctx(Protocol::Gemini));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "deepseek");
    }

    #[test]
    fn route_reference_cycle_does_not_hang() {
        let mut cfg = sample_config();
        cfg.routes[0].name = Some("a".into());
        cfg.routes[0].targets = vec![RouteTarget::referencing("b")];
        cfg.routes.push(Route {
            name: Some("b".into()),
            r#match: MatchRule {
                model_prefix: vec!["gpt-".into()],
                ..Default::default()
            },
            targets: vec![RouteTarget::referencing("a")],
            ..Default::default()
        });
        // 互相引用:应安全终止,无目标可用。
        let all = cfg.resolve_all("gpt-4o", &ctx(Protocol::Openai));
        assert!(all.is_empty());
    }

    #[test]
    fn ip_match_patterns() {
        assert!(ip_match("192.168.1.5", "192.168.1.5"));
        assert!(ip_match("192.168.1.5", "192.168.1.*"));
        assert!(ip_match("192.168.1.5", "192.168.1.0/24"));
        assert!(!ip_match("192.168.2.5", "192.168.1.0/24"));
        assert!(!ip_match("192.168.2.5", "192.168.1.*"));
        assert!(ip_match("2001:db8::1", "2001:db8::/32"));
        assert!(!ip_match("2001:db9::1", "2001:db8::/32"));
    }

    #[test]
    fn route_matches_client_ip() {
        let mut cfg = sample_config();
        cfg.routes[0].r#match.client_ip = vec!["10.0.0.0/8".into()];
        // IP 命中。
        let c = RequestContext {
            client: Protocol::Anthropic,
            headers: Box::leak(Box::new(BTreeMap::new())),
            client_ip: Some("10.1.2.3"),
            network: None,
            has_image: false,
        };
        let all = cfg.resolve_all("claude-opus-5-5", &c);
        assert_eq!(all.len(), 1);
        // IP 不命中。
        let c2 = RequestContext {
            client_ip: Some("192.168.9.9"),
            ..c
        };
        assert!(cfg.resolve_all("claude-opus-5-5", &c2).is_empty());
    }

    #[test]
    fn route_matches_network_ssid() {
        let mut cfg = sample_config();
        cfg.routes[0].r#match.network = vec!["Office-5G".into()];
        let c = RequestContext {
            client: Protocol::Anthropic,
            headers: Box::leak(Box::new(BTreeMap::new())),
            client_ip: None,
            network: Some("office-5g"), // 大小写不敏感。
            has_image: false,
        };
        assert_eq!(cfg.resolve_all("claude-opus-5-5", &c).len(), 1);
        let c2 = RequestContext {
            network: Some("HomeWifi"),
            ..c
        };
        assert!(cfg.resolve_all("claude-opus-5-5", &c2).is_empty());
    }

    #[test]
    fn route_matches_has_image() {
        let mut cfg = sample_config();
        cfg.routes[0].r#match.has_image = Some(true);
        let c = RequestContext {
            client: Protocol::Anthropic,
            headers: Box::leak(Box::new(BTreeMap::new())),
            client_ip: None,
            network: None,
            has_image: true,
        };
        assert_eq!(cfg.resolve_all("claude-opus-5-5", &c).len(), 1);
        let c2 = RequestContext {
            has_image: false,
            ..c
        };
        assert!(cfg.resolve_all("claude-opus-5-5", &c2).is_empty());
    }

    #[test]
    fn master_route_fallback_when_targets_unavailable() {
        let mut cfg = sample_config();
        // 主路由 "main" 指向 deepseek。
        cfg.routes[0].name = Some("main".into());
        cfg.routes[0].targets = vec![RouteTarget::new("deepseek", Some("deepseek-chat".into()))];
        // 子路由引用主路由作为 master,但自己的目标全失效。
        cfg.routes.push(Route {
            name: Some("sub".into()),
            r#match: MatchRule {
                model_prefix: vec!["gpt-".into()],
                ..Default::default()
            },
            targets: vec![RouteTarget::new("anthropic", Some("claude-opus-5-5".into()))],
            master: Some("main".into()),
            ..Default::default()
        });
        cfg.upstreams[0].enabled = false; // anthropic 失效 → 子路由目标全不可用。
        let all = cfg.resolve_all("gpt-4o", &ctx(Protocol::Openai));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0.name, "deepseek");
    }

    #[test]
    fn classifier_active_requires_keywords() {
        let mut r = Route {
            kind: Some(RouteKind::Classifier),
            ..Default::default()
        };
        // 分类器路由没配关键词:不算启用。
        assert!(!r.classifier_active());
        r.keywords = vec!["badword".into()];
        assert!(r.classifier_active());
        assert!(r.classifier_hit("this contains BADWORD inside"));
        assert!(!r.classifier_hit("clean text"));
        // 普通路由即使有关键词也不是分类器。
        let mut normal = r.clone();
        normal.kind = None;
        assert!(!normal.classifier_active());
    }

    #[test]
    fn legacy_classifier_block_migrates_to_route() {
        let json = r#"{
            "upstreams": [],
            "routes": [],
            "classifier": {
                "enabled": true,
                "block_keywords": ["badword"],
                "action": "model",
                "upstream": "guard",
                "model": "llama-guard",
                "prompt": "is it safe?"
            }
        }"#;
        let mut cfg: Config = serde_json::from_str(json).unwrap();
        cfg.migrate_legacy();
        let routes = cfg.classifier_routes();
        assert_eq!(routes.len(), 1);
        let r = routes[0];
        assert_eq!(r.name.as_deref(), Some(crate::config::CLASSIFIER_ROUTE_NAME));
        assert!(r.classifier_active());
        assert!(r.classifier_hit("badword here"));
        assert_eq!(r.action, ClassifierAction::Model);
        assert_eq!(r.prompt.as_deref(), Some("is it safe?"));
        // model 动作的目标写进了路由 targets。
        assert_eq!(r.targets.len(), 1);
        assert_eq!(r.targets[0].upstream, "guard");
        assert_eq!(r.targets[0].models, vec!["llama-guard".to_string()]);
        // 迁移后普通路由解析不受影响(分类器路由不参与转发)。
        assert!(cfg.resolve_all("anything", &ctx(Protocol::Openai)).is_empty());
    }

    #[test]
    fn empty_classifier_block_does_not_create_route() {
        let mut cfg = Config::default();
        cfg.migrate_legacy();
        assert!(cfg.classifier_routes().is_empty());
        // 旧块只有 enabled 时也迁移(有关键词才算启用,但用户配置要保留)。
        cfg.classifier.block_keywords = vec!["k".into()];
        cfg.migrate_legacy();
        assert_eq!(cfg.classifier_routes().len(), 1);
    }

    #[test]
    fn classifier_route_not_overridden_by_legacy_block() {
        let mut cfg = Config::default();
        cfg.classifier.block_keywords = vec!["old".into()];
        // GUI 里已经配了分类器路由。
        cfg.routes.push(Route {
            name: Some("my-classifier".into()),
            kind: Some(RouteKind::Classifier),
            keywords: vec!["mine".into()],
            ..Default::default()
        });
        cfg.migrate_legacy();
        let routes = cfg.classifier_routes();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].name.as_deref(), Some("my-classifier"));
        assert!(routes[0].classifier_hit("mine!"));
        assert!(!routes[0].classifier_hit("old"));
    }

    /// 标记无效(valid=false)的模型不参与路由选型:
    /// - 目标候选里被剔除,轮转到集合里的下一个模型;
    /// - 请求的模型被标记无效 → 该目标跳过(容灾到下一目标/下一路由);
    /// - 全部候选无效 → 整条路由无可用目标。
    #[test]
    fn invalid_models_are_skipped_in_routing() {
        let mut cfg = sample_config();
        // 一条兜底路由:两个目标,各自带多模型候选。
        cfg.routes[0].r#match = MatchRule::default();
        cfg.routes[0].targets = vec![
            RouteTarget {
                upstream: "anthropic".into(),
                models: vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into()],
                model_order: vec![],
                model: None,
                route: None,
                r#match: None,
                enabled: true,
            },
            RouteTarget {
                upstream: "deepseek".into(),
                models: vec!["deepseek-chat".into()],
                model_order: vec![],
                model: None,
                route: None,
                r#match: None,
                enabled: true,
            },
        ];
        // 请求 gpt-4o(不在候选里):默认兜底用第一个模型 opus。
        let all = cfg.resolve_all("gpt-4o", &ctx(Protocol::Openai));
        assert_eq!(all[0].1, "claude-opus-5-5");
        // opus 标记无效 → 候选剔除,兜底改用 sonnet。
        let a = cfg.upstreams.iter_mut().find(|u| u.name == "anthropic").unwrap();
        a.model_meta.entry("claude-opus-5-5".into()).or_default().valid = false;
        let all2 = cfg.resolve_all("gpt-4o", &ctx(Protocol::Openai));
        assert_eq!(all2[0].1, "claude-sonnet-5-5");
        // sonnet 也无效 → 第一个目标整体跳过,轮转到 deepseek。
        let a = cfg.upstreams.iter_mut().find(|u| u.name == "anthropic").unwrap();
        a.model_meta.entry("claude-sonnet-5-5".into()).or_default().valid = false;
        let all3 = cfg.resolve_all("gpt-4o", &ctx(Protocol::Openai));
        assert_eq!(all3[0].0.name, "deepseek");
        // 请求的模型本身被标记无效(别名映射到有效模型除外)→ 不把请求发给死模型。
        let d = cfg.upstreams.iter_mut().find(|u| u.name == "deepseek").unwrap();
        d.model_meta.entry("deepseek-chat".into()).or_default().valid = false;
        let all4 = cfg.resolve_all("deepseek-chat", &ctx(Protocol::Openai));
        // deepseek 目标因请求模型无效被跳过,anthropic 目标候选里没有 deepseek-chat,
        // 但兜底仍会用它的候选模型(opus/sonnet 无效已剔除,只剩…全无效 → 路由空)。
        assert!(all4.is_empty());
    }

    /// 数据目录解析:环境变量优先于指针文件与默认位。
    #[test]
    fn data_dir_env_overrides_all() {
        let dir = std::env::temp_dir().join(format!("agent-data-env-{}", std::process::id()));
        // 借 CONFIG_ENV 已验证过的 env_var 机制:临时设置后清理。
        std::env::set_var(DATA_DIR_ENV, &dir);
        let got = data_home_dir();
        std::env::remove_var(DATA_DIR_ENV);
        assert_eq!(got, dir);
    }

    /// 指针文件:存在且非空时生效;空文件/未写 = 走默认位。
    #[test]
    fn data_dir_pointer_roundtrip() {
        let root = std::env::temp_dir().join(format!("agent-data-ptr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("elsewhere");
        // 写指针(相对路径自动转绝对)。
        let ptr = set_data_dir_pointer(Some(target.to_str().unwrap())).unwrap();
        assert!(ptr.exists(), "指针文件应写在安装目录: {}", ptr.display());
        let text = std::fs::read_to_string(&ptr).unwrap();
        assert_eq!(PathBuf::from(text.trim()), target, "指针内容 = 目标绝对路径");
        // 清指针 = 恢复默认。
        set_data_dir_pointer(None).unwrap();
        assert!(!ptr.exists(), "清空后指针文件应删除");
        let _ = std::fs::remove_dir_all(&root);
    }
}
