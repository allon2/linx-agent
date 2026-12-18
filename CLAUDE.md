# agent — LLM 网关（代理中转）

本项目是**大模型代理网关**：后端接入多个大模型上游，前端接入 Codex、Claude Code、DeepSeek harness 等客户端工具，同时支持命令行运行。代码全部位于 `F:\pythonlogs\agent` 下。

## 核心需求（必须满足）

1. **代理中转**：内嵌 HTTP 服务器，客户端把 `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` 指到本机即可使用。
2. **多上游**：可同时接入多家大模型（Anthropic / DeepSeek / Google Gemini / 任意 OpenAI 兼容端点），按路由规则（模型前缀、客户端协议等）选路。
   - **代理服务器**：每个上游可单独配置出站代理（HTTP/HTTPS/SOCKS5），也支持全局默认代理；未配置时直连。支持 `${ENV}` 插值（如 `${HTTPS_PROXY}`）。
   - **自动拉取模型**：GUI 填好上游地址+密钥后可一键拉取该上游的模型列表，弹出勾选对话框让用户挑选（按协议调 `GET /v1/models` 或 `GET /v1beta/models`，走该上游的代理；`base_url` 带 `/v1` 等后缀自动剥掉）。**掩码密钥必须后端还原**：`get_status` 返回的 `api_key` 是脱敏值（`abcd****wxyz`），编辑弹窗的「拉取模型」「批量测试」会把它原样发上来——`fetch_models`/`test_models` 命令里按供应商名把掩码换回配置里的真实密钥（`resolve_masked_api_key`），否则上游 401 且错误只在底部状态栏（被弹窗遮住，表现为"没反应"）；拉取失败必须 `alert` 弹窗。**作用域陷阱**：`buildUpstreamForm(u)` 里只能引用参数 `u`（编辑弹窗传入的是深拷贝草稿）——引用外层不存在的 `draft` 会 ReferenceError，按钮点了毫无反应且无任何报错。**表格重绘**：`buildModelsPicker` 的 `renderRows` 是函数内局部闭包，弹窗外拿不到——需要应用后重绘时传 `refreshModelsPicker`（重建整个 picker 并 `replaceWith`）作 `onApplied` 回调。
   - **密钥脱敏**：`get_status` 返回的密钥为 `前4位****后4位`（不足 8 位只显示 `****`）；GUI 加载时把含 `****` 的掩码值清空（不写回），用户填新值则保存新值。
   - **模型别名**：别名存在 `model_meta.alias`（旧的 `models` 里 `公开名=上游名` 格式加载时自动迁移）。路由匹配时若别名映射到的真实模型名能命中规则，也视为命中。
   - **模型元数据**：`Upstream.model_meta`（键=上游模型名）保存 `alias`（公开名）、`context_window`、`valid`（有效）、`free`（免费）。`/v1/models` 只暴露 `enabled` 提供商下 `valid` 的模型，带 `context_length` 与 `free` 字段。**路由选型同样理会 `valid`**：`expand_route_targets` 把目标候选里无效的模型剔除（全无效=目标不可用，轮转下一个目标）；请求的模型被标记无效也跳过该目标，绝不把请求发给已判死的模型（连接类失败不再原地重试 2 次——死上游每次吃满 TCP 超时，表现为"没轮转"；HTTP 客户端带 10s connect_timeout 快速失败）。模型表格「有效」与「选中」两列同源（都是 `meta.valid`），任一列改动同步另一列与行样式。
   - **GUI 模型表格**：列 = 模型 | 别名 | 上下文长度 | 有效 | 免费 | 选中（均直接编辑），工具行有**过滤输入**、**全选**（只全选过滤后的行）与**删除所有模型**（需确认）。
   - **提供商生效/失效**：`Upstream.enabled`，GUI 卡片右上角「生效/失效」按钮切换；失效的提供商跳过路由、不暴露模型，卡片半透明。
   - **卡片折叠**：提供商卡片**默认折叠**，双击名称展开/再折叠（状态存内存，按名称记）。折叠时名称**只读**（呈标签样式），展开后才可编辑。
   - **路由表单**：一个路由可有**多个目标**（目标 = AI 提供商 + 改写模型），按顺序容灾——当前目标不可用（提供商失效/请求 5xx/429）时自动切下一个目标；所有目标都不可用则继续尝试下一条路由。「AI 提供商」用下拉列表（只列 `enabled` 的提供商）；选定后「改写模型」变为下拉，只列该提供商的有效模型，「—」= 不改写；切换提供商时清掉不属于新提供商的改写模型。旧的单目标格式（`upstream`/`model` 字段）加载时自动迁移为单目标 `targets`。
   - **目标生效/失效**：`RouteTarget.enabled`（缺省 `true`），目标行上的「生效/失效」按钮切换（**普通目标与引用路由的目标都可以标**）；失效的目标 `expand_route_targets` 直接跳过（配置保留、不参与路由），整个目标框半透明虚线。卡片场景切换即落盘（与提供商生效/失效一致），编辑弹窗里只改草稿、点「保存」才写。`clientcfg::classifier_auto_mode_model` 同样跳过失效目标（`resolve_target_model` 返回 None 继续试下一个）。
   - **路由顺序 = 匹配顺序**：路由列表按 `priority` 从高到低渲染（**最高优先级在最上面**），卡片头部有 ↑/↓ 按钮交换相邻卡片——交换时把数组顺序同步为视觉顺序并把优先级**规范成自上而下递减**（顶 = N-1，底 = 0），立即落盘，保存失败回滚。路由页顶部有提示行说明「卡片顺序 = 匹配顺序」。后端 `resolve_all_with_route` 本就按 priority 降序 + 稳定排序匹配，无需改动。
   - **路由生效/失效**：`Route.enabled`（缺省 `true`），路由卡片头部与编辑弹窗头部都有**滑动开关**（与目标级同款）。失效的路由：普通匹配整体跳过、前缀直击不命中（落回普通匹配）、被引用/主路由回退时跳过该目标（`expand_route_targets`/`resolve_target_model` 都过滤 `enabled`）、不发布到 `/v1/models` 与 apply 模型清单、`run_classifier`/`classifier_auto_mode_model` 跳过失效的分类器路由；配置保留、卡片半透明。卡片场景切换即落盘（失败回滚），弹窗场景只改草稿、点「保存」才写。
   - **目标顺序 = 容灾顺序**：每个目标行也有 ↑/↓ 按钮（排前面的先尝试），交换相邻目标后重绘；卡片场景立即落盘，弹窗场景只改草稿。
   - **路由目标可引用其他已保存路由**：目标下拉分「AI 提供商 / 引用路由」两组，引用目标内联展开被引用路由的目标（最多嵌套 4 层，互相引用自动跳过防死循环）。
   - **主路由**：路由可指定一个主路由（`master`），本路由目标全不可用时回退到主路由的目标。
   - **路由匹配条件**：除模型/前缀/协议/请求头外，还支持 **客户端 IP**（精确 IP / CIDR 网段 / `192.168.1.*` 通配，逗号分隔）、**无线网络名 SSID**（按本机当前 Wi-Fi 匹配；GUI 里是**下拉多选**——点开按钮后端探测「可见 + 已保存 + 当前连接」的 Wi-Fi（Windows 用 `netsh wlan show networks/profiles`、macOS 用 `networksetup -listpreferredwirelessnetworks`、Linux 用 nmcli），勾选即可，不用手工敲名字，结果缓存 10 秒，已选但探测不到的名字保留显示）、**图片条件**（仅含图片 / 仅不含图片的请求）。客户端 IP 取 `X-Forwarded-For` 第一段。
   - **路由卡片折叠**：与 AI 提供商一致，默认折叠、点箭头/名称展开、双击名称折叠。
   - **安全分类器 = 特殊路由**：安全分类器不是独立的配置块，而是**一种特殊路由**（`Route.kind = "classifier"`）。它在路由列表里和其他路由并列（卡片头部有「路由种类」下拉：普通路由 / 安全分类器），自带**关键词**、**命中后动作**（`block` = 直接拦截返回错误；`model` = 改发给本路由目标里的分类模型，由它回答 safe/unsafe 决定放行或拦截）与**分类提示词**（留空用内置默认）。**分类结果是三态**（`Verdict`: safe/unsafe/uncertain，未识别回答按 uncertain 处理）：**uncertain 时人工确认闭环**——不继续执行（不发起任何工具调用），按请求协议返回固定标记 `【需要人工确认】`+风险简述的应答（流式/非流式都支持，`stop_reason=end_turn`，无工具调用块），等用户在对话里回复 `ok`/`no`：最后一条 user 消息是 ok/yes/好/可以/确认 → 放行（verdict=human_ok）；no/不行/取消/否 → 403 拦截。检测是**无状态**的：对话文本含标记 + 最后一条 user 消息是 ok/no 即命中，抗重启、无需内存表。风险简述从分类模型输出里取第一个非判定词行（`risk_summary`，空给默认文案）。**关键词留空 = 不启用分类**，请求直接走后面的普通路由。分类器路由不参与普通转发（`resolve_all` 跳过），按优先级在请求进入时判定；命中会记 `classifier_hit` 日志。旧的独立 `classifier` 配置块加载时自动迁移成一条分类器路由（保留兼容，不再覆盖用户已配置的分类器路由）。
   - **数据流转图**：日志页顶部显示「端口接入 → 安全分类器（可选,按分类器路由显示关键词/动作）→ 路由 → AI 提供商 → 模型返回」的链路图，路由阶段列出每条普通路由及其匹配条件摘要，下面是模型返回日志表。**连线规则**：路由阶段无外框（`flow-route-bare`），`drawFlowConnectors` 的阶段级入线要按**每张路由卡片**各画一条（上一阶段右缘 → 卡片左缘中点）——只锚第一张卡片会让其余路由卡片没有入线；路由→供应商由卡片级直连（`flow-link-card`）替代阶段级线。
   - **路由发布为模型**：每条普通路由（非安全分类器、有名字）在 `/v1/models` 里多一条 `{id: "<route_prefix>/<路由名>", owned_by: <route_prefix>, route: <路由名>}`，随 apply 写进 codex 等客户端的模型目录——客户端 /model 里直接选中「路由」即可让请求走那条路由。请求带 `<route_prefix>/<路由名>` 进来时 `resolve_all` 剥前缀直接命中同名路由（不再逐条试匹配条件），且用剥离后的名字展开目标（不指定模型的目标不会把前缀名发给上游）。前缀由 `server.route_prefix` 配置（**设置**页「路由模型前缀」输入框，留空用内置默认 `Linx`）。
   - **发布内容开关**：`server.publish_models = {providers, routes}`（**设置**页「发布模型」复选框组：AI 提供商的模型 / 路由）控制 `/v1/models` 与 apply 到客户端时发布哪些条目；至少选一项（GUI 取消最后一项时阻止并提示，后端 `PublishModels::effective()` 把全关兜底为只路由），**默认只发布路由**（providers=false, routes=true）。
   - **地址不改写**：拉取模型时对用户填写的 `base_url` 只做临时补全（补协议头/剥版本后缀），不写回；转发时识别地址里已有的 `/v1`、`/v1beta` 前缀，不重复拼接。
   - **协议自动判断**：按上游地址（域名特征）+ 模型名（`claude-*`/`gemini-*`）推测协议，默认 OpenAI 兼容。
   - **主题（皮肤）**：默认**跟随系统**，可切浅色/深色；切换入口在**「设置」面板**；`data-theme` 属性 + CSS 变量实现，选择存 localStorage。
   - **本机密钥管理**：`ServerConfig.local_keys`（`{name, key, enabled}`）可配置**多条具名密钥**，发给不同客户端/设备；校验时与旧版 `api_keys` 合并（`effective_api_keys()`），客户端在 `Authorization: Bearer` 或 `x-api-key` 里带**任意一条**有效密钥即可通过；全部留空 = 不校验。「设置」页有「本机密钥管理」卡片（启用开关 / 名称 / 密钥 / 删除），密钥脱敏显示，保存时含 `****` 的掩码值按名称保留原值。
   - **本机对外 URL**：「设置」页有「本机对外 URL」卡片，列出网关当前可用地址——`http://127.0.0.1:端口`，以及监听地址为 `0.0.0.0`/`::`/空时的 `http://<局域网IPv4>:端口`（`netinfo::local_ipv4()`：优先解析 `ipconfig`，失败用 UDP socket connect 取本机地址）；每行带「复制」按钮。
