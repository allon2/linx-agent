# Linx Agent

大模型代理网关：后端接入多个大模型上游（Anthropic / DeepSeek / Gemini / 任意 OpenAI 兼容端点），前端接入 Codex、Claude Code、DeepSeek harness 等客户端工具。支持命令行运行、插件扩展、按天日志。

[English](README.md) | **简体中文**

## 特性

- **多上游**：同时接入多家大模型，按路由规则（**Wi-Fi SSID / 客户端 IP** / 模型前缀 / 精确名 / 客户端协议 / 图片条件 / 请求头，支持优先级）选路；AI 提供商、路由、路由目标都可单独**生效/失效**，失效的配置保留但不参与路由。
- **位置感知路由（Wi-Fi / IP）**：匹配条件在**每次请求时**实时对照本机当前**Wi-Fi 网络**与**客户端 IP** 重新求值——笔记本从公司 Wi-Fi 拿回家/热点，下一条请求就自动走另一条路由。客户端零改动、无需手工切换。
- **模型元数据**：别名（公开名↔上游名）、上下文长度、有效、免费；`/v1/models` 只暴露生效提供商下的有效模型，路由选型也跳过已判死的模型。
- **四协议互通**：客户端协议与上游协议不同时自动翻译（请求体、响应体、流式 SSE、工具调用）：
  - Anthropic Messages（`/v1/messages`）
  - OpenAI Chat Completions（`/v1/chat/completions`）
  - OpenAI Responses（`/v1/responses`）
  - Gemini generateContent（`/v1beta/models/{model}:{action}`）
  - 客户端协议 == 上游协议时原样透传，不做翻译。
- **出站代理**：每个上游可单独配置代理（`http://`、`https://`、`socks5://`、`socks5h://`），也可配全局默认代理；支持 `${ENV}` 插值。
- **插件**：外部进程 + stdin/stdout JSON Lines 通信，可用任意语言编写；可接管上游转发，也可做请求前置变换。
- **命令行模式**：`linx-agent serve` 无窗口、无 Web 管理页面、最小内存模式，只读配置直接转发；支持**配置热重载**——GUI（或 `POST /v1/gateway/config`）保存后立即生效（Windows 命名事件 + 2 秒 mtime 轮询兜底），`/health` 暴露 `config_mtime`/`last_reload`。
- **路由发布为模型**：每条普通路由在 `/v1/models` 里发布为一条 `<route_prefix>/<路由名>` 模型（默认前缀 `Linx`），客户端 /model 里直接选中「路由」即可让请求走该路由；发布内容（提供商模型 / 路由）可在设置页开关。
- **安全分类器**：一种特殊路由（`kind: "classifier"`），关键词拦截或发给分类模型三态判定（safe/unsafe/uncertain）；**uncertain 时人工确认闭环**——返回【需要人工确认】+风险简述，对话里回复 ok/no 决定放行或拦截，抗重启。
- **系统托盘**：GUI 模式常驻托盘图标；点窗口关闭按钮只是**隐藏到托盘**，网关继续在后台运行；左键托盘图标恢复窗口，右键菜单可「显示窗口」/「检查更新」/「退出」。
- **单实例**：GUI 同一时间只运行一个；重复启动不会开第二个进程，而是把已有实例的窗口唤到前台。启动方式（仅托盘 / 显示窗口）可在「设置」页切换，默认仅托盘。
- **版本与自更新**：版本号 = `0.0.<编译时间>`，每次编译自动变化；左侧「更新」页与托盘菜单可检查更新/一键更新并重启（支持本地目录扫描 + URL 下载，带编译标记校验）。
- **日志**：按天切分文件（`gateway-YYYY-MM-DD.log`，JSON Lines），默认保留 **10 天**，超期自动删除；历史天自动 gzip 压缩（`gateway-*.log.gz`）；CLI 模式同样写日志。
- **跨平台**:Windows / macOS / Linux(Rust + Tauri 2)。
- **多语言 GUI**:中文 / 英文可在顶栏切换(`ui/i18n.js`,可扩展);首次运行默认跟随**操作系统语言**(选择记在 localStorage)。

