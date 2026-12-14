# agent 网关路线图

> 生成于 2026-12-13。基于对市面主流网关（LiteLLM、one-api / new-api / One Hub、Portkey、Cloudflare AI Gateway、Helicone、Higress、OpenRouter）与同类桌面网关 [Magpie](https://github.com/yetone/magpie) 的功能调研。

## 定位锚点

**单机/局域网桌面网关**，服务 AI 编程客户端（Claude Code / Codex / DeepSeek harness / OpenCode）。取「与现有架构贴合、单机场景真用得上」的功能交集。SaaS 化能力（多租户、支付、兑换码、订阅池化）明确不做（见文末）。

### 已有底盘（本路线图不重复列入）

- 四协议互通（Anthropic / OpenAI / OpenAI Responses / Gemini，含流式、工具调用、多模态）
- 多目标顺序容灾路由 + 主路由回退
- 条件路由：模型/前缀/协议/请求头/客户端 IP/SSID/图片条件
- 安全分类器（特殊路由，三态 verdict + uncertain 人工确认闭环）
- 进程级插件系统（JSON Lines，语言无关，可接管转发/前置变换）
- 客户端一键接入 / 备份 / 还原（clientcfg）
- 托盘常驻、配置热重载、自更新、发布路由为模型

---

## 里程碑 1 — 看得见花销（用量与成本）🎯 快赢

| # | 功能 | 对标 | 落点 | 规模 |
|---|---|---|---|---|
| 1.1 | 强制流式 usage：OpenAI 系上游出站补 `stream_options.include_usage`，流式请求也拿准 tokens | one-api、Magpie | `translate.rs` / `stream.rs` | S |
| 1.2 | 模型价格表：`model_meta` 加输入/输出单价（每百万 token），内置常见默认价，支持自定义 | LiteLLM 价格库、Magpie（美元/人民币） | `config.rs` + 模型表格加列 | S |
| 1.3 | 用量记账：完成请求落轻量记录（时间/密钥/模型/上下文占用/tokens/缓存读写/耗时/成本），内存环形+落盘，CLI 也记 | Magpie 会话记录、Helicone | `server.rs` 记账点 | M |
| 1.4 | 统计面板：日志页「用量」tab，按天/密钥/模型聚合 + 成本列 + 上下文占用 | Magpie Insights、new-api 仪表盘 | `ui/app.js` | M |
| 1.5 | OTLP 导出（可选）：用量走标准协议吐给外部观测平台 | Magpie、Helicone | 设置页开关 + 导出器 | S |

> 依赖：1.3 ← 1.1/1.2；1.5 ← 1.3。本里程碑产出是 2.4/2.5 配额与限流的数据地基。

## 里程碑 2 — 密钥治理（从「能进门」到「管得住」）

| # | 功能 | 对标 | 落点 | 规模 |
|---|---|---|---|---|
| 2.1 | 密钥过期时间：过期 401，表格标红 | one-api 令牌 | `config.rs` + 鉴权中间件 | S |
| 2.2 | 密钥模型/路由白名单 | one-api、LiteLLM | 鉴权后校验模型 | S |
| 2.3 | 密钥 IP 白名单：复用路由的 IP/CIDR/通配匹配器 | one-api | `netinfo.rs` 复用 | S |
| 2.4 | 按密钥限流 RPM/TPM：滑动窗口超限 429 | Cloudflare、One Hub | `server.rs` 中间件 | M |
| 2.5 | 按密钥配额周期：日/周/月 token 与费用限额，耗尽 429 带余量提示（局域网给每台设备发独立 key 的场景） | Magpie 局域网共享限额 | 依赖 1.3 账本 | M |

## 里程碑 3 — 上游调度增强

| # | 功能 | 对标 | 落点 | 规模 |
|---|---|---|---|---|
| 3.1 | **分流策略 + 会话粘性**：`RouteTarget` 加 `strategy`（顺序=现状兼容 / 权重轮转 / **会话粘性**——同一会话在 prompt cache TTL 内粘住同一目标，Claude Code 缓存命中直接省钱） | one-api/new-api 权重、Magpie 路由组+会话粘住 | `expand_route_targets` + 会话指纹 | L |
| 3.2 | 上游多 key 轮换：`api_keys: Vec`（兼容单 key），401/429 自动换下一个 | new-api、Magpie 多账号切换 | `config.rs` + 请求层 | S |
| 3.3 | 定时测活自动禁用：后台复用「批量测试」探活，连续失败自动 `valid=false`，恢复自动启用，来源标「自动」 | one-api 成功率禁用渠道 | 后台线程 | M |
| 3.4 | 告警 webhook：上游禁用/恢复、配额耗尽、密钥过期前提醒 | one-api + Message Pusher、Magpie 重置提醒 | 设置页 + reqwest | S |

## 里程碑 4 — 缓存与中间件

| # | 功能 | 对标 | 落点 | 规模 |
|---|---|---|---|---|
| 4.1 | 精确缓存：`(model, messages, tools)` 哈希为 key，TTL+LRU 落盘；流式整段 SSE 重放 | Cloudflare、Higress、Portkey | `server.rs` 入出口挂钩 | M |
| 4.2 | **轻量内置中间件**：不走子进程的请求级钩子——system-prompt 注入、param-override、model-map、think-tags 清理；现有进程级插件保留做重活 | Magpie 网关中间件 | `server.rs` 管道 + 设置页 | M |
| 4.3 | 语义缓存（远期）：相似问题命中，等扩展端点有 embedding 后再议 | Portkey、Higress | — | L |

## 里程碑 5 — 隐私与安全增强

| # | 功能 | 对标 | 落点 | 规模 |
|---|---|---|---|---|
| 5.1 | **隐私脱敏**：本机正则识别密钥/私钥/邮箱/证件号（可后接本地小模型），出站替换占位符、回站还原；**Mask / Warn / Block 三策略**；脱敏失败 503 而非原样发出；审查页逐条检查 | Magpie（比 Portkey PII 更具体，可直接借） | 新模块 `mask.rs` + 设置页 | M |
| 5.2 | 提示注入检测：对入站工具结果/网页内容做模式匹配告警 | Portkey Guardrails | 分类器路由旁 | M |
| 5.3 | 输出内容过滤：分类器动作扩展到响应侧 | Higress 双向过滤 | 现有分类器扩展 | M |

## 里程碑 6 — 生态与易用性（按需排序）

| # | 功能 | 对标 | 规模 |
|---|---|---|---|
| 6.1 | **配置导入**：从现有 Claude Code / Codex / OpenCode 配置反向读入，初始化网关上游与客户端绑定（降低上手门槛） | Magpie 导入 | S |
| 6.2 | **Profiles**：全部客户端配置存成方案（如「日常」「省钱」），一键整体切换，还原点复用现有备份机制 | Magpie Profiles | M |
| 6.3 | MCP 网关：把 MCP server 挂网关，统一鉴权 + 调用审计 | LiteLLM、Portkey、Higress | L |
| 6.4 | 扩展端点：`/v1/embeddings`、`/v1/rerank`、images、audio 透传/翻译 | new-api 全套 | M/L |
| 6.5 | 意图/复杂度自动路由：小模型逐轮判定，测试走强模型、简单问题走便宜模型 | LiteLLM Auto Router、Magpie | L |
| 6.6 | 提示词模板管理与网关侧注入 | Portkey、Helicone | L |
| 6.7 | 备份同步：配置 WebDAV / S3 / GitHub 加密备份 | Magpie | S |

---

## 执行顺序建议

1.1 → 1.2 → 1.3 → 1.4（记账地基，一个迭代见效）→ 2.1 / 2.2 / 2.3（三个小改动捆一批）→ 3.2 → 2.4 / 2.5 → 3.1（会话粘性是差异化重点）→ 4.1 / 4.2 → 3.3 / 3.4 → 5.1 → 6.1 / 6.2 → 其余按需立项。

## 明确不做（与单机桌面定位冲突）

- **SaaS 运营向**：用户体系 / OAuth 登录 / 支付 / 兑换码 / 多租户倍率
- **订阅池化与每日预热**：需各订阅 OAuth 逆向，维护成本极高（Magpie 专属玩法）
- **影子流量 / A-B 测试 / 暗启动**：企业级场景，单机无需求
- **trace 回放 playground**：客户端工具自带，不重复造
- **TUI / Web UI / Docker 多形态**：GUI + CLI + 托盘已覆盖单机定位
- **Web 搜索注入**：客户端侧 MCP 已能解决

## 参考资料

- [LiteLLM](https://github.com/BerriAI/litellm) — 统一 SDK + 代理，路由/回退/虚拟密钥/guardrails
- [one-api](https://github.com/songquanpeng/one-api) — 渠道管理、令牌细控、倍率计费
- [new-api](https://github.com/QuantumNous/new-api) — one-api 增强：权重、任务插件、扩展端点
- [One Hub](https://github.com/MartialBE/one-hub) — 渠道代理、Prometheus、按次收费
- [Portkey Gateway](https://github.com/Portkey-AI/gateway) — 护轨、缓存、条件路由、MCP 网关
- [Cloudflare AI Gateway](https://developers.cloudflare.com/ai-gateway/) — 缓存、限流、分析
- [Helicone](https://github.com/Helicone/helicone) — 观测、成本追踪、prompt 管理
- [Higress](https://higress.io/en/) — AI 代理、token 限流、内容安全、语义缓存、MCP 市场
- [OpenRouter](https://openrouter.ai/docs/faq) — 模型变体后缀路由、fallback、BYOK
- [Magpie](https://github.com/yetone/magpie) — 同类本地桌面网关：订阅池化、路由组+会话粘性、隐私脱敏、中间件、Profiles