3. **多协议互通**：支持市面主流协议，协议不同时自动翻译（请求体、响应体、流式 SSE、工具调用）：
   - Anthropic 兼容（`/v1/messages`）
   - OpenAI 兼容（`/v1/chat/completions`）
   - OpenAI Responses（`/v1/responses`）
   - Gemini 兼容（`:generateContent` / `:streamGenerateContent?alt=sse`）
4. **插件系统**：支持插件扩展。插件为外部进程，通过 stdin/stdout 的 JSON Lines 通信，因此**可用任意编程语言编写**（语言无关）；插件可接管某个上游的 HTTP 转发（自定义鉴权/改写），也可做请求前置变换。
5. **命令行模式**：
   - `agent serve` 无窗口运行网关，**不带任何 Web 管理页面**，只读取配置文件并直接转发；
   - **配置热重载**：GUI（或 HTTP `POST /v1/gateway/config`）保存配置后发 Windows 命名事件（`single::notify_config_reload`），serve 收到立即重载；另有 2 秒 mtime 轮询兜底（手改配置文件 / 非 Windows 无命名事件）。重载走幂等的 `reload_config()`（内容比对去重，插件定义变化时回收已删除插件的进程），失败保留旧配置只记日志；`/health` 返回 `config_mtime` 与 `last_reload` 供诊断；
   - CLI 模式必须走**最小内存模式**：不分配内存日志缓冲、不注册管理端点（`/v1/gateway/*`）、不启 GUI/Tauri 运行时。
   - 不带参数启动 GUI（配置编辑 + 请求日志），GUI 模式才启用完整功能。