托盘常驻时的内存占用(任务管理器实测约 40 MB):

![任务管理器中的 linx-agent:内存 39.4 MB](docs/memory-tray.png)

## 快速开始

```bash
# 生成示例配置到 ~/.linx-agent/config.json
linx-agent init

# 编辑配置(填入各上游密钥,或使用 ${ENV_VAR} 插值)
# 然后以命令行模式启动
linx-agent serve

# 或者启动 GUI(配置编辑 + 请求日志,后台同时跑网关)
linx-agent
```

### 命令行参数

```
linx-agent serve            命令行模式运行网关(无窗口、无管理页面)
linx-agent                  启动 GUI
linx-agent init             生成示例配置
linx-agent client list      列出各客户端配置文件状态
linx-agent client apply <客户端> [地址] [密钥]    把网关地址写入客户端配置(自动备份)
linx-agent client restore <客户端>               从最近备份还原
linx-agent --help / --version
  -c, --config <路径>       配置文件路径(默认 ~/.linx-agent/config.json)
      --host <地址>         监听地址(默认 127.0.0.1)
  -p, --port <端口>         监听端口(默认 8787)
```

环境变量:`LINX_AGENT_CONFIG`(配置路径)、`LINX_AGENT_HOST`、`LINX_AGENT_PORT`(旧 `AGENT_GATEWAY_*` 名仍作回退兼容)。

## 客户端接入

除了手工配置环境变量,还可以用 `linx-agent client apply` 或 GUI 的「Agent」页一键写入以下客户端的配置文件(写入前自动备份到 `~/.linx-agent/client-backups/`,`linx-agent client restore` 或 GUI 还原):

| 客户端 | 手工配置 |
|---|---|
| Claude Code | `ANTHROPIC_BASE_URL=http://127.0.0.1:8787` |
| Codex / DeepSeek harness | `OPENAI_BASE_URL=http://127.0.0.1:8787/v1` |
| OpenCode | `OPENAI_BASE_URL=http://127.0.0.1:8787/v1`（OpenAI 兼容） |
| Gemini 客户端 | `http://127.0.0.1:8787/v1beta/models/{model}:generateContent` |

客户端鉴权:配置了本机密钥时,在 `Authorization: Bearer` 或 `x-api-key` 里带上任意一条有效密钥。

## GitHub Actions 里当 AI 机器人(方案 A / 方案 B)

在 GitHub 的 issue / PR 里让 AI 审代码、修 bug、回答问题——网关直接跑在 workflow 的 job 里(`linx-agent serve` 无头模式),模型请求全程 `127.0.0.1`,**无需公网暴露、无需自托管 runner**:

```
issue/PR 里 @linx(或手工触发)
   → workflow job 内启动网关(serve 模式)
      → 发请求到 127.0.0.1:8787
         → 网关翻译协议 → 第三方上游 API
```

| | 方案 A(`linx-review.yml`) | 方案 B(`linx-ask.yml`) |
|---|---|---|
| 实现 | 官方 **claude-code-action** + 网关 | 自研轻量脚本 + 网关 |
| 能力 | **完整 Claude Code**:读写文件、跑命令、自动修 bug 并提交 | **单轮问答**:只读 issue/PR/提交上下文,不改文件 |
| 适合 | 「修一下这个 bug」「审这个 PR」「重构这个模块」 | 「这个报错什么原因」「概括这个 issue」 |

**共同触发方式**(两方案一致,互不冲突):

1. **手工触发**:Actions 页 → 选 workflow → Run workflow → 填 prompt——**不需要任何关键词**;
2. **评论触发**:issue/PR 评论里包含 `@linx`(如「`@linx 这个测试为什么挂了`」);
3. **指派触发**:把 issue 指派给机器人账号(`LINX_ASSIGNEE`,默认 `linx-bot`)——也不需要关键词。

