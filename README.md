# Linx Agent

A proxy gateway for large language models: connect to multiple upstream providers (Anthropic / DeepSeek / Gemini / any OpenAI-compatible endpoint) on the backend, and serve client tools such as Codex, Claude Code, and DeepSeek harness on the frontend. Runs headless on the command line, supports plugins, and writes daily-rotated logs.

**English** | [简体中文](README.zh-CN.md)

## Features

- **Multiple upstreams**: connect to several LLM providers at once; requests are routed by rules (Wi-Fi SSID / client IP / model prefix / exact name / client protocol / image presence / headers, with priorities). Providers, routes, and route targets can each be toggled **enabled/disabled** — disabled config is kept but skipped during routing.
- **Location-aware routing (Wi-Fi / IP)**: match conditions are re-evaluated on **every request** against the machine's current **Wi-Fi network** and the **client's IP** — carry the laptop from the office Wi-Fi to home/hotspot and the next request automatically takes the other route. No client reconfiguration, no manual switching.
- **Model metadata**: aliases (public name ↔ upstream name), context window, valid, free; `/v1/models` only exposes valid models from enabled providers, and routing also skips models marked dead.
- **Four-protocol interop**: automatic translation when the client protocol differs from the upstream protocol (request body, response body, streaming SSE, tool calls):
  - Anthropic Messages (`/v1/messages`)
  - OpenAI Chat Completions (`/v1/chat/completions`)
  - OpenAI Responses (`/v1/responses`)
  - Gemini generateContent (`/v1beta/models/{model}:{action}`)
  - When client protocol == upstream protocol, requests pass through untranslated.
- **Outbound proxy**: per-upstream proxy (`http://`, `https://`, `socks5://`, `socks5h://`), plus a global default; supports `${ENV}` interpolation.
- **Plugins**: external processes speaking JSON Lines over stdin/stdout — writable in any language; can take over upstream forwarding or transform requests.
- **CLI mode**: `linx-agent serve` runs windowless, with no web admin UI and minimal memory, reading config and forwarding directly; supports **config hot-reload** — saving from the GUI (or `POST /v1/gateway/config`) takes effect immediately (Windows named event + 2-second mtime polling fallback); `/health` exposes `config_mtime`/`last_reload`.
- **Routes published as models**: every ordinary route appears in `/v1/models` as `<route_prefix>/<route name>` (default prefix `Linx`); selecting the "route" in a client's /model menu sends requests through that route. Published entries (provider models / routes) are toggleable on the Settings page.
- **Safety classifier**: a special route kind (`kind: "classifier"`); keyword blocking, or three-state classification by a guard model (safe/unsafe/uncertain); on **uncertain, a human-confirmation loop** — replies with 【需要人工确认】+ a risk summary and waits for ok/no in the conversation; survives restarts.
- **System tray**: the GUI keeps a tray icon; clicking the window close button only **hides to tray** while the gateway keeps running; left-click restores the window, right-click menu offers Show Window / Check Updates / Exit.
- **Single instance**: only one GUI runs at a time; launching again just raises the existing window. Start mode (tray only / show window) is switchable on the Settings page; tray-only by default.
- **Versioning & self-update**: version = `0.0.<build time>`, changes on every build; the Update page and tray menu can check for updates and apply + restart in one click (local directory scan + URL download, with build-stamp verification).
- **Logs**: daily-rotated files (`gateway-YYYY-MM-DD.log`, JSON Lines), **10-day** retention by default with automatic cleanup; previous days are auto-gzipped (`gateway-*.log.gz`); CLI mode logs too.
- **Cross-platform**: Windows / macOS / Linux (Rust + Tauri 2).
- **Multilingual GUI**: Chinese / English switchable in the top bar (`ui/i18n.js`, extensible); on first run the default follows the **operating system language** (the choice persists in localStorage).

Memory footprint while resident in the tray (measured in Task Manager, ~40 MB):

![linx-agent in Task Manager: 39.4 MB memory](docs/memory-tray.png)

## Quick Start