6. **日志**：CLI 模式也要写日志。日志按天切分文件，**保留 10 天**，超过 10 天的日志文件启动时及每日轮转时自动删除。日志目录默认 `~/.agent-gateway/logs/`，可在配置里改。
7. **跨平台**：必须支持 Windows、macOS、Linux（不得依赖平台专有 API；Windows 专属代码用 `#[cfg(windows)]` 隔离）。
8. **多语言（i18n）**：
   - 插件语言无关（任何语言写的可执行程序都能接入，只要遵守 JSON Lines 协议）；
   - GUI 界面多语言切换，至少支持**中文和英文**，可扩展其他语言。文案集中在语言表（如 `ui/i18n.js`）中，HTML 不硬编码文案，JS 通过 `data-i18n` 属性 + 字典渲染。**默认语言按操作系统语言自动适配**（`navigator.language` 前缀匹配语言表，都不匹配回退中文；localStorage 有记录则优先记录）。**Playwright 测试须在配置里固定 `locale: 'zh-CN'`**（用例按中文文案定位元素，否则跟随浏览器默认 locale 变英文后找不到元素）。
9. **GUI 布局**：**左侧菜单 + 右侧功能区**。左侧为导航菜单（AI 提供商/路由/插件/Agent/日志/设置），**语言切换下拉在顶栏右上角**（「重新加载」按钮左侧）。顶栏最左侧有**侧边栏显隐按钮**（隐藏后只留按钮，状态存 localStorage）。**主题（皮肤）切换放在「设置」面板内**。
   - 术语：界面上的「上游」统一叫 **AI 提供商**（配置字段名 `upstreams` 不变）。
   - **编辑弹窗走草稿副本**：供应商/路由编辑弹窗操作**深拷贝草稿**（删模型/勾选/改字段只改副本），点「保存」后端成功才 `Object.assign` 写回配置对象——取消/关闭不留半成品改动（此前直接编辑活对象，删模型没保存也丢了）。**`get_status` 返回的 upstream 对象必须含全部可编辑字段**（`proxy`/`timeout_secs`/`headers`/`query`/`extra_body`/`error_type`）——缺了的话草稿里是 undefined，保存时 `#[serde(default)]` 把配置里原有的值重置成默认（表现为"编辑保存后代理没了/超时归零"，即"编辑不生效"）。
   - **关闭窗口=注销主窗口，不退出进程**：`on_window_event` 里 `prevent_close()` + `window.destroy()` 释放 WebView；**主窗口销毁后 Tauri 运行时因窗口列表为空会请求退出整个进程**——必须在 `.build(ctx).run(|_app, event| ...)` 回调里拦 `RunEvent::ExitRequested { code: None, api }` 调 `api.prevent_exit()`（code=None=用户交互导致的退出请求；code=Some=程序主动退出如托盘「退出」/更新重启，要放行）。否则点关闭后托盘图标也一起消失、网关进程退出。
   - 模型列表做成**多选组件**：已选模型显示为标签（点 × 删除），支持手动添加（含 `公开名=上游名` 别名），「选择模型」按钮打开带搜索的勾选对话框；拉取到的模型若带上下文窗口信息（Gemini `inputTokenLimit`、OpenRouter `context_length`、vLLM `max_model_len`），在对话框中显示出来。