**配置**(仓库 Settings → Secrets and variables → Actions):

| 类型 | 名 | 说明 |
|---|---|---|
| Secret | `LINX_UPSTREAM_BASE_URL` | 第三方上游根地址(如 `https://api.deepseek.com`) |
| Secret | `LINX_UPSTREAM_API_KEY` | 第三方上游密钥 |
| Secret | `LINX_GATEWAY_KEY` | 网关鉴权密钥(自定随机串) |
| Variable | `LINX_UPSTREAM_MODEL`(可选) | 上游模型名;配了则所有请求改写成它 |
| Variable | `LINX_ASSIGNEE`(可选) | 指派触发的账号名 |

密钥安全:网关配置文件里密钥只写 `${ENV}` 占位符,加载时从环境变量展开(`local_keys`/`api_keys`/上游 `api_key` 均支持),明文不落盘。

workflow 引用仓库内 `.github/actions/start-gateway` 复合 action 启动网关(下载 Release 固定名产物 `linx-agent-latest-linux-amd64.AppImage` → 免 FUSE 解压 → 生成配置 → 探活 `/health`)。

第三方上游必须能从 GitHub runner 公网访问;内网 API 请改用自托管 runner。

完整使用指南(典型用法、行为细节、常见问题、排错)见 [.github/workflows/README.md](.github/workflows/README.md)。

## 配置文件

```jsonc
{
  "server": {
    "host": "127.0.0.1",
    "port": 8787,
    "api_keys": [],                 // 旧版客户端密钥,仍可用(与 local_keys 合并校验)
    "local_keys": [                 // 本机密钥管理:可配多条具名密钥
      { "name": "claude-code", "key": "sk-local-xxx", "enabled": true }
    ],                              // 客户端带任意一条(旧 api_keys 或 local_keys 中 enabled 的)即可通过;全空不校验
    "route_prefix": "Linx", // 路由发布为模型的公开名前缀
    "publish_models": { "providers": false, "routes": true }, // /v1/models 发布哪些条目(默认只发布路由)
    "default_route": null,          // 默认路由:Claude Code 启动默认走它(apply 时写 ANTHROPIC_MODEL)
    "request_timeout_secs": 600,
    "max_retries": 2,
    "default_max_tokens": 8192,
    "relax_forced_tool_choice": true, // 新模型上把强制 tool_choice 降级为 auto
    "proxy": null                    // 全局默认出站代理,如 "http://127.0.0.1:7890"
  },
  "upstreams": [
    {
      "name": "anthropic",
      "protocol": "anthropic",      // anthropic | openai | responses | gemini
      "base_url": "https://api.anthropic.com",
      "api_key": "${ANTHROPIC_API_KEY}",
      "models": ["claude-opus-5-5"],
      "default_model": "claude-opus-5-5",
      "timeout_secs": 0,            // 0 = 用全局
      "plugin": null,               // 由插件接管转发时填插件名
      "proxy": null,                // 上游单独代理,优先于全局
      "extra_body": {}              // 合并进请求体的额外字段
    }
  ],
  "routes": [
    {
      "name": "claude 系",
      "match": { "model_prefix": ["claude-"] },
      "targets": [                       // 多目标按顺序容灾;旧的单目标 upstream/model 字段自动迁移
        { "upstream": "anthropic", "models": ["claude-opus-5-5"], "enabled": true },
        { "route": "兜底路由" }            // 也可引用其他已保存路由(最多嵌套 4 层)
      ],
      "master": null,                    // 主路由:本路由目标全不可用时回退到它的目标
      "enabled": true,                   // 路由级生效/失效
      "priority": 0                      // 大者优先;路由卡片顺序 = 匹配顺序
    }
  ],
  "plugins": [
    {
      "name": "my-plugin",
      "kind": "upstream",           // upstream = 接管转发, transform = 请求变换
      "command": "python",
      "args": ["plugin.py"],
      "env": {},
      "timeout_secs": 120
    }
  ],
  // 安全分类器 = 特殊路由: kind="classifier", 关键词命中时拦截或发给分类模型判断
  // {
  //   "name": "安全分类器",
  //   "kind": "classifier",
  //   "keywords": ["badword"],
  //   "action": "model",            // block | model
  //   "prompt": null,
  //   "targets": [{ "upstream": "guard", "models": ["llama-guard"] }]
  // },
  "logging": {
    "enabled": true,
    "keep_lines": 500,              // GUI 内存日志条数(CLI 不分配)
    "file_enabled": true,
    "dir": null,                    // 默认 ~/.linx-agent/logs/
    "retention_days": 10,           // 按天保留,默认 10 天
    "log_bodies": false
  },
  "gui": { "start_minimized": true },   // 启动方式:仅托盘(true)/显示窗口
  "update": { "url": null, "local_dir": null } // 自更新来源:下载地址 + 额外扫描目录
}
```

