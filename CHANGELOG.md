# Changelog / 更新日志

All notable changes to Linx Agent are documented here, newest first.
本文记录 Linx Agent 的所有重要变更,最新在前。

格式基于 [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);版本号第三段为编译时间戳(`0.0.<yyyymmddhhmmss>`,每次编译自动变化),按数字比较新旧。
Format based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); the third version segment is the build timestamp (`0.0.<yyyymmddhhmmss>`, changes on every build) and versions are compared numerically.

---

## [Unreleased] - 2026-12-17

### EN

#### Fixed
- **"Load more" no longer freezes the app by reading entire log files** (log page): the button's backend command (`get_file_logs_before`) read both days' logs **in full** (`read_day_text` → String) and JSON-parsed every line — with `log_bodies` on, a single line carries the full request body (hundreds of KB), so a day's file reaches hundreds of MB (761 MB observed); one click meant a multi-second stall with a several-fold memory spike, freezing the whole app. The backend now has a streaming tail reader (`logfile::tail_day_lines`): it walks hour files newest→oldest and reads each **from the end in 512 KB chunks** (chunk-boundary split lines are carried over), stopping as soon as the requested count is satisfied — typically touching only the last 1–2 MB. The button also gives immediate feedback: it switches to "Loading…" and disables itself while the backend scans (no double-clicks), restoring on completion (new i18n key `logs_loading`). Cross-file ordering (newest batch first, e.g. `t1089..t1085` then `t999..t990`) is unit-tested.
- **Startup no longer shows "(Not Responding)"**: on launch the window was created and shown while the message pump hadn't started yet — everything between `show()` and the event loop's first pump accumulated as unprocessed messages, and Windows flagged the window "not responding". Three pieces of synchronous startup work made that window long: log maintenance (archiving the previous day's hourly files with gzip — seconds on multi-hundred-MB logs on the first start of a day), update-leftover cleanup (directory scans + deletes), and the setup callback building the tray before returning. All three now run off the critical path: log archive/cleanup moves to a background thread (today's writes are unaffected — archiving only touches non-today directories), update cleanup moves to a background thread (every step already has a retry-on-next-start fallback), and maximize/show/tray creation are posted via `run_on_main_thread` so the event loop starts pumping immediately after setup returns.
- **Hourly log roll no longer blocks writes with archiving**: after the startup fix above, log archive + expired-cleanup still ran **synchronously on the write path** whenever the hour rolled (the first log line after an hour boundary triggered gzip of the previous day's files, stalling every forwarding request's log write for the duration — seconds on big logs). The maintenance round triggered by a roll now also runs on a background thread, with an atomic dedup flag so concurrent rolls don't spawn parallel maintenance threads (idempotent anyway: same-name `.gz` is skipped, only expired files are deleted; a skipped round re-triggers on the next roll).
- **Setup-installed entry exe now relocates into a versioned resident copy**: `relocate_out_of_target()` only relocated when the entry exe lived in the cargo `target` directory or the legacy runtime dir — an **NSIS install** (`%LOCALAPPDATA%\linx-agent` or any custom install dir) started via its shortcut never relocated, so the install directory contained only the unversioned `linx-agent.exe` forever: the "resident file = update package" convention silently failed there, and the user reported "release files carry no version number". The gate now relocates **any** unversioned release-build entry into its own directory (the legacy `--from` self-heal semantics are unchanged); `in_target_build_dir()` was removed with the gate.