10. **Agent（客户端配置管理）**：左侧「Agent」菜单（模块 `clientcfg.rs` + CLI 子命令 `agent client list/apply/restore`），把本网关地址一键写入各 AI 编程客户端的配置文件，并支持还原：
    - **安全分类器模型快捷行**：Claude Code 卡片内的「安全分类器模型」行——下拉分「引用路由 / AI 提供商模型」两组（可选某条路由 = 目标 `{route: 名}` 内联展开；或 `提供商 › 模型` = 目标 `{upstream: 名, models: [模型]}`；**分类器路由本身也列在「引用路由」组里**（值 `c:<名>` = 跟随它在路由页里配的目标，不重写 targets——重写会自引用死循环；多目标/混合配置的回显也走 `c:`）），**选完即生效**（无应用按钮）：写入第一条分类器路由（`kind=classifier`）的 targets（没有则自动创建一条默认分类器路由，关键词留空不启用），并同步写 Claude Code 的 `env.CLAUDE_CODE_AUTO_MODE_MODEL`（分类器模型公开名从分类器路由 targets 解析——别名优先，引用路由展开一层；没配分类器模型时删除该键；Claude Code 卡片「应用」与 CLI `client apply` 也会写）；「— 不指定」不清空路由页的手工配置。
    - **默认路由快捷行**：Claude Code 卡片内的「默认路由(Claude 启动默认)」行——下拉列普通路由（非分类器），**选完即生效**：命令 `set_default_route` 写 `server.default_route` 落盘 + 热重载，并把 Claude Code `settings.json` 的 `ANTHROPIC_MODEL` / `ANTHROPIC_DEFAULT_OPUS_MODEL` 改成 `<route_prefix>/<路由名>`（Claude 启动的请求带着这个名字进来，网关剥前缀直接命中该路由；仅「发布模型→路由」开启时才写 settings.json）；**`CLAUDE_CODE_AUTO_MODE_MODEL`（auto-mode 安全分类模型）同样跟随默认路由**——auto-mode 的分类调用是独立小请求、不带主对话的模型前缀，不显式写前缀名就会被高优先级兜底路由截走（表现为"选了 csii_network 还走图片路由"）；「不指定」清掉配置键，下次 apply 恢复清单第一个（`CLAUDE_CODE_AUTO_MODE_MODEL` 不动，由「安全分类器模型」下拉单独管）；apply/CLI 也读该配置（`apply_claude` 的 `default_route` 参数，选路由时覆盖清单第一个作默认模型）。
    - Claude Code：`~/.claude/settings.json` → `env.ANTHROPIC_BASE_URL` / `env.ANTHROPIC_AUTH_TOKEN`（模型映射 + `CLAUDE_CODE_AUTO_MODE_MODEL` 见上）
    - Codex：`~/.codex/config.toml` → `[model_providers.agent-gw]`（用 toml_edit 保注释保格式）+ 顶层 `model_provider`
    - DeepSeek harness：`~/.dsh/settings.yaml` → `llm-pi-ai.providers.agent-gateway`（displayName/apiKeyEnv: AGENT_GATEWAY_KEY/api/baseURL/**models 必填**——dsh 不认识目录外的 provider，没有 models 列表不可用；写入前从网关 `/v1/models` 拉清单）
    - OpenCode：`~/.config/opencode/opencode.json` → `provider.agent-gateway`（npm: @ai-sdk/openai-compatible + options.baseURL；无需 models 列表，opencode 自动拉）
    - **备份/还原**：写入前总是备份原文件到 `~/.agent-gateway/client-backups/<client>/<时间戳>/`；还原取最新备份，还原前再把当前态备份一份。
    - **写入生效路由/模型**：apply 时先从网关 `GET /v1/models` 拉生效模型列表（只含生效提供商的有效模型），并写进各客户端，让自定义模型在各客户端的模型选择器里可选中——清单项为 `{id, provider}`（id=网关公开名即请求 slug；provider=owned_by 即所属 AI 提供商名）——dsh 写 `models` 清单（必需，id/name 都用公开名）；codex 生成 `~/.codex/agent-gw-models.json` 模型目录（`{"models":[...]}`，字段对齐 codex `ModelInfo` 必填键——每条都要有指令模板 `base_instructions`，`visibility:"list"` 才进 /model 选择器，`priority:0` 让网关模型排在官方条目前面；官方 gpt-* 条目从内嵌的 codex 内置目录合并保留；**slug 保持公开名不动**（网关路由靠它匹配），**display_name/description 带前缀 `提供商/模型名`**（id 已以 `提供商/` 开头则不重复加，模型名自带 `/` 不影响），/model 选择器里能区分模型来自哪个提供商），config.toml 写 `model_catalog_json` 指向它 + 顶层 `model` = 列表第一个公开名（列表为空则都不动）；codex 0.172+ 的 provider 鉴权写 `experimental_bearer_token`（旧 `key` 字段会被忽略并报 configWarning），密钥为空时不写鉴权字段；写完后自动尽力执行 `codex app-server daemon restart`（codex 常驻 daemon 只在启动时读一次 `model_catalog_json`，不重启则正在跑的 codex 会话 /model 看不到新模型；Windows 上优先用 `~/.codex/packages/app-server-daemon/current/bin/codex.exe`，因 PATH 上的 codex 是 npm 的 .cmd shim，`Command::new` 解析不到），失败不影响 apply 本身；Claude Code 写 `env.ANTHROPIC_MODEL` + `ANTHROPIC_SMALL_FAST_MODEL` + `ANTHROPIC_DEFAULT_OPUS/SONNET/HAIKU_MODEL`（/model 三档全映射到网关模型公开名）；OpenCode 静态写 `provider.agent-gateway.models` 映射（键=公开名，name=带提供商前缀显示名）。拉不到模型时仅跳过模型写入，网关地址照常写入。
11. **系统托盘**（模块 `tray.rs`，tauri features `tray-icon` + `image-png`）：GUI 模式常驻托盘图标；点主窗口**关闭按钮 = 注销主窗口**（`on_window_event` 拦截 `CloseRequested` + `prevent_close` + `window.destroy()` 销毁 WebView 省内存；并在 `.run()` 回调拦 `ExitRequested{code:None}` `prevent_exit()`——否则窗口列表空了运行时会退出整个进程），网关继续后台运行。托盘**左键点击 = 显示/激活主窗口**（窗口已销毁则重建，`on_page_load(Finished)` 渲染好才 show，无白屏），**右键菜单 = 显示窗口 / 退出**（退出前先隐藏托盘图标再 `app.exit(0)`）。CLI `serve` 模式无托盘。窗口初始 `visible: false`，setup 里先 `maximize()` 再 `show()` 避免启动闪烁；子进程（netsh/ipconfig/插件）统一走 `netinfo::silent_command()` 加 `CREATE_NO_WINDOW` 防弹 cmd 黑窗。
12. **单实例 + 启动方式**（模块 `single.rs`）：GUI **只允许一个实例**——用命名互斥体 `AgentGatewayGuiSingleton` 判重，第二个实例通过命名事件 `AgentGatewayGuiActivate` 通知**已有实例**显示窗口后自己退出（不许外部用原生 `ShowWindow`——Tauri 内部可见性状态会失配，导致窗口之后 hide 不掉；必须由已有实例走 `run_on_main_thread` + Tauri `show()`）。启动方式由 `gui.start_minimized` 配置（默认 `true` = 仅托盘不弹窗），「设置」页可切换仅托盘/显示窗口。
13. **版本与自更新**（模块 `updater.rs` + `tray_update.rs`，`build.rs` 注入 `AGENT_BUILD_TS` + `AGENT_TZ_OFFSET`）：
    - **版本号 = `0.0.<编译时间>`**（`yyyymmddhhmmss` **编译机本地时间**——build.rs 算好本地时间字符串直接注入 `AGENT_BUILD_TS`（unix 秒另注入 `AGENT_BUILD_UNIX` 供「更新」页显示、`AGENT_TZ_OFFSET` 供旧格式兼容换算），运行时不再换算，与文件属性/直观时间一致，勿改回 UTC 或 unix 秒），每次编译自动变化；`--version`、serve 横幅、`/health`、托盘菜单与 tooltip、GUI「更新」页、Windows 文件/产品版本都显示它（如 `0.0.20261205012151`）。**build.rs 必须写 `cargo:rerun-if-changed=../ui`**：一旦声明 rerun-if-changed，cargo 就不再盯全包；UI 是纯静态目录（无构建步骤），不列的话只改 `ui/` 重编时时间戳不变——自更新器按编译时间戳比新旧，同时间戳的"新包"被判成"不是新版本"，托盘菜单永远不变「重启更新版本」（表现为"有更新包但点重启没反应"）。编译标记常量 `BUILD_STAMP = "agent-build-ts=<编译时间>"` 必然以明文存在于 exe（release 的 `env!()` 纯字面量搜不到键名），自更新器靠它读新旧 exe 的编译时间比较版本（14 位本地时间数字单调递增，10 位旧 unix 秒格式天然小于它，新旧混存比较仍成立）。**build_ts() 必须过 `black_box` 再解析**：release 的 LLVM 会把 strip_prefix+parse 常量折叠，字符串照样进不了二进制（只过链接器那一关不够）。**Windows 资源版本**（右键属性→详细信息）：build.rs 用 `TAURI_CONFIG` 环境变量把动态版本合并进 tauri 配置，文件版本/产品版本 = `0.0.<编译时间>`（`tauri.conf.json` 与 `Cargo.toml` 的 `version` 都是 `0.0.0` 占位，勿改回静态版本）。
    - **文件名约定（常驻文件在启动目录，`~/.agent-gateway/` 下不允许出现任何 exe）**：所有 exe 都在**启动目录**（快捷方式指向的 `agent.exe` 所在处，通常是 `target/release`）。`agent.exe`（不带版本号，cargo 产物）= **启动入口**：启动后自搬迁成带版本号副本常驻、自身立即退出，cargo 重编译只写它、永不碰运行中的文件。`agent-0.0.<编译时间>.exe`（带版本号）= **常驻运行版本 = 更新包**（postbuild 产物直接常驻，更新时直接 spawn，不再复制第三份）。「更新并重启」：刷新入口 `agent.exe` = 新版本（被锁则改名 `.old` 腾路径，复制失败不阻断）→ 直接 spawn 候选包 → 退出；旧常驻文件运行中被锁删不掉，新进程下次启动按「编译时间更旧」清理。运行版本不带版本号时（入口搬迁失败的兜底）保留旧流程：改名 `.old` → 候选复制为 `agent.exe` → 删候选 → spawn。
    - **编译不用强杀进程**：release 构建以入口 `agent.exe` 启动时**自搬迁**（`relocate_out_of_target()`）——同目录复制自身为 `agent-0.0.<自身ts>.exe` 再 spawn 常驻（透传原参数 + `--restart-wait-ms 1200 --from <入口exe>`），运行中的进程不占用 cargo 产物；目标副本已存在且被锁（同版本实例在跑）则直接 spawn 已有副本。从旧版运行目录（`~/.agent-gateway/app/agent.exe`）被旧版更新器拉起时按 `--from` 目录自愈回启动目录。debug（`tauri dev`）不搬迁。`--from` 带版本号**不能删**（新约定它就是常驻文件）——`main.rs` 里「启动来源带版本号则删除」的旧逻辑已移除。
    - **旧运行目录清理**：`cleanup_old_files()` 启动时先跑 `cleanup_legacy_app_dir()`——把旧 `~/.agent-gateway/app/update-scan.json` 迁到 `~/.agent-gateway/` 根（状态文件新家），删掉 `app/` 下所有 `agent*.exe`，目录空了才 `remove_dir`（静默失败，下次启动再试）；`remember_scan_dir` 拒绝记录 app 目录。墓碑匹配放宽为 `agent*` 且含 `.old`/`.tmp`（旧版只认 `agent.exe.old*`，认不出带版本号 exe 的墓碑）。
    - **更新来源**：`Config.update = {url, local_dir}`（**设置**页「更新包来源」卡片）——`url` 为新 exe 下载地址（留空只扫本机），`local_dir` 为额外扫描目录；扫描范围 = exe 目录 + 启动来源目录 + 历史记录目录（`update-scan.json`）+ 配置目录。本地有新产物优先用本地；下载走 120s 超时 + 临时文件 + 编译标记校验，**校验通过后改名落盘为规范的 `agent-0.0.<编译时间>.exe` 更新包**（exe 同目录）——不能用临时文件交差（`.tmp` 被本地扫描排除、被启动清理删掉，否则「检查更新」下载过后点「重启更新版本」还得再下载一遍）。
    - **入口**：左侧「更新」菜单（版本号 + 编译时间 + 操作系统/架构/程序文件 + **复制诊断信息**（版本/系统/架构/路径/时间打包进剪贴板，提交 bug 一键粘贴；`navigator.clipboard` 失败回退 `execCommand`）+ 检查更新 / 更新并重启 / 重启应用，命令 `get_version`（返回 `os`/`arch`/`app_exe`，Windows 从注册表 `HKLM\...\CurrentVersion` 读 ProductName/DisplayVersion/CurrentBuild）/ `check_update` / `apply_update` / `restart_app`）；托盘菜单含**版本号项（只读）**/「检查更新」/「重启(更新版本)」——**动态文案**：启动时后台静默检查一次更新，发现新版本菜单项变「重启更新版本」（点击=安装并重启），没有则保持「重启」（点击=普通重启应用）；「检查更新」点完也会按结果刷新该项。托盘动作走后台线程，Windows 消息框提示结果。`cleanup_old_files()` 在启动时清理 `.old` 墓碑、下载临时文件与已消费/过期的带版本号产物（编译时间更新的更新包保留）。**更新/重启前必须等托盘图标隐藏完成再退进程**：`run_on_main_thread` 只是投递消息，紧跟 `std::process::exit` 会抢在隐藏执行前杀进程，留下"幽灵图标"（鼠标扫过托盘才消失）——用 channel 等隐藏回调跑完，再走 `AppHandle::exit(0)` 让 Tauri 清理资源。
    - **模型批量测试**：提供商模型表格工具行「批量测试」按钮——对过滤后的可见行逐个发最小对话请求（`server::test_models`，命令 `test_models`，单模型 30s 超时），**有效=行绿色、无效=行红色**（`model-test-ok`/`model-test-fail`），结果写回「有效」列（记得保存），行 title 带错误详情。
    - **路由弹窗编辑**：路由的新增/编辑与 AI 提供商一致走弹窗（`openRouteModal`，表单 `buildRouteFormInto` 与卡片共用）——「添加路由」「添加安全分类器路由」都先 push 占位再弹窗，取消不留空卡片；折叠卡片的名称单击直接打开编辑弹窗。