模型名映射:GUI 的模型列表是表格,每行六列:**模型 | 别名 | 上下文长度 | 有效 | 免费 | 选中**,均直接编辑。表头下有**过滤输入框**(按模型名/别名过滤)、**全选**按钮(只全选过滤后的行)和**删除所有模型**按钮(需确认)。别名存在 `model_meta.alias`(旧的 `models` 里 `"公开名=上游名"` 格式加载时自动迁移),路由命中该公开名时,发给上游的是上游真实模型名;用别名请求也能命中按真实模型名前缀写的路由规则。

上下文窗口:上游模型列表接口若返回上下文窗口(Gemini `inputTokenLimit`、OpenRouter `context_length`、vLLM `max_model_len`),拉取后自动填入;标准 OpenAI 端点不返回,可手动补。`/v1/models` 以 `context_length` 字段暴露给客户端。

免费模型:上游列表接口带定价信息时(如 OpenRouter `pricing.prompt/completion` 均为 "0"),拉取后自动勾上「免费」;也可手动勾选。`/v1/models` 以 `free: true` 暴露。

有效/选中:不勾「有效」的模型不通过 `/v1/models` 暴露;提供商卡片右上角有**生效/失效**按钮,失效的提供商整体跳过路由、不暴露模型。提供商卡片**默认折叠**,**双击名称**展开、再双击折叠。

路由:一个路由可以有**多个目标**(目标 = AI 提供商 + 改写模型),点「添加目标」追加。请求按顺序尝试:当前目标失败(5xx/429)或提供商失效时自动切到下一个目标,实现多供应商容灾;所有目标都不可用则继续匹配下一条路由(或回退到**主路由**的目标)。「AI 提供商」是**下拉列表**(只列生效的提供商);选定后「改写模型」变成下拉,只列出该提供商的有效模型,选「—」表示不改写。旧的单目标格式(`upstream`/`model` 字段)加载时自动迁移。

目标下拉分两组:**AI 提供商** 和 **引用路由** —— 引用路由就是把这个路由挂到另一个**已保存的路由**上(运行时展开被引用路由的目标,不是复制),最多嵌套 4 层,互相引用会自动跳过防死循环。路由卡片与提供商卡片一致,默认折叠,双击名称展开。

**顺序即容灾/匹配顺序**:路由卡片按优先级从高到低排列(头部 ↑/↓ 按钮调整,立即落盘),每个目标行也有 ↑/↓(排前面的先尝试)。

**生效/失效开关**:提供商、路由、路由目标三处都有滑动开关(卡片头部即切即落盘,编辑弹窗里改草稿、保存才写)。失效的路由整体跳过匹配(前缀直击也不命中)、不发布到 `/v1/models`;失效的目标被展开时跳过;失效的提供商不暴露模型。卡片/目标框呈半透明。