#### Changed
- **Release asset names no longer contain the version number**: GitHub/CNB release assets are now `linx-agent-<platform>[-<arch>][-setup].<ext>` (e.g. `linx-agent-macos-arm64.dmg`, `linx-agent-windows-amd64-setup.exe`) instead of `linx-agent-0.0.<ts>-…`. The version now comes **solely from the release tag** (`v0.0.<14-digit build ts>`): CI's build jobs emit their compile timestamp, the release job aggregates the max into the tag, and the release-notes download links point at the unversioned filenames (the tag in the URL keeps links per-version). The updater parses the timestamp from `tag_name` (GitHub API / CNB web `tag_ref` — the CNB web channel now walks releases one by one instead of flattening all assets) and compares it against the running build; asset names match with the version segment optional, so **historical versioned asset names keep working**; the on-disk downloaded package is still renamed from the binary's own build stamp (second line of defense unchanged); setup installers are excluded from self-update picking. The pinned `linx-agent-latest-linux-amd64.AppImage` is unchanged.
- **Data Directory input is now typeable, pickable, and default-able** (Settings): the card used to show the current path as read-only text with an empty input below it — now the input **pre-fills the current path** (edit it directly and press Enter or "Migrate"), a **"Browse…"** button opens the native folder picker (`tauri-plugin-dialog`, pre-positioned at the current path; Cancel keeps the value), and **"Restore default"** still resets to `data\` next to the program (clearing the input and saving also means "restore default").
- **"New version found — downloading" hint now shows inside the downloaded card** (Update page): the discovery line (`New version <v> (source: …), downloading in background…`) used to appear only in the result line below the version card's buttons; it now also lights up the downloaded card's status row at the same time, so the whole download story — found → progress → downloaded — is visible on one card. The hint clears itself at terminal states (done → shows "downloaded", auto-apply → shows "applying update and restarting", failure → error), and page re-open mid-download restores it from the backend status. **It sits on its own line above the status row** — it used to share the row with the "no package yet" text and buttons, and the two texts squeezed each other.
- **Data directory now lives next to the program, customizable in Settings**: config / logs / usage / client backups used to live under `~/.linx-agent/`; the default is now the `data\` subfolder of the install directory (e.g. `D:\programs\linx-agent\data\`), so everything the app owns sits in one place next to the exe. A **new "Data Directory" card on the Settings page** shows the current location and lets you point it anywhere else (e.g. `D:\programs\linx-agent\data`): saving writes a `data-dir.txt` pointer file next to the exe and **migrates the whole data directory** (same-disk rename is atomic; cross-disk falls back to copy with the old folder kept as `<dir>.bak`), with config file path following along — in-flight requests are unaffected. Resolution order: `LINX_AGENT_DATA_DIR` env var (portable/multi-instance) → pointer file → default `data\` next to the exe → **one-time migration from `~/.linx-agent/`** for existing installs (rename-based, retried on next start if the folder is busy). The `set_data_dir` command supports reset-to-default (empty string deletes the pointer).
- **The hourly-usage chart survives restarts** (log page): it used to bucket the in-memory log ring, which is wiped on every restart — after restarting, all morning columns came back empty and only the current hour filled in. It now reads from a new backend command `get_hourly_requests` that aggregates today's per-hour request counts **from the file logs** (retained 10 days), so restarts no longer lose history. The frontend passes local `day_start`/`now` (the frontend clock is the local timezone — the backend does no timezone guessing) and only renders the returned buckets; the chart is refreshed on page switch and by the 3-second log poll independently of `get_logs` (a failed memory-log query no longer blanks it). **As of 2026-12-18 the counts also persist as a small stats file**: every request entry bumps an in-process counter that is merged into `logs/<YYYY-MM-DD>/stats.json` (`{"hours": {"<unix_hour>": count, …}}`), and the chart command reads that file directly instead of re-scanning both days' log lines (tens of MB per hour file made every 3-second chart refresh a full re-parse). Files missing (pre-upgrade days) fall back to the old line-scan with identical counting; at day roll the stats file moves out of the day directory next to the archive as `stats-<date>.json` (it is a counter dictionary, not log lines — it must not be gzip members), and expires together with the logs.
- **Request log files are now split by day \ hour**: each day gets a plain-date directory containing one file per hour (`logs/<YYYY-MM-DD>/gateway-<YYYY-MM-DD>-<HH>.log`), replacing the single `gateway-YYYY-MM-DD.log` per day. At day roll (and startup) a finished day directory is archived into a single multi-member gzip `gateway-<YYYY-MM-DD>.log.gz` (each hour file becomes one gzip member; read back with MultiGzDecoder, byte-equivalent to concatenating the files) and the directory is removed. Retention/cleanup covers day directories, archives, and legacy files alike. **Backward compatible**: pre-existing flat day files (`gateway-<date>.log`) are still compressed on day roll and still readable (`read_day_text` falls back to them), so upgrading keeps the existing 10 days of history intact.
- **The request list shows only in-memory logs by default, with a "Load more" button** (log page): when memory was empty the backend used to auto-fall-back to reading the tail of today's file logs (up to a few hundred entries) — every page load / tab switch re-parsed the files and dumped one huge table at once. The list now shows **only what memory retains**; a **"Load more"** button at the bottom reads 10 older entries from the file logs per click (new command `get_file_logs_before`, bounded by the oldest currently-displayed entry's time) and appends them at the old end of the list. When the files are exhausted (a batch returns fewer than 10) the button hides itself; "Clear" also resets the pagination state. The 3-second rebuild keeps already-loaded file entries, and scroll anchoring works as before.

### 中文

#### 修复
- **「加载更多」不再因全量读文件把应用顶到假死**(日志页):按钮的后端命令(`get_file_logs_before`)此前把两天日志**全量**读进内存(`read_day_text` → String)再逐行 JSON 解析——`log_bodies` 开着时单行含完整请求体(数百 KB),一天文件能到几百 MB(实测 761MB),点一次 = 数秒卡顿 + 内存峰值放大数倍,整个应用假死。后端新增**尾部流式读取**(`logfile::tail_day_lines`):从最新小时文件往旧扫,每个文件**从文件尾向前 512KB 分块**读(块边界切开的行头拼接),凑满条数立即收手——通常只碰尾部 1~2MB。按钮同时补上即时反馈:点击即变「加载中…」并禁用(防连点),收到结果恢复(新增 i18n 键 `logs_loading`)。跨文件取序(新批在前,如 `t1089..t1085` 再 `t999..t990`)有单测覆盖。
- **启动时窗口不再"未响应"**:此前窗口创建并显示后、事件循环开泵之前有一段"不处理消息"的空窗,期间所有同步启动工作都堆在这段空窗里,Windows 直接把窗口判成"未响应"。空窗里的大头有三块:日志维护(隔天首次启动要把前一天全部小时文件 gzip 归档,几百 MB 日志能跑数秒)、更新残留清理(目录扫描+删除)、setup 回调里同步建托盘。现在全部移出关键路径:日志归档/清理丢后台线程(当天写入不受影响——归档只动"今天之外"的目录)、更新清理丢后台线程(每一步本就有"下次启动再试"兜底)、最大化/显示/托盘创建用 `run_on_main_thread` 投递,setup 立即返回、事件循环马上开泵。
- **小时轮转的日志归档不再卡写请求**:启动修完上面那条,归档+过期清理仍在**写路径上同步跑**——跨小时后的第一行日志会触发把前一天的文件 gzip 一遍,期间所有转发请求的日志写入都排队(大日志能卡数秒)。轮转触发的维护轮同样丢后台线程,并用原子标志去重(并发轮转不会开多个维护线程;维护本身幂等——同名 .gz 跳过、只删过期文件,没赶上的轮次下次轮转再触发)。
- **setup 安装的入口 exe 也会自搬迁出带版本号常驻副本**:`relocate_out_of_target()` 此前只在入口 exe 位于 cargo `target` 目录或旧运行目录时搬迁——**NSIS 安装目录**(`%LOCALAPPDATA%\linx-agent` 或任意自定义安装目录)的快捷方式启动永远不搬迁,目录里永远只有无版本号的 `linx-agent.exe`:「常驻文件=更新包」的约定在这里悄悄失效(用户反馈"release 的文件中不包含版本号")。现在门槛放宽为**任何**不带版本号的 release 构建入口都在自己所在目录搬迁(旧运行目录的 `--from` 自愈语义不变);`in_target_build_dir()` 随门槛移除。

#### 变更
- **发布资产名去掉版本号**:GitHub/CNB Release 资产名改为 `linx-agent-<平台>[-<架构>][-setup].<扩展名>`(如 `linx-agent-macos-arm64.dmg`、`linx-agent-windows-amd64-setup.exe`),不再带 `linx-agent-0.0.<ts>-` 前缀。版本号唯一来源 = **release tag**(`v0.0.<14位编译时间>`):CI 各平台 build job 输出编译时间戳,release job 聚合取最大生成 tag,发布说明里的下载链接指向无版本文件名(URL 里的 tag 已带版本,链接逐版唯一)。更新器从 `tag_name` 解析时间戳(GitHub API / CNB 网页 `tag_ref`——CNB 网页通道改为逐 release 处理,不再把所有 release 的资产摊平),与当前版本比较;资产名匹配兼容带/不带版本段两种格式,**历史带版本资产名照常识别**;下载落盘仍按二进制内编译标记改名(第二道防线不变);setup 安装包不参与自更新挑选。固定名 `linx-agent-latest-linux-amd64.AppImage` 不变。
- **数据目录输入框:可输入、可选择、可选默认**(设置页):此前卡片上方只读显示当前路径、下方是空输入框——现在输入框**直接预填当前路径**(改完回车或点「迁移到新位置」),新增**「浏览…」按钮弹原生目录选择对话框**(`tauri-plugin-dialog`,预定位到当前路径;取消不改值),**「恢复默认」**仍回到安装目录下 `data\`(清空输入框直接保存也等于恢复默认)。
- **「发现新版本…正在后台下载」提示进「已下载」卡片**(更新页):发现行(「发现新版本 <v>(来源:…),正在后台下载…」)此前只在版本卡按钮下的结果行出现;现在同一时刻也点亮已下载卡的状态行——发现 → 进度 → 已下载整条线都在一张卡上看全。终态自动收口(完成 → 「已下载」、自动应用 → 「正在应用更新并重启」、失败 → 报错),下载中途重开更新页会从后端状态恢复提示。**提示独占一行**(状态条上方)——此前与「暂无已下载的更新包」文案和按钮挤一行,两边互相顶。
- **数据目录默认放安装目录下,可在设置中自定义**:配置/日志/用量/客户端备份此前都在 `~/.linx-agent/`;现在默认改为**程序安装目录下的 `data\` 子目录**(如 `D:\programs\linx-agent\data\`),程序拥有的所有东西集中在 exe 旁边。**设置页新增「数据目录」卡片**:显示当前位置,可改为任意路径(如 `D:\programs\linx-agent\data`)——保存 = 写安装目录下的 `data-dir.txt` 指针文件 + **整体迁移现有数据目录**(同盘 rename 原子;跨盘退化为复制并保留旧目录为 `<目录>.bak`),配置文件路径随迁,进行中的请求不受影响。解析优先级:`LINX_AGENT_DATA_DIR` 环境变量(便携/多实例)→ 指针文件 → 安装目录下 `data\` 默认位 → **老用户一次性自动迁移**(把 `~/.linx-agent/` rename 过来,被占用时下次启动再试)。`set_data_dir` 传空串恢复默认(删指针文件)。
- **「每小时用量」图重启后不再丢**(日志页):此前对内存日志环分桶,内存环重启即清空——重启后上午的柱子全没了,只剩当前小时有数。现在改由新后端命令 `get_hourly_requests` **从文件日志**聚合当天逐小时请求量(文件日志保留 10 天),重启不再丢历史。前端只传本地时区的 `day_start`/`now`(本机进程,前端时钟即本机时区,后端不猜时区),拿回分桶结果纯渲染;图表在切页与 3 秒日志轮询时独立刷新,`get_logs` 查询失败不再连累它空掉。**2026-12-18 起计数另落一个小统计文件**:每条请求类日志把进程内计数器 +1 并合并写进 `logs/<YYYY-MM-DD>/stats.json`(`{"hours": {"<unix小时>": 次数, …}}`),图表命令直接读它,不再每次刷新全量扫两天日志行(小时文件几十 MB 时每 3 秒一次纯浪费)。没有统计文件的天(升级前)回退旧扫线逻辑,口径一致;天轮转归档时 stats.json 挪出天目录放日志根(`stats-<date>.json`——它是计数字典不是日志行,不能混进 gzip 成员),与日志同保留期过期删除。
- **请求日志文件改为按天\小时两级切分**:每天一个纯日期目录,目录内每小时一个文件(`logs/<YYYY-MM-DD>/gateway-<YYYY-MM-DD>-<HH>.log`),替代原先每天单个 `gateway-YYYY-MM-DD.log`。天轮转(及启动)时把已完成的天目录归档成单个多成员 gzip `gateway-<YYYY-MM-DD>.log.gz`(每个小时文件作为一个 gzip 成员依次拼接,读档用 MultiGzDecoder 依次解出,与逐文件拼接逐字节等价)并删除目录。保留期清理同时覆盖天目录、归档档与旧版文件。**旧版兼容**:既有按天单文件(`gateway-<date>.log`)在隔天时照常压缩、读取时照常回退(`read_day_text` 兼容分支),升级后历史 10 天日志原样可读。
- **请求列表默认只显内存日志,「加载更多」按需读文件**(日志页):此前内存为空时自动回退读当天文件尾(最多几百条)——加载页/切页都要全量解析文件、页面上一次铺开大列表。现在列表**只显示内存保留的日志**,底部加「加载更多」按钮:点一次从文件日志读 10 条更早的(新命令 `get_file_logs_before`,以当前最旧一条的时间为界),拼在列表旧端;文件读尽(返回不足 10 条)按钮自动收起;「清空」同时重置分页状态。轮询重建不丢已加载的文件条目,滚动锚定照常工作。

#### Fixed(前一条)
- **The download-progress block moved into the "downloaded" card** (Update page): it used to be a standalone block between the version card's buttons and the update-sources card, so the eye had to jump between two cards to follow a download. It now renders inside the downloaded-status card, right below the state row (`<version> downloaded — Restart and Update` / placeholder + Check) — download and downloaded are two stages of the same thing and now live on the same card. The card switched from a single flex row to a column: `.udc-row` holds the state row, `#downloadProgress` (text line + thin bar) shows only while a download is running, exactly as before. The button was also reworded from "Restart to Update" to **"Restart and Update"**.

### 中文

#### 变更
- **下载进度块挪进「已下载」卡片**(更新页):此前是版本卡按钮行与「更新包来源」卡之间的独立块,盯一次下载要在两张卡之间来回看。现在渲染进已下载状态卡,位于状态行(`<版本> 已下载 — 重启并更新` / 占位 + 检查)**下一行**——下载与已下载是同一件事的两个阶段,同卡展示。卡片从单行 flex 改两行列布局:`.udc-row` 承载状态行,`#downloadProgress`(文字行 + 细进度条)仅下载进行中亮,行为不变。按钮文案由「重启以更新」改为**「重启并更新」**。