## 技术约束

- Rust + Tauri 2；无官方 Rust SDK，协议层全部手写 HTTP（reqwest）+ SSE 解析。
- 前端无构建步骤（纯 HTML/CSS/JS + `withGlobalTauri`）。
- Anthropic 新模型上强制 `tool_choice: any/tool` 会 400，需按配置降级为 auto。
- 模块划分：`config.rs`（配置/上游/路由/插件定义）、`protocol.rs`（协议枚举 + 归一化表示）、`translate.rs`（四协议 ↔ 归一化互转）、`stream.rs`（SSE 解析与渲染）、`server.rs`（axum 路由 + 透传/翻译）、`plugin.rs`（插件进程管理）、`logfile.rs`（按天切分日志 + 保留 10 天）、`clientcfg.rs`（客户端配置文件写入/备份/还原）、`tray.rs`（系统托盘图标 + 关闭窗口隐藏到托盘）、`single.rs`（单实例互斥体 + 唤起事件）、`netinfo.rs`（客户端 IP / SSID 探测）、`updater.rs`（自更新：自搬迁/扫描/换文件/清理）、`tray_update.rs`（托盘更新动作）、`main.rs`（CLI/GUI 入口）。
- 每次改完必须 `cargo check` 清零警告，再 `cargo test`、`npm run build` 验证。
- **windows-arm64 安装包只能在 CI 出**（本地装不了 VS ARM64 组件——静默安装要求提权且本机装不上，1603）：x64 runner 交叉编译应用后直接 `--bundles nsis --target aarch64-pc-windows-msvc` 出包——NSIS 安装器 target 固定 x86-unicode（与应用目标无关，ARM64 Windows 上仿真运行），模板 `${ARCH}` 取**应用目标架构**（arm64 → SetRegView 64 / ProgramFiles64），产物 `linx-agent_<ver>_arm64-setup.exe`。`postbuild.mjs --setup <setup路径> [版本来源exe]`——交叉编译时必须显式传版本来源（免安装包在 `target/<triple>/release/`，默认只找 `target/release/`）。