**路由发布为模型**:每条普通路由在 `/v1/models` 里多一条 `{id: "<route_prefix>/<路由名>"}`,随 apply 写进客户端模型目录——客户端 /model 里选中「路由」即可让请求走该路由。请求带这个公开名进来时,网关剥前缀直接命中同名路由(不再逐条试匹配条件)。前缀与发布内容(提供商模型/路由)在「设置」页配置。

**默认路由**:「Agent」页 Claude Code 卡片的「默认路由」下拉,选完即生效——写入网关配置 `server.default_route` 并把 Claude Code 的 `ANTHROPIC_MODEL` 等设为该路由的公开名,Claude 启动默认走这条路由(auto-mode 安全分类模型 `CLAUDE_CODE_AUTO_MODE_MODEL` 同步跟随,避免裸名分类请求被其他路由截走)。

匹配条件除模型名/前缀/协议/请求头外,还支持**按请求来源**匹配——本机当前 Wi-Fi 与客户端 IP。这正是路由**随环境自动切换**的能力所在:同一个客户端、同一个模型,在不同网络环境下走不同上游;且路由在**每次请求时重新求值**,**换了 Wi-Fi(或换了 IP 网段)就自动换上游**——客户端零改动、不用重启。典型用法:

- **公司 vs 家里**:路由 A 匹配 Wi-Fi `Corp-Office` → 走内网网关提供商;路由 B 匹配 Wi-Fi `Home-5G`(或任意非办公网络)→ 走公网 API。合上笔记本回家继续干活,网关自动选对上游。
- **按设备分流**:局域网设备(`192.168.1.*`)走本地/自托管提供商,其余走云端。

| 条件 | 说明 |
|---|---|
| 客户端 IP | 精确 IP、CIDR(`192.168.1.0/24`)或通配(`192.168.1.*`),逗号分隔;取 `X-Forwarded-For` 第一段。与上面的「本机对外 URL」天然配套——局域网里其它设备的流量可以和本机自己的走不同路由 |
| 无线网络名 | 本机当前连的 Wi-Fi(SSID)。GUI 里点「选择 Wi-Fi 网络…」从探测到的列表(可见 + 已保存 + 当前连接)里勾选,不用手工敲名字;Windows 用 netsh / macOS 用 networksetup / Linux 用 nmcli,结果缓存 10 秒。**每次请求实时重探**(10 秒缓存),连上新网络几秒内生效,无需重启 |
| 图片条件 | 只匹配含图片的请求,或只匹配不含图片的请求 |

### 安全分类器

安全分类器是**一种特殊路由**(`kind: "classifier"`),在「路由」页里和其他路由并列。路由卡片头部有「路由种类」下拉,可以把普通路由切换成安全分类器(路由页还有「添加安全分类器」按钮直接新建一条)。

分类器路由自己带:

- **拦截关键词**(逗号分隔):请求内容命中任一关键词(大小写不敏感);
- **命中后动作**:
  - **直接拦截**:返回 403,不发给任何模型;
  - **发给分类模型判断**:把内容发给你指定的分类模型(适配安全分类器的模型,如 Llama-Guard 一类),由模型回答判定结果决定放行、拦截或转人工确认(三态,见下)。分类模型就在该路由的**目标**里指定(AI 提供商 + 模型),多个目标按顺序容灾;
- **分类提示词**(留空用内置默认)。

分类结果是**三态**(`safe` / `unsafe` / `uncertain`,未识别回答按 uncertain 处理):

- **safe** → 放行,继续走后面的路由;
- **unsafe** → 拦截,返回 403;
- **uncertain** → **人工确认闭环**:不继续执行(不发起任何工具调用),按请求协议返回固定标记 `【需要人工确认】` + 风险简述的应答;用户在对话里回复 `ok`/`no`——ok/yes/好/可以/确认 → 放行,no/不行/取消/否 → 403 拦截。检测是无状态的(对话文本含标记 + 最后一条 user 消息是 ok/no 即命中),抗重启、无需内存表。