```bash
# Generate a sample config at ~/.linx-agent/config.json
linx-agent init

# Edit the config (fill in upstream keys, or use ${ENV_VAR} interpolation)
# then start in command-line mode
linx-agent serve

# Or start the GUI (config editor + request log, gateway runs in the background)
linx-agent
```

### Command-line arguments

```
linx-agent serve            Run the gateway headless (no window, no admin UI)
linx-agent                  Start the GUI
linx-agent init             Generate a sample config
linx-agent client list      List client config file status
linx-agent client apply <client> [url] [key]    Write the gateway URL into a client's config (auto backup)
linx-agent client restore <client>             Restore from the latest backup
linx-agent --help / --version
  -c, --config <path>       Config file path (default ~/.linx-agent/config.json)
      --host <addr>         Listen address (default 127.0.0.1)
  -p, --port <port>         Listen port (default 8787)
```

Environment variables: `LINX_AGENT_CONFIG` (config path), `LINX_AGENT_HOST`, `LINX_AGENT_PORT` (legacy `AGENT_GATEWAY_*` names are still honored as fallback).

## Client integration

Besides setting environment variables by hand, you can use `linx-agent client apply` or the GUI's "Agent" page to write the gateway URL into these clients' config files (the original file is always backed up to `~/.linx-agent/client-backups/` first; restore via `linx-agent client restore` or the GUI):

| Client | Manual configuration |
|---|---|
| Claude Code | `ANTHROPIC_BASE_URL=http://127.0.0.1:8787` |
| Codex / DeepSeek harness | `OPENAI_BASE_URL=http://127.0.0.1:8787/v1` |
| OpenCode | `OPENAI_BASE_URL=http://127.0.0.1:8787/v1` (OpenAI-compatible) |
| Gemini clients | `http://127.0.0.1:8787/v1beta/models/{model}:generateContent` |

Client authentication: if local keys are configured, send any single valid key in `Authorization: Bearer` or `x-api-key`.

## AI bot on GitHub Actions (Plan A / Plan B)

Let an AI review code, fix bugs, and answer questions right in GitHub issues/PRs — the gateway itself runs inside the workflow job (`linx-agent serve` headless), and model requests stay on `127.0.0.1` throughout: **no public exposure, no self-hosted runner needed**:

```
@linx in an issue/PR (or manual trigger)
   → gateway starts inside the workflow job (serve mode)
      → requests to 127.0.0.1:8787
         → gateway translates the protocol → third-party upstream API
```

| | Plan A (`linx-review.yml`) | Plan B (`linx-ask.yml`) |
|---|---|---|
| Implementation | Official **claude-code-action** + gateway | Lightweight in-house script + gateway |
| Capability | **Full Claude Code**: reads/writes files, runs commands, auto-fixes bugs and commits | **Single-turn Q&A**: reads issue/PR/commit context only, never modifies files |
| Good for | "fix this bug", "review this PR", "refactor this module" | "what causes this error", "summarize this issue" |

**Triggers** (identical for both plans, no conflicts):

1. **Manual**: Actions page → pick the workflow → Run workflow → fill in the prompt — **no keyword needed**;
2. **Comment**: include `@linx` in an issue/PR comment (e.g. "`@linx why is this test failing`");
3. **Assignment**: assign the issue to the bot account (`LINX_ASSIGNEE`, default `linx-bot`) — no keyword needed either.

**Setup** (repo Settings → Secrets and variables → Actions):

| Type | Name | Description |
|---|---|---|
| Secret | `LINX_UPSTREAM_BASE_URL` | Third-party upstream base URL (e.g. `https://api.deepseek.com`) |
| Secret | `LINX_UPSTREAM_API_KEY` | Third-party upstream API key |
| Secret | `LINX_GATEWAY_KEY` | Gateway auth key (any random string) |
| Variable | `LINX_UPSTREAM_MODEL` (optional) | Upstream model name; when set, every request is rewritten to it |
| Variable | `LINX_ASSIGNEE` (optional) | Account name for the assignment trigger |

Key safety: the gateway config file contains only `${ENV}` placeholders, expanded from environment variables at load time (supported for `local_keys`/`api_keys` and upstream `api_key`) — plaintext keys never touch disk.

