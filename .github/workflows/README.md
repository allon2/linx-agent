# Linx Agent 网关 × GitHub Actions(方案 A / 方案 B)| Linx Agent Gateway on GitHub Actions (Plan A / Plan B)

**中文** | [English](#english--linx-agent-gateway-on-github-actions-plan-a--plan-b)

---

## 中文

在 GitHub 的 issue / PR 里让 AI 审代码、修 bug、回答问题——模型请求走
Linx Agent 网关转发到你配置的第三方上游。网关就在 workflow 的 job 里启动,
全程 `127.0.0.1`,无需公网暴露、无需自托管 runner。

```
issue/PR 里 @linx(或手工触发)
   → workflow 启动 → job 内启动网关(serve 模式)
      → claude-code-action / 自研脚本 发请求到 127.0.0.1:8787
         → 网关按配置翻译协议(Anthropic ↔ OpenAI 等)
            → 第三方上游 API
```

## 两个方案怎么选

| | 方案 A(`linx-review.yml`)<br>claude-code-action | 方案 B(`linx-ask.yml`)<br>自研轻量问答 |
|---|---|---|
| 能力 | **完整 Claude Code**:可读写文件、跑命令、跨轮对话、自动修 bug 提交 | **单轮问答**:只读上下文回答,不改文件 |
| 实现成本 | 纯配置,官方 Action 维护 | 自研 ~150 行,行为完全可控 |
| 适合 | 「修一下这个 bug」「重构这个模块」「审这个 PR」 | 「这个报错什么原因」「概括这个 issue」 |
| 依赖 | `anthropics/claude-code-action@v1` | 无 |

两个方案**可以同时启用**,触发方式相同、互不冲突(并发组分开)。

---

## 一次配好:Secrets(两方案通用)

仓库 **Settings → Secrets and variables → Actions**,在 **Secrets** 页加:

| Secret 名 | 必填 | 说明 | 示例 |
|---|---|---|---|
| `LINX_UPSTREAM_BASE_URL` | ✅ | 第三方上游根地址(不带 `/v1`,网关自己拼) | `https://api.deepseek.com` |
| `LINX_UPSTREAM_API_KEY` | ✅ | 第三方上游密钥 | `sk-...` |
| `LINX_GATEWAY_KEY` | 建议 | 网关鉴权密钥(自定随机串,客户端凭它过网关) | `gw-9f8e7d6c...` |

可选(同页 **Variables** 页加,不是 Secrets):

| 变量名 | 说明 | 示例 |
|---|---|---|
| `LINX_UPSTREAM_MODEL` | 上游模型名。**建议配置**:配了之后,不管客户端请求什么模型名(claude-* 等),网关都改写成它发给上游 | `deepseek-chat` |
| `LINX_ASSIGNEE` | 指派触发用的机器人账号名(不配默认 `linx-bot`) | `linx-bot` |

> 密钥安全:网关配置文件里密钥只写 `${LINX_GATEWAY_KEY}` / `${LINX_UPSTREAM_API_KEY}`
> 占位符,网关加载配置时从环境变量展开(composite action 自动处理),
> 密钥明文**不会出现在代码、配置文件或日志里**。

---

## 触发方式(两方案相同)

### 1. 手工触发(不需要任何关键词)

仓库 **Actions** 页 → 选 **Linx Review**(方案 A)或 **Linx Ask**(方案 B)
→ **Run workflow** → 在 `prompt` 框里填指令 → 运行。

方案 A 示例 prompt:`检查 src-tauri/src/config.rs 里的 expand_env,指出潜在问题`
方案 B 示例 prompt:`用一段话概括这个仓库是做什么的`

- 方案 A 手工触发时 Claude 直接执行 prompt(没有 issue 上下文),可以用 `gh`
  命令自助查 issue/PR(如「看一下 #12 的讨论然后修复」)。
- 方案 B 手工触发时回答只打印在 job 日志里(没有 issue 可回贴)。

### 2. 评论触发(@linx)

在 issue / PR / PR review 评论里写以 `@linx` 开头(或包含)的评论:

```
@linx 这个测试为什么挂了?帮我修一下
```

方案 B 只需要问答时:

```
@linx 这个报错是什么原因?
```

- 评论里**必须包含 `@linx`** 才会触发(大小写不敏感),其他普通评论不会。
- 方案 A 会读完整对话上下文(包括之前的评论),可以多轮追问。
- 方案 B 只取本条评论 `@linx` 后面的文字作为问题,单轮回答。

### 3. 指派触发(不需要关键词)

把 issue **指派给机器人账号**(`LINX_ASSIGNEE`,默认 `linx-bot`)即触发:

- 方案 A:分析 issue 并直接动手修(能修就修,会提交/发 PR)。
- 方案 B:分析 issue 并回一条建议评论(不动文件)。

> 账号名随意——可以是 GitHub App 的 bot 账号,也可以是你自己的小号;
> 只要 `LINX_ASSIGNEE` 配的和被指派人一致就触发。**指派给别人不触发**。

---

## 方案 A 使用指南(claude-code-action)

### 前置

1. Secrets 配好(见上表)。
2. 无需其他安装——workflow 引用仓库内的 `.github/actions/start-gateway`
   复合 action 启动网关,然后调官方 `anthropics/claude-code-action@v1`。

### 典型用法

**手工跑一次性任务:**

Actions → Linx Review → Run workflow →

```
把 README.md 翻译成英文并直接提交(单独一个 commit)
```

**issue 里 @linx:**

```
@linx 复现 issue 里描述的步骤,定位根因后修复,并补一个回归测试
```

Claude 会:checkout 代码 → 读 issue → 分析 → 改文件 → 跑测试 → 回评论
说明改动。若它发了 commit,PR 里会自动出现。

**PR 审查:**

在新 PR 的评论里:

```
@linx 审查这个 PR,重点看并发安全和错误处理
```

### 行为细节

| 细节 | 说明 |
|---|---|
| 模型名 | 传给 claude-code-action 的是 `LINX_UPSTREAM_MODEL`(没配则 `claude-sonnet-5-5`);若配了模型名,网关路由目标会把它改写成上游模型 |
| 鉴权链 | claude-code-action 以 `LINX_GATEWAY_KEY` 为 API key 请求网关;网关校验后用 `LINX_UPSTREAM_API_KEY` 请求上游 |
| 超时 | job 上限 30 分钟;上游超时由网关配置控制(默认 600 秒) |
| 并发 | 同一 issue/PR 连续 @linx 只跑最新一轮(旧的自动取消) |
| 权限 | workflow 声明 `contents: write`(能提交)、`issues/pull-requests: write`(能评论) |

### 常见问题

**Q: 回答说「API key 无效」/ 网关 401?**
`LINX_GATEWAY_KEY` 的 Secret 值和 claude-code-action 拿到的不一致——检查
Secret 名拼写(ACTION 里引用的是 `secrets.LINX_GATEWAY_KEY`)。

**Q: 网关健康检查过了,但上游一直超时?**
第三方上游地址配错(带了 `/v1` 后缀?)或密钥无效。先在本地用同样配置
跑一次 `linx-agent serve` 验证上游连通,再回 CI。注意:**上游必须能从
GitHub runner 公网访问**——内网/专线 API(如公司内网服务)在托管 runner
上不可达,这种情况只能用自托管 runner。

**Q: 想换上游协议(如 Anthropic 原生上游)?**
编辑 `linx-review.yml` 里 start-gateway 的 `upstream_protocol` 输入:
`openai` / `anthropic` / `responses` / `gemini` 任选。

---

## 方案 B 使用指南(自研轻量问答)

### 前置

Secrets 同方案 A(见上表)。无其他依赖。

### 典型用法

**issue 里快速提问:**

```
@linx 这个 issue 里描述的现象和 #42 是同一个根因吗?
```

**PR 里问设计:**

```
@linx 为什么这里用轮询而不是事件通知?
```

**手工触发做仓库问答:**

Actions → Linx Ask → Run workflow → `概括 src-tauri 的模块划分和职责`

回答在 job 日志里(手工触发没有 issue 可贴)。

### 上下文里有什么

方案 B 自动拼接(单条 prompt,总量截断防爆炸):

- issue 或 PR 的标题 + 正文
- 该 issue/PR 最近 5 条评论(最多 4000 字符)
- 最近 10 条 commit 标题(最多 1000 字符)
- 你的问题(评论里 `@linx` 之后的文字)

**没有**文件内容——它不读仓库文件,只看 issue/PR/commit 元数据。
要读文件、改文件,用方案 A。

### 行为细节

| 细节 | 说明 |
|---|---|
| 协议 | 请求发网关的 `/v1/messages`(Anthropic 协议),网关自动翻译成上游协议 |
| 回答 | 提取响应里所有 text 块拼接,原样贴回 issue/PR(不包代码块) |
| 超时 | job 上限 10 分钟;网关请求失败会打印响应体便于排错 |
| 权限 | `contents: read`(只读代码)+ `issues/pull-requests: write`(回评论) |

### 常见问题

**Q: 回贴的回答是空的?**
上游返回了空 content(有些模型在 max_tokens 太小时只返回 thinking)。
调大 `linx-ask.yml` 里请求体的 `max_tokens`(当前 4096)。

**Q: 想加文件内容进上下文?**
编辑 `linx-ask.yml` 的「组装上下文」步骤,在 `context` 里加一段
`git show` / `cat` 输出即可(注意截断,单条请求太长会被上游拒)。

---

## 内部机制(排错用)

### composite action(start-gateway)做了什么

1. **下载**:`releases/latest/download/linx-agent-latest-linux-amd64.AppImage`
   (固定名,每次打版由 release.yml 用 `--clobber` 覆盖;私有仓库自动带
   GITHUB_TOKEN)。
2. **解压**:`./gw.AppImage --appimage-extract` → `squashfs-root/AppRun`
   (runner 无 FUSE,解压后直接跑二进制)。
3. **生成配置** `gw-config.json`(全占位符,含 JSON 语法自检):
   - 一个上游(`upstream_name` / `upstream_protocol` / `upstream_base_url`,
     密钥 `${LINX_UPSTREAM_API_KEY}`)
   - 一条兜底路由「默认转发」(所有模型 → 该上游;配了 `upstream_model` 则改写)
   - 网关密钥 `${LINX_GATEWAY_KEY}`(没配 gateway_key 则不校验)
   - 日志关文件落盘(ephemeral runner 没必要)
4. **启动**:`nohup squashfs-root/AppRun serve`(`LINX_AGENT_CONFIG` 指向生成的配置)。
5. **探活**:轮询 `/health`,最多 30 秒;进程退出立即失败并打 `gw.log`。

### 产物版本依赖

composite action 拉的是 **latest release** 的固定名产物,所以第一次用之前
必须至少有一轮打版成功(包含 `linx-agent-latest-*` 资产的那一轮,即本次
提交 e6df71a 之后的打版)。之后每次推 main 自动刷新该资产。

### 本地复现 CI 配置

```bash
LINX_GATEWAY_KEY=test LINX_UPSTREAM_API_KEY=sk-xxx \
LINX_AGENT_CONFIG=$PWD/gw-config.json ./squashfs-root/AppRun serve
```

---

## English | Linx Agent gateway on GitHub Actions (Plan A / Plan B)

Let an AI review code, fix bugs, and answer questions right in GitHub issues/PRs — model requests go through the Linx Agent gateway to your third-party upstream. The gateway starts inside the workflow job, everything stays on `127.0.0.1`: no public exposure, no self-hosted runner.

```
@linx in an issue/PR (or manual trigger)
   → workflow starts → gateway boots inside the job (serve mode)
      → claude-code-action / in-house script sends requests to 127.0.0.1:8787
         → gateway translates the protocol (Anthropic ↔ OpenAI etc.)
            → third-party upstream API
```

### Which plan to pick

| | Plan A (`linx-review.yml`)<br>claude-code-action | Plan B (`linx-ask.yml`)<br>in-house lightweight Q&A |
|---|---|---|
| Capability | **Full Claude Code**: reads/writes files, runs commands, multi-turn, auto-fixes bugs and commits | **Single-turn Q&A**: reads context only, never modifies files |
| Cost | Config only, maintained by the official action | ~150 lines in-house, fully controllable |
| Good for | "fix this bug", "refactor this module", "review this PR" | "what causes this error", "summarize this issue" |
| Dependency | `anthropics/claude-code-action@v1` | None |

Both plans **can be enabled together**; same triggers, no conflicts (separate concurrency groups).

### One-time setup: Secrets (shared by both plans)

Repo **Settings → Secrets and variables → Actions**, on the **Secrets** tab:

| Secret | Required | Description | Example |
|---|---|---|---|
| `LINX_UPSTREAM_BASE_URL` | ✅ | Third-party upstream base URL (no `/v1` suffix — the gateway builds paths itself) | `https://api.deepseek.com` |
| `LINX_UPSTREAM_API_KEY` | ✅ | Third-party upstream API key | `sk-...` |
| `LINX_GATEWAY_KEY` | Recommended | Gateway auth key (any random string; clients present it to the gateway) | `gw-9f8e7d6c...` |

Optional (on the **Variables** tab, not Secrets):

| Variable | Description | Example |
|---|---|---|
| `LINX_UPSTREAM_MODEL` | Upstream model name. **Recommended**: when set, the gateway rewrites whatever model name the client requested (claude-* etc.) to it | `deepseek-chat` |
| `LINX_ASSIGNEE` | Bot account for the assignment trigger (defaults to `linx-bot`) | `linx-bot` |

> Key safety: the gateway config file only contains `${LINX_GATEWAY_KEY}` / `${LINX_UPSTREAM_API_KEY}` placeholders, expanded from environment variables when the config loads (handled by the composite action) — plaintext keys **never appear in code, config files, or logs**.

### Triggers (same for both plans)

1. **Manual — no keyword needed**: Actions page → pick the workflow → **Run workflow** → fill in the prompt.
   - Plan A example: `检查 src-tauri/src/config.rs 里的 expand_env,指出潜在问题`
   - Plan B example: `用一段话概括这个仓库是做什么的`
2. **Comment — include `@linx`**: in an issue / PR / PR-review comment, e.g. `@linx 这个测试为什么挂了?帮我修一下`. Case-insensitive; ordinary comments without `@linx` never trigger. Plan A reads the full conversation (multi-turn follow-ups work); Plan B takes only the text after `@linx` in that one comment.
3. **Assignment — no keyword needed**: assign the issue to the bot account (`LINX_ASSIGNEE`, default `linx-bot`). Plan A analyzes and fixes directly; Plan B replies with a suggestion comment.

### Plan A usage (claude-code-action)

**Run a one-off task manually:**

Actions → Linx Review → Run workflow →

```
把 README.md 翻译成英文并直接提交(单独一个 commit)
```

**In an issue:**

```
@linx 复现 issue 里描述的步骤,定位根因后修复,并补一个回归测试
```

Claude checks out the code, reads the issue, analyzes, edits files, runs tests, and replies with a summary; any commits it makes show up as a PR.

Behavior details: model name = `LINX_UPSTREAM_MODEL` (fallback `claude-sonnet-5-5`); auth chain = claude-code-action presents `LINX_GATEWAY_KEY` to the gateway, gateway presents `LINX_UPSTREAM_API_KEY` to the upstream; job timeout 30 min; consecutive @linx comments on the same issue/PR cancel the older run; to switch upstream protocol edit `upstream_protocol` in the workflow (`openai` / `anthropic` / `responses` / `gemini`).

### Plan B usage (in-house single-turn Q&A)

**Ask in an issue:**

```
@linx 这个 issue 里描述的现象和 #42 是同一个根因吗?
```

**Manual repo Q&A:** Actions → Linx Ask → Run workflow → `概括 src-tauri 的模块划分和职责` (answer appears in the job log only).

What context it assembles (single prompt, truncated to stay sane): issue/PR title + body, last 5 comments (≤4000 chars), last 10 commit subjects (≤1000 chars), and your question. **No file contents** — it reads issue/PR/commit metadata only; use Plan A to read or modify files.

Behavior details: requests hit the gateway's `/v1/messages` (Anthropic protocol), translated automatically; all text blocks are joined and posted back as-is; job timeout 10 min; needs `contents: read` + `issues/pull-requests: write`.

### FAQ

**Q: "API key invalid" / gateway 401?**
The `LINX_GATEWAY_KEY` secret doesn't match what the client presents — check the secret name spelling.

**Q: Gateway healthy but the upstream keeps timing out?**
Wrong upstream address (did you add a `/v1` suffix?) or invalid key. Reproduce locally with the same config via `linx-agent serve` first. Note the upstream **must be reachable from GitHub runners over the public internet** — intranet-only APIs need a self-hosted runner.

**Q: Plan B posts an empty answer?**
The upstream returned empty content (some models return only thinking when `max_tokens` is small). Raise `max_tokens` (currently 4096) in `linx-ask.yml`.

### How the composite action works (for troubleshooting)

1. **Download**: `releases/latest/download/linx-agent-latest-linux-amd64.AppImage` (fixed name, overwritten with `--clobber` on every release; GITHUB_TOKEN attached automatically for private repos).
2. **Extract**: `./gw.AppImage --appimage-extract` → `squashfs-root/AppRun` (runners have no FUSE; the extracted binary runs directly).
3. **Generate config** `gw-config.json` (placeholders only, with a JSON syntax check): one upstream (`${LINX_UPSTREAM_API_KEY}`), one fallback route "默认转发" (all models → that upstream, rewritten to `upstream_model` when set), gateway key `${LINX_GATEWAY_KEY}` (no auth when empty), file logging off.
4. **Start**: `nohup squashfs-root/AppRun serve` with `LINX_AGENT_CONFIG` pointing at the generated config.
5. **Health check**: polls `/health` up to 30 s; fails fast with `gw.log` if the process exits.

The action pulls the **latest release**'s fixed-name asset, so at least one successful release (containing `linx-agent-latest-*`) is required before first use; every push to main refreshes it.

**Reproduce the CI config locally:**

```bash
LINX_GATEWAY_KEY=test LINX_UPSTREAM_API_KEY=sk-xxx \
LINX_AGENT_CONFIG=$PWD/gw-config.json ./squashfs-root/AppRun serve
```