**关键词留空 = 不启用分类**,请求直接走后面的普通路由。分类器路由不参与普通转发,按优先级在请求进入时判定;命中会记一条 `classifier_hit` 日志。

「Agent」页 Claude Code 卡片的**「安全分类器模型」**下拉可把某条路由(含分类器路由自身)或某个提供商模型指定为 auto-mode 分类模型,选完即生效(写入第一条分类器路由的 targets,并同步 Claude Code 的 `CLAUDE_CODE_AUTO_MODE_MODEL`)。

旧配置里的独立 `classifier` 配置块会在加载时自动迁移成一条分类器路由。

### 敏感信息

左侧菜单的**「敏感信息」**页签列出被安全分类器路由拦截的请求记录。每条记录包含：

- **客户端 IP（会话）**：发起请求的来源，用于追踪是哪个会话触发了拦截；
- **路由**：命中的安全分类器路由名称；
- **动作**：`直接拦截` 或 `发给分类模型判断`；
- **时间**：拦截发生时间；
- **匹配内容**：触发关键词的请求文本片段（点「查看详情」可看完整内容）。

可对每条记录执行：

- **查看详情**：弹窗展示完整匹配内容及上下文元数据；
- **删除单条**：点删除后需确认，删除后立即从列表移除；
- **清空全部**：清空整个敏感信息列表（只清内存展示，不影响按天切分的文件日志）。

### 本机密钥管理

「设置」页的**本机密钥管理**卡片可以配置多条具名密钥(`local_keys`:名称 + 密钥 + 启用开关),发给不同客户端/设备使用。客户端在 `Authorization: Bearer` 或 `x-api-key` 里带上**任意一条**有效密钥即可通过——旧的 `api_keys`(逗号分隔)和 `local_keys` 里启用的密钥合并校验;全部留空 = 不校验客户端身份。GUI 里密钥脱敏显示(`前4位****后4位`),保存时含掩码的值保留原值。

### 本机对外 URL

「设置」页的**本机对外 URL** 卡片列出网关当前可用的接入地址:

- `http://127.0.0.1:端口` —— 本机自己访问;
- `http://<局域网IP>:端口` —— 同一局域网内其它设备访问(需把监听地址设为 `0.0.0.0`)。

每行带「复制」按钮,客户端接入时把 `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` 指向任一地址即可。

### Agent(客户端配置管理)

左侧「Agent」页把网关地址一键写入 Claude Code / Codex / DeepSeek harness / OpenCode 的配置文件:

| 客户端 | 配置文件 | 写入内容 |
|---|---|---|
| Claude Code | `~/.claude/settings.json` | `env.ANTHROPIC_BASE_URL` + `env.ANTHROPIC_AUTH_TOKEN` + 模型映射(`ANTHROPIC_MODEL`/`ANTHROPIC_SMALL_FAST_MODEL`/`ANTHROPIC_DEFAULT_OPUS/SONNET/HAIKU_MODEL` + `CLAUDE_CODE_AUTO_MODE_MODEL`) |
| Codex | `~/.codex/config.toml` | `[model_providers.agent-gw]`(toml_edit 保注释)+ 顶层 `model_provider` + `model_catalog_json` 模型目录(写完自动重启 codex daemon) |
| DeepSeek harness | `~/.dsh/settings.yaml` | `llm-pi-ai.providers.agent-gateway`(自动从网关拉模型清单,密钥走 `AGENT_GATEWAY_KEY` 环境变量) |
| OpenCode | `~/.config/opencode/opencode.json` | `provider.agent-gateway`(npm: @ai-sdk/openai-compatible,静态写模型映射) |

apply 时先从网关 `GET /v1/models` 拉生效模型列表(条目 = 公开名 + 所属提供商),写进各客户端的模型目录/映射,让网关模型在客户端模型选择器里可选中并区分来源;拉不到模型时只跳过模型写入,网关地址照常写入。