The workflow uses the in-repo `.github/actions/start-gateway` composite action to start the gateway (downloads the fixed-name release asset `linx-agent-latest-linux-amd64.AppImage` → FUSE-free extraction → generates config → polls `/health`).

The third-party upstream must be reachable from GitHub runners over the public internet; for intranet-only APIs use a self-hosted runner.

Full guide (typical usage, behavior details, FAQ, troubleshooting): [.github/workflows/README.md](.github/workflows/README.md).

## Configuration file

```jsonc
{
  "server": {
    "host": "127.0.0.1",
    "port": 8787,
    "api_keys": [],                 // legacy client keys, still honored (merged with local_keys)
    "local_keys": [                 // local key management: multiple named keys
      { "name": "claude-code", "key": "sk-local-xxx", "enabled": true }
    ],                              // any single enabled key authenticates; all empty = no auth
    "route_prefix": "Linx", // public-name prefix for routes published as models
    "publish_models": { "providers": false, "routes": true }, // what /v1/models publishes (routes only by default)
    "default_route": null,          // default route: Claude Code's startup default (apply writes ANTHROPIC_MODEL)
    "request_timeout_secs": 600,
    "max_retries": 2,
    "default_max_tokens": 8192,
    "relax_forced_tool_choice": true, // downgrade forced tool_choice to auto on newer models
    "proxy": null                    // global default outbound proxy, e.g. "http://127.0.0.1:7890"
  },
  "upstreams": [
    {
      "name": "anthropic",
      "protocol": "anthropic",      // anthropic | openai | responses | gemini
      "base_url": "https://api.anthropic.com",
      "api_key": "${ANTHROPIC_API_KEY}",
      "models": ["claude-opus-5-5"],
      "default_model": "claude-opus-5-5",
      "timeout_secs": 0,            // 0 = use global
      "plugin": null,               // plugin name when a plugin takes over forwarding
      "proxy": null,                // per-upstream proxy, overrides global
      "extra_body": {}              // extra fields merged into the request body
    }
  ],
  "routes": [
    {
      "name": "claude family",
      "match": { "model_prefix": ["claude-"] },
      "targets": [                       // multiple targets tried in order; legacy single-target upstream/model migrates automatically
        { "upstream": "anthropic", "models": ["claude-opus-5-5"], "enabled": true },
        { "route": "fallback route" }    // or reference another saved route (up to 4 levels deep)
      ],
      "master": null,                    // master route: fall back to its targets when all of this route's targets fail
      "enabled": true,                   // route-level enable/disable
      "priority": 0                      // higher wins; card order = match order
    }
  ],
  "plugins": [
    {
      "name": "my-plugin",
      "kind": "upstream",           // upstream = take over forwarding, transform = request transform
      "command": "python",
      "args": ["plugin.py"],
      "env": {},
      "timeout_secs": 120
    }
  ],
  // Safety classifier = special route: kind="classifier"; keyword hits block,
  // or the content is sent to a guard model for classification
  // {
  //   "name": "safety classifier",
  //   "kind": "classifier",
  //   "keywords": ["badword"],
  //   "action": "model",            // block | model
  //   "prompt": null,
  //   "targets": [{ "upstream": "guard", "models": ["llama-guard"] }]
  // },
  "logging": {
    "enabled": true,
    "keep_lines": 500,              // in-memory log lines in the GUI (not allocated in CLI)
    "file_enabled": true,
    "dir": null,                    // default ~/.linx-agent/logs/
    "retention_days": 10,           // daily retention, 10 days by default
    "log_bodies": false
  },
  "gui": { "start_minimized": true },   // start mode: tray only (true) / show window
  "update": { "url": null, "local_dir": null } // self-update sources: download URL + extra scan directory
}
```

Model name mapping: the GUI shows the model list as a table with six columns — **Model | Alias | Context length | Valid | Free | Selected**, all editable inline. Below the header there's a **filter box** (by model name/alias), a **Select all** button (only selects filtered rows), and a **Delete all models** button (with confirmation). Aliases live in `model_meta.alias` (legacy `"public name=upstream name"` entries in `models` migrate automatically). When a route matches the public name, the upstream's real model name is sent upstream; requests using the alias also match route rules written against the real model name prefix.