## [Unreleased] - 2026-12-16

### EN

#### Added
- **Route filter dropdown in the request-log list**: the log list header row (below the data-flow diagram) gains a route `<select>` next to the keyword filter. Candidates = routes in the config (named ones, classifier routes included — their hit/verdict logs also carry a route) ∪ routes actually seen in the log stream (`route_hit` events, so routes deleted from the config still filter their history); the option list is rebuilt on every log refresh but the current selection survives (falling back to "All routes" only when the selected route is no longer a candidate). Selecting a route keeps only log rows whose `route` field matches — request rows (passthrough/translate/plugin/Gemini, each now stamped with the matched route name by the backend) and `route_hit`/`classifier_hit`/`upstream_failover` event rows alike; rows without a route field (older log lines, no-route requests) are filtered out. The keyword filter stacks on top with AND semantics, and the counter shows "matched n / total m" whenever either filter is active. Backend: `resolve_all_with_route` was already returning the route name, but regular request-log entries never recorded it — `passthrough`/`translate_and_forward`/`forward_via_plugin` (plus the plugin streaming path) now take a `route` parameter and write it into their log entries, the failover event carries the route too, and the Gemini entry switched from `resolve_all` to `resolve_all_with_route` for the same stamping.
- **The "downloaded" status on the Update page is now permanent, as its own Magpie-style card** (sitting between the version card and the update-sources card): left = state text, right = action link. With a package: `<version> downloaded — Restart to Update`; without one (or when the local scan fails): "No downloaded update package yet — click Check to download" with a **Check** link that runs the update check, so the card itself carries the way out of the placeholder state. Previously the row vanished entirely when no package was present, which read as "nothing happened / did it even download?" — e.g. when the update source has no newer package (CNB mirror lagging behind a just-cancelled CI run) the page showed no state at all. The two states swap as whole groups (text + link), and the placeholder/version are separate spans so language switching (`applyI18n` rewrites `data-i18n` textContent) does not wipe the JS-filled version; the downloaded state re-renders on language change.
- **Tray hover usage card** (Magpie-style): hovering the mouse over the tray icon pops a small always-on-top card next to the icon showing today's usage — app name, "Today: 62.00M token (in 61.00M · out 1.00M)", "≈$7.71 · 767 requests" — with a dark-red suffix when some requests failed. The card is a frameless `tray-usage` WebviewWindow created once on first hover and reused afterwards (show/hide only): transparent + shadowless + skip-taskbar + non-focusable (never steals focus) + **click-through** (`set_ignore_cursor_events`, so the hover chain never breaks when the card covers the tray icon). Tray `Enter`/`Move` events send a show request carrying a generation counter; the page fetches `get_tray_usage` with **since = local midnight** computed by the frontend (zero timezone error — no server-side timezone guessing), renders, and echoes `tray_usage_ready(gen)`; the Rust side re-checks the generation, positions the card against the tray icon rect (below/above/right per taskbar edge, clamped to the monitor work area, physical pixels, DPI-aware) and only then shows it — no blank flash. `Leave` (Windows: 15 ms timer in tray-icon) hides it; left-clicking the icon still opens the main window (and dismisses the card). Two hover races are handled: if the first `Enter` arrives before the card page has finished loading (its `listen` is not registered yet, the emit is lost and the mouse never moves again), the card page re-emits the current generation on page load; and an `Enter`→`Leave` race (page replies after the mouse already left) is gated by a `TRAY_USAGE_WANTED` flag that `Leave` clears — the late reply is refused instead of parking a card on screen. Move-event spam short-circuits while the card is visible (no re-emit/re-render per mouse move). Text uses the shared i18n table (zh/en) and the theme follows the main window's `agent-theme` preference live. Backed by a new `UsageStore::stats_since` aggregation and the `get_tray_usage`/`tray_usage_ready` commands.

### 中文

#### 新增
- **请求列表新增「路由」筛选下拉**:日志列表头(数据流转图下方)在关键词筛选旁多一个路由 `<select>`。候选 = 配置里的路由(有名字的,含分类器路由——分类器的命中/判定日志也带 route)∪ 日志流里实际流经过的路由(`route_hit` 事件,配置里已删除的路由仍能筛历史);选项列表每次日志刷新都重建,但**保留当前选中值**(选中项不再是候选时才回退「全部路由」)。选中某条路由后只保留 `route` 字段命中的日志行——请求行(透传/翻译/插件/Gemini,后端现在都会把命中路由名戳进日志行)与 `route_hit`/`classifier_hit`/`upstream_failover` 事件行都能筛;没有 route 字段的行(旧日志、没走路由的请求)被过滤掉。关键词筛选与其**叠加(AND 语义)**,任一筛选生效时计数显示「匹配 n / 共 m 条」。后端:`resolve_all_with_route` 本就返回命中路由名,但普通请求日志行从没记过——`passthrough`/`translate_and_forward`/`forward_via_plugin`(含插件流式路径)现在都带 `route` 参数写进日志行,`upstream_failover` 事件同样带上,Gemini 入口从 `resolve_all` 换成 `resolve_all_with_route` 以获得同样的戳记。
- **更新页「已下载」状态常驻,做成 Magpie 式独立卡片**(夹在版本信息卡与「更新包来源」卡之间):左 = 状态文案,右 = 动作链接。有包:「<版本> 已下载 — 重启以更新」;没有包(或本地扫描失败):「暂无已下载的更新包,点『检查』自动下载」+**「检查」**链接(点击即走检查更新流程,占位状态怎么解除就写在卡上)。此前无包时整行消失,看起来像"什么都没发生/到底下载没下载"——比如更新源上没有更新的包(CNB 镜像落后、刚被取消的 CI run 还没同步)时,页面完全看不出状态。两种状态整组切换(文案+链接一起换),占位与版本文本分两个 span:语言切换(`applyI18n` 按 `data-i18n` 重写 textContent)不会冲掉 JS 填的版本号;已下载态在切语言时重查刷新。
- **托盘悬浮用量卡片**(Magpie 风格):鼠标悬浮托盘图标,图标旁弹出置顶小卡片显示今日用量——应用名、「今天: 62.00M token (输入 61.00M · 输出 1.00M)」、「≈$7.71 · 767 个请求」,有失败请求时费用行带暗红后缀。卡片是一个无边框 `tray-usage` 小窗口,首次悬浮时创建、之后常驻复用(只 show/hide):透明无阴影、skip taskbar、不抢焦点、**鼠标穿透**(`set_ignore_cursor_events`,卡片盖住托盘图标也不打断悬浮链路)。托盘 `Enter`/`Move` 事件带代次发「显示请求」;页面用**前端本地零点**(时区零误差,后端不再猜时区)invoke `get_tray_usage` 取数渲染,完成后回发 `tray_usage_ready(gen)`,Rust 校验代次未过期才按托盘图标 rect 定位(任务栏在下→上方、在上→下方、在左右→右侧;夹到显示器工作区内,物理像素、DPI 感知)再显示——不闪空白卡片。`Leave`(Windows: tray-icon 的 15ms 定时器)隐藏;左键点图标仍开主窗口(顺带收掉卡片)。两个悬浮竞态都有处理:首次 `Enter` 早于卡片页面加载完成(emit 落空且此后鼠标静止)时,页面 load 完成后重发当前代次;`Enter`→`Leave` 竞态(页面回执时鼠标已离开)由 `TRAY_USAGE_WANTED` 标记把关(Leave 清除),迟到的回执被拒,不会挂一张卡片在屏幕上。卡片可见期间 Move 高频触发走快路径短路(不再每次移动都 emit+重渲染)。文案走共用 i18n 表(中/英),主题实时跟随主窗口的 `agent-theme` 偏好。后端新增 `UsageStore::stats_since` 聚合与 `get_tray_usage`/`tray_usage_ready` 两条命令。

#### Fixed
- **Download progress is now visible on every path that downloads the update package** (fixes "no download progress"): three gaps in the 2026-12-15 progress feature. (1) The **"Update and Restart" button had no progress at all** — it called `apply_update`, a one-shot black box (probe + download + swap + restart) that showed only a static "Applying update and restarting…" line while tens of MB crawled in; it now goes through the same background-download + polling pipeline as "Check for Update" (progress bar with percent/bytes/speed), and when the download finishes it automatically applies the just-downloaded package and restarts (the button keeps its one-step semantics). (2) **A polling race could kill the progress loop**: the backend sets the download state only after its 1–3 s probe finishes, so the first poll could read "idle" and the old frontend stopped polling on it — the progress bar never appeared even though the download was running. The backend now marks the state as downloading immediately when the download slot is taken (version filled in after the probe), and the frontend treats idle as "keep waiting" — only `done`/`error` end the loop. (3) **Downloads started from the tray were invisible in the GUI**: the tray path never wrote the GUI download-state slot; it now does (start/done/failed), and opening the Update page takes over polling for an in-flight download so the progress bar shows up there too. The status query also returns a fallback "downloading" row straight from the atomic byte counters whenever the slot is idle but a download is actually running.
- **Playwright tests no longer load the app from the wrong checkout**: `helpers.js` hardcoded the page URL to `file:///F:/pythonlogs/agent/ui/index.html`, so running the suite from a worktree (e.g. `C:\...\下载更新`) tested the **main checkout's** code — edits in the worktree came back as a wall of red unrelated to the change. The URL is now resolved by `playwright.config.js` relative to its own location and passed via the `INDEX_URL` env var (`import.meta` is unavailable in the CJS-transpiled helpers, so it can't self-locate there). 109/109 pass.