卡片内还有两个快捷行(**选完即生效**):「默认路由」(见上文)与「安全分类器模型」(见安全分类器一节)。

写入前自动备份原文件;「还原备份」从最近一份备份写回(还原前当前态也会先备份)。CLI 对应 `linx-agent client list/apply/restore`。

### 数据流转图

日志页顶部是数据流转图:**端口接入 → 安全分类器路由(可选,列出各分类器路由的关键词/动作)→ 路由 → AI 提供商 → 模型返回**,路由阶段列出每条实际命中过的路由(卡片含匹配条件摘要与目标摘要)、AI 提供商阶段列出实际被调用过的模型,各卡片间用贝塞尔软连线;正在流经的路径亮色,历史路径浅描边。下面是模型返回的日志表。

### 模型批量测试

提供商模型表格工具行的**「批量测试」**按钮:对过滤后的可见模型逐个发最小对话请求(单模型 30 秒超时),**有效 = 行绿色、无效 = 行红色**,结果写回「有效」列,行悬停提示带错误详情。

### 自动拉取模型

GUI 的「AI 提供商」页签里,填好**地址**和**密钥**后点「拉取模型」,网关会按该上游的协议调用对应的模型列表端点:

| 协议 | 列表端点 | 鉴权 |
|---|---|---|
| Anthropic | `GET {base}/v1/models` | `x-api-key` + `anthropic-version` |
| OpenAI / Responses | `GET {base}/v1/models` | `Authorization: Bearer` |
| Gemini | `GET {base}/v1beta/models` | `x-goog-api-key`(自动剥掉 `models/` 前缀) |

拉取时会走该上游配置的代理。`base_url` 带了 `/v1`、`/v1beta` 等后缀会自动剥掉再拼路径(避免 `/v1/v1/models`);OpenAI 兼容端点会依次尝试 `/v1/models`、`/models`、`/v1beta/models`。

拉到后弹出**模型选择对话框**:可按关键字过滤、全选、逐个勾选,点「应用」只把勾选的模型写入配置。已填的别名映射(`公开名=上游名`)会保留。密钥支持 `${ENV}` 插值。

拉取时填的**地址不会被改写**:输入什么就保存什么。地址里的 `/v1`、`/v1beta` 等后缀只在拼模型列表端点时临时处理,转发请求时也会识别已有版本前缀,不会拼出 `/v1/v1/messages`。

### 自动判断协议

上游卡片里的「自动判断」按钮按**地址 + 已有模型名**推测协议:

- 模型名 `claude-*` → Anthropic;`gemini-*` → Gemini
- 地址含 `generativelanguage.googleapis.com` / `aiplatform.googleapis.com` → Gemini;含 `anthropic` → Anthropic
- 其余(兼容端点最多)→ OpenAI 兼容

判断结果会写回协议下拉框,可再手动改。

### 主题(皮肤)

在**「设置」面板**里切换:**跟随系统**(默认)→ 浅色 → 深色。选择记在 localStorage;跟随系统时会实时响应系统主题变化。

### 后台运行与内存占用

网关是常驻进程,两种后台形态的内存占用都很小:

- **GUI 托盘常驻**(默认):点窗口**关闭按钮即销毁 WebView**(不是最小化),主进程留在托盘后台继续转发,任务管理器中的常驻内存约 **40 MB**(实测 39.4 MB,随内存日志缓存与并发请求略有浮动;打开窗口时另有 WebView 渲染子进程的占用)。左键托盘图标随时重建窗口,恢复使用。
- **CLI serve 模式**:最小内存模式——不分配内存日志缓冲、不注册管理端点(`/v1/gateway/*`),占用比 GUI 托盘形态更低。

## 插件协议(JSON Lines over stdin/stdout)