Context window: if the upstream's model-list endpoint returns it (Gemini `inputTokenLimit`, OpenRouter `context_length`, vLLM `max_model_len`), it fills in automatically on fetch; standard OpenAI endpoints don't return it, so fill it manually. Exposed to clients as `context_length` in `/v1/models`.

Free models: when the upstream list includes pricing (e.g. OpenRouter with `pricing.prompt/completion` both `"0"`), "Free" is checked automatically; you can also check it manually. Exposed as `free: true` in `/v1/models`.

Valid/Selected: models without "Valid" checked aren't exposed via `/v1/models`; each provider card has an **enable/disable** button in its top-right corner — disabled providers are skipped entirely during routing and expose no models. Provider cards are **collapsed by default**; **double-click the name** to expand, double-click again to collapse.

Routes: a route can have **multiple targets** (target = AI provider + model rewrite), added via "Add target". Targets are tried in order: when the current target fails (5xx/429) or its provider is disabled, the next target takes over automatically, giving multi-provider failover; if all targets fail, matching continues with the next route (or falls back to the **master route**'s targets). "AI provider" is a **dropdown** (enabled providers only); after picking one, "rewrite model" becomes a dropdown listing only that provider's valid models — "—" means no rewrite. Legacy single-target format (`upstream`/`model` fields) migrates automatically.

The target dropdown has two groups: **AI providers** and **Route references** — a route reference points at another **saved route** (its targets are expanded at runtime, not copied), up to 4 nesting levels; mutual references are skipped automatically to prevent loops. Route cards behave like provider cards: collapsed by default, double-click the name to expand.

**Order = failover/match order**: route cards are listed by priority, highest first (↑/↓ buttons in the card header, persisted immediately), and each target row also has ↑/↓ (earlier rows are tried first).

**Enable/disable switches**: providers, routes, and route targets each have a slide switch (on card headers it persists immediately; in the edit modal it edits a draft, written only on Save). Disabled routes are skipped entirely (direct prefix hits don't match either) and aren't published to `/v1/models`; disabled targets are skipped when expanded; disabled providers expose no models. Disabled cards/target boxes render semi-transparent.

**Routes published as models**: every ordinary route adds one entry `{id: "<route_prefix>/<route name>"}` to `/v1/models`, written into client model catalogs on apply — selecting the "route" in a client's /model menu sends requests through that route. Incoming requests carrying that public name bypass rule matching and hit the same-named route directly (prefix stripped). Prefix and published content (provider models/routes) are configured on the Settings page.

**Default route**: the "Default route" dropdown on the Claude Code card of the Agent page takes effect immediately — it writes `server.default_route` and sets Claude Code's `ANTHROPIC_MODEL` etc. to the route's public name, so Claude starts out going through that route (the auto-mode classifier model `CLAUDE_CODE_AUTO_MODE_MODEL` follows along, so bare-name classification requests aren't hijacked by other routes).

Beyond model name/prefix/protocol/headers, match conditions also support **where the request comes from** — the current Wi-Fi network and the client's IP. This is what makes routing *context-aware*: the same client, model, and request can take different upstreams depending on where the machine is right now, and routes are re-evaluated per request, so **switching Wi-Fi networks (or moving between IPs) switches upstreams automatically** — no client reconfiguration, no restart. Typical setups:

- **Office vs. home**: route "my-claude" matches Wi-Fi `Corp-Office` → internal gateway provider; a second route matches Wi-Fi `Home-5G` (or any non-office network) → public API provider. Close the laptop, go home, keep working — the gateway picks the right upstream for you.
- **By device**: LAN devices at `192.168.1.*` route to a local/self-hosted provider, everything else to the cloud.

| Condition | Description |
|---|---|
| Client IP | exact IP, CIDR (`192.168.1.0/24`), or wildcard (`192.168.1.*`), comma-separated; first segment of `X-Forwarded-For`. Pairs naturally with the LAN access URLs above — route other devices' traffic differently from this machine's own |
| Wi-Fi network | the SSID the machine currently connects to. In the GUI, click "Choose Wi-Fi networks…" and check from a probed list (visible + saved + currently connected) — no manual typing; netsh on Windows / networksetup on macOS / nmcli on Linux, results cached 10 seconds. **Re-probed per request** (10s cache), so joining a different network takes effect within seconds, no restart |
| Image condition | match only requests containing images, or only those without |

### Safety classifier

The safety classifier is **a special route** (`kind: "classifier"`) listed alongside ordinary routes on the Routes page. Each route card's header has a "route kind" dropdown to turn an ordinary route into a classifier (the Routes page also has an "Add classifier" button).

A classifier route carries:

- **Block keywords** (comma-separated): the request content hits any keyword (case-insensitive);
- **Action on hit**:
  - **Block directly**: returns 403, nothing is sent to any model;
  - **Send to a guard model**: the content is sent to a classifier model you designate (models suited to safety classification, e.g. Llama-Guard style), whose verdict decides allow / block / human confirmation (three states, see below). The guard model is designated in the route's **targets** (AI provider + model); multiple targets fail over in order;
- **Classification prompt** (built-in default when empty).

The verdict is **three-state** (`safe` / `unsafe` / `uncertain`; unrecognized answers are treated as uncertain):

- **safe** → allow, continue with later routes;
- **unsafe** → block, returns 403;
- **uncertain** → **human-confirmation loop**: execution pauses (no tool calls are issued) and a reply tagged `【需要人工确认】` plus a risk summary is returned per the request protocol; when the user replies `ok`/`no` in the conversation — ok/yes → allow, no/cancel → 403 block. Detection is stateless (message text contains the tag + the last user message is ok/no), so it survives restarts with no in-memory tables.

**Empty keywords = classification disabled**; requests go straight to ordinary routes. Classifier routes don't participate in ordinary forwarding; they're evaluated at request entry by priority, and hits are logged as `classifier_hit`.

The **"Safety classifier model"** dropdown on the Claude Code card (Agent page) designates a route (including a classifier route itself) or a provider model as the auto-mode classifier, effective immediately (writes the first classifier route's targets and syncs Claude Code's `CLAUDE_CODE_AUTO_MODE_MODEL`).

A legacy standalone `classifier` config block migrates automatically into a classifier route on load.

### Sensitive content

The **"Sensitive content"** tab in the left menu lists requests blocked by classifier routes. Each record includes:

- **Client IP (session)**: request origin, to trace which session triggered the block;
- **Route**: the classifier route that matched;
- **Action**: `direct block` or `sent to guard model`;
- **Time**: when the block happened;
- **Matched content**: the request text snippet that triggered the keyword (View details shows the full content).

Per-record actions:

- **View details**: modal with the full matched content and context metadata;
- **Delete one**: with confirmation, removed from the list immediately;
- **Clear all**: clears the whole list (in-memory display only; the daily file logs are untouched).

### Local key management

The **Local key management** card on the Settings page configures multiple named keys (`local_keys`: name + key + enable toggle) to hand out to different clients/devices. A client authenticates with **any single** valid key in `Authorization: Bearer` or `x-api-key` — the legacy `api_keys` (comma-separated) and enabled `local_keys` are merged for validation; all empty = no client authentication. Keys render masked in the GUI (`first4****last4`); masked values keep their original on save.

### Local access URLs

The **Local access URLs** card on the Settings page lists the gateway's current addresses:

- `http://127.0.0.1:<port>` — access from this machine;
- `http://<LAN IPv4>:<port>` — access from other devices on the LAN (set the listen address to `0.0.0.0`).

Each row has a "Copy" button; point `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` at any of them.

### Agent (client config management)

The "Agent" page writes the gateway URL into Claude Code / Codex / DeepSeek harness / OpenCode config files in one click:

| Client | Config file | Written content |
|---|---|---|
| Claude Code | `~/.claude/settings.json` | `env.ANTHROPIC_BASE_URL` + `env.ANTHROPIC_AUTH_TOKEN` + model mapping (`ANTHROPIC_MODEL`/`ANTHROPIC_SMALL_FAST_MODEL`/`ANTHROPIC_DEFAULT_OPUS/SONNET/HAIKU_MODEL` + `CLAUDE_CODE_AUTO_MODE_MODEL`) |
| Codex | `~/.codex/config.toml` | `[model_providers.agent-gw]` (toml_edit preserves comments) + top-level `model_provider` + a `model_catalog_json` model catalog (the codex daemon restarts automatically afterwards) |
| DeepSeek harness | `~/.dsh/settings.yaml` | `llm-pi-ai.providers.agent-gateway` (fetches the model list from the gateway; key via the `AGENT_GATEWAY_KEY` env var) |
| OpenCode | `~/.config/opencode/opencode.json` | `provider.agent-gateway` (npm: @ai-sdk/openai-compatible, static model mapping) |

On apply, the gateway's `GET /v1/models` is fetched first (entries = public name + owning provider) and written into each client's model catalog/mapping, so gateway models are selectable in client model pickers and distinguishable by provider; if the list can't be fetched, only the model writes are skipped — the gateway URL is still written.

The card also has two quick rows (**effective immediately on selection**): "Default route" (above) and "Safety classifier model" (Safety classifier section).

The original file is always backed up before writing; "Restore backup" writes back the latest backup (the current state is backed up first too). CLI equivalents: `linx-agent client list/apply/restore`.

### Data-flow diagram

The top of the Logs page shows the data-flow diagram: **port entry → classifier routes (optional, listing each classifier route's keywords/action) → routes → AI providers → model response**. The routes stage lists every actually-hit route (cards with match-condition and target summaries), the providers stage lists actually-called models, connected by Bézier curves; the path currently flowing is highlighted, historical paths are outlined faintly. The model-response log table sits below.

### Model batch test

The **"Batch test"** button in the provider model table's toolbar row: sends a minimal chat request to each visible (filtered) model in turn (30-second timeout per model), **valid = green row, invalid = red row**; results write back to the "Valid" column, with error details in the row tooltip.

### Auto-fetch models

On the "AI providers" tab in the GUI, after filling in the **URL** and **key**, clicking "Fetch models" calls the model-list endpoint for that upstream's protocol:

| Protocol | List endpoint | Auth |
|---|---|---|
| Anthropic | `GET {base}/v1/models` | `x-api-key` + `anthropic-version` |
| OpenAI / Responses | `GET {base}/v1/models` | `Authorization: Bearer` |
| Gemini | `GET {base}/v1beta/models` | `x-goog-api-key` (the `models/` prefix is stripped automatically) |

The fetch goes through that upstream's configured proxy. A `base_url` ending in `/v1`, `/v1beta` etc. is stripped before building the path (avoiding `/v1/v1/models`); OpenAI-compatible endpoints try `/v1/models`, `/models`, `/v1beta/models` in order.

Fetched models open a **model picker dialog**: filter by keyword, select all, check individual models — "Apply" writes only the checked ones. Existing alias mappings (`public name=upstream name`) are preserved. Keys support `${ENV}` interpolation.

The **URL is never rewritten** by the fetch: what you type is what gets saved. `/v1`, `/v1beta` suffixes are handled temporarily only while building the list endpoint; forwarding also recognizes existing version prefixes and never produces `/v1/v1/messages`.

### Protocol auto-detection

The "Auto-detect" button on an upstream card infers the protocol from **the URL + existing model names**:

- Model name `claude-*` → Anthropic; `gemini-*` → Gemini
- URL containing `generativelanguage.googleapis.com` / `aiplatform.googleapis.com` → Gemini; containing `anthropic` → Anthropic
- Everything else (the compatible-endpoint majority) → OpenAI-compatible

The result is written back into the protocol dropdown, and can still be changed by hand.

### Theme (skin)

Switch in the **Settings panel**: **Follow system** (default) → Light → Dark. The choice is stored in localStorage; when following the system, theme changes apply in real time.

### Background operation & memory footprint

The gateway is a resident process; both background forms have a small footprint:

- **GUI in tray** (default): clicking the window close button **destroys the WebView** (it is not minimized); the main process stays in the tray and keeps forwarding. Resident memory is about **40 MB** (measured 39.4 MB; it fluctuates slightly with the in-memory log buffer and concurrent requests; an open window additionally has the WebView renderer child process). Left-click the tray icon to recreate the window anytime.
- **CLI serve mode**: minimal-memory mode — no in-memory log buffer, no admin endpoints (`/v1/gateway/*`); even lighter than the GUI tray form.

## Plugin protocol (JSON Lines over stdin/stdout)

1. The gateway starts the plugin and handshakes: `{"type":"init", ...}` → the plugin replies `{"type":"ready"}`
2. **upstream plugin** (takes over forwarding):
   - receives `{"type":"request","id":"...","protocol":"...","method":"POST","path":"/v1/messages","url":"...","headers":{...},"query":{...},"body":"..."}` (body is a string; JSON requests are JSON strings)
   - replies `{"type":"response","id":"...","status":200,"headers":{...},"body":"..."}`
   - streaming: first `{"type":"stream","id":"..."}`, then one `{"type":"chunk","id":"...","data":"..."}` per line, finally `{"type":"end","id":"..."}`
3. **transform plugin** (request transform):
   - receives `{"type":"transform", ... normalized request ...}`
   - replies `{"type":"transformed", ... rewritten request ...}` or `{"type":"skip"}` (not handled)

Non-JSON stdout lines are ignored — plugins may print debug output freely; the last 20 stderr lines accompany plugin errors.

## Logs

- Directory: `~/.linx-agent/logs/` by default (change via `logging.dir`).
- Files: `gateway-YYYY-MM-DD.log`, rotated by UTC day, one JSON per line: `{"time":"...","level":"info","msg":{...}}`.
- **Next-day compression**: at each daily rotation (and at startup), plaintext logs from yesterday and older are automatically gzipped into `gateway-*.log.gz` and the originals removed (today's file stays plaintext); archives are decompression-verified — a corrupt archive never replaces the original. The Logs page still shows the tail of today's plaintext file.
- Retention: `logging.retention_days` (default 10). Expired files are deleted at startup and at each daily rotation (plaintext and archives alike).

## Versioning & self-update

- **Version = `0.0.<build time>`** (build machine's local time), changes on every build; shown by `--version`, `/health`, the tray menu, and the GUI's Update page.
- **Startup directory layout**: `linx-agent.exe` (no version suffix) = launcher entry; on start it relocates itself into `linx-agent-0.0.<build time>.exe` which stays resident, so cargo rebuilds only ever touch the entry file, never a running binary.
- **Update sources** (`update` config): `url` download address (120s timeout + build-stamp verification) + `local_dir` extra scan directory; a fresh local build wins over downloading.
- **Entry points**: the Update page in the left menu (version/OS/path info + copy diagnostics) and the tray menu ("Restart" becomes "Restart to update" when a new version is found).
- **Windows installer**: each release also ships `linx-agent-<version>-windows-amd64-setup.exe` (NSIS, installs to `%LOCALAPPDATA%\linx-agent`, no admin required). Running a newer setup over an existing install upgrades in place; user data in `~/.linx-agent/` is untouched. The installer is a distribution convenience only — self-update always goes through the portable exe.

## Development

```bash
npm run tauri dev    # dev/debug
cargo check          # compile check (must be warning-free)
cargo test           # unit tests
npx playwright test --project=chromium   # frontend tests (ui/tests)
npm run build        # release build (produces linx-agent.exe + linx-agent-0.0.<build time>.exe update package)
npm run build:setup  # also build the Windows NSIS installer (linx-agent-0.0.<build time>-setup.exe)
```

Modules live in `src-tauri/src/`: `config.rs` (config), `protocol.rs` (normalized representation), `translate.rs` (protocol translation), `stream.rs` (SSE), `server.rs` (gateway routing), `plugin.rs` (plugins), `logfile.rs` (logging), `clientcfg.rs` (client config writing), `tray.rs` (system tray), `single.rs` (single instance), `netinfo.rs` (network probing: client IP / Wi-Fi SSID / LAN address), `updater.rs` (self-update: self-relocation/scan/swap/cleanup), `tray_update.rs` (tray update actions), `main.rs` (CLI/GUI entry). The frontend is the static directory `ui/` (no build step), with copy centralized in `ui/i18n.js`.