#### 修复
- **所有触发更新的路径都能看到下载进度**(修复"没有下载进度")——2026-12-15 进度功能的三个缺口:(1) **「更新并重启」完全没有进度**:它调 `apply_update` 一步到位(探测+下载+换文件+重启),前端只有一行静态「正在应用更新并重启…」,几十 MB 包在慢链路下没有任何反馈;现在与「检查更新」共用后台下载+轮询链路(百分比/字节/速度进度条),下载完成自动用刚下好的包换文件重启(按钮保持一步到位语义)。(2) **轮询竞态会让进度循环自杀**:后端要等 1~3s 探测完才把状态置为 downloading,期间轮询读到"空闲",旧前端立即停轮询——下载明明在跑,进度条却永远出不来。现在后端占到下载槽就立刻置 downloading(版本号探测完再补),前端把"空闲"当作"继续等",只有 done/error 才是终态。(3) **托盘发起的下载在 GUI 里是隐形的**:托盘路径从不写 GUI 下载状态槽;现在也写(开始/完成/失败),打开更新页时前端会接管轮询进行中的下载,进度照画。状态查询还加了兜底:状态槽空闲但 `DOWNLOADING` 原子量为 true 时,直接从原子字节计数器拼一行 downloading 返回。
- **Playwright 测试不再加载错误检出的页面**:`helpers.js` 把首页地址写死为 `file:///F:/pythonlogs/agent/ui/index.html`,在 worktree(如 `C:\...\下载更新`)里跑测试测的是**主检出的旧代码**——worktree 里的改动换回来一片与改动无关的红。地址改由 `playwright.config.js` 按自身位置解析、经 `INDEX_URL` 环境变量传入(helpers 被 CJS 转译,`import.meta` 不可用,无法自定位)。109/109 通过。

## [Unreleased] - 2026-12-15

### EN

#### Added
- **The download-URL field becomes a combo dropdown**: the "Download URL" input on the Update page now carries a `datalist` with the two built-in addresses (GitHub Releases `https://github.com/allon2/linx-agent/releases` and the CNB mirror `https://cnb.cool/allon2-2026/linx-agent/-/releases`) — click the field to pick one instead of typing it, while arbitrary direct links still work by typing. Pure frontend change (datalist combobox); config semantics unchanged (empty = built-in GitHub / auto mode). The field label/placeholder were reworded to match.
- **CNB mirror updates now work without a token** (the token field becomes optional): the updater's CNB path previously went through the `api.cnb.cool` REST API, which requires a Bearer token even for public repos (anonymous requests get 401) — that is why the token was marked as required. Probing showed CNB's **web pages and download links are anonymous-friendly**: the releases list page embeds the full release JSON in its `__NEXT_DATA__` SSR payload (`props.pageProps.initialState.slug.repo.index.releasesInfo` with `releases[]`, each carrying `tag_ref` and `assets[]` with name/path/size), and `/-/releases/download/<tag>/<file>` downloads work without any auth (307 → pre-signed `asset.cnb.cool` URL). Without a token the updater now resolves the latest release through that web channel (`cnb_web_latest_asset`: fetch the releases list page, extract `__NEXT_DATA__`, collect `assets[].path` across all releases and map them to `https://cnb.cool<path>` download URLs — asset picking, build-timestamp pre-filtering and the NO_NEWER semantics are unchanged). Using the list page (not the latest detail page) also skips **empty placeholder releases**: a cancelled CI run leaves a latest-tagged release with zero assets, which would otherwise be misread as "no artifacts". With a token the REST API is still preferred (private repos only work that way) and falls back to the web channel on API failure. The token label/hints no longer say "required for auto mode / CNB", stale "CNB always requires a token" comments are corrected.
- **Update source picker**: the "Update Sources" card gains an "Update source" dropdown — Auto (GitHub first, CNB mirror on failure, the default) / GitHub / CNB domestic mirror / Custom URL. GitHub or CNB = use only the corresponding built-in address with no fallback (for isolating issues to a single source), and the URL input is greyed out; Custom = use the "Download URL" field (GitHub Releases addresses keep the fail-over-to-CNB fallback, matching the old behavior). New config field `update.source` (auto/github/cnb/custom); missing/unrecognized values = auto, so existing configs stay fully compatible. The tray and the GUI update check share one resolver (`UpdateSource::parse` + `resolve_source`).
- **Automatic update source failover (GitHub → CNB)**: leaving the download URL empty (= auto mode, the default) or explicitly entering a GitHub Releases address now retries through the CNB mirror when GitHub's query or download fails (unreachable / rate-limited / 5xx / corrupt download). A GitHub "already up to date" verdict does **not** trigger the fallback — the source answered, there is simply nothing newer, so no point waiting on a second network round-trip. When both sides fail the errors are reported together ("GitHub: …; CNB 镜像: …"), so a missing CNB token is visible instead of being masked by the GitHub error. Explicit CNB URLs and plain direct links never fall back (no second hop). Auto mode needs the CNB token configured (the "Access token" field) to be effective. The CNB API enforces **strict content negotiation** — Accept must be `application/vnd.cnb.api+json` or `application/json`; curl's default `*/*` and GitHub's vendor type are both rejected with 406. The updater and the CI upload script now send the correct Accept per domain.
- **CNB mirror is now a pure release mirror** (modeled on the `l0ng-ai/openidea` mirror): `sync-cnb.yml` no longer mirrors the `main` branch — it replaces CNB's `main` with a deterministic orphan stub commit containing only a README notice ("Release mirror … source code lives on GitHub", fixed author/date so the stub SHA never changes and repeated pushes are no-ops), which **deletes the previously synced full code history from CNB**; only release tags (`v*`/`build-*`) and release packages (via the `sync-cnb` upload job) are mirrored from now on. The stub is rebuilt with `git hash-object` + a temporary index + `git commit-tree` — it never touches the working tree or the real index.
- **CNB (cnb.cool) domestic mirror for self-update**: releases are now mirrored to `https://cnb.cool/allon2-2026/linx-agent` for users where GitHub is slow or unreachable. CI pushes `main` and release tags to CNB on every push (`sync-cnb.yml`) and uploads the same dist assets to the CNB release after the GitHub Release succeeds (`sync-cnb` job in `release.yml`, direct three-step REST upload — pre-signed URL → PUT → confirm — no docker). The updater accepts CNB Releases page URLs (`https://cnb.cool/<owner>/<repo>[/-/releases[/latest]]`): the CNB API is schema-compatible with GitHub's (assets name/browser_download_url), so platform asset picking, build-timestamp pre-filtering and download verification are all reused. **CNB always requires a Bearer token, even for public repos**, so the Update page gains an "Access token" field (`update.token`, password-masked, `${ENV}` interpolation supported) — the token is attached **only** to cnb.cool/api.cnb.cool requests, never to GitHub or other hosts. A CNB URL without a token fails with a clear message instead of a bare 401. The tray update check follows the same setting.
- **Model price table** (ROADMAP 1.2): every model's metadata now carries `input_price` / `output_price` in USD per million tokens. The GUI model table gains two editable numeric columns (right after "Free"); leaving them empty falls back to a built-in price table covering common models (matched by lowercase substring, more specific patterns first), so costs work out of the box and stay overridable per model. Cache reads are billed at 10% of the input price and cache writes at 125%.
- **Usage accounting** (ROADMAP 1.3): every completed request is recorded as a lightweight usage record — time, API key name, client protocol, model, upstream, upstream model, status, input/output tokens, cache read/write tokens, body bytes, duration and computed cost. Records live in an in-memory ring (20 000 entries) and are appended to daily JSONL files under `~/.linx-agent/usage/` (retention follows the logging retention setting), in both GUI and CLI (`serve`) modes. Usage is extracted from streaming SSE (per-protocol parsers) and non-streaming JSON responses on both the passthrough and translation paths, including Gemini direct hits.
- **Usage statistics panel** (ROADMAP 1.4): the Logs page gains a "Usage Stats" block below the hourly chart, with three aggregate tables — by day, by API key and by model — showing requests, errors, input/output/cache tokens, total duration and cost. Costs show a `*` marker when some requests were unpriced, and tokens use compact k/M abbreviations. Backed by a new `get_usage_stats` Tauri command aggregating the usage store.
- **Forced streaming usage accounting** (ROADMAP 1.1): streaming requests now carry accurate token counts end to end. Outbound requests to OpenAI-compatible upstreams get `stream_options.include_usage` injected automatically — both the translation path (`normal_to_openai`) and the **passthrough** path (OpenAI client → OpenAI upstream), which previously forwarded the client body verbatim, so codex-style clients that omit `stream_options` never received a usage block. The captured usage is now rendered back to clients: OpenAI clients get a trailing usage chunk (`choices: []`) after the finish chunk plus the `[DONE]` sentinel (previously dropped entirely, and the stream had no `[DONE]`); Anthropic clients get `input_tokens` in `message_delta.usage` and a real `input_tokens` in `message_start` instead of hardcoded zeros. Usage events merge instead of overwrite, so a `message_delta` carrying only `output_tokens` no longer zeroes the `input_tokens` from `message_start`. The Gemini parser now emits usage before the same-frame finish event, and the stream pipeline (`stream::translate_stream_frames`) holds the Done event until all SSE frames are consumed so a trailing usage chunk is never discarded.
- **"Downloaded — Restart to Update" row on the Update page** (Claude Desktop style): when an update package newer than the running version exists on disk (downloaded by a previous check, or placed in a scanned directory), the version card shows a highlighted row `<version> downloaded` with a **Restart to Update** link. Clicking it applies the already-downloaded package directly — no re-check, no re-download; it copies the package into the startup directory, refreshes the entry exe and restarts. The row appears when the page opens and after every check-update; backed by two new commands, `check_downloaded` (local scan only, no network) and `apply_downloaded`.
- **Update proxy address**: a new "Update proxy" field on the Update page (below the auto-check interval). When GitHub is unreachable directly, configure e.g. `http://127.0.0.1:7890` or `socks5://127.0.0.1:1080` (`update.proxy` in the config) and both the update check (GitHub API query) and the package download go through it. Supports `${ENV}` interpolation; empty = direct connection (environment proxy variables are deliberately ignored, "configured means used"). The tray update check and "Restart to Update" follow the same setting.
- **Windows NSIS installer**: releases now ship `linx-agent-<version>-windows-amd64-setup.exe` alongside the portable exe (windows-amd64 only; the ARM64 cross-build stays portable-only). The installer targets `%LOCALAPPDATA%\linx-agent` (`installMode: currentUser`, no admin required, Chinese/English UI) and running a newer setup over an existing install upgrades in place — user data in `~/.linx-agent/` is untouched. The installer version is injected from the same build timestamp as the portable exe (`--config` version override + a two-pass build in `scripts/build-setup.mjs` for local builds, so the setup and the portable package always report the same version); `postbuild.mjs --setup` renames the NSIS output to the standard `linx-agent-<mm>.<ts>-setup` name, and the updater's candidate/versioned-name checks exclude `-setup` files so installers never enter the self-update chain.