1. 网关启动插件并发送握手: `{"type":"init", ...}` → 插件回复 `{"type":"ready"}`
2. **upstream 插件**(接管转发):
   - 收 `{"type":"request","id":"...","protocol":"...","method":"POST","path":"/v1/messages","url":"...","headers":{...},"query":{...},"body":"..."}`(body 为字符串;JSON 请求即 JSON 字符串)
   - 回 `{"type":"response","id":"...","status":200,"headers":{...},"body":"..."}`
   - 流式:先回 `{"type":"stream","id":"..."}`,随后逐行发 `{"type":"chunk","id":"...","data":"..."}`,最后 `{"type":"end","id":"..."}`
3. **transform 插件**(请求变换):
   - 收 `{"type":"transform", ... 规范化请求 ...}`
   - 回 `{"type":"transformed", ... 改写后的请求 ...}` 或 `{"type":"skip"}`(不处理)

非 JSON 的 stdout 行被忽略,插件可自由打印调试信息;stderr 最后 20 行在插件出错时随错误返回。

## 日志

- 目录:默认 `~/.linx-agent/logs/`(`logging.dir` 可改)。
- 文件:`gateway-YYYY-MM-DD.log`,按 UTC 天切分,每行一条 JSON:`{"time":"...","level":"info","msg":{...}}`。
- **隔天压缩**:日期轮转(及启动时)把昨天及更早的明文日志自动压成 `gateway-*.log.gz` 并删除原文件(当天文件保持明文);压缩档做了解压校验,坏档不顶替原文件。日志页仍只显示当天明文日志的尾部。
- 保留:`logging.retention_days`(默认 10 天)。启动时及每日轮转时自动删除过期文件(明文与压缩档一并算)。

## 版本与自更新

- **版本号 = `0.0.<编译时间>`**(编译机本地时间),每次编译自动变化;`--version`、`/health`、托盘菜单、GUI「更新」页均显示。
- **启动目录布局**:`linx-agent.exe`(不带版本号)= 启动入口,启动后自搬迁成 `linx-agent-0.0.<编译时间>.exe` 常驻运行,cargo 重编译只写入口、永不碰运行中的文件。
- **更新来源**(`update` 配置):`url` 下载地址(120 秒超时 + 编译标记校验)+ `local_dir` 额外扫描目录;本地有新产物优先用本地。
- **入口**:左侧「更新」页(版本/系统/路径信息 + 复制诊断信息)与托盘菜单(发现新版本时「重启」自动变「重启更新版本」)。
- **Windows 安装包**:每次 Release 另发 `linx-agent-<版本>-windows-amd64-setup.exe`(NSIS,安装到 `%LOCALAPPDATA%\linx-agent`,免管理员);新版安装包直接覆盖运行即升级,`~/.linx-agent/` 用户数据不受影响。安装包只作分发便利,自更新始终走免安装包。

## 开发

```bash
npm run tauri dev    # 开发调试
cargo check          # 编译检查(须零警告)
cargo test           # 单元测试
npx playwright test --project=chromium   # 前端测试(ui/tests)
npm run build        # 发布构建(产出 linx-agent.exe + linx-agent-0.0.<编译时间>.exe 更新包)
npm run build:setup  # 另出 Windows NSIS 安装包(linx-agent-0.0.<编译时间>-setup.exe)
```

模块划分见 `src-tauri/src/`:`config.rs`(配置)、`protocol.rs`(归一化表示)、`translate.rs`(协议互转)、`stream.rs`(SSE)、`server.rs`(网关路由)、`plugin.rs`(插件)、`logfile.rs`(日志)、`clientcfg.rs`(客户端配置写入)、`tray.rs`(系统托盘)、`single.rs`(单实例)、`netinfo.rs`(网络探测:客户端 IP / Wi-Fi SSID / 本机局域网地址)、`updater.rs`(自更新:自搬迁/扫描/换文件/清理)、`tray_update.rs`(托盘更新动作)、`main.rs`(CLI/GUI 入口)。前端为纯静态目录 `ui/`(无构建步骤),文案集中在 `ui/i18n.js`。