## 工作规则

- 提交 issue/PR/评论前必须用户明确确认，故障恢复后重试也不例外。
- **文件改动一定要打版**：任何代码/配置文件改动（Rust、`ui/`、脚本等）完成后，必须执行 `npm run build` 打版生成带版本号的更新包（`agent-0.0.<编译时间>.exe`），不能只改文件不打版。
- **GitHub Actions 打版闭环**：每次代码提交推送到 main 后，必须监控打版进度（`.github/workflows/release.yml`，推 main 即触发，6 平台矩阵：windows-amd64/windows-arm64/macos-arm64/macos-x64/linux-amd64/linux-arm64）——**任意平台打版失败立即处理，不等 6 平台一起跑完**：拉失败 job 日志定位原因，修复后再次提交推送（推送本身自动触发新一轮打版），循环到全绿、Release 发布成功为止。本地 gh 令牌无 scopes，查 Actions 用 git 凭据调 API（`git credential fill` 取 token + `curl api.github.com`）。**监控必须盯 jobs 级别**：轮询 run 的 `jobs` 列表（约 90s 一次），任何 job 一变 failure 立即报警处理——只盯 run 整体 status 会在 run 进行中漏掉已失败的 job（表现为"有平台失败了但监控一直沉默"）；单测/检查类失败多见于非 Windows 平台（本地是 Windows，写死 `.exe` 等平台差异只在 CI 暴露）。