#### Changed
- **The update access-token field is removed from the form**: with the tokenless CNB web channel in place the field no longer earns its place — the label, password input and hint paragraph are gone from the Update page, along with the `update_token*` i18n keys. The `update.token` **config field stays** (existing configs keep it; a privately-configured token for a private-repo CNB mirror still works via `${ENV}` interpolation or a hand-edited config), and saving from the form no longer touches it — the field is simply not edited by the UI anymore. Update check/apply requests send an explicit empty token override (form-empty semantics), so the backend falls back to the configured value.
- **App icon corners now read as transparent, not white**: the icon source previously painted the area outside the rounded square with opaque white, which showed up as a white box around the orange tile in the tray (especially on dark taskbars). The generator now emits RGBA with alpha 0 outside the rounded rectangle and encodes the anti-aliased edge as a coverage gradient instead of blending toward white (no white halo on dark backgrounds); the corner radius was also raised from ~18% to ~22% so all four corners — bottom-left and top-right in particular — read rounded at tray sizes. All platform icons regenerated via `tauri icon`.
- **Log files are gzipped the day after they are written**: at each daily rotation (and at startup) the logger compresses yesterday's and older plaintext `gateway-*.log` files into `gateway-*.log.gz` and deletes the originals — today's file stays plaintext, so writing and the Logs page tail view are unaffected. Compression streams through a temp file that is renamed into place only after the archive passes a full decompression verification (a corrupt or truncated archive is discarded and the original kept); empty log files are simply removed. Expired-file cleanup covers plaintext and archives alike, and historical JSON lines typically compress 10×+ (`flate2`, already in the dependency tree, promoted to a direct dependency).
- **Version number gets its own line on the Update page** (Claude Desktop style): the version card now leads with a large standalone version number instead of burying it in a "Current version" label row; build time / OS / architecture / executable follow as before. The now-unused `update_current_version` i18n key was removed.
- **Update scan no longer remembers arbitrary directories**: the updater used to persist the launch-origin directory to `~/.linx-agent/update-scan.json` and scan it forever after — a directory recorded once (e.g. a dev machine's `target\release`) kept feeding "new versions" into every later check, even when the app ran from its normal install location. Scanning is now exactly **the exe directory + its `update` download subfolder + the explicitly configured scan directory**; the remembered-dirs mechanism and the `update-scan.json` state file are removed (legacy copies are deleted on startup). The `--from` self-heal for relocating out of the old runtime directory is unaffected.

#### Fixed
- **Batch model testing is genuinely concurrent and fast again** (regression from the batch-test parallelization, reported as "slower than the old serial version"): the backend bounded-concurrency loop refilled its window with `tasks.remove(0).await`, which waits for the **oldest** in-flight task, not "any task" as commented — one dead model at the queue head holding a 30 s timeout blocked all 7 other slots from refilling, so concurrency collapsed toward serial and the more dead models the upstream had, the slower it got. Both `test_models` and `test_models_image` now use `JoinSet::join_next()` (refill as soon as any task lands, true 8-way concurrency). The frontend also ran its two rounds **sequentially** (full validity batch, then full image batch) with no per-row feedback until everything finished — the button sat on "Testing…" for minutes ("clicking does nothing"). The two rounds now run in parallel via `Promise.all` and each round paints its rows as its results land; total wall time drops from "validity + image" to "max(validity, image)".
- **Log list no longer jumps back to the top on refresh** (regression from the usage panel): the scroll-anchor restore used an absolute `scrollTop` assignment that only worked when clearing the list had clamped the scroll position to 0. With taller content above the list (the new usage stats panel), clearing no longer triggers the clamp, and the restore formula computed 0 — snapping the view back to the top on every 3-second rebuild. The restore is now a relative adjustment (`scrollTop += current anchor offset − expected offset`), which is correct whether or not the position was clamped. The usage panel also refreshes on the empty-log early-return paths, so the stats tables update even when no requests are listed.
- **The window no longer shows "(Not Responding)" while checking for updates**: the `check_update`, `apply_update`, `get_version`, `list_wifi_networks` and `current_wifi_ssid` Tauri commands were synchronous functions, which Tauri runs **on the main/UI thread**. Each of them does blocking work — the GitHub API query (30s timeout), a 120s-timeout download, multi-directory scans, and `reg query` / `netsh` child processes — so on a slow or broken network the WebView event loop froze for tens of seconds and Windows marked the window "Not Responding" (the update page stuck at "正在检查更新…"). All five commands now run their blocking work via `tauri::async_runtime::spawn_blocking` (thread pool), keeping the UI responsive; the tray already used its own background thread and was unaffected.

---

## 中文

### [Unreleased] - 2026-12-15

#### 新增
- **「下载 URL」改为下拉组合框**:「更新」页的「下载 URL」输入框挂上 `datalist` 预设——内置 GitHub Releases(`https://github.com/allon2/linx-agent/releases`)与 CNB 镜像(`https://cnb.cool/allon2-2026/linx-agent/-/releases`)两个地址点开下拉直接选,不用手敲;任意直链仍可手工输入(组合框 = 可选可输)。纯前端改动(datalist),配置语义不变(留空 = 内置 GitHub 地址/自动模式);字段标签与占位文案同步改写。
- **CNB 镜像更新不再需要令牌**「访问令牌」改为可选:更新器的 CNB 路径此前走 `api.cnb.cool` REST API,它对匿名请求一律 401(公开仓库也一样)——这是令牌被标成必填的原因。实测 CNB 的**网页与下载链匿名可用**:releases 列表页在 `__NEXT_DATA__` SSR 数据里内嵌完整 release 清单(`props.pageProps.initialState.slug.repo.index.releasesInfo`,releases[] 每条带 tag_ref 与 assets[](name/path/size)),`/-/releases/download/<tag>/<文件>` 无需任何认证(307 → `asset.cnb.cool` 预签名地址)。无令牌时更新器改走该网页通道解析最新版本(`cnb_web_latest_asset`:抓 releases 列表页 → 提取 `__NEXT_DATA__` → 跨全部 release 收集 assets[].path 拼成 `https://cnb.cool<path>` 下载地址——资产挑选、编译时间预筛、NO_NEWER 语义全部不变)。用列表页而非 latest 详情页还能**跳过空的占位 release**:被取消的 CI 会留下挂在 latest 上的零资产 release,详情页单条数据会误判「没有产物」。配了令牌仍优先 REST API(私有仓库只有这条路),API 失败退网页通道。令牌标签/提示不再写「CNB 更新源/自动模式必填」,「CNB 一律要求令牌」的过时注释一并更正。
- **更新源下拉选择**:「更新包来源」新增「更新源」下拉——自动模式(GitHub 优先,失败转 CNB 镜像,默认)/ GitHub / CNB 国内镜像 / 自定义 URL。选 GitHub 或 CNB = 只用对应内置地址不回退(排查单一源问题用),URL 输入框置灰;自定义 = 用「下载 URL」填的地址(GitHub Releases 地址保留失败转 CNB 的回退,与老行为一致)。配置字段 `update.source`(auto/github/cnb/custom),缺省/未识别值 = 自动模式,老配置完全兼容;托盘与 GUI 检查更新共用同一解析(`UpdateSource::parse` + `resolve_source`)。
- **更新源自动容灾(GitHub → CNB)**:「下载 URL」留空(= 自动模式,默认)或显式填 GitHub Releases 地址时,GitHub 查询/下载失败(连不通/限流/5xx/下载损坏)自动转 CNB 镜像重试一遍。GitHub 返回「已是最新」**不**触发回退——源正常应答、只是没有新版本,没必要再等一轮网络超时。两边都失败时错误一起报("GitHub: …; CNB 镜像: …"),CNB 没配令牌这类真实原因不会被 GitHub 的错误掩盖。显式 CNB 地址与普通直链不回退(没有第二跳)。自动模式要生效需配好 CNB 令牌(「访问令牌」输入框)。CNB API 有**严格内容协商**——Accept 必须是 `application/vnd.cnb.api+json` 或 `application/json`,curl 默认的 `*/*` 与 GitHub 的 vendor 类型都会被 406 拒绝,更新器与 CI 直传脚本均已按域名带上正确 Accept。
- **CNB 镜像改为纯发布镜像**(参照 `l0ng-ai/openidea` 的镜像形态):`sync-cnb.yml` 不再镜像 main 分支——把 CNB 的 main 替换为一个**确定的孤儿 stub 提交**(只含一份"发布镜像,源码在 GitHub"说明 README,作者/日期固定 → SHA 恒定,重复推送零差异),**历史上同步过的完整代码历史随之从 CNB 删除**;此后只镜像发布 tag(`v*`/`build-*`)与 release 产物(走 `sync-cnb` 直传 job)。stub 用 `git hash-object` + 临时 index + `git commit-tree` 构造,不碰工作区与真实 index。
- **CNB(cnb.cool)国内镜像自更新源**:Release 同步镜像到 `https://cnb.cool/allon2-2026/linx-agent`,供 GitHub 访问慢/不通的环境下载。CI 每次推送把 main 与发布 tag 镜像到 CNB(`sync-cnb.yml`),GitHub Release 发布成功后把同一批产物直传 CNB 同名 release(`release.yml` 的 `sync-cnb` job,三步 REST 直传——预签名 URL → PUT → 确认,零 docker 依赖)。更新器认 CNB Releases 页面地址(`https://cnb.cool/<owner>/<repo>[/-/releases[/latest]]`):CNB API 与 GitHub 同构(assets name/browser_download_url),平台资产挑选、编译时间预筛、下载后校验全部复用。**CNB 一律要求 Bearer 令牌(公开仓库也如此)**,「更新」页因此新增「访问令牌」输入框(配置字段 `update.token`,密码掩码,支持 `${ENV}` 插值)——令牌**只**附带在 cnb.cool/api.cnb.cool 请求上,绝不发给 GitHub 等其他源;CNB 地址没配令牌时报明确错误而不是裸 401。托盘检查更新走同一配置。
- **模型价格表**(路线图 1.2):每个模型的元数据带 `input_price` / `output_price`(每百万 token,美元)。GUI 模型表格新增两个可直接编辑的数字列(「免费」列之后);留空走**内置价表**(按模型名小写包含匹配,先专后泛,覆盖常见模型)——开箱即用又可按模型覆盖。缓存读按输入单价 ×0.1 计价,缓存写 ×1.25。
- **用量记账**(路线图 1.3):每个完成的请求落一条轻量用量记录——时间、密钥名、客户端协议、模型、上游、上游模型、状态、输入/输出 tokens、缓存读/写 tokens、请求体字节数、耗时与计算出的成本。记录存**内存环形缓冲**(2 万条)+ 按天落盘 `~/.linx-agent/usage/` 下的 JSONL 文件(保留期跟随日志保留设置),GUI 与 CLI(`serve`)模式都记。用量从流式 SSE(按协议解析)与非流式 JSON 响应里提取,透传与翻译两条路径都覆盖,Gemini 直击也记。
- **用量统计面板**(路线图 1.4):日志页每小时柱状图下方新增「用量统计」区块,三张聚合表——按天 / 按密钥 / 按模型——列出请求数、错误数、输入/输出/缓存 tokens、总耗时与成本。存在未计价请求时成本列带 `*` 标记,tokens 用 k/M 缩写。由新 Tauri 命令 `get_usage_stats` 聚合用量存储支撑。
- **强制流式 usage 记账**(路线图 1.1):流式请求现在端到端都能拿到准确 token 数。发往 OpenAI 兼容上游的出站请求自动补 `stream_options.include_usage`——翻译路径(`normal_to_openai`)与**透传路径**(OpenAI 客户端 → OpenAI 上游)都覆盖;此前透传原样转发客户端请求体,codex 这类不带 `stream_options` 的客户端永远收不到 usage 块。拿到的 usage 现在会渲染回客户端:OpenAI 客户端在 finish chunk 之后收到末尾 usage chunk(`choices: []`)与 `[DONE]` 结尾(此前整块丢弃,且流没有 `[DONE]`);Anthropic 客户端的 `message_delta.usage` 带上 `input_tokens`,`message_start` 也不再硬编码 0 而是透传真实值。usage 事件改为**合并而非覆盖**——只带 `output_tokens` 的 `message_delta` 不再把 `message_start` 的 `input_tokens` 清零。Gemini 解析器把同帧的 usage 事件排到 finish 事件之前;流式流水线(`stream::translate_stream_frames`)把 Done 事件暂扣到所有 SSE 帧消费完再收尾,末尾 usage chunk 不再被丢弃。
- **更新页新增「<版本> 已下载 — 重启以更新」行**(Claude Desktop 风格):本机已有比运行版本新的更新包(上次检查下载的,或放在扫描目录里的)时,版本卡片亮出一行高亮的「<版本> 已下载」,右侧「重启以更新」链接。点击后**直接用已下载的包换文件重启**——不重新检查、不重新下载;包复制进启动目录、刷新入口 exe 后拉起新版本。打开更新页与每次检查更新后都会刷新该行;由两个新命令支撑:`check_downloaded`(只扫本地不联网)与 `apply_downloaded`。
- **更新代理地址**:「更新」页新增「更新代理地址」输入框(自动检查周期下面)。GitHub 直连不通的环境里,配置如 `http://127.0.0.1:7890` 或 `socks5://127.0.0.1:1080`(配置字段 `update.proxy`),检查更新(GitHub API 查询)与更新包下载都走该代理。支持 `${ENV}` 环境变量插值;留空直连(刻意不读环境代理变量,「配置即生效」)。托盘的检查更新与「重启更新版本」走同一配置。
- **Windows NSIS 安装包**:Release 在免安装 exe 之外加发 `linx-agent-<版本>-windows-amd64-setup.exe`(仅 windows-amd64;ARM64 交叉编译维持免安装)。安装目标 `%LOCALAPPDATA%\linx-agent`(`installMode: currentUser`,免管理员,中/英文安装界面),新版安装包**直接覆盖运行即升级**——`~/.linx-agent/` 用户数据不受影响。安装包版本与免安装包同源同值(`--config` 注入同一编译时间戳;本地打版走 `scripts/build-setup.mjs` 两遍式,先编免安装 exe 读出真实时间戳再打 NSIS);`postbuild.mjs --setup` 把 NSIS 产物重排成规范名 `linx-agent-<mm>.<ts>-setup`;更新器的候选/带版本号判定把 `-setup` 名排除在外,安装包绝不进自更新链。

#### 变更
- **「访问令牌」输入框从表单撤掉**:CNB 匿名网页通道可用后令牌不再必要,该字段(标签 + 密码输入框 + 提示行)与 `update_token*` i18n 键一并移除。配置字段 `update.token` **保留**(老配置不动;私有仓库场景仍可手工写配置或用 `${ENV}` 插值,照常生效),表单保存不再触碰它;检查/应用更新时显式传空令牌覆盖值(表单留空语义),后端回落配置值。
- **应用图标四角透明化**:图标源图此前把圆角方块外铺成不透明白,托盘里(尤其深色任务栏)橙色方块外圈套着一个白框。生成器改为 RGBA 输出——圆角外 alpha=0,抗锯齿边缘按覆盖度写 alpha 渐变(不再往白混,深底无白晕);圆角半径从 ~18% 加大到 ~22%,小尺寸下四个角(尤其左下/右上)读得出圆润。全平台图标已用 `tauri icon` 重新生成。
- **文件日志隔天自动 gzip 压缩**:每日轮转(及启动时)把昨天及更早的明文 `gateway-*.log` 压缩成 `gateway-*.log.gz` 并删除原文件——当天文件保持明文,写入与日志页尾部查看不受影响。压缩先写临时文件,整档解压校验通过才改名落位(坏档/半截档直接丢弃、原文件保留);空日志文件直接删除。过期清理把明文与压缩档一并计算;历史 JSON 行压缩比通常 10×+(`flate2` 已在依赖树里,提为直接依赖)。
- **更新页版本号单独一行**(Claude Desktop 风格):版本卡片改为大字版本号打头,不再挤在「当前版本」标签行里;编译时间/操作系统/系统架构/程序文件照旧排在下面。顺带移除不再使用的 `update_current_version` 文案键。
- **更新扫描不再记忆任意目录**:更新器此前会把启动来源目录写进 `~/.linx-agent/update-scan.json` 永久记忆并长期扫描——只要某个目录被记过一次(比如开发机的 `target\release`),之后每次检查更新都会从那里"发现新版本",哪怕程序已经从正常安装目录运行。现在扫描范围收敛为**exe 所在目录 + 其 `update` 下载子目录 + 显式配置的扫描目录**三项;记忆目录机制与 `update-scan.json` 状态文件移除(启动时顺带删除旧状态文件)。从旧运行目录搬迁的自愈(`--from`)不受影响。

#### 修复
- **批量测试恢复真并发、不再比串行慢**(批量测试并发化引入的回归,用户反馈"比串行批量测试还慢"):后端有界并发用 `tasks.remove(0).await` 补位,等的是**队头最老的任务**而非注释所称"任一任务"——队头一个挂满 30s 超时的死模型会把其余 7 个空位全部卡住,并发塌缩成近似串行,上游死模型越多越慢。`test_models` 与 `test_models_image` 都改用 `JoinSet::join_next()`(任意任务落地立即补位,真 8 并发)。前端此前两轮**串行**(先等有效性整批、再等图片整批),且全部结束前不刷任何行——按钮卡"测试中…"几分钟(观感"点了没反应")。现在两轮 `Promise.all` 并行,各自结果落地即刷行;总时长从"有效性 + 图片"降为"max(有效性, 图片)"。
- **日志列表刷新不再弹回顶部**(用量面板引入的回归):滚动锚定恢复原来用绝对 `scrollTop` 赋值,只在「清空列表把滚动位置钳到 0」时碰巧正确。列表上方内容变高(新增用量统计面板)后清空不再触发钳制,恢复公式算出 0——每次 3 秒重建都把视图弹回最上面。恢复改为**相对调整**(`scrollTop += 锚行当前偏移 − 期望偏移`),钳没钳都正确。空日志的 early-return 路径也会刷新用量面板,统计表在无请求时照样更新。
- **检查更新时窗口不再「未响应」**:`check_update`、`apply_update`、`get_version`、`list_wifi_networks`、`current_wifi_ssid` 这几个 Tauri 命令是同步函数,而 Tauri 把同步命令放在**主线程(UI 线程)**执行。它们内部都有阻塞操作——GitHub API 查询(30s 超时)、120s 超时的下载、多目录扫描、`reg query` / `netsh` 子进程——网络慢或断网时 WebView 消息循环被卡住几十秒,Windows 判定窗口「未响应」(更新页停在「正在检查更新…」)。五个命令全部改为 `tauri::async_runtime::spawn_blocking`(阻塞线程池)执行阻塞工作,UI 保持响应;托盘路径本来就开了独立后台线程,不受影响。

---

## [0.0.20261213142709] - 2026-12-13

### EN

#### Changed
- **The "Update Sources" card moved from Settings to the Update page**, right below the version card: download URL, scan directory and auto-check interval now live where they are used, with a dedicated save button. Also fixed the swapped/missing placeholder translations — the download URL field showed the raw key `update_url_placeholder` (key absent from the language table) while the scan-directory field showed the URL placeholder text.

---

## 中文

### [0.0.20261213142709] - 2026-12-13

#### 变更
- **「更新包来源」卡片从设置页挪到「更新」页**(版本卡片正下方):下载 URL、扫描目录、自动检查周期放到了使用它们的地方,并带独立的「保存配置」按钮。顺带修掉占位文案错乱——下载 URL 输入框显示的是未翻译的键名 `update_url_placeholder`(语言表缺这个键),扫描目录框里放的却是 URL 占位文案。

---

## [0.0.20261213122546] - 2026-12-13

### EN

#### Fixed
- **"Already the latest" is no longer reported as an error**: when every platform asset on the release is older than the running version, the updater surfaced a raw error string ("线上没有比当前版本新的更新包(或没有当前平台的产物)") that the UI prefixed with the misleading "保存失败" toast. The backend now distinguishes this case (sentinel error converted to a "no update" result) so the update page shows the normal **已是最新版本** status; only genuine failures (network/API errors, or a release with no build for this platform at all) show the "检查更新失败" error message.

#### Changed
- **Downloaded update packages are stored in an `update` subfolder** of the executable directory instead of cluttering the program directory. The scan (check update / tray watcher) and startup cleanup both cover the subfolder: a downloaded package is copied to the startup directory as the resident version when applied, and the leftover in `update\` is deleted as "consumed" on the next start.

---

## 中文

### [0.0.20261213122546] - 2026-12-13

#### 修复
- **「已是最新版本」不再被当成错误报出**:线上 Release 有本平台产物但都不比当前版本新时,更新器把原始错误串("线上没有比当前版本新的更新包(或没有当前平台的产物)")直接抛给 UI,套上不搭调的「保存失败」提示。后端现在把这种情形单独识别(哨兵错误转成"无更新"结果),更新页正常显示**已是最新版本**;只有真故障(网络/API 错误、或整个 Release 连本平台产物都没有)才显示「检查更新失败」错误提示。

#### 变更
- **下载的更新包收进程序目录的 `update` 子目录**,不再散在程序目录。扫描(检查更新/托盘 watcher)与启动清理都覆盖该子目录:应用更新时把下载包复制为启动目录的常驻版本,`update\` 里的原文件由下次启动按「已消费」删除。

---

## [0.0.20261213120322] - 2026-12-13

### EN

#### Changed
- **Stale versions are cleaned up right after an update lands**: the residual cleanup now also covers the configured extra scan directory (`update.local_dir`), so downloaded packages pile up no more; and it runs **after** the new process has acquired the single-instance guard — at that moment the old instance has exited and released its file locks, so the replaced resident exe and other outdated copies are deleted in one pass instead of waiting for "next start".
- Restart hand-off waits bumped from 1.5 s to 2.5 s (update restart / restart app / tray restart): the exiting process spends up to 2 s in tray-hide fallback sleep, so a 1.5 s wait could let the successor race for the mutex/port and degrade into "activate existing window" or a failed bind.

---

## 中文

### [0.0.20261213120322] - 2026-12-13

#### 变更
- **更新落地后立即清理本机过时版本**:残留清理范围加入配置的额外扫描目录(`update.local_dir`)——下载落盘的更新包消费后不再越积越多;清理时机挪到**单实例接管成功之后**——此刻旧实例已退出、文件锁已释放,被替换的旧常驻 exe 与其他过时副本一次删净,不用等"下次启动"。
- 重启交接等待从 1.5 秒提到 2.5 秒(更新重启/重启应用/托盘重启):退出流程里托盘隐藏有最长 2 秒兜底睡眠,1.5 秒等不完,接班进程会抢锁失败退化成"唤醒已有窗口"或绑端口失败。

---

## [0.0.20261213114745] - 2026-12-13

### EN

#### Fixed
- **Tray "Check Update" now honors the built-in GitHub URL**: the tray's update-settings reader returned the raw config value, so with an empty update URL (the default) it only scanned local directories and reported "already the latest" even when a newer release existed online. It now falls back to the built-in GitHub Releases URL exactly like the GUI commands, so all tray paths (manual check, silent periodic check, restart-to-update) query GitHub.

---

## 中文

### [0.0.20261213114745] - 2026-12-13

#### 修复
- **托盘「检查更新」补上内置 GitHub 地址回退**：托盘的更新设置读取原样返回配置值——更新 URL 留空（默认）时只扫了本地目录，线上有新版本也报「已是最新版本」。现在与 GUI 命令一致回退内置 GitHub Releases 地址，托盘三条路径（手动检查/静默周期检查/重启更新版本）都会查线上。

---

## [0.0.20261213112957] - 2026-12-13

### EN

#### Fixed
- **Wrong-architecture update packages are rejected** (os error 216 on "Update and Restart"): the CI release workflow let both Windows jobs publish an unsuffixed canonical package `linx-agent-<mm>.<ts>.exe`; `download-artifact` merge-multiple silently overwrote the x64 one with the ARM64 build, so an x64 machine downloaded it, replaced the entry exe and failed to spawn (`ERROR_EXE_MACHINE_TYPE_MISMATCH`). Now: only `windows-amd64` publishes the canonical package (the arm64 job publishes only its `-windows-arm64` variant); the updater validates the image header (PE / ELF / Mach-O) of candidate packages — local scans skip foreign-arch files, downloads are refused, and installation aborts as a last resort before any file is touched; GitHub asset picking prefers the explicit `-<platform>-<arch>` variant over the unsuffixed canonical package at the same timestamp; the entry exe is refreshed only after the new process has been spawned successfully, so a failed update can no longer leave a broken entry exe behind.

---

## 中文

### [0.0.20261213112957] - 2026-12-13

#### 修复
- **拒收错误架构的更新包**（「更新并重启」报 os error 216）：CI 打版工作流允许两个 Windows job 都发布无后缀规范包 `linx-agent-<mm>.<ts>.exe`，`download-artifact` merge-multiple 合并时同名互相覆盖——ARM64 覆盖了 x64，x64 机器检查更新把它下载下来、刷掉入口 exe 后 spawn 失败（`ERROR_EXE_MACHINE_TYPE_MISMATCH`）。现在：只有 `windows-amd64` 发布规范包（arm64 job 只发带 `-windows-arm64` 后缀的变体）；更新器校验候选包映像头（PE / ELF / Mach-O）——本地扫描跳过异构文件、下载拒收、安装前兜底取消（任何文件被改动之前）；GitHub 资产挑选在相同编译时间下优先带 `-<平台>-<架构>` 后缀的显式变体；入口 exe 改为在新进程 spawn 成功后才刷新——更新失败不再留下坏掉的入口。

---

## [0.0.20261212184250] - 2026-12-12

### EN

#### Added / 新增
- **GitHub Releases as an update source**: a `https://github.com/<owner>/<repo>/releases` URL (or `.../releases/latest`) in the update-URL setting is resolved via the GitHub API to the latest release; the asset matching the current platform/arch is picked by build-timestamp, previewed before download and re-verified via the binary build stamp afterwards. Leaving the setting empty now falls back to the built-in GitHub Releases URL.
- **Auto-check interval for updates** (Update page / settings): the tray silently checks for updates on a configurable schedule — default 24 hours, `0` disables periodic checking (a manual "Check Update" and the startup check remain). The interval takes effect without restart.
- **Bilingual release notes** on GitHub Releases: English first, then Chinese.
- **Version number fully dynamic**: all three segments are derived — major.minor from `Cargo.toml` (`CARGO_PKG_VERSION`), third segment from the build timestamp. No literal version is left in code, scripts or CI; Windows file/product version and release tags (`v<major.minor>.<ts>`) follow automatically.
- **CHANGELOG.md**: this bilingual changelog.

#### Changed / 变更
- Release notes on GitHub Releases are now English-first with a Chinese section below.
- Tray update behavior: after the startup silent check, checks repeat on the configured interval; local-scan watcher (30 s) still flips the menu item to "Restart to Update" as soon as a new local package appears.

#### Fixed / 修复
- CI `paths-ignore` no longer uses negated patterns (docs-only commits under `.github/` correctly skip builds).

---

## 中文

### [0.0.20261212184250] - 2026-12-12

#### 新增
- **GitHub Releases 更新来源**:更新地址填 `https://github.com/<owner>/<repo>/releases`(或 `.../releases/latest`)时,通过 GitHub API 查询最新发布,按本机平台/架构挑选产物、下载前按编译时间戳预筛、下载后用二进制编译标记复核;更新地址留空自动回退内置 GitHub Releases 地址。
- **自动检查更新周期**(「设置」页更新卡片):托盘按配置周期静默检查更新——默认 24 小时,`0` = 关闭周期检查(启动检查与手动「检查更新」保留);改周期无需重启即生效。
- **Release 说明双语化**:GitHub Releases 发布说明英语在前、中文在后。
- **版本号三段全动态**:major.minor 从 `Cargo.toml`(`CARGO_PKG_VERSION`)推导,第三段为编译时间戳;代码、脚本、CI 中不再有字面量版本段,Windows 文件/产品版本与发布标签(`v<major.minor>.<ts>`)自动跟随。
- **CHANGELOG.md**:本中英双语变更记录。

#### 变更
- GitHub Releases 发布说明改为英语在前、中文在后。
- 托盘更新检查:启动静默检查之后按配置周期循环复查;30 秒本地扫描 watcher 保留,本机出现新更新包时菜单项仍会自动变「重启更新版本」。

#### 修复
- CI `paths-ignore` 去掉否定模式(`.github/` 下纯文档提交正确跳过打版)。

---

## [0.0.20261212155830] - 2026-12-12

### EN

#### Added
- Six-platform build matrix (windows-amd64 / windows-arm64 / macos-arm64 / macos-x64 / linux-amd64 / linux-arm64) with a single unified version per run and bilingual feature notes on each Release.
- Push-to-main auto-release workflow (tags and manual dispatch kept as alternates).
- README: guide for Option A/B (GitHub Actions AI bot, `@linx` mentions).

#### Fixed
- linux-arm64: cross-compilation from an x86 runner replaces the ARM-runner bundler path (binfmt registration, dpkg `--force-overwrite`, noble-security suite, hand-assembled AppImage — zero ARM execution needed).

---

## 中文

### [0.0.20261212155830] - 2026-12-12

#### 新增
- 六平台打版矩阵(windows-amd64 / windows-arm64 / macos-arm64 / macos-x64 / linux-amd64 / linux-arm64),每次打版统一版本号,Release 附双语功能介绍。
- 推送到 main 即自动打版(标签与手动触发保留备用)。
- README:方案 A/B(GitHub Actions AI 机器人、`@linx` 提及)使用指南。

#### 修复
- linux-arm64:改用 x86 runner 交叉编译,不再依赖 ARM 机器(binfmt 注册、dpkg `--force-overwrite`、补 noble-security 套件、手工组装 AppImage,全程零 ARM 执行)。

---

## [0.0.0] - 2026-12-11(初版 / Initial)

### EN

#### Added
- **LLM proxy gateway**: local HTTP server; clients (Codex, Claude Code, DeepSeek harness…) point `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` at it.
- **Multi-upstream**: Anthropic / DeepSeek / Gemini / any OpenAI-compatible endpoint, routed by model prefix / client protocol / request headers / client IP (CIDR & wildcard) / Wi-Fi SSID / image presence; ordered targets with failover, route references, master-route fallback, per-route enable & priority ordering.
- **Multi-protocol translation**: Anthropic `/v1/messages`, OpenAI `/v1/chat/completions`, OpenAI Responses `/v1/responses`, Gemini `:generateContent` — bodies, responses, SSE streaming and tool calls translated both ways.
- **Safety classifier as a special route**: keyword trigger, block or model-verdict actions, three-state verdicts (safe/unsafe/uncertain) with a human-confirmation loop (`【需要人工确认】` + `ok`/`no` reply).
- **Plugin system**: external processes speaking JSON Lines over stdin/stdout (any language); can take over upstream forwarding or do request pre-transforms.
- **CLI mode** (`agent serve`): headless gateway, no admin endpoints, minimal-memory mode; config hot-reload via Windows named event + 2 s mtime polling; daily log files kept 10 days.
- **GUI** (Tauri 2, left menu + workspace): AI providers (per-upstream proxy, masked keys, model fetch & picker, batch model testing, enable/disable, collapsible cards), routes (multi-target failover, conditions, collapse, priority ↑/↓), plugins, Agent client management (Claude Code / Codex / DeepSeek harness / OpenCode apply & restore with backups), request logs, settings (theme, local keys, outbound URL, update sources), system tray (close = hide, left-click = show, update menu), single-instance, self-update with versioned resident binaries.
- **Client config management**: writes gateway address + live model catalog into `~/.claude/settings.json`, `~/.codex/config.toml` (+ model catalog JSON, daemon restart), `~/.dsh/settings.yaml`, `~/.config/opencode/opencode.json`; backups before every write, one-click restore.

---

## 中文

### [0.0.0] - 2026-12-11(初版 / Initial)

#### 新增
- **大模型代理网关**:本机 HTTP 服务器,Codex / Claude Code / DeepSeek harness 等客户端把 `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` 指到本机即可使用。
- **多上游**:Anthropic / DeepSeek / Gemini / 任意 OpenAI 兼容端点;按模型前缀、客户端协议、请求头、客户端 IP(CIDR 与通配)、Wi-Fi SSID、是否含图片路由;目标按顺序容灾,支持路由引用、主路由回退、路由生效开关与优先级排序。
- **多协议互通**:Anthropic `/v1/messages`、OpenAI `/v1/chat/completions`、OpenAI Responses `/v1/responses`、Gemini `:generateContent`,请求体/响应体/流式 SSE/工具调用自动翻译。
- **安全分类器 = 特殊路由**:关键词触发、block / model 两种动作、三态判定(safe/unsafe/uncertain),uncertain 走人工确认闭环(`【需要人工确认】` + 回复 `ok`/`no`)。
- **插件系统**:外部进程,stdin/stdout JSON Lines 通信(语言无关);可接管上游转发或做请求前置变换。
- **命令行模式**(`agent serve`):无窗口、无管理端点、最小内存模式;配置热重载(Windows 命名事件 + 2 秒 mtime 轮询兜底);日志按天切分、保留 10 天。
- **GUI**(Tauri 2,左侧菜单 + 右侧功能区):AI 提供商(每上游独立代理、密钥脱敏、一键拉取模型勾选、批量测试、生效开关、卡片折叠)、路由(多目标容灾、匹配条件、折叠、优先级 ↑/↓)、插件、Agent 客户端管理(Claude Code / Codex / DeepSeek harness / OpenCode 应用与还原,写入前自动备份)、请求日志、设置(主题、本机密钥、对外 URL、更新来源)、系统托盘(关闭 = 隐藏、左键 = 显示、更新菜单)、单实例、自更新(带版本号常驻文件)。
- **客户端配置管理**:把网关地址 + 生效模型清单写入 `~/.claude/settings.json`、`~/.codex/config.toml`(+ 模型目录 JSON、daemon 重启)、`~/.dsh/settings.yaml`、`~/.config/opencode/opencode.json`;每次写入前备份,一键还原。

[0.0.20261212184250]: https://github.com/allon2/linx-agent/releases/tag/v0.0.20261212184250
[0.0.20261212155830]: https://github.com/allon2/linx-agent/releases/tag/v0.0.20261212155830
