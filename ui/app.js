// 前端:配置编辑器 + 请求日志。纯 HTML/CSS/JS,无构建步骤。
// 依赖 withGlobalTauri 提供的 window.__TAURI__。

const { invoke } = window.__TAURI__.core;

// ---- 全局状态 ----
let cfg = null; // 当前配置对象
let status = null; // 网关状态
let logTimer = null;
// 路由卡片折叠状态(按路由名记;无名路由用下标 "idx:N" 记)。
const routeCollapseState = new Map();
// 路由目标框折叠状态(键 = "路由名#目标序号";目标增删会重排,折叠态跟着序号走)。
const targetCollapseState = new Map();

// ---- 主题(默认跟随系统) ----
const THEMES = ["system", "light", "dark"];
let themeMode = "system";

// ---- 字体大小(小/标准/大,存 localStorage,立即生效) ----
const FONT_SIZES = ["small", "normal", "large"];
let fontSizeMode = "normal";

function systemPrefersDark() {
  return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function applyTheme() {
  const dark = themeMode === "dark" || (themeMode === "system" && systemPrefersDark());
  document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
  // 主题下拉框在「设置」面板里,这里只同步选中值(选项文案由 renderSettings 负责)。
  const sel = document.getElementById("themeSelect");
  if (sel && [...sel.options].some((o) => o.value === themeMode)) sel.value = themeMode;
}

function setTheme(mode) {
  if (!THEMES.includes(mode)) return;
  themeMode = mode;
  try {
    localStorage.setItem("agent-theme", mode);
  } catch (e) {
    /* 隐私模式下 localStorage 不可用,忽略 */
  }
  applyTheme();
}

function initTheme() {
  let saved = null;
  try {
    saved = localStorage.getItem("agent-theme");
  } catch (e) {
    /* ignore */
  }
  themeMode = saved && THEMES.includes(saved) ? saved : "system";
  applyTheme();
  // 跟随系统时,系统主题变化实时切换。
  if (window.matchMedia) {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => {
      if (themeMode === "system") applyTheme();
    };
    if (mq.addEventListener) mq.addEventListener("change", onChange);
    else if (mq.addListener) mq.addListener(onChange);
  }
}

function applyFontSize() {
  if (fontSizeMode === "normal") {
    document.documentElement.removeAttribute("data-font-size");
  } else {
    document.documentElement.setAttribute("data-font-size", fontSizeMode);
  }
  // 设置页下拉框同步选中值(选项文案由 renderSettings 负责)。
  const sel = document.getElementById("fontSizeSelect");
  if (sel && [...sel.options].some((o) => o.value === fontSizeMode)) sel.value = fontSizeMode;
}

function setFontSize(mode) {
  if (!FONT_SIZES.includes(mode)) return;
  fontSizeMode = mode;
  try {
    localStorage.setItem("agent-font-size", mode);
  } catch (e) {
    /* 隐私模式下 localStorage 不可用,忽略 */
  }
  applyFontSize();
}

function initFontSize() {
  let saved = null;
  try {
    saved = localStorage.getItem("agent-font-size");
  } catch (e) {
    /* ignore */
  }
  fontSizeMode = saved && FONT_SIZES.includes(saved) ? saved : "normal";
  applyFontSize();
}

// ---- 通用 DOM 工具 ----
function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function setStatus(text, isError) {
  document.getElementById("statusText").textContent = text;
  document.getElementById("statusDot").className = isError ? "dot err" : "dot";
}

function field(labelKey, inputEl) {
  const wrap = el("div", "field");
  const label = el("label", null, t(labelKey));
  wrap.append(label, inputEl);
  return wrap;
}

function textInput(value, onInput, placeholderKey) {
  const i = el("input");
  i.value = value ?? "";
  if (placeholderKey) i.placeholder = t(placeholderKey);
  i.addEventListener("input", () => onInput(i.value));
  return i;
}

// 数字输入框:type=number,带 min/max/step;空值回调传 null。
function numberInput(value, onChange, opts) {
  const i = el("input");
  i.type = "number";
  i.value = value ?? "";
  const o = opts || {};
  if (o.min !== undefined) i.min = o.min;
  if (o.max !== undefined) i.max = o.max;
  if (o.step !== undefined) i.step = o.step;
  i.addEventListener("input", () => {
    const v = i.value === "" ? null : Number(i.value);
    onChange(v === null || Number.isFinite(v) ? v : null);
  });
  return i;
}

// 密钥输入框:直接显示脱敏值(如 abcd****wxyz);用户填新值则保存新值,
// 含 **** 的掩码值保存时后端自动保留原密钥。
function secretInput(value, onInput) {
  const i = el("input", "secret-input");
  i.type = "text";
  i.value = value ?? "";
  i.placeholder = t("placeholder_api_key");
  i.addEventListener("input", () => onInput(i.value));
  return i;
}

function selectInput(options, value, onChange) {
  const s = el("select");
  options.forEach(([v, label]) => {
    const o = el("option", null, label);
    o.value = v;
    if (v === value) o.selected = true;
    s.appendChild(o);
  });
  s.addEventListener("change", () => onChange(s.value));
  return s;
}

function protocolOptions() {
  return [
    ["", t("protocol_auto")],
    ["anthropic", t("protocol_anthropic")],
    ["openai", t("protocol_openai")],
    ["responses", t("protocol_responses")],
    ["gemini", t("protocol_gemini")],
  ];
}

// 按地址特征推断协议(与后端 guess_protocol 同一套规则,前端即时判断,
// 地址输入后立刻自动适配,不用点「检测协议」或等拉取模型)。
// 返回 "anthropic" / "openai" / "responses" / "gemini" 或 null(看不出)。
function detectProtocolFromUrl(url) {
  const u = String(url || "").toLowerCase();
  if (!u.trim()) return null;
  // 路径后缀特征(优先级最高:/v1beta/anthropic 这类明确写出协议的)。
  if (/\/v1beta\b/.test(u) || /\/gemini\b/.test(u)) return "gemini";
  if (/\/anthropic\b/.test(u)) return "anthropic";
  if (/\/openai\b/.test(u)) return "openai";
  if (/\/responses\b/.test(u)) return "responses";
  // 域名特征。
  if (u.includes("generativelanguage.googleapis.com") || u.includes("aiplatform.googleapis.com")) {
    return "gemini";
  }
  if (u.includes("anthropic")) return "anthropic";
  if (u.includes("openrouter.ai")) return "openai";
  if (u.includes("deepseek")) return "openai";
  if (u.includes("moonshot") || u.includes("bigmodel.cn") || u.includes("dashscope")) return "openai";
  if (u.includes("minimax")) return "anthropic";
  if (u.includes("openai.com")) return "openai";
  if (u.includes("x.ai") || u.includes("grok")) return "openai";
  if (u.includes("mistral.ai")) return "openai";
  if (u.includes("together.ai") || u.includes("groq.com") || u.includes("fireworks.ai")) return "openai";
  if (u.includes("nvidia.com") || u.includes("integrate.api.nvidia")) return "openai";
  return null;
}

// ---- 页签 ----
function setupTabs() {
  document.querySelectorAll(".side-item").forEach((tab) => {
    tab.addEventListener("click", () => {
      document.querySelectorAll(".side-item").forEach((x) => x.classList.remove("active"));
      tab.classList.add("active");
      document.querySelectorAll(".panel").forEach((p) => p.classList.add("hidden"));
      document.getElementById("panel-" + tab.dataset.tab).classList.remove("hidden");
      if (tab.dataset.tab === "logs") {
        refreshLogs();
        // 每小时用量图:独立数据源(文件日志聚合),get_logs 失败也照画。
        renderHourlyUsage();
        // 切进日志页:显示窗口重置为默认(最新 10 条)。
        logsDisplayCap = LOGS_DISPLAY_DEFAULT;
        logsPendingRebuild = true;
      }
      if (tab.dataset.tab === "agents") loadAgentClients();
      if (tab.dataset.tab === "projects") loadProjectUsage();
      if (tab.dataset.tab === "update") refreshUpdatePanel();
      // 语言切换后更新页输入框的 placeholder 跟随刷新(绑定只做一次)。
      if (tab.dataset.tab === "update" && cfg) renderUpdateSources();
      if (tab.dataset.tab === "sensitive") renderSensitivePanel();
    });
  });
}

// ---- 更新页 ----
// 编译时间(unix 秒)格式化成本地时间字符串。
function formatBuildTime(ts) {
  const n = Number(ts);
  if (!n) return "—";
  const d = new Date(n * 1000);
  const p = (x) => String(x).padStart(2, "0");
  return (
    `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ` +
    `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
  );
}

// 渲染更新页:版本号(0.0.<编译时间>)+ 编译时间 + 系统信息 + 更新操作。
// 「复制诊断信息」把版本/系统/架构/程序路径打包成文本,提交 bug 时一键粘贴。
let lastVersionInfo = {};
async function refreshUpdatePanel() {
  try {
    const v = await invoke("get_version");
    lastVersionInfo = v || {};
    document.getElementById("updateVersion").textContent = v.version || "—";
    document.getElementById("updateBuildTime").textContent = formatBuildTime(v.build_ts);
    document.getElementById("updateOs").textContent = v.os || "—";
    document.getElementById("updateArch").textContent = v.arch || "—";
    const exeEl = document.getElementById("updateExe");
    exeEl.textContent = v.app_exe || "—";
    exeEl.title = v.app_exe || "";
  } catch (e) {
    lastVersionInfo = {};
    document.getElementById("updateVersion").textContent = String(e);
    document.getElementById("updateBuildTime").textContent = "—";
  }
  if (cfg) {
    renderUpdateSources();
    fillUpdateSources();
  }
  document.getElementById("updateCheckResult").textContent = "";
  // 重新打开更新页:进度条复位隐藏(轮询若还在跑,下一轮 tick 会重新显示)。
  document.getElementById("downloadProgress").classList.add("hidden");
  // 后端正有下载在跑(托盘「检查更新」/静默检查发起的,GUI 状态槽没写):
  // 接管轮询,进度条照画——不然打开更新页看不到"正在下载"这回事。
  // autoApplyAfterDownload 不动(托盘路径没有"下载完自动装"语义,完成只亮行)。
  // **不写 #updateCheckResult**(版本卡按钮上方的动作结果行):这行是用户点
  // 「检查更新」/「更新并重启」的结果反馈,自动发现的下载状态不占它——
  // 否则每次打开更新页都"无缘无故"多出一行提示(2026-12-18 用户要求去掉)。
  // 下载动向由「已下载」卡的状态行 + 进度条呈现(showCardDlHint)。
  try {
    const st = await invoke("update_download_status");
    if (st && st.downloading && !updateDlTimer) {
      autoApplyAfterDownload = false;
      showCardDlHint(
        t("update_found_downloading")
          .replace("{v}", st.version || "")
          .replace("{src}", "—")
      );
      startPollDownload(st.version || "", false);
    }
  } catch (_) { /* 状态查不到就算了,不影响面板其余部分 */ }
  // 打开更新页即查一次本机已下载包(不联网),有则亮「重启以更新」行。
  await refreshDownloadedRow();
}

// 组装诊断信息文本(复制按钮用)。
function bugReportText() {
  const v = lastVersionInfo || {};
  return [
    `版本: ${v.version || "?"}`,
    `编译时间: ${formatBuildTime(v.build_ts)}`,
    `操作系统: ${v.os || "?"} (${v.arch || "?"})`,
    `程序文件: ${v.app_exe || "?"}`,
    `时间: ${new Date().toLocaleString()}`,
  ].join("\n");
}

// 复制诊断信息到剪贴板(execCommand 兜底,WebView2 老内核没有 navigator.clipboard)。
async function copyBugInfo() {
  const text = bugReportText();
  let ok = false;
  try {
    await navigator.clipboard.writeText(text);
    ok = true;
  } catch (_) {
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.append(ta);
      ta.select();
      ok = document.execCommand("copy");
      ta.remove();
    } catch (_) {
      ok = false;
    }
  }
  setStatus(ok ? t("bug_info_copied") : t("bug_info_copy_failed"), !ok);
}

// 「更新包来源」表单的当前值,随检查/应用更新发给后端。
// 表单改动未保存时点「检查更新」/「更新并重启」必须按页面上的值跑
// (清空代理 = 直连),不能回落配置里上次保存的旧值。
// 空串显式传给后端(= 表单留空的语义),undefined 才是"没带表单"。
function updateSourceOverrides() {
  const val = (id) => {
    const elx = document.getElementById(id);
    return elx ? elx.value : undefined;
  };
  return {
    source: val("updateSourceSelect"),
    // 下载 URL 字段已撤(2026-12-15,配置字段 update.url 保留):不再传 url
    // 键(undefined = 没带表单)——后端回落配置的 update.url,手工编辑配置
    // 文件的自定义地址仍生效。表单既然不展示 URL,就没有"按页面当前值"语义。
    localDir: val("updateLocalDirInput"),
    proxy: val("updateProxyInput"),
    // 令牌输入框已从表单撤掉(CNB 匿名通道可用后不再必要):显式传空串 =
    // 表单留空语义,后端回落配置里的 update.token(手工配的私有仓库令牌仍生效)。
    token: "",
  };
}

// 检查更新:扫本机目录 + 按更新源轻量探测线上版本(不下载,秒回)。
// 发现新版本(线上)→ 立即显示结论并转后台下载(轮询状态,完成后亮「已下载」行);
// 本机已有包 → 直接提示可「重启以更新」;无新版 → 已是最新。
// **结论文案放「已下载」卡的状态行**(2026-12-18 用户要求):「已是最新版本」
// 显示在下方卡片(箭头处)而不是版本卡按钮上方——下载/已下载/检查结论是
// 同一件事的状态,都在那张卡里看。updateCheckResult 只留过程反馈
// (正在检查/失败原因)。
let updateDlTimer = null;

// 把结论文案写进「已下载」卡状态行(占用「暂无已下载的更新包」那个 span;
// 下一次 refreshDownloadedRow 会按真实包状态覆盖回来)。
function showDownloadedStatus(text) {
  const ph = document.getElementById("downloadedPlaceholder");
  if (ph) ph.textContent = text;
}

async function checkUpdate() {
  const out = document.getElementById("updateCheckResult");
  out.textContent = t("update_checking");
  try {
    const r = await invoke("check_update", updateSourceOverrides());
    if (!r.available) {
      out.textContent = "";
      showDownloadedStatus(t("update_none"));
      await refreshDownloadedRow();
      return;
    }
    if (!r.asset_url) {
      // 本机已有更新包:无需下载,「已下载」行直接亮版本(结论在卡片里)。
      out.textContent = "";
      await refreshDownloadedRow();
      return;
    }
    // 线上有新版:立即给出结论(不等下载),转后台下载 + 轮询状态。
    // 版本卡结果行不写(下载动向全在「已下载」卡:提示行 + 进度条)。
    out.textContent = "";
    showCardDlHint(t("update_found_downloading").replace("{v}", r.version).replace("{src}", r.source));
    await startPollDownload(r.version);
  } catch (e) {
    out.textContent = t("update_check_failed") + ": " + String(e);
    await refreshDownloadedRow();
  }
}

// 后台下载更新包并轮询状态:发起 start_update_download,每 2 秒问一次
// update_download_status;完成/失败后刷新「已下载」行并停止轮询。
// 下载本身走停滞看门狗(30s 无数据才判死),慢链路不再像旧 120s 总超时那样误报。
// 轮询间隙(2s)的字节差即下载速度,连同已下载/总大小/百分比画进进度条。
// **只有 done/error 才是终态**(2026-12-16):后端把状态置为 downloading 前
// 要先探测(1~3s),期间轮询读到 idle 不是"下载完了"——立即停轮询会让
// 进度条再不出来(表现为"没有下载进度")。idle 就继续等。
// fromUserAction(2026-12-18):true = 用户点按钮发起(checkUpdate/
// updateAndRestart),终态文案写 #updateCheckResult(动作结果行);
// false = 打开页面自动接管的下载(托盘/静默检查发起),**不写动作结果行**
// ——否则打开更新页就"无缘无故"多一行提示。终态统一由「已下载」行呈现。
async function startPollDownload(ver, fromUserAction = true) {
  if (updateDlTimer) clearInterval(updateDlTimer); // 已有轮询在跑:复用(版本以新点击为准)
  try {
    await invoke("start_update_download", updateSourceOverrides());
  } catch (e) {
    if (fromUserAction) {
      document.getElementById("updateCheckResult").textContent =
        t("update_check_failed") + ": " + String(e);
    } else {
      setStatus(String(e), true);
    }
    return;
  }
  const out = document.getElementById("updateCheckResult");
  const prog = document.getElementById("downloadProgress");
  let lastReceived = 0;
  updateDlTimer = setInterval(async () => {
    let st;
    try {
      st = await invoke("update_download_status");
    } catch (_) {
      return; // 单次查询失败忽略,下轮再问
    }
    if (st.downloading) {
      // 速度 = 与上一轮(2s 前)的字节差;上一轮为 0/回退(新一轮下载)时不显示。
      const speed = lastReceived > 0 && st.received >= lastReceived
        ? Math.round((st.received - lastReceived) / 2)
        : 0;
      // 卡片状态行的「发现新版本…正在后台下载」提示:轮询确认在下载就保持亮
      // (refreshDownloadedRow 可能在发起与首轮轮询之间把它清掉——那时
      // updateDlTimer 还没置上,判断不到"下载中")。
      const cardHint = document.getElementById("downloadedDlHint");
      if (cardHint && cardHint.classList.contains("hidden")) {
        showCardDlHint(
          t("update_found_downloading").replace("{v}", st.version || ver).replace("{src}", "—")
        );
      }
      renderDownloadProgress(st, speed);
      lastReceived = st.received;
      return; // 继续等
    }
    if (!st.done && !st.error) return; // 空闲:探测还没完,继续等(见函数注释)
    clearInterval(updateDlTimer);
    updateDlTimer = null;
    prog.classList.add("hidden");
    if (st.done) {
      // 「更新并重启」发起的下载:完成即用刚下好的包换文件重启,不再让
      // 用户手动点一次「重启以更新」(按钮语义就是一步到位)。
      if (autoApplyAfterDownload) {
        autoApplyAfterDownload = false;
        // 卡片提示换成「正在应用更新并重启」(下载→应用同一张卡上可见)。
        showCardDlHint(t("update_applying"));
        if (fromUserAction) out.textContent = t("update_applying");
        try {
          await invoke("apply_downloaded", { localDir: updateSourceOverrides().localDir });
          setTimeout(() => setStatus(t("restart_failed"), true), 8000);
        } catch (e) {
          if (fromUserAction) {
            out.textContent = t("update_check_failed") + ": " + String(e);
          } else {
            setStatus(t("update_check_failed") + ": " + String(e), true);
          }
          await refreshDownloadedRow();
        }
        return;
      }
      if (fromUserAction) {
        out.textContent = t("update_downloaded_ready").replace("{v}", st.version || ver);
      }
      await refreshDownloadedRow();
    } else {
      autoApplyAfterDownload = false;
      if (fromUserAction) {
        out.textContent = t("update_check_failed") + ": " + st.error;
      } else {
        setStatus(t("update_check_failed") + ": " + st.error, true);
      }
      await refreshDownloadedRow();
    }
  }, 2000);
}

// 渲染后台下载进度行:「正在下载 <版本> … <p>% · 已下载 / 总大小 · 速度」
// + 进度条填充。speed = 与上轮轮询的字节差换算的字节/秒(0 = 首轮/未知,不显示)。
// 总大小未知(total=0,服务器没给 Content-Length)时只显示
// 已下载字节数与速度,不算百分比(条不定宽,用条纹流动示意进行中)。
function renderDownloadProgress(st, speed) {
  const prog = document.getElementById("downloadProgress");
  const txt = document.getElementById("downloadProgressText");
  const bar = document.getElementById("downloadProgressBar");
  prog.classList.remove("hidden");
  const recv = Number(st.received) || 0;
  const total = Number(st.total) || 0;
  const v = st.version || "";
  const recvS = fmtBytes(recv);
  let pct;
  if (total > 0) {
    const p = Math.min(100, Math.round((recv / total) * 100));
    bar.style.width = p + "%";
    bar.classList.remove("udp-indeterminate");
    pct = `${p}% · ${recvS} / ${fmtBytes(total)}`;
  } else {
    bar.style.width = "100%";
    bar.classList.add("udp-indeterminate");
    pct = recvS;
  }
  if (speed > 0) pct += ` · ${fmtBytes(speed)}/s`;
  txt.textContent = t("update_downloading_progress")
    .replace("{v}", v)
    .replace("{info}", pct);
}

// 字节数格式化:B / KB / MB / GB(1 位小数,整数不带小数点),进度行用。
function fmtBytes(n) {
  const v = Number(n) || 0;
  if (v >= 1024 * 1024 * 1024) {
    const g = v / (1024 * 1024 * 1024);
    return (g >= 100 ? g.toFixed(0) : g.toFixed(1)) + " GB";
  }
  if (v >= 1024 * 1024) {
    const m = v / (1024 * 1024);
    return (m >= 100 ? m.toFixed(0) : m.toFixed(1)) + " MB";
  }
  if (v >= 1024) return (v / 1024).toFixed(0) + " KB";
  return v + " B";
}

// 已下载状态卡(常驻,Magpie 式独立卡片):查本机已下载的新版本包,
// 两种状态整组切换——
//   有包 → 「<版本> 已下载」+「重启以更新」按钮;
//   无包/查询失败 → 「暂无已下载的更新包」+「检查」按钮(点了就走
//   checkUpdate,顺手把"占位状态怎么解除"的路径也放进这张卡)。
// 卡片本身不隐藏——用户随时能看到"本地有没有包"这一状态。
async function refreshDownloadedRow() {
  const ph = document.getElementById("downloadedPlaceholder");
  const verEl = document.getElementById("downloadedVersion");
  const applyBtn = document.getElementById("applyDownloadedBtn");
  const checkBtn = document.getElementById("checkUpdateInlineBtn");
  const dlHint = document.getElementById("downloadedDlHint");
  let r = null;
  try {
    r = await invoke("check_downloaded", { localDir: updateSourceOverrides().localDir });
  } catch (_) { /* 查询失败按无包显示 */ }
  // 下载提示:后台下载进行中(轮询已亮)就保持;此处是终态(完成/失败/打开页面),
  // 没有进行中的下载时清掉,状态行回归「已下载/暂无」。
  if (!updateDlTimer && dlHint) {
    dlHint.classList.add("hidden");
    dlHint.textContent = "";
  }
  if (r && r.downloaded) {
    ph.classList.add("hidden");
    checkBtn.classList.add("hidden");
    verEl.classList.remove("hidden");
    applyBtn.classList.remove("hidden");
    verEl.textContent = t("downloaded_ready").replace("{v}", r.version);
    verEl.title = r.path || "";
  } else {
    ph.classList.remove("hidden");
    checkBtn.classList.remove("hidden");
    verEl.classList.add("hidden");
    applyBtn.classList.add("hidden");
  }
}

// 「重启以更新」:用已下载的更新包直接换文件重启,不做网络检查、不重新下载。
async function applyDownloaded() {
  let r;
  try {
    r = await invoke("check_downloaded", { localDir: updateSourceOverrides().localDir });
  } catch (e) {
    setStatus(String(e), true);
    return;
  }
  if (!r || !r.downloaded) {
    setStatus(t("apply_downloaded_missing"), true);
    return;
  }
  if (!confirm(t("apply_downloaded_confirm").replace("{v}", r.version))) return;
  try {
    await invoke("apply_downloaded", { localDir: updateSourceOverrides().localDir });
    // 成功时旧进程很快退出;若还在,提示失败。
    setTimeout(() => setStatus(t("restart_failed"), true), 8000);
  } catch (e) {
    setStatus(t("update_check_failed") + ": " + String(e), true);
  }
}

// 更新并重启:先轻量探测拿版本号确认(不下载,秒回),确认后**转后台下载
// + 轮询进度(同「检查更新」链路),下载完成自动 apply_downloaded 换文件
// 重启**。不再走 apply_update 一步到位黑盒——那时前端只有一行
// 「正在应用更新并重启…」,几十 MB 包在慢链路下没有任何进度反馈
// (表现为"点了更新并重启就没反应/不知道在下哪")。本机已有更新包时
// 确认后直接装,不再联网。
let autoApplyAfterDownload = false;

async function updateAndRestart() {
  const out = document.getElementById("updateCheckResult");
  out.textContent = t("update_checking");
  let r;
  try {
    r = await invoke("check_update", updateSourceOverrides());
  } catch (e) {
    out.textContent = t("update_check_failed") + ": " + String(e);
    return;
  }
  if (!r.available) {
    // 结论文案放「已下载」卡状态行(与「检查更新」一致,版本卡不留结论)。
    out.textContent = "";
    showDownloadedStatus(t("update_none"));
    return;
  }
  out.textContent = t("update_found").replace("{v}", r.version).replace("{src}", r.source);
  if (!confirm(t("update_confirm").replace("{v}", r.version))) {
    out.textContent = "";
    return;
  }
  // 本机已有更新包:直接用已下载的包换文件重启(不联网)。
  if (!r.asset_url) {
    out.textContent = t("update_applying");
    try {
      await invoke("apply_downloaded", { localDir: updateSourceOverrides().localDir });
      setTimeout(() => setStatus(t("restart_failed"), true), 8000);
    } catch (e) {
      out.textContent = t("update_check_failed") + ": " + String(e);
    }
    return;
  }
  // 线上有新版:后台下载(带进度条),完成自动换文件重启。
  // 版本卡结果行不写——下载动向全在「已下载」卡(提示行 + 进度条)。
  autoApplyAfterDownload = true;
  showCardDlHint(t("update_found_downloading").replace("{v}", r.version).replace("{src}", r.source));
  await startPollDownload(r.version);
}

// 「已下载」卡片状态行上的「发现新版本…正在后台下载」提示:下载发起时亮
// (与结果行同文案,卡片内直接可见下载动向),终态(完成/失败/无包)由
// refreshDownloadedRow 统一清掉、恢复「已下载/暂无」状态。
function showCardDlHint(text) {
  const hint = document.getElementById("downloadedDlHint");
  if (!hint) return;
  hint.textContent = text;
  hint.classList.remove("hidden");
  // 下载中占位与「已下载」状态都先藏起:卡片状态行让位给下载提示。
  document.getElementById("downloadedPlaceholder")?.classList.add("hidden");
  document.getElementById("downloadedVersion")?.classList.add("hidden");
}

// 渲染更新页的「更新包来源」卡片(更新源下拉 / 下载 URL / 扫描目录 / 检查周期 /
// 更新代理)。与版本信息一起在切到更新页时刷新;输入改动只写 cfg,
// 点「保存配置」才落盘。
// 访问令牌输入框已撤(CNB 匿名通道可用后不再必要):cfg.update.token 不在
// 表单展示/编辑,保存时原值保留(见下),私有仓库仍可手工写配置。
// 下载 URL 输入框也已撤:更新源下拉(GitHub/CNB/自动)覆盖全部场景,
// cfg.update.url 不在表单展示/编辑,保存时原值保留(见下),手工编辑配置
// 文件的自定义地址仍生效。
function renderUpdateSources() {
  const upd = cfg.update || (cfg.update = { source: null, url: null, local_dir: null, check_interval_hours: null, proxy: null, token: null });
  const srcSelect = document.getElementById("updateSourceSelect");
  const dirInput = document.getElementById("updateLocalDirInput");
  const intervalInput = document.getElementById("updateIntervalInput");
  const proxyInput = document.getElementById("updateProxyInput");
  if (!srcSelect || srcSelect.dataset.bound) return; // 只绑定一次,重填值即可
  srcSelect.dataset.bound = "1";
  // 更新源下拉:自动模式 / GitHub / CNB(与后端 UpdateSource 对应)。
  // 「自定义 URL」已删:custom 与 auto 的解析分支完全相同(URL 原值 + GitHub
  // 地址保留回退,resolve_source 里两分支同代码)——auto + 填 URL 就是它,
  // 独立选项徒增困惑。老配置存过 custom 的回显归 auto(行为不变)。
  [
    ["auto", "update_source_auto"],
    ["github", "update_source_github"],
    ["cnb", "update_source_cnb"],
  ].forEach(([v, key]) => {
    const opt = document.createElement("option");
    opt.value = v;
    opt.textContent = t(key);
    srcSelect.appendChild(opt);
  });
  srcSelect.addEventListener("change", () => {
    upd.source = srcSelect.value || null;
  });
  dirInput.dataset.bound = "1";
  dirInput.placeholder = t("update_local_dir_placeholder");
  dirInput.addEventListener("input", () => (upd.local_dir = dirInput.value.trim() || null));
  intervalInput.dataset.bound = "1";
  intervalInput.addEventListener("input", () => {
    const v = intervalInput.value === "" ? null : Number(intervalInput.value);
    upd.check_interval_hours = v !== null && Number.isFinite(v) ? v : null;
  });
  proxyInput.dataset.bound = "1";
  proxyInput.placeholder = t("update_proxy_placeholder");
  proxyInput.addEventListener("input", () => (upd.proxy = proxyInput.value.trim() || null));
  document.getElementById("updateSaveBtn").addEventListener("click", async () => {
    const btn = document.getElementById("updateSaveBtn");
    btn.disabled = true;
    try {
      await invoke("save_config", { config: cfg });
      setStatus(t("status_ok"), false);
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
    } finally {
      btn.disabled = false;
    }
  });
}

// 把 cfg.update 的当前值填进「更新包来源」输入框(每次切到更新页都刷新,
// 避免别处保存后显示陈旧值;正在输入的焦点不覆盖)。
function fillUpdateSources() {
  const upd = cfg.update || (cfg.update = { source: null, url: null, local_dir: null, check_interval_hours: null, proxy: null, token: null });
  const srcSelect = document.getElementById("updateSourceSelect");
  const dirInput = document.getElementById("updateLocalDirInput");
  const intervalInput = document.getElementById("updateIntervalInput");
  const proxyInput = document.getElementById("updateProxyInput");
  // 回显模式:配置空(null/undefined/未识别值)= 自动模式(与后端 parse 一致)。
  // 老配置存过 custom 的也归 auto(custom 选项已删;auto + URL 字段行为等价)。
  const mode = ["github", "cnb"].includes(upd.source) ? upd.source : "auto";
  if (srcSelect) srcSelect.value = mode;
  if (document.activeElement !== dirInput) dirInput.value = upd.local_dir ?? "";
  if (document.activeElement !== intervalInput)
    intervalInput.value =
      upd.check_interval_hours === null || upd.check_interval_hours === undefined
        ? 24
        : upd.check_interval_hours;
  if (document.activeElement !== proxyInput) proxyInput.value = upd.proxy ?? "";
  // 令牌与下载 URL 不在表单回显/编辑(输入框已撤);cfg.update.token/url 原样
  // 保留,保存时随对象整体落盘,手工配置的私有仓库令牌/自定义地址不受影响。
}

// ---- 上游 ----
// 供应商列表:只展示紧凑卡片(名称 + 协议/地址摘要 + 按钮),
// 点「添加」或点某条供应商都弹出编辑弹窗,不再在列表里内联铺开表单。
function renderUpstreams() {
  const list = document.getElementById("upstreamsList");
  list.innerHTML = "";
  cfg.upstreams.forEach((u, idx) => {
    const card = el("div", "card upstream-row");
    if (u.enabled === false) card.classList.add("disabled");
    const head = el("div", "card-head");
    // 名称:单击打开编辑弹窗。
    const nameTxt = el("span", "name-text", u.name);
    nameTxt.title = t("provider_edit_hint");
    nameTxt.addEventListener("click", () => openUpstreamModal(u, false));
    head.append(nameTxt);
    // 摘要:协议 · 地址 · 模型数。
    const nModels = (u.models || []).length;
    head.append(
      el("span", "hint upstream-summary", `${u.protocol || "?"} · ${u.base_url || "—"} · ${nModels} ${t("models_count_suffix")}`)
    );
    const spacer = el("div", "grow");
    head.append(spacer);
    // 编辑按钮 → 弹窗。
    const editBtn = el("button", "btn small", t("btn_edit"));
    editBtn.addEventListener("click", () => openUpstreamModal(u, false));
    head.append(editBtn);
    // 生效 / 失效按钮。
    const toggleBtn = el(
      "button",
      "btn small " + (u.enabled === false ? "ghost" : "primary"),
      u.enabled === false ? t("btn_disable") : t("btn_enable")
    );
    toggleBtn.addEventListener("click", async () => {
      u.enabled = u.enabled === false;
      renderUpstreams();
      // 立即落盘:卡片上的生效/失效是高频操作,只改内存的话重开应用就还原。
      try {
        await invoke("save_upstream", { upstream: u });
        setStatus(t("provider_saved").replace("{n}", u.name), false);
      } catch (e) {
        setStatus(t("status_error") + ": " + String(e), true);
        u.enabled = u.enabled === false; // 保存失败回滚
        renderUpstreams();
      }
    });
    head.append(toggleBtn);
    const del = el("button", "btn small danger", t("btn_delete"));
    del.addEventListener("click", async () => {
      if (!confirm(t("confirm_delete"))) return;
      cfg.upstreams.splice(idx, 1);
      renderUpstreams();
      // 立即落盘(删除是破坏性操作,更不能只改内存)。
      try {
        await invoke("save_config", { config: cfg });
        setStatus(t("status_ok"), false);
      } catch (e) {
        setStatus(t("status_error") + ": " + String(e), true);
      }
    });
    head.append(del);
    card.append(head);
    list.append(card);
  });
}

// 构建单个供应商的表单(编辑弹窗内):协议/地址/密钥/模型/默认模型/代理/超时/插件。
function buildUpstreamForm(u) {
  const grid = el("div", "form-grid");
  // 名称独占一行(表单顶部);协议挪到密钥后(名称 → 地址 → 密钥 → 协议)。
  const nameField = field("label_name", textInput(u.name, (v) => (u.name = v)));
  nameField.classList.add("full-row");
  grid.append(nameField);
  // 地址输入后自动适配协议:主动调用后端 detect_protocol 探测(去抖300ms),
  // 推断出结果时直接改写表单协议(手动选过的不覆盖——见 protocolTouched)。
  const protoSel = selectInput(protocolOptions(), u.protocol, (v) => {
    u.protocol = v;
    // 用户手动选了协议:之后地址输入不再自动改。
    u.protocolTouched = true;
  });
  let detectTimer = null;
  const urlField = textInput(u.base_url, async (v) => {
    u.base_url = v;
    if (detectTimer) clearTimeout(detectTimer);
    detectTimer = setTimeout(async () => {
      if (!v.trim()) return;
      try {
        const p = await invoke("detect_protocol", {
          upstream: { base_url: v, model: (u.models || [])[0] || "" },
        });
        if (p && !u.protocolTouched && u.protocol !== p) {
          u.protocol = p;
          protoSel.value = p;
          setStatus(t("protocol_autodetected") + ": " + p, false);
        }
      } catch (e) {
        // 探测失败不阻塞输入,保持当前协议(保存时再兜底)。
      }
    }, 300);
  });
  grid.append(field("label_base_url", urlField));
  grid.append(
    field(
      "label_api_key",
      secretInput(u.api_key, (v) => (u.api_key = v))
    )
  );
  grid.append(field("label_protocol", protoSel));
  // 代理紧跟在协议后面、模型列表之前(2026-12-24 用户反馈):拉取模型/
  // 批量测试都走这个代理,字段在弹窗底部(视口外)时用户先点「拉取模型」
  // 再滚到底填代理,顺序是反的——代理必须先填才对拉取生效。
  grid.append(
    field("label_proxy", textInput(u.proxy, (v) => (u.proxy = v || null), "placeholder_proxy"))
  );
  // 模型列表:表格组件(模型/别名/上下文/多模态/有效/免费/压缩),占满整行。
  const modelsField = el("div", "field full-row");
  modelsField.append(el("label", null, t("label_models")));
  // 拉取模型/自动判断按钮放在模型表格前面，与搜索/全选/批量测试/删除同一工具条
  const modelsBtnRow = el("div", "models-actions");
  const fetchBtn = el("button", "btn small", t("btn_fetch_models"));
  fetchBtn.addEventListener("click", () =>
    fetchAndPickModels(u, fetchBtn, refreshModelsPicker, refreshModelsPicker)
  );
  modelsBtnRow.append(fetchBtn);
  const detectBtn = el("button", "btn small ghost", t("btn_detect_protocol"));
  detectBtn.addEventListener("click", async () => {
    try {
      const p = await invoke("detect_protocol", {
        upstream: { base_url: u.base_url, model: (u.models || [])[0] || "" },
      });
      u.protocol = p;
      protoSel.value = p;
      setStatus(t("detect_protocol_ok") + ": " + p, false);
    } catch (e) {
      setStatus(String(e), true);
    }
  });
  modelsBtnRow.append(detectBtn);
  modelsField.append(modelsBtnRow);

  let modelsPicker = buildModelsPicker(u);
  modelsField.append(modelsPicker);
  // 表格的 renderRows 在 buildModelsPicker 内部——拉取弹窗应用后要重绘表格,
  // 用「重新构建整个 picker」代替(替换 DOM 节点,视觉一致)。
  // 注意:这里的 u 就是调用方传入的对象;编辑弹窗场景里传的是深拷贝草稿,
  // 新建场景里传的是孤立新对象——直接改它都是安全的。
  // curPicker 每次替换后同步:replaceWith 后旧节点已脱离文档,还按旧变量
  // 替换就是空操作(后台测试回调 + 应用回调先后都重绘时,第二次会落空,
  // 表现为"应用了新模型表格却不显示")。
  const refreshModelsPicker = () => {
    const fresh = buildModelsPicker(u);
    modelsPicker.replaceWith(fresh);
    modelsPicker = fresh;
  };
  const aliasHint = el("div", "hint", t("models_alias_hint"));
  modelsField.append(aliasHint);
  grid.append(modelsField);
  grid.append(
    field(
      "label_default_model",
      textInput(u.default_model, (v) => (u.default_model = v || null))
    )
  );
  grid.append(field("label_timeout", textInput(u.timeout_secs, (v) => (u.timeout_secs = Number(v) || 0))));
  grid.append(
    field(
      "label_upstream",
      textInput(u.plugin, (v) => (u.plugin = v || null))
    )
  );
  return grid;
}

// 供应商编辑弹窗:新建与修改共用;保存只写这一个供应商(不动其他配置)。
// 编辑时操作的是**副本**(模型删改/勾选等只在副本上生效),点「保存」才把
// 副本内容写回配置对象——取消/关闭不留半成品改动。
function openUpstreamModal(u, isNew) {
  // 编辑已有供应商:深拷贝一份做草稿;新建时对象本来就是孤立的,直接用。
  const draft = isNew
    ? u
    : JSON.parse(JSON.stringify({ ...u, protocolTouched: u.protocolTouched || false }));
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal upstream-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, isNew ? t("provider_add_title") : t("provider_edit_title")));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");
  body.append(buildUpstreamForm(draft));
  modal.append(body);

  const foot = el("div", "modal-foot");
  const cancelBtn = el("button", "btn small ghost", t("models_cancel"));
  const saveBtn = el("button", "btn small primary", t("btn_save_provider"));
  foot.append(cancelBtn, saveBtn);
  modal.append(foot);

  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  cancelBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  saveBtn.addEventListener("click", async () => {
    if (!draft.name || !draft.name.trim()) {
      setStatus(t("provider_name_required"), true);
      return;
    }
    saveBtn.disabled = true;
    const oldText = saveBtn.textContent;
    saveBtn.textContent = t("saving");
    try {
      await invoke("save_upstream", { upstream: draft });
      // 后端保存成功:把草稿内容写回配置对象(同一条引用,列表/路由页立即可见)。
      Object.assign(u, draft);
      setStatus(t("provider_saved").replace("{n}", draft.name), false);
      renderUpstreams();
      close();
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
      saveBtn.disabled = false;
      saveBtn.textContent = oldText;
    }
  });

  overlay.append(modal);
  document.body.append(overlay);
}

// 路由编辑弹窗:新建与修改共用(与供应商弹窗一致)。
// 弹窗里就是路由卡片同款表单(renderRoutes 的 grid 部分),
// 保存只写这一条路由(整份保存,不动其他路由)。
function openRouteModal(r, isNew) {
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal route-modal");
  const head = el("div", "modal-head");
  head.append(
    el("h3", null, isNew ? t("route_add_title") : t("route_edit_title"))
  );
  // 路由名称输入框就在标题旁:前面加「路由名称」标签(红框位置)。
  // 绑定草稿 name,保存时随草稿一起写;安全分类器路由名可选,普通路由保存时校验非空。
  const nameLabel = el("span", "route-name-label", t("route_name_label"));
  const nameInput = el("input", "route-name-input");
  nameInput.value = r.name || "";
  nameInput.placeholder = t("label_name");
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(nameLabel, nameInput, closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");
  // 编辑弹窗走深拷贝草稿:只改副本,点「保存」后端成功才 Object.assign 写回。
  const draft = JSON.parse(JSON.stringify(r));
  // 草稿的生效状态:旧数据 undefined 视为生效。
  draft.enabled = draft.enabled !== false;
  // 弹窗头部的「生效/失效」滑动开关(与卡片头部同款):只改草稿,保存才写回。
  const dSwLab = el("label", "slide-switch");
  const dSwInput = el("input");
  dSwInput.type = "checkbox";
  dSwInput.checked = draft.enabled;
  dSwInput.title = draft.enabled ? t("target_disable") : t("target_enable");
  const dSwText = el("span", "slide-switch-text", draft.enabled ? t("target_enable") : t("target_disable"));
  dSwText.title = dSwInput.title;
  dSwLab.append(dSwInput, dSwText);
  dSwInput.addEventListener("change", () => {
    draft.enabled = dSwInput.checked;
    dSwInput.title = draft.enabled ? t("target_disable") : t("target_enable");
    dSwText.textContent = draft.enabled ? t("target_enable") : t("target_disable");
    dSwText.title = dSwInput.title;
  });
  head.insertBefore(dSwLab, closeBtn);
  nameInput.addEventListener("input", () => (draft.name = nameInput.value.trim() || null));
  // idx = cfg.routes 里的下标(新建时先 push 占位再弹窗,这里重新取)。
  const idx = cfg.routes.indexOf(r);
  const grid = el("div", "form-grid");
  body.append(grid);
  modal.append(body);

  // 弹窗场景下的重绘:只重建 modal 内的 grid（不是背景面板），这样目标
  // 添加/提供商切换等操作只刷新弹窗内容，不会把弹窗状态丢到背景。
  const rerenderModal = () => {
    grid.innerHTML = "";
    buildRouteFormInto(grid, draft, idx, false, rerenderModal);
  };
  buildRouteFormInto(grid, draft, idx, false, rerenderModal);
  modal.append(body);

  const foot = el("div", "modal-foot");
  const cancelBtn = el("button", "btn small ghost", t("models_cancel"));
  const saveBtn = el("button", "btn small primary", t("btn_save_provider"));
  foot.append(cancelBtn, saveBtn);
  modal.append(foot);

  const close = () => {
    // 新建取消:把占位路由从列表里拿掉,不留空卡片。
    if (isNew) {
      const i = cfg.routes.indexOf(r);
      if (i >= 0) cfg.routes.splice(i, 1);
    }
    overlay.remove();
    renderRoutes();
  };
  closeBtn.addEventListener("click", close);
  cancelBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  saveBtn.addEventListener("click", async () => {
    if (draft.kind !== "classifier" && !draft.name?.trim()) {
      setStatus(t("route_name_required"), true);
      return;
    }
    saveBtn.disabled = true;
    const oldText = saveBtn.textContent;
    saveBtn.textContent = t("saving");
    try {
      // 先把草稿副本写回活对象(cfg.routes[idx])，再保存整份配置。
      // 否则 save_config 发出去的 cfg 里路由还是旧值，取消选中等改动不会落盘。
      Object.assign(r, draft);
      await invoke("save_config", { config: cfg });
      setStatus(t("route_saved"), false);
      close();
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
      saveBtn.disabled = false;
      saveBtn.textContent = oldText;
    }
  });

  overlay.append(modal);
  document.body.append(overlay);
}

// ---- 模型多选组件 ----
// 表格形式:模型 | 别名 | 上下文长度 | 是否有效 | 是否免费 | 上下文压缩 | 是否选中。
// 表头可按输入过滤,「全选」勾选过滤后的所有行;每行可直接编辑。
function buildModelsPicker(u) {
  const wrap = el("div", "models-picker");
  const metaOf = (m) => {
    const map = u.model_meta || (u.model_meta = {});
    return map[m] || (map[m] = { alias: null, context_window: null, valid: true, free: false, image: false, multimodal: false, compact: false, input_price: null, output_price: null });
  };

  // 表头排序状态。
  let sortKey = null; // 当前排序列的字段名
  let sortDir = 1; // 1=升序, -1=降序

  const table = el("table", "model-table");
  const thead = el("thead");
  const htr = el("tr");
  const cols = ["label_model_name", "label_model_alias", "label_model_ctx", "label_model_valid", "label_model_free", "label_model_in_price", "label_model_out_price", "label_model_image", "label_model_multimodal", "label_model_compact"];
  const colFields = ["name", "alias", "ctx", "valid", "free", "in_price", "out_price", "image", "multimodal", "compact"];
  const colLabels = {
    name: t("label_model_name"),
    alias: t("label_model_alias"),
    ctx: t("label_model_ctx"),
    valid: t("label_model_valid"),
    free: t("label_model_free"),
    in_price: t("label_model_in_price"),
    out_price: t("label_model_out_price"),
    image: t("label_model_image"),
    multimodal: t("label_model_multimodal"),
    compact: t("label_model_compact"),
  };
  cols.forEach((k, i) => {
    const th = el("th", null, `${t(k)}  `);
    // 排序箭头。
    const arrow = el("span", "sort-arrow");
    th.append(arrow);
    th.style.cursor = "pointer";
    th.title = t("sort_hint").replace("{col}", colLabels[colFields[i]]);
    th.addEventListener("click", () => {
      if (sortKey === colFields[i]) {
        sortDir = -sortDir;
      } else {
        sortKey = colFields[i];
        sortDir = 1;
      }
      renderRows();
      renderHeaderArrows();
    });
    htr.append(th);
  });
  const renderHeaderArrows = () => {
    [...htr.children].forEach((child, i) => {
      const arrow = child.querySelector(".sort-arrow");
      if (!arrow) return;
      if (sortKey === colFields[i]) {
        arrow.textContent = sortDir === 1 ? " ▲" : " ▼";
      } else {
        arrow.textContent = "";
      }
    });
  };
  htr.append(el("th", null, t("label_model_selected")));
  htr.append(el("th", null, ""));
  thead.append(htr);
  table.append(thead);

  const tbody = el("tbody");
  const rows = [];
  let filterText = "";
  let validOnly = false; // 「有效」复选框:勾上只显示有效模型(配合批量测试结果)

  // 统一过滤:关键字(模型名/别名) + 「有效」复选框。
  // renderRows / 过滤输入 / 全选 / 批量测试后共用,避免三处各写一份漏改。
  const rowVisible = (m, meta) => {
    const kwHit =
      !filterText ||
      m.toLowerCase().includes(filterText) ||
      (meta.alias || "").toLowerCase().includes(filterText);
    const validHit = !validOnly || meta.valid !== false;
    return kwHit && validHit;
  };
  const applyFilter = () => {
    rows.forEach(({ tr, m, meta }) => {
      tr.style.display = rowVisible(m, meta) ? "" : "none";
    });
  };

  const renderRows = () => {
    tbody.innerHTML = "";
    rows.length = 0;
    const list = u.models || [];
    if (!list.length) {
      const tr = el("tr");
      const td = el("td", "hint", t("models_none_selected"));
      td.colSpan = 12;
      tr.append(td);
      tbody.append(tr);
      return;
    }
    // 应用表头排序。
    const sortable = [...list];
    if (sortKey) {
      sortable.sort((a, b) => {
        const ma = metaOf(a);
        const mb = metaOf(b);
        let va, vb;
        switch (sortKey) {
          case "name": va = a; vb = b; break;
          case "alias": va = (ma.alias || "").toLowerCase(); vb = (mb.alias || "").toLowerCase(); break;
          case "ctx": va = ma.context_window || 0; vb = mb.context_window || 0; break;
          case "valid": va = ma.valid === false ? 0 : 1; vb = mb.valid === false ? 0 : 1; break;
          case "free": va = ma.free ? 1 : 0; vb = mb.free ? 1 : 0; break;
          case "in_price": va = ma.input_price || 0; vb = mb.input_price || 0; break;
          case "out_price": va = ma.output_price || 0; vb = mb.output_price || 0; break;
          case "image": va = ma.image ? 1 : 0; vb = mb.image ? 1 : 0; break;
          case "multimodal": va = ma.multimodal ? 1 : 0; vb = mb.multimodal ? 1 : 0; break;
          case "compact": va = ma.compact ? 1 : 0; vb = mb.compact ? 1 : 0; break;
          default: va = a; vb = b;
        }
        if (va < vb) return -sortDir;
        if (va > vb) return sortDir;
        return 0;
      });
    } else {
      sortable.sort((a, b) => a.localeCompare(b));
    }
    sortable.forEach((m) => {
      const meta = metaOf(m);
      const publicName = (meta.alias && meta.alias.trim()) || m;
      const tr = el("tr", "model-row");
      // 模型(上游名)。
      const nameTd = el("td");
      const nameInput = el("input", "cell-input");
      nameInput.value = m;
      nameInput.title = publicName !== m ? `${t("label_model_alias")}: ${publicName}` : "";
      nameInput.addEventListener("change", () => renameModel(u, m, nameInput.value.trim()));
      nameTd.append(nameInput);
      tr.append(nameTd);
      // 别名(公开名),留空则公开名 = 模型名。
      const aliasTd = el("td");
      const aliasInput = el("input", "cell-input");
      aliasInput.value = meta.alias || "";
      aliasInput.placeholder = t("models_alias_placeholder");
      aliasInput.addEventListener("change", () => {
        const v = aliasInput.value.trim();
        if (v) meta.alias = v;
        else delete meta.alias;
        renderRows();
      });
      aliasTd.append(aliasInput);
      tr.append(aliasTd);
      // 上下文长度。
      const ctxTd = el("td");
      const ctxInput = el("input", "cell-input");
      ctxInput.value = meta.context_window || "";
      ctxInput.placeholder = t("models_ctx_placeholder");
      ctxInput.addEventListener("change", () => {
        const v = Number(ctxInput.value.trim());
        meta.context_window = v > 0 ? v : null;
      });
      ctxTd.append(ctxInput);
      tr.append(ctxTd);
      // 是否有效(与「选中」同源:都是 meta.valid,双列任一改动同步另一列)。
      const validTd = el("td", "cell-center");
      const validCb = el("input");
      validCb.type = "checkbox";
      validCb.checked = meta.valid !== false;
      validCb.addEventListener("change", () => {
        meta.valid = validCb.checked;
        selCb.checked = validCb.checked;
        tr.classList.toggle("model-invalid", !validCb.checked);
        // 「有效」过滤开着时,取消有效即隐藏该行。
        applyFilter();
      });
      validTd.append(validCb);
      tr.append(validTd);
      // 是否免费。
      const freeTd = el("td", "cell-center");
      const freeCb = el("input");
      freeCb.type = "checkbox";
      freeCb.checked = !!meta.free;
      freeCb.addEventListener("change", () => {
        meta.free = freeCb.checked;
      });
      freeTd.append(freeCb);
      tr.append(freeTd);
      // 输入/输出单价(每百万 token,美元)。留空 = 未自定义,走内置价表或未计价。
      const mkPriceCell = (field, hintKey) => {
        const td = el("td");
        const inp = el("input", "cell-input");
        inp.type = "number";
        inp.step = "any";
        inp.min = "0";
        inp.value = meta[field] ?? "";
        inp.placeholder = t(hintKey);
        inp.title = t("models_price_hint");
        inp.addEventListener("change", () => {
          const v = Number(inp.value);
          meta[field] = v > 0 ? v : null;
        });
        td.append(inp);
        tr.append(td);
      };
      mkPriceCell("input_price", "models_in_price_placeholder");
      mkPriceCell("output_price", "models_out_price_placeholder");
      // 是否支持图片(多模态视觉输入)。
      const imgTd = el("td", "cell-center");
      const imgCb = el("input");
      imgCb.type = "checkbox";
      imgCb.checked = !!meta.image;
      imgCb.title = t("label_model_image");
      imgCb.addEventListener("change", () => {
        meta.image = imgCb.checked;
      });
      imgTd.append(imgCb);
      tr.append(imgTd);
      // 是否多模态(图像/音频/视频输入)。
      const mmTd = el("td", "cell-center");
      const mmCb = el("input");
      mmCb.type = "checkbox";
      mmCb.checked = !!meta.multimodal;
      mmCb.title = t("label_model_multimodal");
      mmCb.addEventListener("change", () => {
        meta.multimodal = mmCb.checked;
      });
      mmTd.append(mmCb);
      tr.append(mmTd);
      // 上下文压缩(请求超过上下文窗口时网关自动截断早期消息)。
      const compactTd = el("td", "cell-center");
      const compactCb = el("input");
      compactCb.type = "checkbox";
      compactCb.checked = !!meta.compact;
      compactCb.title = t("models_compact_hint");
      compactCb.addEventListener("change", () => {
        meta.compact = compactCb.checked;
      });
      compactTd.append(compactCb);
      tr.append(compactTd);
      // 是否选中(与「有效」同源:都是 meta.valid,双列任一改动同步另一列)。
      const selTd = el("td", "cell-center");
      const selCb = el("input");
      selCb.type = "checkbox";
      selCb.checked = meta.valid !== false;
      selCb.addEventListener("change", () => {
        meta.valid = selCb.checked;
        validCb.checked = selCb.checked;
        tr.classList.toggle("model-invalid", !selCb.checked);
        // 「有效」过滤开着时,取消选中即隐藏该行(与「有效」列同源)。
        applyFilter();
      });
      selTd.append(selCb);
      tr.append(selTd);
      // 删除。
      const opTd = el("td", "cell-ops");
      const del = el("button", "btn small danger", "×");
      del.addEventListener("click", () => {
        u.models = (u.models || []).filter((x2) => x2 !== m);
        if (u.model_meta) delete u.model_meta[m];
        renderRows();
      });
      opTd.append(del);
      tr.append(opTd);
      if (meta.valid === false) tr.classList.add("model-invalid");
      // 过滤。
      tr.style.display = rowVisible(m, meta) ? "" : "none";
      tbody.append(tr);
      rows.push({ tr, m, meta, validCb, selCb, imgCb });
    });
    renderHeaderArrows();
  };
  renderRows();
  table.append(tbody);

  // 过滤输入 + 「有效」过滤 + 全选。
  const toolRow = el("div", "model-toolbar");
  const filter = el("input", "model-filter inline");
  filter.placeholder = t("models_filter_placeholder");
  filter.addEventListener("input", () => {
    filterText = filter.value.trim().toLowerCase();
    applyFilter();
  });
  // 「有效」复选框:勾上只显示有效模型(批量测试判死的行隐藏,配置不动)。
  const validFilterLabel = el("label", "valid-filter");
  const validFilterCb = el("input");
  validFilterCb.type = "checkbox";
  validFilterLabel.title = t("models_valid_filter_hint");
  validFilterCb.addEventListener("change", () => {
    validOnly = validFilterCb.checked;
    applyFilter();
  });
  validFilterLabel.append(validFilterCb, el("span", null, t("label_model_valid")));
  const selectAll = el("button", "btn small ghost", t("models_select_all"));
  selectAll.addEventListener("click", () => {
    rows.forEach(({ validCb, m, meta }) => {
      if (!rowVisible(m, meta)) return;
      meta.valid = true;
      validCb.checked = true;
      validCb.closest("tr").classList.remove("model-invalid");
    });
    renderRows();
  });
  toolRow.append(filter, validFilterLabel, selectAll);
  // 批量测试:逐个向上游发最小对话请求测试有效性，并同时测试是否支持图片。
  // 有效=绿、无效=红，写回「有效」列；图片支持=绿、不支持=红，写回「图片」列。
  const testBtn = el("button", "btn small ghost", t("btn_test_models"));
  let testing = false;
  testBtn.addEventListener("click", async () => {
    if (testing) return;
    if (!(u.models || []).length) {
      setStatus(t("models_none"), true);
      return;
    }
    testing = true;
    testBtn.disabled = true;
    const oldText = testBtn.textContent;
    testBtn.textContent = t("testing_models");
    // 过滤后的可见行才测试(用户可能只想测一部分)。
    const visible = rows.filter(
      ({ tr }) => tr.style.display !== "none"
    );
    // 一次 invoke 传全部可见模型(后端有界并发 8 个在飞),不再前端逐个
    // 串行等待——模型多 + 上游慢时"测试中…"要卡 N × 超时上限。
    const ids = visible.map(({ m }) => (typeof m === "string" ? m : m.id));
    // 行按模型名索引,便于两个测试轮各自落地后独立刷新。
    const rowById = {};
    for (const row of visible) rowById[typeof row.m === "string" ? row.m : row.m.id] = row;
    let okCount = 0;
    let imgOkCount = 0;
    // 应用单个模型的结果到行(有效列 / 图片列),供两轮测试共用。
    const applyResult = (mid, r, kind) => {
      const row = rowById[mid];
      if (!row) return;
      if (kind === "valid") {
        const ok = !!r.ok;
        row.meta.valid = ok;
        row.validCb.checked = ok;
        row.tr.classList.toggle("model-test-ok", ok);
        row.tr.classList.toggle("model-test-fail", !ok);
        if (ok) okCount++;
        else row.tr.title = r.error || `HTTP ${r.status ?? ""}`;
      } else {
        const iok = !!r.ok;
        row.meta.image = iok;
        if (row.imgCb) row.imgCb.checked = iok;
        row.tr.classList.toggle("model-test-image-ok", iok);
        row.tr.classList.toggle("model-test-image-fail", !iok);
        if (iok) imgOkCount++;
      }
    };
    // 单轮测试:发起整批 invoke,结果按 model 归位并逐个刷行(渐进反馈,
    // 不再等全部结束才动——之前两轮串行 + 全零反馈,按钮卡"测试中…"几分钟)。
    const runRound = async (cmd, kind) => {
      let byId = {};
      try {
        const res = await invoke(cmd, { upstream: { ...u, models: ids } });
        for (const r of res || []) byId[r.model] = r;
      } catch (e) {
        // 整批失败(如地址错):所有模型按失败处理,title 带原因。
        ids.forEach((id) => (byId[id] = { ok: false, error: String(e) }));
      }
      for (const id of ids) applyResult(id, byId[id] || {}, kind);
      // 「有效」过滤开着时,新判死的行立即隐藏(配置不动,取消勾选即回来)。
      if (kind === "valid") applyFilter();
    };
    // 两轮并行:有效性 + 图片同时测(此前串行,总时长 = 两轮之和,慢一倍)。
    await Promise.all([
      runRound("test_models", "valid"),
      runRound("test_models_image", "image"),
    ]);
    testBtn.disabled = false;
    testBtn.textContent = oldText;
    testing = false;
    const msg =
      t("test_models_done").replace("{ok}", okCount).replace("{n}", visible.length)
      + "  " + t("test_models_image_done").replace("{ok}", imgOkCount).replace("{n}", visible.length);
    setStatus(msg, okCount === 0 && visible.length > 0);
    // 全部失败:状态栏被编辑弹窗遮住,表现为"没反应"——必须弹窗。
    if (okCount === 0 && visible.length > 0) {
      const firstErr = visible.find(({ tr }) => tr.title);
      const detail = firstErr ? String(firstErr.tr.title).slice(0, 300) : "";
      alert(msg + (detail ? "\n" + detail : ""));
    }
  });
  toolRow.append(testBtn);
  // 删除所有模型。
  const clearAll = el("button", "btn small danger", t("models_clear_all"));
  clearAll.addEventListener("click", () => {
    if (!confirm(t("confirm_clear_models"))) return;
    u.models = [];
    u.model_meta = {};
    renderRows();
  });
  toolRow.append(clearAll);
  // 工具行放在模型表格上方(搜索/全选/批量测试/删除所有模型紧贴列表)。
  wrap.append(toolRow);
  wrap.append(table);

  // 手动添加一行。
  const inputRow = el("div", "model-input-row");
  const input = el("input");
  input.placeholder = t("models_add_placeholder");
  const addModel = () => {
    const v = input.value.trim();
    if (v && !(u.models || []).includes(v)) {
      u.models = [...(u.models || []), v];
      renderRows();
    }
    input.value = "";
  };
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      addModel();
    }
  });
  const addBtn = el("button", "btn small ghost", t("models_add"));
  addBtn.addEventListener("click", addModel);
  inputRow.append(input, addBtn);
  wrap.append(inputRow);

  // 选择模型按钮(打开勾选对话框)。
  const pickBtn = el("button", "btn small ghost", t("btn_select_models"));
  pickBtn.addEventListener("click", () => openModelPicker(u, u.models || [], renderRows));
  wrap.append(pickBtn);

  return wrap;
}

// 重命名上游模型:同步迁移 model_meta 里的键。
function renameModel(u, oldName, newName) {
  if (!newName || newName === oldName) return;
  const map = u.model_meta || {};
  if (map[newName]) return; // 已存在同名模型,不覆盖。
  const meta = map[oldName];
  delete map[oldName];
  if (meta) map[newName] = meta;
  u.models = (u.models || []).map((x) => (x === oldName ? newName : x));
  renderUpstreams();
}

// 补全上游地址:补协议头、剥掉末尾的 /v1 /v1beta /openai /anthropic 等路径后缀,
// 拼模型列表端点时由后端统一处理。返回 {url, changed}。
function normalizeBaseUrl(raw) {
  let url = (raw || "").trim();
  const orig = url;
  if (!url) return { url, changed: false };
  if (!/^https?:\/\//i.test(url)) url = "https://" + url;
  url = url.replace(/\/+$/, "");
  url = url.replace(/\/(v1|v1beta|v1beta1|openai|anthropic)$/i, "");
  return { url, changed: url !== orig };
}

async function fetchAndPickModels(u, btn, onApplied, onTested) {
  if (!u.base_url || !u.base_url.trim()) {
    setStatus(t("fetch_models_fail") + ": 请先填写地址", true);
    alert(t("fetch_models_fail") + ": 请先填写地址");
    return;
  }
  // 地址自动补全(补 https://、剥 /v1 等后缀)只用于本次请求,不改写用户输入的地址。
  const norm = normalizeBaseUrl(u.base_url);
  btn.disabled = true;
  const oldText = btn.textContent;
  btn.textContent = t("fetching_models");
  // 状态栏带上供应商名与目标地址,网络慢/不通时用户能看到在拉谁(而不是"没反应")。
  setStatus(`${t("fetching_models")} [${u.name || "?"} → ${norm.url}]`, false);
  let models = [];
  try {
    models = await invoke("fetch_models", {
      upstream: {
        name: u.name || "",
        protocol: u.protocol,
        base_url: norm.url,
        api_key: u.api_key,
        proxy: u.proxy,
      },
    });
  } catch (e) {
    const msg = t("fetch_models_fail") + " [" + (u.name || "?") + "]: " + String(e);
    setStatus(msg, true);
    // 编辑弹窗盖着页面,底部状态栏看不见——失败必须弹窗,否则像"没反应"。
    alert(msg);
    btn.disabled = false;
    btn.textContent = oldText;
    return;
  }
  btn.disabled = false;
  btn.textContent = oldText;

  if (!models.length) {
    setStatus(t("models_none"), true);
    alert(t("models_none"));
    return;
  }

  // 拉取成功 → **立即弹选择框**,不让用户等批量测试(拉取本身已花几秒,
  // 再同步测 N 个模型会把弹窗卡在"测试中…"几分钟——nvidia 上百个模型
  // 实测)。有效性测试转后台跑,结果经 testedMeta(**对象引用**,弹窗行
  // 实时可读)+ 测试完成回调落地。
  const testedMeta = {}; // modelId -> ok(后台测试回填)
  const ids = models.map((m) => (typeof m === "string" ? m : m.id));
  setStatus(t("testing_models"), false);
  // 后台跑测试,不 await——弹窗先行。整批失败(如地址错)按全无效落表。
  // onTestsDone = openModelPicker 返回的「就地重着色弹窗行」函数(弹窗已
  // 关时函数内部自查 overlay.isConnected,空操作——结果仍落 testedMeta,
  // 应用时按最新值写 meta.valid)。
  let onTestsDone = null;
  (async () => {
    let byId = {};
    try {
      const res = await invoke("test_models", {
        upstream: { ...u, models: ids },
      });
      for (const r of res || []) byId[r.model] = r;
    } catch (e) {
      ids.forEach((id) => (byId[id] = { ok: false, error: String(e) }));
    }
    for (const id of ids) testedMeta[id] = !!(byId[id] && byId[id].ok);
    // 结果写回草稿 model_meta(已有条目的模型):「应用」先于测试完成时,
    // okBtn 写的默认 valid:true 被实测值纠正;之后任何重绘(表格/路由选型)
    // 都按实测值。测试先完成、后应用则由 okBtn 落,两序都覆盖。
    const metaMap = u.model_meta;
    if (metaMap) for (const id of ids) if (metaMap[id]) metaMap[id].valid = testedMeta[id];
    setStatus(t("fetch_models_ok").replace("{n}", models.length), false);
    if (onTestsDone) {
      try { onTestsDone(); } catch (_) {}
    }
    // 编辑弹窗的模型表格重绘(与 onApplied 同款;顶层没传就跳过)。
    if (typeof onTested === "function") {
      try { onTested(); } catch (_) {}
    }
  })();

  // onApplied:勾选应用后的重绘回调(编辑弹窗里传模型表格的 renderRows,
  // 让新模型立刻可见;顶层调用没有表格回调,传 null)。
  // onTested:后台有效性测试完成后的回调(编辑弹窗模型表格重绘)。
  onTestsDone = openModelPicker(u, models, onApplied || null, testedMeta);
}

// 模型条目统一成 {id, context_window?, free?}:后端返回对象数组,老数据是纯字符串。
function toModelEntries(models) {
  return (models || []).map((m) =>
    typeof m === "string" ? { id: m, context_window: null, free: false, multimodal: false } : { multimodal: false, ...m }
  );
}

// 上下文窗口的短标注,如 "1M" / "200K"。
function modelCtxLabel(n) {
  n = Number(n);
  if (!n) return "";
  const short =
    n >= 1000000 ? (n / 1000000).toFixed(n % 1000000 ? 1 : 0) + "M" : Math.round(n / 1000) + "K";
  return short;
}

// 弹出模型选择对话框:勾选需要的模型后应用。
// onApplied:应用成功后的回调(编辑弹窗里的模型表格用重绘自己,
// 否则勾选的新模型要关掉弹窗重开才显示)。
// testedMeta:拉取后**后台**批量测试的 modelId -> ok 映射(**引用**,测试
// 仍在跑时弹窗已打开——行先渲染无着色,结果落地由返回的重着色函数补)。
// 返回 refreshTestMarks(重着色弹窗内全部行;弹窗已关时调用是空操作),
// fetchAndPickModels 在后台测试完成时执行它。
function openModelPicker(u, models, onApplied, testedMeta) {
  const entries = toModelEntries(models);
  // 已选中的:现有的普通模型名(别名映射默认也勾上)。
  const existing = new Set(u.models || []);
  const chosen = new Set(entries.filter((e) => existing.has(e.id)).map((e) => e.id));

  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal model-picker-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, t("btn_select_models")));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");
  // 筛选行：只保留关键字输入（去掉「全部/多模态/免费/已选」下拉，列表本身已够长）。
  const filterRow = el("div", "model-picker-filter-row");
  const filter = el("input", "model-filter");
  filter.placeholder = t("models_filter_placeholder");
  filterRow.append(filter);
  body.append(filterRow);

  // 与编辑弹窗模型表格同款列:模型|别名|上下文长度|有效|免费|输入单价|输出单价|图片|多模态|压缩|选中。
  const table = el("table", "model-table model-picker-table");
  const thead = el("thead");
  const htr = el("tr");
  const PICKER_COLS = ["label_model_name", "label_model_alias", "label_model_ctx", "label_model_valid", "label_model_free", "label_model_in_price", "label_model_out_price", "label_model_image", "label_model_multimodal", "label_model_compact", "label_model_selected"];
  PICKER_COLS.forEach((k) => htr.append(el("th", null, t(k))));
  thead.append(htr);
  table.append(thead);
  const tbody = el("tbody");
  const rows = []; // {tr, m, selCb, validCb, ...} 按行收集,过滤/全选/应用/着色共用。
  const metaOf = (id) => (u.model_meta || {})[id] || {};
  // 按 testedMeta 当前值给单行着色并同步「有效」勾选(后台测试进行中/
  // 完成后都走这里;测试未出结果的行不动)。
  const applyTestMark = (rec, id) => {
    if (!testedMeta || !Object.prototype.hasOwnProperty.call(testedMeta, id)) return;
    const ok = !!testedMeta[id];
    rec.tr.classList.toggle("model-test-ok", ok);
    rec.tr.classList.toggle("model-test-fail", !ok);
    rec.validCb.checked = ok;
  };
  const addModelRow = (e) => {
    const meta = metaOf(e.id);
    // 注意:选择框行是 <tr>,绝不能带 .model-item(flex 列表样式)——
    // 否则 td 变 flex 子项,fixed 列宽全失效,表头表体错位。
    const tr = el("tr", "picker-row");
    // 模型名(只读;改名在编辑弹窗的模型表格里做)。
    const nameTd = el("td");
    const nameSpan = el("span", "model-name-cell", e.id);
    nameSpan.title = e.id;
    nameTd.append(nameSpan);
    tr.append(nameTd);
    // 别名(公开名),留空则公开名 = 模型名。
    const aliasTd = el("td");
    const aliasInput = el("input", "cell-input");
    aliasInput.value = meta.alias || "";
    aliasInput.placeholder = t("models_alias_placeholder");
    aliasTd.append(aliasInput);
    tr.append(aliasTd);
    // 上下文长度(拉取带窗口信息的直接填上)。
    const ctxTd = el("td");
    const ctxInput = el("input", "cell-input");
    ctxInput.value = meta.context_window ?? e.context_window ?? "";
    ctxInput.placeholder = t("models_ctx_placeholder");
    ctxTd.append(ctxInput);
    tr.append(ctxTd);
    // 是否有效(后台测试结果落地后由 refreshTestMarks 同步勾选与着色)。
    const validTd = el("td", "cell-center");
    const validCb = el("input");
    validCb.type = "checkbox";
    validCb.checked = meta.valid !== false;
    validTd.append(validCb);
    tr.append(validTd);
    // 是否免费。
    const freeTd = el("td", "cell-center");
    const freeCb = el("input");
    freeCb.type = "checkbox";
    freeCb.checked = !!e.free || !!meta.free;
    freeTd.append(freeCb);
    tr.append(freeTd);
    // 输入/输出单价(每百万 token,美元);留空走内置价表。
    const priceCell = (fld, hintKey) => {
      const td = el("td");
      const inp = el("input", "cell-input");
      inp.type = "number";
      inp.step = "any";
      inp.min = "0";
      inp.value = meta[fld] ?? "";
      inp.placeholder = t(hintKey);
      td.append(inp);
      tr.append(td);
      return inp;
    };
    const inPrice = priceCell("input_price", "models_in_price_placeholder");
    const outPrice = priceCell("output_price", "models_out_price_placeholder");
    // 是否支持图片。
    const imgTd = el("td", "cell-center");
    const imgCb = el("input");
    imgCb.type = "checkbox";
    imgCb.checked = !!meta.image;
    imgCb.title = t("label_model_image");
    imgTd.append(imgCb);
    tr.append(imgTd);
    // 是否多模态(上游带模态信息的默认勾上,可手动改)。
    const mmTd = el("td", "cell-center");
    const mmCb = el("input");
    mmCb.type = "checkbox";
    mmCb.checked = !!e.multimodal || !!meta.multimodal;
    mmCb.title = t("label_model_multimodal");
    mmTd.append(mmCb);
    tr.append(mmTd);
    // 上下文压缩:拉取带上下文长度的默认勾上(网关在其超限时自动截断)。
    const compactTd = el("td", "cell-center");
    const compactCb = el("input");
    compactCb.type = "checkbox";
    compactCb.checked = e.context_window ? true : !!meta.compact;
    compactCb.title = t("models_compact_hint");
    compactTd.append(compactCb);
    tr.append(compactTd);
    // 选中(勾上 = 应用后进模型列表;已有的模型默认勾上)。
    const selTd = el("td", "cell-center");
    const selCb = el("input");
    selCb.type = "checkbox";
    selCb.checked = chosen.has(e.id);
    selCb.addEventListener("change", () => {
      if (selCb.checked) chosen.add(e.id);
      else chosen.delete(e.id);
    });
    selTd.append(selCb);
    tr.append(selTd);

    const rec = { tr, m: e.id, selCb, validCb, aliasInput, ctxInput, inPrice, outPrice, freeCb, imgCb, mmCb, compactCb };
    // 后台批量测试标记:已出结果就着色(测试进行中的行无标记,
    // 结果落地后由 refreshTestMarks 统一补)。
    applyTestMark(rec, e.id);
    tbody.append(tr);
    rows.push(rec);
  };
  entries.forEach(addModelRow);
  table.append(tbody);
  body.append(table);
  modal.append(body);

  // 过滤:模型名 / 别名关键字。
  const applyFilter = () => {
    const q = filter.value.trim().toLowerCase();
    rows.forEach((rec) => {
      const alias = (rec.aliasInput.value || "").toLowerCase();
      const hit = !q || rec.m.toLowerCase().includes(q) || alias.includes(q);
      rec.tr.style.display = hit ? "" : "none";
    });
  };
  filter.addEventListener("input", applyFilter);

  // ---- 表头点击排序 ----
  // 11 列全部可排序:点表头按该列升序,再点降序,再点回升序。比较值从**行内
  // 实时值**取(输入框/勾选框),排序只是 tbody.append 重排行节点——勾选状态
  // (chosen)、行的过滤显示状态都不动。空值永远垫底(升序/降序都一样),
  // 别名列空 = 回落模型名(与公开名规则一致)。
  // sortKey: 各列取值器;排序状态存列索引 + 方向。
  let sortCol = -1; // -1 = 未排序(保持拉取顺序)
  let sortDir = 1; // 1 = 升序,-1 = 降序
  // 拉取顺序存行记录上(取消排序时按它恢复;rows 已被排序打乱,DOM 顺序
  // 停在最后一次排序的结果,必须显式还原)。
  rows.forEach((rec, i) => (rec.origIdx = i));
  const sortKeyOf = (rec, col) => {
    switch (col) {
      case 0: return rec.m.toLowerCase(); // 模型名
      case 1: return (rec.aliasInput.value.trim() || rec.m).toLowerCase(); // 别名(空=模型名)
      case 2: { // 上下文长度:数值列,空值垫底
        const n = Number(rec.ctxInput.value);
        return Number.isFinite(n) && n > 0 ? n : null;
      }
      case 5: { // 输入单价:数值列
        const n = Number(rec.inPrice.value);
        return rec.inPrice.value.trim() !== "" && Number.isFinite(n) ? n : null;
      }
      case 6: { // 输出单价:数值列
        const n = Number(rec.outPrice.value);
        return rec.outPrice.value.trim() !== "" && Number.isFinite(n) ? n : null;
      }
      default: { // 勾选列(3有效 4免费 7图片 8多模态 9压缩 10选中):勾上 = 1
        const cb = [rec.validCb, rec.freeCb, null, null, rec.imgCb, rec.mmCb, rec.compactCb, rec.selCb][col - 3];
        return cb && cb.checked ? 1 : 0;
      }
    }
  };
  const applySort = () => {
    if (sortCol < 0) {
      // 取消排序:按拉取顺序重排回去。
      rows.sort((a, b) => a.origIdx - b.origIdx);
      rows.forEach((rec) => tbody.append(rec.tr));
      return;
    }
    const col = sortCol;
    const dir = sortDir;
    rows.sort((a, b) => {
      const va = sortKeyOf(a, col);
      const vb = sortKeyOf(b, col);
      // 空值(null)永远垫底,不随方向翻转。
      const aNull = va === null;
      const bNull = vb === null;
      if (aNull && bNull) return 0;
      if (aNull || bNull) return aNull ? 1 : -1;
      if (va < vb) return -1 * dir;
      if (va > vb) return 1 * dir;
      return 0;
    });
    rows.forEach((rec) => tbody.append(rec.tr));
  };
  PICKER_COLS.forEach((_, col) => {
    const th = htr.children[col];
    th.classList.add("sortable");
    th.title = t("models_sort_hint");
    th.addEventListener("click", () => {
      if (sortCol === col) {
        if (sortDir === 1) {
          sortDir = -1; // 升 → 降
        } else {
          sortCol = -1; // 降 → 取消排序(回到拉取顺序)
          sortDir = 1;
          htr.children[col].classList.remove("sort-asc", "sort-desc");
          applySort();
          return;
        }
      } else {
        sortCol = col;
        sortDir = 1;
      }
      // 指示箭头只留当前列。
      [...htr.children].forEach((x) => x.classList.remove("sort-asc", "sort-desc"));
      htr.children[col].classList.add(sortDir === 1 ? "sort-asc" : "sort-desc");
      applySort();
    });
  });

  // 后台有效性测试完成:就地重着色全部行并同步「有效」勾选(弹窗已渲染,
  // 不重建)。返回给调用方(fetchAndPickModels)在测试收尾时调用;弹窗已
  // 从 DOM 移除时直接返回(行节点已不在,不用也无法着色)。
  const refreshTestMarks = () => {
    if (!overlay.isConnected) return;
    rows.forEach((rec) => applyTestMark(rec, rec.m));
  };

  // 手工添加不在列表里的模型(如上游刚发布、列表接口还没收录的)。
  const addRow = el("div", "model-picker-add-row");
  const addInput = el("input", "model-filter");
  addInput.placeholder = t("models_picker_add_placeholder");
  const addBtn = el("button", "btn small ghost", t("models_picker_add_btn"));
  const addManual = () => {
    const name = addInput.value.trim();
    if (!name) return;
    const found = rows.find((x) => x.m === name);
    if (found) {
      // 已在列表里:直接勾上。
      found.selCb.checked = true;
      chosen.add(name);
    } else {
      const entry = { id: name, context_window: null, free: false, multimodal: false };
      entries.push(entry);
      addModelRow(entry);
      chosen.add(name);
      // 手工输入的行勾上并滚动到位。
      const last = rows[rows.length - 1];
      last.selCb.checked = true;
      last.tr.scrollIntoView({ block: "nearest" });
    }
    addInput.value = "";
    applyFilter();
  };
  addBtn.addEventListener("click", addManual);
  addInput.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter") {
      ev.preventDefault();
      addManual();
    }
  });
  addRow.append(addInput, addBtn);
  body.append(addRow);

  const foot = el("div", "modal-foot");
  const selectAll = el("button", "btn small ghost", t("models_select_all"));
  selectAll.addEventListener("click", () => {
    // 只全选当前过滤后可见的行(与供应商模型表格一致)。
    rows.forEach((rec) => {
      if (rec.tr.style.display === "none") return;
      rec.selCb.checked = true;
      chosen.add(rec.m);
    });
  });
  const cancelBtn = el("button", "btn small ghost", t("models_cancel"));
  const okBtn = el("button", "btn small primary", t("models_apply"));
  foot.append(selectAll, cancelBtn, okBtn);
  modal.append(foot);

  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  cancelBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  okBtn.addEventListener("click", () => {
    // 保留已有模型(含别名),把新勾选的加进来。
    const merged = [...new Set([...(u.models || []), ...chosen])];
    u.models = merged;
    // 行上可编辑的列(别名/上下文/有效/免费/单价/图片/多模态/压缩)按当前
    // 值写入 model_meta。没勾且原本不存在的新模型不建条目(上百模型全落
    // meta 会撑爆配置);已有的模型即使没勾也保留其列值改动。
    const map = u.model_meta || (u.model_meta = {});
    rows.forEach((rec) => {
      const existed = !!map[rec.m];
      if (!chosen.has(rec.m) && !existed) return;
      const e = entries.find((x) => x.id === rec.m) || {};
      const meta = map[rec.m] || (map[rec.m] = { alias: null, context_window: null, valid: true, free: false, image: false, multimodal: false, compact: false });
      // 别名/上下文/单价:按输入框当前值写(留空 = 清掉,公开名回落模型名)。
      meta.alias = rec.aliasInput.value.trim() || null;
      const ctx = Number(rec.ctxInput.value.trim());
      meta.context_window = ctx > 0 ? ctx : null;
      meta.compact = rec.compactCb.checked && !!meta.context_window;
      meta.valid = rec.validCb.checked;
      meta.free = rec.freeCb.checked || !!e.free;
      const inP = Number(rec.inPrice.value);
      meta.input_price = inP > 0 ? inP : null;
      const outP = Number(rec.outPrice.value);
      meta.output_price = outP > 0 ? outP : null;
      meta.image = rec.imgCb.checked;
      meta.multimodal = rec.mmCb.checked;
      // 拉取后**后台**批量测试的结果优先(测试落地晚于本次重绘时,
      // refreshTestMarks 已同步勾选;这里再读一遍当前值兜底)。
      if (testedMeta && Object.prototype.hasOwnProperty.call(testedMeta, rec.m)) {
        meta.valid = !!testedMeta[rec.m];
      }
    });
    // 先回调(编辑弹窗里的模型表格重绘,新模型立即可见),再重绘列表页。
    if (typeof onApplied === "function") onApplied();
    renderUpstreams();
    close();
  });

  overlay.append(modal);
  document.body.append(overlay);
  filter.focus();
  return refreshTestMarks;
}

// ---- 路由 ----
// SSID 多选组件:下拉展开复选框列表,勾选即写入路由的 network 条件。
// 列表来自后端探测的「可见 + 已保存 + 当前连接」的 Wi-Fi;
// 已配置但列表里没有的(比如别的机器上的名字)也保留,可继续编辑。
function ssidMultiSelect(selected, onChange) {
  const cur = selected.slice();
  const wrap = el("div", "ssid-select");
  // 选择变化时把最新列表回写到调用方持有的字段(不回写则重绘/保存后丢失)。
  const notify = () => {
    if (onChange) onChange(cur.slice());
  };
  // 触发按钮:显示已选数量/名称。
  const btn = el("button", "btn small ghost ssid-btn");
  const syncBtn = () => {
    btn.textContent = cur.length
      ? t("ssid_selected").replace("{n}", cur.length) + ": " + cur.join(", ")
      : t("ssid_pick");
  };
  syncBtn();
  const panel = el("div", "ssid-panel");
  const boxes = [];
  const toggle = (name, on) => {
    const i = cur.indexOf(name);
    if (on && i < 0) cur.push(name);
    if (!on && i >= 0) cur.splice(i, 1);
    syncBtn();
    notify();
  };
  const buildRows = (names, curName) => {
    panel.innerHTML = "";
    boxes.length = 0;
    names.forEach((n) => {
      const lab = el("label", "model-item");
      const cb = el("input");
      cb.type = "checkbox";
      cb.checked = cur.includes(n);
      cb.addEventListener("change", () => toggle(n, cb.checked));
      boxes.push(cb);
      lab.append(cb, el("span", "model-name", n));
      // 当前连接的网络加标记(排序在最前)。
      if (curName && n === curName) lab.append(el("span", "flow-item-on", " ●"));
      panel.append(lab);
    });
    if (!names.length) panel.append(el("div", "hint", t("ssid_none")));
  };
  // 点开时才向后端探测一次;点组件外部或按 Esc 时收起。
  const onDocDown = (ev) => {
    if (!wrap.contains(ev.target)) closePanel();
  };
  const onKey = (ev) => {
    if (ev.key === "Escape") closePanel();
  };
  const closePanel = () => {
    if (panel.style.display === "none") return;
    panel.style.display = "none";
    document.removeEventListener("mousedown", onDocDown, true);
    document.removeEventListener("keydown", onKey, true);
  };
  btn.addEventListener("click", async () => {
    const open = panel.style.display !== "none";
    if (open) {
      closePanel();
      return;
    }
    panel.style.display = "";
    document.addEventListener("mousedown", onDocDown, true);
    document.addEventListener("keydown", onKey, true);
    if (!panel.dataset.loaded) {
      panel.innerHTML = "";
      panel.append(el("div", "hint", t("ssid_loading")));
      try {
        const names = await invoke("list_wifi_networks");
        // 默认勾选当前连接的网络(用户还没勾过任何一项时);
        // 已选但探测不到的也列出来(避免取消勾选后找不回)。
        if (!cur.length) {
          try {
            const curSsid = await invoke("current_wifi_ssid");
            if (curSsid && !cur.includes(curSsid)) {
              cur.push(curSsid);
              syncBtn();
              notify();
            }
          } catch { /* 探测失败不影响列表展示 */ }
        }
        cur.forEach((s) => {
          if (!names.includes(s)) names.push(s);
        });
        // 当前连接的排最前(带标记)。
        let curName = "";
        try {
          curName = await invoke("current_wifi_ssid");
        } catch { /* 忽略 */ }
        if (curName && names.includes(curName)) {
          names.splice(names.indexOf(curName), 1);
          names.unshift(curName);
        }
        buildRows(names, curName);
        panel.dataset.loaded = "1";
      } catch (e) {
        panel.innerHTML = "";
        panel.append(el("div", "hint", String(e)));
      }
    }
  });
  wrap.append(btn, panel);
  panel.style.display = "none";
  return wrap;
}

// 某供应商的有效模型列表(enabled 且 model_meta.valid 不为 false)。
function validModelsOf(upstreamName) {
  const u = (cfg.upstreams || []).find((x) => x.name === upstreamName);
  if (!u || u.enabled === false) return [];
  return (u.models || []).filter((mm) => {
    const meta = (u.model_meta || {})[mm];
    return !meta || meta.valid !== false;
  });
}

function renderRoutes() {
  const list = document.getElementById("routesList");
  list.innerHTML = "";
  // 卡片顺序 = 匹配顺序:按优先级从高到低渲染(后端 resolve_all 也是优先级大者先匹配,
  // 稳定排序保证同优先级按配置顺序)。上面的卡片优先匹配,下面用 ↑/↓ 调整。
  const ordered = cfg.routes
    .map((r, idx) => ({ r, idx }))
    .sort((a, b) => (b.r.priority || 0) - (a.r.priority || 0));
  // ↑/↓ 调整匹配顺序:交换相邻卡片位置,并把优先级规范成自上而下递减
  // (视觉顺序 = 匹配顺序 = 优先级顺序,最高优先级在最上面)。立即落盘。
  const moveRoute = (from, to) => {
    if (to < 0 || to >= ordered.length || from === to) return;
    const snapshot = cfg.routes.slice();
    const oldPrio = cfg.routes.map((x) => x.priority || 0);
    const item = ordered.splice(from, 1)[0];
    ordered.splice(to, 0, item);
    // 数组顺序同步为视觉顺序;优先级自上而下递减(顶 = N-1,底 = 0)。
    cfg.routes = ordered.map((o) => o.r);
    ordered.forEach((o, i) => (o.r.priority = ordered.length - 1 - i));
    renderRoutes();
    invoke("save_config", { config: cfg })
      .then(() => setStatus(t("status_ok"), false))
      .catch((e) => {
        setStatus(t("status_error") + ": " + String(e), true);
        cfg.routes = snapshot;
        cfg.routes.forEach((x, i) => (x.priority = oldPrio[i]));
        renderRoutes();
      });
  };
  ordered.forEach(({ r, idx }, pos) => {
    const m = r.match || (r.match = {});
    // 兼容旧数据:targets 为空时从 upstream/model 生成单目标。
    if (!Array.isArray(r.targets) || !r.targets.length) {
      r.targets = [{ upstream: r.upstream || "", models: r.model ? [r.model] : [], model: null }];
    }
    // 目标里的旧 `model` 字段迁移到 `models` 列表。
    r.targets.forEach((tg) => {
      if (!Array.isArray(tg.models)) tg.models = [];
      if (!tg.models.length && tg.model) {
        tg.models = [tg.model];
        tg.model = null;
      }
    });
    const card = el("div", "card");
    const head = el("div", "card-head");
    // 路由种类:普通转发路由 / 安全分类器路由(特殊路由)。
    const isClassifier = r.kind === "classifier";
    if (isClassifier) card.classList.add("classifier-card");
    // 折叠指示箭头:❯ 折叠 / ❮ 展开,单击切换(与 AI 供应商一致)。
    const arrow = el("span", "collapse-arrow", "❯");
    arrow.title = t("provider_collapse_hint");
    // 名称:折叠时是纯文字,展开时才变成可编辑的输入框。
    const nameHolder = el("span", "name-holder");
    head.append(arrow, nameHolder);
    // 折叠状态按路由名记;无名路由退化成按下标记。
    const stateKey = () => (r.name ? "name:" + r.name : "idx:" + idx);
    if (!routeCollapseState.has(stateKey())) routeCollapseState.set(stateKey(), true);
    if (routeCollapseState.get(stateKey())) card.classList.add("collapsed");
    const isCollapsed = () => card.classList.contains("collapsed");
    const renderName = () => {
      nameHolder.innerHTML = "";
      if (isCollapsed()) {
        // 折叠:纯文字展示,单击弹出编辑弹窗(与供应商一致)。
        const txt = el("span", "name-text", r.name || t("route_unnamed"));
        txt.title = t("provider_edit_hint");
        txt.addEventListener("click", () => openRouteModal(r, false));
        nameHolder.append(txt);
        if (isClassifier) nameHolder.append(el("span", "route-badge", t("route_kind_classifier")));
      } else {
        // 展开:可编辑输入框,双击折叠。
        const nameInput = textInput(r.name || "", (v) => {
          // 改名时同步折叠状态表的键,避免折叠状态丢失。
          const oldKey = stateKey();
          r.name = v || null;
          if (stateKey() !== oldKey) {
            routeCollapseState.set(stateKey(), routeCollapseState.get(oldKey) ?? true);
            routeCollapseState.delete(oldKey);
          }
        });
        nameInput.classList.add("name-input");
        nameInput.addEventListener("dblclick", toggleCollapse);
        nameHolder.append(nameInput);
      }
      arrow.textContent = isCollapsed() ? "❯" : "❮";
    };
    const toggleCollapse = () => {
      card.classList.toggle("collapsed");
      routeCollapseState.set(stateKey(), isCollapsed());
      renderName();
    };
    arrow.addEventListener("click", toggleCollapse);
    renderName();
    // 路由种类:普通路由 / 安全分类器路由(特殊路由)。
    const kindSel = el("select", "route-kind-select");
    [
      ["normal", t("route_kind_normal")],
      ["classifier", t("route_kind_classifier")],
    ].forEach(([v, label]) => {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = label;
      if (v === "classifier" ? isClassifier : !isClassifier) o.selected = true;
      kindSel.append(o);
    });
    kindSel.addEventListener("change", () => {
      if (kindSel.value === "classifier") {
        r.kind = "classifier";
        if (!r.keywords) r.keywords = [];
        if (!r.action) r.action = "block";
        if (!r.name) r.name = t("route_kind_classifier");
      } else {
        r.kind = null;
      }
      renderRoutes();
    });
    head.append(kindSel);
    // 路由整体「生效/失效」滑动开关(与目标级开关同款):失效的路由跳过匹配、
    // 不发布到 /v1/models,被引用/主路由回退时同样跳过;配置保留,卡片半透明。
    const rEnabledNow = r.enabled !== false;
    const rSwLab = el("label", "slide-switch");
    const rSwInput = el("input");
    rSwInput.type = "checkbox";
    rSwInput.checked = rEnabledNow;
    rSwInput.title = rEnabledNow ? t("target_disable") : t("target_enable");
    const rSwText = el("span", "slide-switch-text", rEnabledNow ? t("target_enable") : t("target_disable"));
    rSwText.title = rSwInput.title;
    rSwLab.append(rSwInput, rSwText);
    rSwInput.addEventListener("change", async () => {
      r.enabled = rSwInput.checked;
      renderRoutes();
      // 切换即落盘(与目标级生效/失效一致);失败回滚。
      try {
        await invoke("save_config", { config: cfg });
        setStatus(t("route_saved"), false);
      } catch (e) {
        setStatus(t("status_error") + ": " + String(e), true);
        r.enabled = r.enabled !== true; // 回滚
        renderRoutes();
      }
    });
    head.append(rSwLab);
    if (r.enabled === false) card.classList.add("disabled");
    head.append(el("div", "grow"));
    // ↑/↓ 交换相邻卡片(= 匹配顺序),立即落盘,失败回滚。
    const upBtn = el("button", "btn small ghost icon-btn", "↑");
    upBtn.title = t("btn_move_up");
    upBtn.disabled = pos === 0;
    upBtn.addEventListener("click", () => moveRoute(pos, pos - 1));
    head.append(upBtn);
    const downBtn = el("button", "btn small ghost icon-btn", "↓");
    downBtn.title = t("btn_move_down");
    downBtn.disabled = pos === ordered.length - 1;
    downBtn.addEventListener("click", () => moveRoute(pos, pos + 1));
    head.append(downBtn);
    // 保存本路由(整份保存,但只有这一个路由是刚改过的)。
    // 文案不变只禁用,避免「保存/保存中…」宽度抖动造成的闪烁。
    const saveBtn = el("button", "btn small primary", t("btn_save_provider"));
    saveBtn.addEventListener("click", async () => {
      if (saveBtn.disabled) return;
      // 新建时协议默认「— 自动推测」:保存前若仍为空，按地址特征推断一个合法协议，
      // 推不出来就默认 OpenAI 兼容（市面端点最多），避免把非法空值写进配置。
      if (!r.protocol) {
        r.protocol = detectProtocolFromUrl(r.base_url) || "openai";
      }
      saveBtn.disabled = true;
      saveBtn.classList.add("saving");
      try {
        await invoke("save_config", { config: cfg });
        setStatus(t("route_saved"), false);
      } catch (e) {
        setStatus(t("status_error") + ": " + String(e), true);
      }
      saveBtn.disabled = false;
      saveBtn.classList.remove("saving");
    });
    head.append(saveBtn);
    const del = el("button", "btn small danger", t("btn_delete"));
    del.addEventListener("click", () => {
      if (!confirm(t("confirm_delete"))) return;
      cfg.routes.splice(idx, 1);
      renderRoutes();
    });
    head.append(del);
    card.append(head);

    const grid = el("div", "form-grid");
    buildRouteFormInto(grid, r, idx, true);
    card.append(grid);
    list.append(card);
  });
}

// 构建路由表单体(优先级/主路由 + 目标列表),列表卡片与编辑弹窗共用。
// 卡片里追加到 card 的 grid;弹窗里放进 modal-body。
// autoSave:卡片场景传 true——目标「生效/失效」是高频操作,切换后立即落盘
// (与供应商的生效/失效一致);弹窗场景保持 false,点弹窗「保存」才写。
function buildRouteFormInto(grid, r, idx, autoSave = false, rerender) {
    const isClassifier = r.kind === "classifier";
    const doRerender = rerender || renderRoutes;
    if (isClassifier) {
      // 安全分类器路由(特殊路由):关键词 + 命中动作 + 提示词;目标 = 分类模型。
      grid.append(
        field(
          "classifier_keywords",
          textInput((r.keywords || []).join(","), (v) => {
            r.keywords = v
              .split(",")
              .map((s) => s.trim())
              .filter(Boolean);
          })
        )
      );
      grid.append(
        field(
          "classifier_action",
          selectInput(
            [
              ["block", t("classifier_action_block")],
              ["model", t("classifier_action_model")],
            ],
            r.action === "model" ? "model" : "block",
            (v) => (r.action = v)
          )
        )
      );
      grid.append(
        field(
          "classifier_prompt",
          textInput(r.prompt, (v) => (r.prompt = v || null))
        )
      );
      const clHint = el("div", "hint full-row", t("classifier_route_hint"));
      grid.append(clHint);
    } else {
    // 匹配条件移到目标框里(每个目标可带自己的条件,按条件分流);
    // 路由级只留 优先级 / 主路由。
    grid.append(field("label_priority", textInput(r.priority, (v) => (r.priority = Number(v) || 0))));
    // 主路由:本路由目标全不可用时回退到主路由的目标。
    const masterNames = (cfg.routes.map((x) => x.name).filter((n) => n && n !== r.name) || []);
    grid.append(
      field(
        "label_master_route",
        selectInput(
          [["", "—"], ...masterNames.map((n) => [n, n])],
          r.master || "",
          (v) => (r.master = v || null)
        )
      )
    );
    }

    // 目标列表:一个路由可选多个供应商,每个供应商下可勾选多个模型,按顺序容灾。
    // 目标也可以引用另一个已保存的路由(内联展开它的目标)。
    const targetsField = el("div", "field full-row");
    targetsField.append(el("label", null, isClassifier ? t("label_classifier_targets") : t("label_targets")));
    const enabledNames = cfg.upstreams.filter((u) => u.enabled !== false).map((u) => u.name);
    // 可引用的已保存路由:有名字且不是自己(后端还会做嵌套深度/循环保护)。
    // 分类器路由不引用路由:它必须指向具体的分类模型供应商。
    const refNames = isClassifier
      ? []
      : cfg.routes
          .map((x) => x.name)
          .filter((n) => n && n !== r.name);
    r.targets.forEach((tg, ti) => {
      const box = el("div", "target-box");
      const row = el("div", "target-row");
      // 目标框折叠:按 "路由名#序号" 记,默认折叠;折叠时只留头部行。
      const targetKey = (r.name ? r.name : "idx:" + idx) + "#" + ti;
      if (!targetCollapseState.has(targetKey)) targetCollapseState.set(targetKey, true);
      // 折叠指示箭头:❯ 折叠 / ❮ 展开,单击切换(与卡片折叠一致)。
      const tArrow = el("span", "collapse-arrow target-arrow", "❯");
      tArrow.title = t("provider_collapse_hint");
      row.append(tArrow);
      const toggleTarget = () => {
        box.classList.toggle("target-collapsed");
        targetCollapseState.set(targetKey, box.classList.contains("target-collapsed"));
        tArrow.textContent = box.classList.contains("target-collapsed") ? "❯" : "❮";
      };
      tArrow.addEventListener("click", toggleTarget);
      if (targetCollapseState.get(targetKey)) box.classList.add("target-collapsed");
      tArrow.textContent = box.classList.contains("target-collapsed") ? "❯" : "❮";
      // 序号标记。
      row.append(el("span", "target-idx", `#${ti + 1}`));
      // 目标级匹配条件(可选):引用路由或 AI 供应商的目标都可带条件,
      // 请求满足才用该目标,不满足跳过(容灾到下一个目标)。
      // 展开/收起按钮放在头部行(AI 供应商/引用路由下拉的右边),条件字段在主体里。
      const tm = tg.match || (tg.match = { model: null, model_prefix: [], client_protocol: null, header: null, client_ip: [], network: [], has_image: null });
      const condGrid = el("div", "form-grid target-cond-grid");
      const condToggle = el("button", "btn small ghost", t("target_cond_toggle"));
      condToggle.title = t("target_cond_toggle");
      // 目标下拉:两组选项 —— AI 供应商 / 引用路由。值加前缀区分(u:/r:)。
      const sel = el("select");
      const isRouteRef = !!tg.route;
      const gProv = document.createElement("optgroup");
      gProv.label = t("label_upstream");
      const names = enabledNames.slice();
      if (!isRouteRef && tg.upstream && !names.includes(tg.upstream)) names.unshift(tg.upstream);
      names.forEach((n) => {
        const o = document.createElement("option");
        o.value = "u:" + n;
        o.textContent = n;
        if (!isRouteRef && tg.upstream === n) o.selected = true;
        gProv.append(o);
      });
      sel.append(gProv);
      const gRoute = document.createElement("optgroup");
      gRoute.label = t("label_route_ref");
      const rnames = refNames.slice();
      if (isRouteRef && tg.route && !rnames.includes(tg.route)) rnames.unshift(tg.route);
      rnames.forEach((n) => {
        const o = document.createElement("option");
        o.value = "r:" + n;
        o.textContent = n;
        if (isRouteRef && tg.route === n) o.selected = true;
        gRoute.append(o);
      });
      if (rnames.length) sel.append(gRoute);
      sel.addEventListener("change", () => {
        const v = sel.value || "";
        if (v.startsWith("r:")) {
          tg.route = v.slice(2); // 引用路由:展开被引用路由的目标。
        } else {
          tg.route = null;
          tg.upstream = v.slice(2);
        }
        // 切换目标类型后,已选模型不再适用,全部清掉(显示顺序也一并清空)。
        tg.models = [];
        tg.model = null;
        tg.model_order = [];
        doRerender();
      });
      row.append(sel);
      // 生效/失效滑动开关:失效的目标路由展开时直接跳过(普通目标与引用路由目标都可标)。
      // 缺省视为生效;开关显示当前状态(开=生效/关=失效),失效时整个目标框半透明。
      const enabledNow = tg.enabled !== false;
      const swLab = el("label", "slide-switch");
      const swInput = el("input");
      swInput.type = "checkbox";
      swInput.checked = enabledNow;
      swInput.title = enabledNow ? t("target_disable") : t("target_enable");
      const swText = el("span", "slide-switch-text", enabledNow ? t("target_enable") : t("target_disable"));
      swText.title = swInput.title;
      swLab.append(swInput, swText);
      swInput.addEventListener("change", async () => {
        tg.enabled = swInput.checked;
        if (autoSave) {
          try {
            await invoke("save_config", { config: cfg });
            setStatus(t("route_saved"), false);
          } catch (e) {
            setStatus(t("status_error") + ": " + String(e), true);
            tg.enabled = tg.enabled === false; // 保存失败回滚
          }
        }
        doRerender();
      });
      row.append(swLab);
      if (tg.enabled === false) box.classList.add("target-disabled");
      // 条件展开/收起按钮:紧挨 AI 供应商/引用路由下拉右边。
      row.append(condToggle);
      // 已选模型数提示。
      // 注意:勾选处理器会把 tg.models 替换成新数组,这里必须用函数每次现读,
      // 否则 picked 是旧数组快照,重绘时勾选状态/容灾排序会被"还原"。
      const picked = () => tg.models || [];
      const count = el(
        "span",
        "hint",
        picked().length ? t("models_picked").replace("{n}", picked().length) : t("models_none_picked")
      );
      row.append(count);
      // 删除该目标。
      const delT = el("button", "btn small danger icon-btn", "×");
      delT.title = t("btn_delete");
      delT.addEventListener("click", () => {
        r.targets.splice(ti, 1);
        if (!r.targets.length) {
          r.targets.push({ upstream: enabledNames[0] || "", models: [], model: null, route: null });
        }
        renderRoutes();
      });
      // ↑/↓ 交换相邻目标(= 容灾顺序,排前面的先尝试)。弹窗场景只改草稿,
      // 卡片场景 autoSave 由各处的保存逻辑处理(与生效/失效开关一致)。
      const mkMoveBtn = (dir, pushRight) => {
        const b = el("button", "btn small ghost icon-btn", dir < 0 ? "↑" : "↓");
        if (pushRight) b.classList.add("push-right");
        const j = ti + dir;
        if (j < 0 || j >= r.targets.length) b.disabled = true;
        b.title = dir < 0 ? t("btn_move_up") : t("btn_move_down");
        b.addEventListener("click", () => {
          [r.targets[ti], r.targets[j]] = [r.targets[j], r.targets[ti]];
          // 折叠状态按 "路由#序号" 记,交换后跟随目标移动。
          const kA = (r.name ? r.name : "idx:" + idx) + "#" + ti;
          const kB = (r.name ? r.name : "idx:" + idx) + "#" + j;
          const sa = targetCollapseState.get(kA);
          targetCollapseState.set(kA, targetCollapseState.get(kB));
          targetCollapseState.set(kB, sa);
          if (autoSave) {
            invoke("save_config", { config: cfg })
              .then(() => setStatus(t("route_saved"), false))
              .catch((e) => setStatus(t("status_error") + ": " + String(e), true));
          }
          doRerender();
        });
        return b;
      };
      // ↑/↓ 放到行最右(× 删除按钮左边),中间留空——按用户指定的位置。
      row.append(mkMoveBtn(-1, true), mkMoveBtn(1));
      row.append(delT);
      box.append(row);
      // 目标框主体:模型选择区 + 匹配条件区;折叠时整个隐藏。
      const targetBody = el("div", "target-body");

      // 模型多选区:该供应商的有效模型,复选框直接勾选。
      // 引用路由的目标不直接选模型(模型由被引用路由的目标决定)。
      const models = tg.route ? [] : validModelsOf(tg.upstream);
      // 目标级模型全序(已选+未选混排):↑/↓ 移动的是这个顺序里的行,
      // 勾选集合(tg.models)独立于此顺序——勾选/取消不移动行,移动不改勾选。
      // 容灾链 = 全序中已选模型的子序列(保持相对顺序)。
      // 旧配置没有 model_order 时按「已选在前(容灾序),未选按上游列表序」惰性构建。
      const modelOrder = () => {
        if (!Array.isArray(tg.model_order)) tg.model_order = [];
        // 剔除已不属于该上游的模型,补上上游新增的模型(追加在末尾)。
        const set = new Set(models);
        tg.model_order = tg.model_order.filter((m) => set.has(m));
        models.forEach((m) => {
          if (!tg.model_order.includes(m)) tg.model_order.push(m);
        });
        // 已选模型若不在全序里(旧配置/外部改动),插到最前面按容灾序排。
        const miss = picked().filter((m) => !tg.model_order.includes(m));
        if (miss.length) tg.model_order = [...miss, ...tg.model_order];
        return tg.model_order;
      };
      // 从全序重建容灾链:全序中已选模型的子序列。
      // pickedSet 可选:勾选处理器在 tg.models 更新前调用时传入新集合。
      const syncModelsFromOrder = (pickedSet) => {
        const set = pickedSet || new Set(picked());
        tg.models = modelOrder().filter((m) => set.has(m));
        tg.model = null;
      };
      // 上游的 model_meta,用于显示该模型是否支持图片。
      const upstreamForMeta = (cfg.upstreams || []).find((x) => x.name === tg.upstream);
      const metaOfTarget = (mm) => {
        const map = (upstreamForMeta && upstreamForMeta.model_meta) || {};
        return map[mm] || {};
      };
      if (tg.route) {
        targetBody.append(el("div", "hint", t("route_ref_hint").replace("{n}", tg.route)));
      } else if (models.length) {
        // 模型表格:一行一个模型,列 = 模型 | 别名 | 上下文长度 | 有效 | 免费 | 图片 | 多模态 | 选中。
        const syncTargetCount = () => {
          count.textContent = tg.models.length
            ? t("models_picked").replace("{n}", tg.models.length)
            : t("models_none_picked");
        };
        // 表头排序状态。
        const targetColFields = [
          ["label_model_name", "name"],
          ["label_model_alias", "alias"],
          ["label_model_ctx", "ctx"],
          ["label_model_valid", "valid"],
          ["label_model_free", "free"],
          ["label_model_image", "image"],
          ["label_model_multimodal", "multimodal"],
        ];
        let targetSortKey = null;
        let targetSortDir = 1;
        const targetRenderHeaderArrows = () => {
          [...targetHtr.children].forEach((child, i) => {
            const arrow = child.querySelector(".sort-arrow");
            if (!arrow) return;
            if (targetSortKey === i) {
              arrow.textContent = targetSortDir === 1 ? " ▲" : " ▼";
            } else {
              arrow.textContent = "";
            }
          });
        };
        const targetTable = el("table", "target-model-table");
        const targetThead = el("thead");
        const targetHtr = el("tr");
        targetColFields.forEach(([label, field], i) => {
          const th = el("th", null, `${t(label)}  `);
          const arrow = el("span", "sort-arrow");
          th.append(arrow);
          th.style.cursor = "pointer";
          th.title = t("sort_hint").replace("{col}", t(label));
          th.addEventListener("click", () => {
            if (targetSortKey === i) {
              targetSortDir = -targetSortDir;
            } else {
              targetSortKey = i;
              targetSortDir = 1;
            }
            renderTargetTable();
            targetRenderHeaderArrows();
          });
          // 列宽可拖动。
          const resizer = el("div", "col-resizer");
          resizer.addEventListener("mousedown", (ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            const startX = ev.clientX;
            const startWidth = th.offsetWidth;
            const onMove = (e) => {
              th.style.width = (startWidth + e.clientX - startX) + "px";
            };
            const onUp = () => {
              window.removeEventListener("mousemove", onMove);
              window.removeEventListener("mouseup", onUp);
            };
            window.addEventListener("mousemove", onMove);
            window.addEventListener("mouseup", onUp);
          });
          th.append(resizer);
          targetHtr.append(th);
        });
        targetHtr.append(el("th", null, t("label_model_selected")));
        targetHtr.append(el("th", null, "")); // 第9列:↑/↓ 调整容灾优先级
        targetThead.append(targetHtr);
        targetTable.append(targetThead);
        // 筛选框:按模型名称/别名过滤。
        const targetFilterInput = el("input", "model-filter target-model-filter");
        targetFilterInput.placeholder = t("models_filter_placeholder");
        let targetFilterText = "";
        const applyTargetFilter = () => {
          targetFilterText = targetFilterInput.value.trim().toLowerCase();
          renderTargetTable();
        };
        targetFilterInput.addEventListener("input", applyTargetFilter);
        targetBody.append(targetFilterInput);
        // 只显示已选/显示全部切换。
        const showPickedToggle = el("button", "btn small ghost", t("btn_show_picked"));
        let showPickedOnly = false;
        showPickedToggle.title = t("btn_show_picked");
        showPickedToggle.addEventListener("click", () => {
          showPickedOnly = !showPickedOnly;
          showPickedToggle.textContent = showPickedOnly ? t("btn_show_all") : t("btn_show_picked");
          showPickedToggle.title = showPickedToggle.textContent;
          applyTargetFilter();
        });
        targetBody.append(showPickedToggle);
        const targetTbody = el("tbody");
        const renderTargetTable = () => {
          targetTbody.innerHTML = "";
          // 显示顺序 = 目标级模型全序(已选+未选混排,↑/↓ 可移动任意行)。
          const orderedAll = modelOrder();
          // 应用筛选。
          const filtered = orderedAll.filter((mm) => {
            if (!targetFilterText && !showPickedOnly) return true;
            const mmMeta = metaOfTarget(mm);
            const nameMatch = !targetFilterText
              || mm.toLowerCase().includes(targetFilterText)
              || ((mmMeta.alias || "").toLowerCase().includes(targetFilterText));
            const pickedMatch = !showPickedOnly || picked().includes(mm);
            return nameMatch && pickedMatch;
          });
          // 手动点过表头才重排,否则保持全序(容灾序)显示。
          const sorted = [...filtered];
          if (targetSortKey !== null) {
            const sortField = targetColFields[targetSortKey][1];
            sorted.sort((a, b) => {
              const ma = metaOfTarget(a);
              const mb = metaOfTarget(b);
              let va, vb;
              switch (sortField) {
                case "name": va = a; vb = b; break;
                case "alias": va = (ma.alias || "").toLowerCase(); vb = (mb.alias || "").toLowerCase(); break;
                case "ctx": va = ma.context_window || 0; vb = mb.context_window || 0; break;
                case "valid": va = ma.valid === false ? 0 : 1; vb = mb.valid === false ? 0 : 1; break;
                case "free": va = ma.free ? 1 : 0; vb = mb.free ? 1 : 0; break;
                case "image": va = ma.image ? 1 : 0; vb = mb.image ? 1 : 0; break;
                case "multimodal": va = ma.multimodal ? 1 : 0; vb = mb.multimodal ? 1 : 0; break;
                default: va = a; vb = b;
              }
              if (va < vb) return -targetSortDir;
              if (va > vb) return targetSortDir;
              return 0;
            });
          }
          sorted.forEach((mm) => {
            const mmMeta = metaOfTarget(mm);
            const tr = el("tr", "target-model-row");
            // 模型名(可编辑，改名后同步更新 tg.models 里的引用，保持原位置)。
            const nameTd = el("td");
            const nameInput = el("input", "cell-input");
            nameInput.value = mm;
            nameInput.addEventListener("change", () => {
              const newName = nameInput.value.trim();
              if (newName && newName !== mm) {
                const i = models.indexOf(mm);
                if (i >= 0) models[i] = newName;
                tg.models = tg.models.map((m) => m === mm ? newName : m);
                if (Array.isArray(tg.model_order)) {
                  tg.model_order = tg.model_order.map((m) => m === mm ? newName : m);
                }
                renderTargetTable();
                syncTargetCount();
              }
            });
            nameTd.append(nameInput);
            tr.append(nameTd);
            // 别名。
            const aliasTd = el("td");
            const aliasInput = el("input", "cell-input");
            aliasInput.value = (mmMeta.alias || "").trim();
            aliasInput.placeholder = t("models_alias_placeholder");
            aliasInput.addEventListener("change", () => {
              const v = aliasInput.value.trim();
              if (v) mmMeta.alias = v; else delete mmMeta.alias;
            });
            aliasTd.append(aliasInput);
            tr.append(aliasTd);
            // 上下文长度。
            const ctxTd = el("td");
            const ctxInput = el("input", "cell-input");
            ctxInput.value = mmMeta.context_window || "";
            ctxInput.placeholder = t("models_ctx_placeholder");
            ctxInput.addEventListener("change", () => {
              mmMeta.context_window = Number(ctxInput.value.trim()) || null;
            });
            ctxTd.append(ctxInput);
            tr.append(ctxTd);
            // 有效(只读显示)。
            const validTd = el("td", "cell-center");
            const validCb = el("input");
            validCb.type = "checkbox";
            validCb.disabled = true;
            validCb.checked = mmMeta.valid !== false;
            validTd.append(validCb);
            tr.append(validTd);
            // 免费(只读显示)。
            const freeTd = el("td", "cell-center");
            const freeCb = el("input");
            freeCb.type = "checkbox";
            freeCb.disabled = true;
            freeCb.checked = !!mmMeta.free;
            freeTd.append(freeCb);
            tr.append(freeTd);
            // 图片(只读显示)。
            const imageTd = el("td", "cell-center");
            const imageCb = el("input");
            imageCb.type = "checkbox";
            imageCb.disabled = true;
            imageCb.checked = !!mmMeta.image;
            imageCb.title = t("target_model_image_title");
            imageTd.append(imageCb);
            tr.append(imageTd);
            // 多模态(只读显示)。
            const mmTd = el("td", "cell-center");
            const mmCb = el("input");
            mmCb.type = "checkbox";
            mmCb.disabled = true;
            mmCb.checked = !!mmMeta.multimodal;
            mmTd.append(mmCb);
            tr.append(mmTd);
            // 选中(勾选该模型作为该目标的容灾模型)。
            // 勾选/取消只改集合,不移动行;容灾链 = 全序中已选的子序列。
            const selTd = el("td", "cell-center");
            const selectedCb = el("input");
            selectedCb.type = "checkbox";
            selectedCb.checked = picked().includes(mm);
            selectedCb.addEventListener("change", () => {
              const set = new Set(tg.models || []);
              if (selectedCb.checked) set.add(mm); else set.delete(mm);
              syncModelsFromOrder(set);
              syncTargetCount();
              // 勾选改动容灾链,与其他目标内改动(↑/↓、改名)一致地立即落盘。
              persist();
            });
            selTd.append(selectedCb);
            tr.append(selTd);
            // ↑/↓ 调整全序位置(已选/未选行都可移动):交换相邻行,
            // 容灾链自动 = 全序中已选的子序列;移动不改勾选状态。
            const opsTd = el("td", "cell-ops");
            const order = modelOrder();
            const rowPos = order.indexOf(mm);
            const persist = () => {
              if (autoSave) {
                invoke("save_config", { config: cfg })
                  .then(() => setStatus(t("route_saved"), false))
                  .catch((e) => setStatus(t("status_error") + ": " + String(e), true));
              } else if (doRerender) {
                doRerender();
              }
            };
            const upBtn = el("button", "btn small ghost icon-btn", "↑");
            upBtn.title = t("btn_move_up");
            upBtn.disabled = rowPos === 0;
            upBtn.addEventListener("click", (ev) => {
              ev.stopPropagation();
              const p = modelOrder().indexOf(mm);
              if (p > 0) {
                const ord = modelOrder();
                [ord[p - 1], ord[p]] = [ord[p], ord[p - 1]];
                syncModelsFromOrder();
                syncTargetCount();
                renderTargetTable();
                targetRenderHeaderArrows();
                persist();
              }
            });
            const downBtn = el("button", "btn small ghost icon-btn", "↓");
            downBtn.title = t("btn_move_down");
            downBtn.disabled = rowPos === order.length - 1;
            downBtn.addEventListener("click", (ev) => {
              ev.stopPropagation();
              const ord = modelOrder();
              const p = ord.indexOf(mm);
              if (p >= 0 && p < ord.length - 1) {
                [ord[p + 1], ord[p]] = [ord[p], ord[p + 1]];
                syncModelsFromOrder();
                syncTargetCount();
                renderTargetTable();
                targetRenderHeaderArrows();
                persist();
              }
            });
            opsTd.append(upBtn, downBtn);
            tr.append(opsTd);
            targetTbody.append(tr);
          });
          targetRenderHeaderArrows();
        };
        renderTargetTable();
        targetTable.append(targetTbody);
        targetBody.append(targetTable);
      } else {
        targetBody.append(el("div", "hint", t("models_none")));
      }

      const buildCond = () => {
        condGrid.innerHTML = "";
        condGrid.append(field("label_match_model", textInput(tm.model, (v) => (tm.model = v || null))));
        condGrid.append(
          field(
            "label_match_prefix",
            textInput((tm.model_prefix || []).join(","), (v) => {
              tm.model_prefix = v
                .split(",")
                .map((s) => s.trim())
                .filter(Boolean);
            })
          )
        );
        condGrid.append(
          field(
            "label_match_protocol",
            selectInput(
              [["", "—"], ...protocolOptions()],
              tm.client_protocol || "",
              (v) => (tm.client_protocol = v || null)
            )
          )
        );
        condGrid.append(
          field(
            "label_match_ip",
            textInput((tm.client_ip || []).join(","), (v) => {
              tm.client_ip = v
                .split(",")
                .map((s) => s.trim())
                .filter(Boolean);
            })
          )
        );
        condGrid.append(
          field(
            "label_match_network",
            ssidMultiSelect(tm.network || [], (v) => {
              tm.network = v;
            })
          )
        );
        condGrid.append(
          field(
            "label_match_image",
            selectInput(
              [
                ["", "—"],
                ["true", t("match_image_yes")],
                ["false", t("match_image_no")],
              ],
              tm.has_image === true ? "true" : tm.has_image === false ? "false" : "",
              (v) => (tm.has_image = v === "" ? null : v === "true")
            )
          )
        );
      };
      // 有任一条件值时默认展开;否则折叠,点按钮展开/收起。
      const condHasValue = () =>
        !!tm.model ||
        (tm.model_prefix || []).length > 0 ||
        !!tm.client_protocol ||
        !!tm.header ||
        (tm.client_ip || []).length > 0 ||
        (tm.network || []).length > 0 ||
        tm.has_image !== null;
      const condOpen = condHasValue();
      if (condOpen) {
        buildCond();
        condToggle.textContent = t("target_cond_hide");
      }
      condToggle.addEventListener("click", () => {
        if (condGrid.childElementCount) {
          // 只收起,不清除已选条件(值都在 tg.match 里,重绘/保存不丢)。
          condGrid.innerHTML = "";
          condToggle.textContent = t("target_cond_toggle");
        } else {
          tg.match = tm;
          buildCond();
          condToggle.textContent = t("target_cond_hide");
          // 目标框整体折叠时先展开,否则条件字段看不见。
          if (box.classList.contains("target-collapsed")) toggleTarget();
        }
      });
      targetBody.append(condGrid);
      box.append(targetBody);
      targetsField.append(box);
    });
    // 添加目标按钮:添加一个供应商目标;旁边一个按钮直接添加对已保存路由的引用。
    const addTarget = el("button", "btn small", t("btn_add_target"));
    addTarget.addEventListener("click", () => {
      // 默认选第一个未用过的启用供应商。
      const used = r.targets.map((x) => x.upstream);
      const next = enabledNames.find((n) => !used.includes(n)) || enabledNames[0] || "";
      r.targets.push({ upstream: next, models: [], model: null, route: null });
      doRerender();
    });
    targetsField.append(addTarget);
    if (refNames.length) {
      const addRef = el("button", "btn small", t("btn_add_route_ref"));
      addRef.addEventListener("click", () => {
        const used = r.targets.map((x) => x.route).filter(Boolean);
        const next = refNames.find((n) => !used.includes(n)) || refNames[0];
        r.targets.push({ upstream: "", models: [], model: null, route: next });
        doRerender();
      });
      targetsField.append(addRef);
    }
    const targetsHint = el("div", "hint", isClassifier ? t("classifier_targets_hint") : t("targets_hint"));
    targetsField.append(targetsHint);
    grid.append(targetsField);
}

// ---- 插件 ----
function renderPlugins() {
  const list = document.getElementById("pluginsList");
  list.innerHTML = "";
  cfg.plugins.forEach((p, idx) => {
    const card = el("div", "card");
    const head = el("div", "card-head");
    head.append(textInput(p.name, (v) => (p.name = v)));
    head.append(el("div", "grow"));
    const del = el("button", "btn small danger", t("btn_delete"));
    del.addEventListener("click", () => {
      if (!confirm(t("confirm_delete"))) return;
      cfg.plugins.splice(idx, 1);
      renderPlugins();
    });
    head.append(del);
    card.append(head);

    const grid = el("div", "form-grid");
    grid.append(
      field(
        "label_kind",
        selectInput(
          [
            ["upstream", t("plugin_kind_upstream")],
            ["transform", t("plugin_kind_transform")],
          ],
          p.kind,
          (v) => (p.kind = v)
        )
      )
    );
    grid.append(field("label_command", textInput(p.command, (v) => (p.command = v))));
    grid.append(
      field(
        "label_args",
        textInput((p.args || []).join(" "), (v) => {
          p.args = v.split(/\s+/).filter(Boolean);
        })
      )
    );
    grid.append(field("label_timeout", textInput(p.timeout_secs, (v) => (p.timeout_secs = Number(v) || 120))));
    card.append(grid);
    list.append(card);
  });
}

// ---- 敏感信息:被安全分类器拦截的记录 ----
async function renderSensitivePanel() {
  const list = document.getElementById("sensitiveList");
  list.innerHTML = "";
  let logs;
  try {
    logs = await invoke("get_sensitive_logs");
  } catch (e) {
    list.append(el("div", "hint", String(e)));
    return;
  }
  if (!logs || logs.length === 0) {
    list.append(el("div", "hint", t("sensitive_empty")));
    return;
  }
  const table = el("table", "log-table");
  const thead = el("thead");
  const htr = el("tr");
  [t("sensitive_client"), t("sensitive_route"), t("sensitive_action"), t("sensitive_session"), t("sensitive_time"), t("sensitive_detail"), ""].forEach(
    (k) => htr.append(el("th", null, k))
  );
  thead.append(htr);
  table.append(thead);
  const tbody = el("tbody");
  // 最新的在前面。
  [...logs].reverse().forEach((entry, revIdx) => {
    const idx = logs.length - 1 - revIdx;
    const tr = el("tr");
    tr.append(el("td", null, entry.client || ""));
    tr.append(el("td", null, entry.route || ""));
    tr.append(el("td", null, entry.action || ""));
    tr.append(el("td", null, entry.session || ""));
    tr.append(el("td", null, formatTime(entry.time)));
    const detailTd = el("td");
    const detailText = String(entry.matched || "");
    const pre = el("pre", null, detailText.length > 120 ? detailText.slice(0, 120) + "…" : detailText);
    pre.title = detailText;
    detailTd.append(pre);
    tr.append(detailTd);
    const opsTd = el("td", "cell-center");
    const viewBtn = el("button", "btn small ghost", t("btn_view_detail"));
    viewBtn.addEventListener("click", () => openSensitiveDetail(entry));
    const delBtn = el("button", "btn small danger", t("btn_delete"));
    delBtn.addEventListener("click", async () => {
      if (!confirm(t("confirm_delete_sensitive"))) return;
      try {
        await invoke("delete_sensitive_log", { idx });
        await renderSensitivePanel();
        setStatus(t("status_ok"), false);
      } catch (e) {
        setStatus(String(e), true);
      }
    });
    opsTd.append(viewBtn, delBtn);
    tr.append(opsTd);
    tbody.append(tr);
  });
  table.append(tbody);
  list.append(table);
}

// 敏感信息详情弹窗:展示路由/客户端/会话/IP/动作/时间/完整匹配内容。
function openSensitiveDetail(entry) {
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal log-detail-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, t("sensitive_title")));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");
  const meta = el("div", "log-detail-meta");
  const bits = [
    entry.session ? `${t("sensitive_session")}: ${entry.session}` : "",
    entry.client ? `${t("sensitive_client")}: ${entry.client}` : "",
    entry.route ? `${t("sensitive_route")}: ${entry.route}` : "",
    entry.action ? `${t("sensitive_action")}: ${entry.action}` : "",
    formatTime(entry.time),
  ].filter(Boolean);
  meta.append(el("span", "hint", bits.join("  ·  ")));
  body.append(meta);

  const sec = el("div", "log-detail-section");
  sec.append(el("h4", null, t("sensitive_detail")));
  sec.append(el("pre", "log-detail-text", entry.matched || t("log_detail_empty")));
  body.append(sec);
  modal.append(body);

  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  overlay.append(modal);
  document.body.append(overlay);
}

// ---- 阻塞内容:新增(输入关键词搜索日志,返回匹配条目+前一条上下文,生成差异) ----
async function openBlockedSearchModal() {
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal blocked-search-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, t("sensitive_title")));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");

  // 输入行
  const inputRow = el("div", "field");
  inputRow.append(el("label", null, t("sensitive_detail")));
  const kwInput = el("input");
  kwInput.type = "text";
  kwInput.placeholder = t("blocked_search_placeholder");
  inputRow.append(kwInput);
  const searchBtn = el("button", "btn small primary", t("btn_search"));
  inputRow.append(searchBtn);
  body.append(inputRow);

  // 结果区
  const resultBox = el("div", "blocked-result-box");
  const resultHint = el("div", "hint", t("blocked_search_hint"));
  resultBox.append(resultHint);
  body.append(resultBox);
  modal.append(body);

  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });

  const runSearch = async () => {
    const kw = kwInput.value.trim();
    if (!kw) {
      resultHint.textContent = t("blocked_search_hint");
      resultBox.innerHTML = "";
      resultBox.append(resultHint);
      return;
    }
    let results;
    try {
      results = await invoke("search_logs", { keyword: kw });
    } catch (e) {
      resultHint.textContent = String(e);
      return;
    }
    resultBox.innerHTML = "";
    if (!results || results.length === 0) {
      resultBox.append(el("div", "hint", t("blocked_search_none")));
      return;
    }
    const count = results.filter((r) => r.type === "match").length;
    const title = el("div", "blocked-result-title");
    title.textContent = t("blocked_search_found").replace("{n}", String(count));
    resultBox.append(title);
    results.forEach((r) => {
      const item = el("div", "blocked-item " + r.type);
      const meta = el("div", "blocked-item-meta");
      if (r.type === "match") {
        meta.append(el("span", null, `【匹配 #${r.index}】`));
      } else {
        meta.append(el("span", null, `【上下文 #${r.index}】`));
      }
      item.append(meta);

      const entry = r.entry || {};
      const detail = String(entry.matched || entry.msg || entry.model || entry.route || JSON.stringify(entry));
      const pre = el("pre", "blocked-item-text", detail);
      item.append(pre);

      if (r.type === "match") {
        const meta2 = el("div", "blocked-item-meta hint");
        meta2.textContent = `时间: ${entry.time || ""}  客户端: ${entry.client || ""}  路由: ${entry.route || ""}  动作: ${entry.action || ""}`;
        item.append(meta2);
      } else {
        const meta2 = el("div", "blocked-item-meta hint");
        meta2.textContent = `（前一条，未匹配的上下文）`;
        item.append(meta2);
      }
      resultBox.append(item);
    });
  };

  searchBtn.addEventListener("click", runSearch);
  kwInput.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter") runSearch();
  });

  overlay.append(modal);
  document.body.append(overlay);
}

// ---- Agent:客户端配置管理 ----
// 各客户端配置文件的写入/还原由后端 clientcfg 模块完成(写入前自动备份)。
let agentClients = [];
// 每个客户端卡片里填的网关地址与本机密钥(按客户端 key 记)。
const agentFormState = new Map();

function currentBaseUrl() {
  // 本机对外 URL 优先(局域网内其它设备也能用);否则用回环地址。
  const urls = (status && status.local_urls) || [];
  if (urls.length) return urls[0];
  const s = cfg && cfg.server ? cfg.server : {};
  return `http://127.0.0.1:${s.port || 8787}`;
}

async function loadAgentClients() {
  try {
    agentClients = await invoke("get_client_configs");
  } catch (e) {
    setStatus(t("status_error") + ": " + String(e), true);
    agentClients = [];
  }
  renderAgents();
}

// ---- 用量页(按项目):本机 Claude Code 会话转录统计 ----
// 数据源 = 后端 get_claude_project_usage(读落盘缓存 data/claude-usage-days.json,
// 过期后台重扫),与网关用量链路无关。token 缩位与用量统计同款(fmtTokens)。
// 「重新加载」走 rescan_claude_project_usage(异步重扫 + 落盘,按钮置灰防重复)。
function localTzOffsetSecs() {
  return -new Date().getTimezoneOffset() * 60;
}

// 项目行展开状态(cwd → true)。内存态:切页不丢;重扫/换范围后保留
// (数据重查,状态不重置)。
const projectExpanded = new Set();
// 最近一次项目行数据(loadProjectUsage 记):项目行点击时本地重渲。
let lastProjectUsageRows = null;
// 已加载的会话子行缓存(cwd → {since, until, rows}):同项目重复展开不再
// 打后端;「重新加载」/范围变化使其作废(clearProjectSessionCache)。
const projectSessionCache = new Map();

function clearProjectSessionCache() {
  projectSessionCache.clear();
}

// 单个项目的会话子表:有缓存用缓存;没有就 invoke(异步,返回后若该项目
// 仍展开则重渲)。**缓存键 = cwd(不含 since/until 秒值)**——此前键里
// 拼 `Date.now()/1000` 算的 since,每次 projectUsageParams() 调用都在
// 变(秒级),ensure 存键与渲染取键相差几秒必 miss → 子表永远空态
// (2026-12-25 根因)。范围切换/重扫已通过 clearProjectSessionCache()
// 主动作废,键无需带范围。
async function ensureProjectSessions(cwd, since, until, tzOffset) {
  const key = cwd;
  if (projectSessionCache.has(key)) return projectSessionCache.get(key);
  try {
    const res = await invoke("get_claude_project_sessions", {
      projectKey: cwd, since, until, tzOffset,
    });
    const rows = Array.isArray(res) ? res : res && res.rows;
    projectSessionCache.set(key, rows || []);
    return rows || [];
  } catch {
    projectSessionCache.set(key, []);
    return [];
  }
}

function buildSessionSubtable(rows, projectKey) {
  // 会话子表:复用 log-table 样式 + 次级缩进类。列:标题(含 ID)/最后活动/
  // 轮数/输入/输出/缓存/推理/费用/操作——与项目行对齐(项目列换成标题,
  // 尾列 = 删除按钮)。
  const wrap = el("tr", "proj-sessions-row");
  const td = el("td", null);
  td.colSpan = 9;
  const table = el("table", "log-table proj-session-table");
  const thead = el("thead");
  const htr = el("tr");
  ["proj_s_title", "proj_s_last", "proj_s_turns", "proj_col_input", "proj_col_output", "proj_col_cache", "proj_col_thinking", "proj_col_cost", "proj_s_ops"].forEach((k) =>
    htr.append(el("th", null, t(k)))
  );
  thead.append(htr);
  table.append(thead);
  const tbody = el("tbody");
  if (!rows.length) {
    const er = el("tr");
    er.append(el("td", "hint", t("proj_sessions_empty")));
    tbody.append(er);
  }
  for (const s of rows) {
    const tr = el("tr");
    if (s.__error) {
      // 诊断行:IPC 失败原因直接可见(定位后会恢复空态行为)。
      tr.append(el("td", "hint", "诊断: " + s.__error));
      for (let i = 0; i < 8; i++) tr.append(el("td"));
      tbody.append(tr);
      continue;
    }
    const titleTd = el("td", null, s.title || "—");
    titleTd.title = (s.title ? s.title + "\n" : "") + "ID " + (s.session_id || "");
    tr.append(titleTd);
    // 最后活动:last_ts 是裸 unix 秒(格式化到分钟,悬停看完整)。
    const lastTd = el("td", null, s.last_ts ? fmtDateTime(s.last_ts) : "—");
    if (s.last_ts) lastTd.title = new Date(s.last_ts * 1000).toLocaleString();
    tr.append(lastTd);
    tr.append(el("td", null, String(s.user_turns || 0)));
    tr.append(el("td", null, fmtTokens(s.input_tokens || 0)));
    tr.append(el("td", null, fmtTokens(s.output_tokens || 0)));
    tr.append(el("td", null, fmtTokens((s.cache_read_tokens || 0) + (s.cache_write_tokens || 0))));
    tr.append(el("td", null, fmtTokens(s.thinking_tokens || 0)));
    tr.append(el("td", null, s.cost_usd != null ? "$" + s.cost_usd.toFixed(2) : "—"));
    // 删除按钮(行尾):两段式行内确认——点一次变「确认删除?」,
    // 再点才删;点别处/取消恢复。不依赖 webview 原生 confirm
    // (2026-12-25 真实环境点击无反应,弃用原生弹窗走行内确认)。
    const opTd = el("td");
    const delBtn = el("button", "btn small danger proj-sess-del", t("proj_s_delete"));
    let armed = false;
    let disarmTimer = null;
    delBtn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      if (!armed) {
        // 第一击:进入确认态,3.5 秒内不确认自动复原。
        armed = true;
        delBtn.textContent = t("proj_s_confirm_del");
        delBtn.classList.add("armed");
        disarmTimer = setTimeout(() => {
          armed = false;
          delBtn.textContent = t("proj_s_delete");
          delBtn.classList.remove("armed");
        }, 3500);
        return;
      }
      clearTimeout(disarmTimer);
      armed = false;
      delBtn.disabled = true;
      invoke("delete_claude_session", {
        projectKey, sessionId: s.session_id,
      }).then(async (res) => {
        // 删除已重扫落盘(含 already_gone 幂等路径):清会话缓存,
        // 重查展开中项目(与重扫同语义),用返回的行重渲整表。
        clearProjectSessionCache();
        const { since, until, tzOffset } = projectUsageParams();
        await Promise.all([...projectExpanded].map((k) => ensureProjectSessions(k, since, until, tzOffset)));
        const r2 = Array.isArray(res) ? res : res && res.rows;
        lastProjectUsageRows = r2;
        renderProjectUsageRows(r2);
      }).catch((err) => {
        // 失败反馈走行内(按钮位置显示红字,2.5 秒复原)——原生 alert
        // 在 WebView2 里可能被吞,不可依赖(2026-12-26)。
        delBtn.disabled = false;
        delBtn.textContent = t("proj_s_delete_failed") + String(err).slice(0, 40);
        delBtn.classList.add("armed");
        setTimeout(() => {
          delBtn.textContent = t("proj_s_delete");
          delBtn.classList.remove("armed");
        }, 2500);
      });
    });
    opTd.append(delBtn);
    tr.append(opTd);
    tbody.append(tr);
  }
  table.append(tbody);
  td.append(table);
  wrap.append(td);
  return wrap;
}

// unix 秒 → "MM-dd HH:mm"(会话子表「最后活动」列;悬停看完整日期)。
function fmtDateTime(secs) {
  const d = new Date(secs * 1000);
  const p = (n) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function renderProjectUsageRows(rows) {
  const box = document.getElementById("projectsUsage");
  const hint = document.getElementById("projectUsageHint");
  if (!box) return;
  if (!rows || !rows.length) {
    box.innerHTML = "";
    box.append(el("div", "hint", t("projects_none")));
    if (hint) hint.textContent = "";
    return;
  }
  const totalIn = rows.reduce((s, r) => s + (r.input_tokens || 0), 0);
  const totalOut = rows.reduce((s, r) => s + (r.output_tokens || 0), 0);
  const totalCache = rows.reduce((s, r) => s + (r.cache_read_tokens || 0) + (r.cache_write_tokens || 0), 0);
  const totalCost = rows.reduce((s, r) => s + (r.cost_usd || 0), 0);
  if (hint) {
    hint.textContent = `${rows.length} ${t("proj_col_project")} · ${fmtTokens(totalIn + totalOut + totalCache)}` +
      (totalCost > 0 ? ` · ≈$${totalCost.toFixed(2)}` : "");
  }
  box.innerHTML = "";
  const table = el("table", "log-table proj-usage-table");
  const thead = el("thead");
  const htr = el("tr");
  ["proj_col_project", "proj_col_sessions", "proj_col_turns", "proj_col_input", "proj_col_output", "proj_col_cache", "proj_col_thinking", "proj_col_cost"].forEach((k) =>
    htr.append(el("th", null, t(k)))
  );
  thead.append(htr);
  table.append(thead);
  const tbody = el("tbody");
  const { since, until, tzOffset } = projectUsageParams();
  for (const r of rows) {
    // 项目行:首列箭头 + 项目名;整行可点(展开/收起)。
    const expanded = projectExpanded.has(r.cwd || r.project);
    const tr = el("tr", expanded ? "proj-row expanded" : "proj-row");
    tr.title = r.cwd || r.project || "";
    const nameTd = el("td", "proj-name-cell");
    nameTd.append(el("span", "proj-caret", expanded ? "▾" : "▸"));
    nameTd.append(el("span", null, r.project || "—"));
    tr.append(nameTd);
    tr.append(el("td", null, String(r.sessions || 0)));
    tr.append(el("td", null, String(r.user_turns || 0)));
    tr.append(el("td", null, fmtTokens(r.input_tokens || 0)));
    tr.append(el("td", null, fmtTokens(r.output_tokens || 0)));
    tr.append(el("td", null, fmtTokens((r.cache_read_tokens || 0) + (r.cache_write_tokens || 0))));
    tr.append(el("td", null, fmtTokens(r.thinking_tokens || 0)));
    tr.append(el("td", null, r.cost_usd != null ? "$" + r.cost_usd.toFixed(2) : "—"));
    const key = r.cwd || r.project || "";
    tr.addEventListener("click", () => {
      if (projectExpanded.has(key)) {
        projectExpanded.delete(key);
      } else {
        projectExpanded.add(key);
        // 首次展开:懒加载会话(异步返回后重渲填充)。缓存键 = cwd。
        if (!projectSessionCache.has(key)) {
          ensureProjectSessions(key, since, until, tzOffset).then(() => {
            if (projectExpanded.has(key)) {
              if (document.querySelector(".side-item.active")?.dataset.tab === "projects") {
                lastProjectUsageRows = null; // 强制重渲
                loadProjectUsage();
              }
            }
          });
        }
      }
      if (lastProjectUsageRows) {
        renderProjectUsageRows(lastProjectUsageRows); // 本地切换:立即重渲
      } else {
        loadProjectUsage();
      }
    });
    tbody.append(tr);
    // 展开态:插会话子表(有缓存立即;无缓存先渲染占位,数据到后重渲)。
    if (expanded) {
      tbody.append(buildSessionSubtable(projectSessionCache.get(key) || [], key));
    }
  }
  table.append(tbody);
  box.append(table);
}

function projectUsageParams() {
  const days = Number(document.getElementById("projectRange")?.value || "0");
  let since = null;
  if (days > 0) since = Math.floor(Date.now() / 1000) - days * 86400;
  return { since, until: null, tzOffset: localTzOffsetSecs() };
}

async function loadProjectUsage() {
  const box = document.getElementById("projectsUsage");
  if (!box) return;
  try {
    const { since, until, tzOffset } = projectUsageParams();
    // 兼容两种返回:新 {rows, updated} / 旧裸数组(mock)。
    const res = await invoke("get_claude_project_usage", { since, until, tzOffset });
    const rows = Array.isArray(res) ? res : res && res.rows;
    // 记住最近一次行数据:项目行点击时本地重渲用(免一次 IPC 往返)。
    lastProjectUsageRows = rows;
    renderProjectUsageRows(rows);
  } catch (e) {
    box.innerHTML = "";
    box.append(el("div", "hint", String(e)));
  }
}

// 「重新加载」:异步重扫转录 + 落盘(重启/历史都走缓存,这个按钮强制最新)。
// 重扫期间按钮置灰 + 提示「扫描中」,防重复点击(后端已不阻塞 UI,这里管交互)。
let projectUsageRescanning = false;
async function rescanProjectUsage() {
  const box = document.getElementById("projectsUsage");
  const btn = document.getElementById("reloadProjects");
  if (!box || projectUsageRescanning) return;
  projectUsageRescanning = true;
  if (btn) {
    btn.disabled = true;
    btn.dataset.i18nOrig = btn.textContent;
    btn.textContent = t("projects_rescanning");
  }
  try {
    const { since, until, tzOffset } = projectUsageParams();
    const res = await invoke("rescan_claude_project_usage", { since, until, tzOffset });
    // 重扫后转录可能新增/变化:会话子表缓存全部作废;展开着的项目重查
    // (否则子表停在作废后的空占位)。
    clearProjectSessionCache();
    const rows = Array.isArray(res) ? res : res && res.rows;
    lastProjectUsageRows = rows;
    const expandedKeys = [...projectExpanded];
    if (expandedKeys.length) {
      await Promise.all(expandedKeys.map((k) => ensureProjectSessions(k, since, until, tzOffset)));
    }
    renderProjectUsageRows(rows);
  } catch (e) {
    box.innerHTML = "";
    box.append(el("div", "hint", String(e)));
  } finally {
    projectUsageRescanning = false;
    if (btn) {
      btn.disabled = false;
      btn.textContent = btn.dataset.i18nOrig || t("btn_reload");
      delete btn.dataset.i18nOrig;
    }
  }
}

function renderAgents() {
  const list = document.getElementById("agentsList");
  if (!list) return;
  list.innerHTML = "";
  list.append(el("div", "hint", t("agents_hint")));

  // ---- 安全分类器模型(快捷设置):并入 Claude Code 卡片 ----
  // 实际写入路由页里的分类器路由(kind=classifier)的 targets:
  // - 选路由 → 目标 = {route: <路由名>}(内联展开该路由的目标);
  // - 选供应商模型 → 目标 = {upstream: <供应商>, models: [<模型>]}。
  // 没有分类器路由时应用会自动创建一条(关键词留空 = 不启用)。
  const classifierField = buildClassifierField();
  // ---- 默认路由(快捷设置):并入 Claude Code 卡片 ----
  // 选中一条普通路由后,Claude Code 启动的默认模型 = `<route_prefix>/<路由名>`,
  // 请求带着这个名字进来,网关剥前缀直接命中该路由(不经其它路由的匹配条件)。
  const defaultRouteField = buildDefaultRouteField();
  // ---- 默认模型(快捷设置):并入 Antigravity CLI 卡片 ----
  // agy 启动后的首个请求就用 settings.json 顶层 model 键指向的模型。
  const agyModelField = buildAntigravityModelField();

  agentClients.forEach((c) => {
    const card = el("div", "card");
    const head = el("div", "card-head");
    head.append(el("h3", null, c.display || c.key));
    // 配置文件路径。
    head.append(el("code", "agent-path", c.path || t("agent_not_found")));
    head.append(el("div", "grow"));
    // 当前指向。
    const cur = el("span", "hint");
    cur.textContent = c.base_url
      ? `${t("agent_col_current")}: ${c.base_url}`
      : `${t("agent_col_current")}: ${t("agent_not_found")}`;
    head.append(cur);
    card.append(head);

    const grid = el("div", "form-grid");
    // 网关地址(默认当前网关地址)。
    let base = agentFormState.get(c.key) || {};
    const baseInput = textInput(base.base_url || currentBaseUrl(), (v) => {
      base.base_url = v;
      agentFormState.set(c.key, base);
    });
    baseInput.placeholder = "http://127.0.0.1:8787";
    grid.append(field("agent_input_baseurl", baseInput));
    // 本机密钥。
    const keyInput = secretInput(base.api_key || "", (v) => {
      base.api_key = v;
      agentFormState.set(c.key, base);
    });
    grid.append(field("agent_input_key", keyInput));
    // 安全分类器模型下拉放在 Claude Code 卡片里。
    if (c.key === "claude" && classifierField) grid.append(classifierField);
    // 默认路由下拉同样只放 Claude Code 卡片。
    if (c.key === "claude" && defaultRouteField) grid.append(defaultRouteField);
    // agy 默认模型下拉只放 Antigravity CLI 卡片。
    if (c.key === "antigravity" && agyModelField) grid.append(agyModelField);
    card.append(grid);
    // Antigravity:密钥走用户环境变量(setx),对新终端才生效,必须提示。
    if (c.key === "antigravity") {
      const note = el("div", "hint antigravity-note", t("agent_antigravity_hint"));
      note.style.marginTop = "6px";
      card.append(note);
    }

    const actions = el("div", "card-actions");
    // 写入网关配置。
    const applyBtn = el("button", "btn small primary", t("agent_btn_apply"));
    applyBtn.addEventListener("click", async () => {
      if (!confirm(t("agent_confirm_apply"))) return;
      applyBtn.disabled = true;
      try {
        // 写入前从网关拉生效模型列表(/v1/models 只返回生效供应商的有效模型):
        // - dsh 的自定义 provider 必须显式列出模型,没有就不可用;
        // - codex / claude code 写入默认模型(列表第一个);
        // - opencode 静态列出全部生效模型。
        // 每项 {id, provider}:provider 来自 owned_by,codex 目录显示名加「供应商/」前缀。
        // 注意:必须走 Tauri 命令读网关内存配置,不能用页面 fetch——
        // WebView 源是 tauri://localhost,跨域请求网关 HTTP 端点会被 CORS 拦掉。
        let models = [];
        try {
          models = (await invoke("gateway_effective_models")).filter((m) => m.id);
        } catch (e) {
          // 拉不到模型也继续写入,但要提示:codex 模型目录不会更新,客户端里还是旧清单。
          setStatus(t("status_error") + ": " + t("agent_models_fetch_failed") + " (" + String(e) + ")", true);
        }
        const what = await invoke("apply_client_config", {
          client: c.key,
          baseUrl: base.base_url || currentBaseUrl(),
          apiKey: base.api_key || "",
          models,
          // agy:带上「默认模型」下拉的当前选择(空 = 用清单第一个)。
          antigravityModel: c.key === "antigravity" ? agyModelSelection || null : null,
        });
        setStatus(t("agent_applied").replace("{what}", what), false);
        await loadAgentClients();
      } catch (e) {
        setStatus(t("status_error") + ": " + String(e), true);
      }
      applyBtn.disabled = false;
    });
    actions.append(applyBtn);
    // 还原备份:先弹出备份历史(时间戳列表),由用户挑一份还原。
    const restoreBtn = el("button", "btn small ghost", t("agent_btn_restore"));
    restoreBtn.addEventListener("click", () => openBackupHistoryModal(c, restoreBtn));
    actions.append(restoreBtn);
    card.append(actions);
    list.append(card);
  });
}

// ---- Agent 页:备份历史弹窗 ----
// 「还原备份」点开后不再直接还原最新一份,而是列出 ~/.linx-agent/
// client-backups/<client>/ 下的全部时间戳备份,用户挑一份还原(旧→新排列,
// 最新在最下)。还原前当前态自动另存到 pre-restore/,不慌。
async function openBackupHistoryModal(c, restoreBtn) {
  let backups = [];
  try {
    backups = (await invoke("list_client_backups", { client: c.key })) || [];
  } catch (e) {
    setStatus(t("status_error") + ": " + String(e), true);
    return;
  }
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal agent-backups-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, `${t("agent_backups_title")} — ${c.display || c.key}`));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");
  if (!backups.length) {
    body.append(el("div", "hint", t("agent_backups_empty")));
  } else {
    const table = el("table");
    const thead = el("thead");
    const hr = el("tr");
    // 列头:备份文件 / 时间 / 操作。
    hr.append(el("th", null, t("agent_col_path")));
    hr.append(el("th", null, t("log_col_time")));
    hr.append(el("th", null, ""));
    thead.append(hr);
    table.append(thead);
    const tbody = el("tbody");
    backups.forEach((b) => {
      const tr = el("tr");
      // 备份文件名(不显示绝对路径,悬浮 title 显示完整路径)。
      const fileName = (b.path || "").split(/[\\/]/).pop();
      const pathTd = el("td");
      const pathCode = el("code", "agent-path", fileName);
      pathCode.title = b.path || "";
      pathTd.append(pathCode);
      tr.append(pathTd);
      const secs = Number(b.mtime || b.stamp) || 0;
      const when = secs > 0 ? new Date(secs * 1000).toLocaleString() : "";
      tr.append(el("td", "hint", when));
      const op = el("td");
      // 查看配置:弹出该份备份的内容(只读)。
      const viewBtn = el("button", "btn small ghost", t("agent_backups_view"));
      viewBtn.addEventListener("click", () => {
        openBackupContentModal(c, b, viewBtn);
      });
      op.append(viewBtn);
      const btn = el("button", "btn small primary", t("agent_backups_restore"));
      btn.addEventListener("click", async () => {
        if (!confirm(t("agent_backups_confirm"))) return;
        btn.disabled = true;
        try {
          await invoke("restore_client_config", { client: c.key, stamp: b.stamp });
          setStatus(t("agent_backups_restored").replace("{path}", b.path || ""), false);
          overlay.remove();
          if (restoreBtn) restoreBtn.disabled = false;
          await loadAgentClients();
        } catch (e) {
          setStatus(t("status_error") + ": " + String(e), true);
          btn.disabled = false;
        }
      });
      op.append(btn);
      tr.append(op);
      tbody.append(tr);
    });
    table.append(tbody);
    body.append(table);
  }
  modal.append(body);

  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  overlay.append(modal);
  document.body.append(overlay);
}

// 备份内容查看弹窗(只读):显示该份备份的完整文本与字节数。
async function openBackupContentModal(c, b, viewBtn) {
  let data;
  try {
    data = await invoke("read_client_backup", { client: c.key, stamp: b.stamp });
  } catch (e) {
    setStatus(t("status_error") + ": " + String(e), true);
    return;
  }
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal agent-backups-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, `${t("agent_view_cfg_title")} — ${c.display || c.key}`));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);
  const body = el("div", "modal-body");
  // 备份路径 + 大小。
  const meta = el("div", "hint");
  meta.textContent = `${data.path || ""} (${t("agent_view_cfg_bytes").replace("{n}", data.bytes ?? "?")})`;
  body.append(meta);
  const pre = el("pre", "log-detail-text agent-backup-content", data.content || "");
  body.append(pre);
  modal.append(body);
  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  overlay.append(modal);
  document.body.append(overlay);
}

// ---- Agent 页:安全分类器模型快捷行 ----
// 安全分类器 = 路由页里 kind=classifier 的特殊路由,分类模型由它的 targets 决定。
// 这里提供快捷下拉:选「引用路由」(目标 = {route: 名})或「AI 供应商模型」
// (目标 = {upstream: 名, models: [模型]});**选完即生效**(无应用按钮)——
// 写入第一条分类器路由(没有就自动创建一条,关键词留空 = 不启用)并保存,
// 同时同步写 Claude Code settings.json 的 CLAUDE_CODE_AUTO_MODE_MODEL。

// 找当前生效的分类器路由(第一条 kind=classifier;没有返回 null)。
function classifierRoute() {
  return (cfg.routes || []).find((r) => r.kind === "classifier") || null;
}

// 「跟随分类器路由自身」(c:)的显式选择记忆:配置里 targets=[引用某路由] 与
// 「跟随自身」同形(自身 targets 就是那条引用),重渲染后区分不了——显式选过
// c: 的用 localStorage 记住回显。配置仍是唯一事实源:r:/m: 与配置不一致时
// 一律以配置反解为准,只有 c: 需要记忆(c: 永远语义为真:跟随自身 targets)。
const CLASSIFIER_SEL_STORE_KEY = "classifier_model_sel";
function classifierSelfSelected() {
  try {
    return localStorage.getItem(CLASSIFIER_SEL_STORE_KEY) || "";
  } catch {
    return "";
  }
}

// 从分类器路由的 targets 反解当前选中的值(下拉回显用):
// 单目标引用路由 → "r:<路由名>";单目标单供应商单模型 → "m:<供应商>|<模型>";
// 有目标但不匹配上面两种(多目标/混合配置,在路由页手工配的)→ "c:<分类器路由名>"
// (跟随分类器路由自身的配置);无分类器路由或无目标 → ""。
function classifierSelection(r) {
  // 显式选过「跟随自身」:回显 c:<名>(不管 targets 是什么形态,语义都是跟随)。
  const self = classifierSelfSelected();
  if (self && r && r.name === self) return "c:" + r.name;
  if (!r || !Array.isArray(r.targets) || r.targets.length !== 1) {
    if (r && Array.isArray(r.targets) && r.targets.length && r.name)
      return "c:" + r.name;
    return "";
  }
  const tg = r.targets[0];
  if (tg.route) return "r:" + tg.route;
  if (!tg.route && tg.upstream && Array.isArray(tg.models) && tg.models.length === 1) {
    return "m:" + tg.upstream + "|" + tg.models[0];
  }
  if (r.name) return "c:" + r.name; // 单目标但是供应商+多模型等混合配置。
  return "";
}

function buildClassifierField() {
  const sel = el("select");
  // 当前值。
  let cur = classifierSelection(classifierRoute());
  // 「不指定」:不在快捷卡设置,配置保留在路由页的分类器路由里。
  const none = el("option", null, t("classifier_model_none"));
  none.value = "";
  sel.append(none);
  // 组一:引用路由(普通路由的名字)。安全分类器路由本身也列出
  // (值 "c:<名>" = 跟随分类器路由自己在路由页里配的目标,不改写它)——
  // 否则下拉里找不到「安全分类器」这条路由,用户以为配置丢了。
  const routeNames = (cfg.routes || [])
    .filter((r) => r.name)
    .map((r) => ({ name: r.name, cls: r.kind === "classifier" }));
  if (routeNames.length) {
    const g1 = document.createElement("optgroup");
    g1.label = t("classifier_model_group_routes");
    routeNames.forEach(({ name: n, cls }) => {
      const o = document.createElement("option");
      o.value = cls ? "c:" + n : "r:" + n;
      o.textContent = cls
        ? `${t("classifier_model_prefix_route")} ${n} (${t("route_kind_classifier")})`
        : `${t("classifier_model_prefix_route")} ${n}`;
      g1.append(o);
    });
    sel.append(g1);
  }
  // 组二:AI 供应商模型(enabled 供应商的有效模型)。
  const g2 = document.createElement("optgroup");
  g2.label = t("classifier_model_group_models");
  (cfg.upstreams || [])
    .filter((u) => u.enabled !== false)
    .forEach((u) => {
      validModelsOf(u.name).forEach((m) => {
        const o = document.createElement("option");
        o.value = "m:" + u.name + "|" + m;
        o.textContent = `${u.name} › ${m}`;
        g2.append(o);
      });
    });
  if (g2.children.length) sel.append(g2);
  sel.value = cur;
  if (sel.value !== cur) sel.value = ""; // 当前值不在候选里(如目标被删)回退到不指定。

  // 选完即生效(无应用按钮):把选择写进分类器路由 targets 并保存配置,
  // 同时同步写 Claude Code 的 CLAUDE_CODE_AUTO_MODE_MODEL。
  sel.addEventListener("change", async () => {
    const v = sel.value || "";
    if (!v) {
      // 不指定:不在快捷行里设置,配置留在路由页的分类器路由里(避免误清手工配置)。
      setStatus(t("classifier_model_none_hint"), false);
      return;
    }
    const label = sel.options[sel.selectedIndex]?.textContent || v;
    if (!confirm(t("classifier_model_confirm").replace("{v}", label))) {
      sel.value = cur; // 取消则回退到原选择。
      return;
    }
    sel.disabled = true;
    try {
      let r = classifierRoute();
      if (!r) {
        setStatus(t("classifier_model_no_classifier"), false);
        r = {
          name: t("route_kind_classifier"),
          match: {},
          upstream: "",
          model: null,
          targets: [],
          protocol: null,
          priority: 0,
          master: null,
          kind: "classifier",
          keywords: [],
          action: "block",
          prompt: null,
        };
        cfg.routes.push(r);
      }
      // 按选择重写 targets(关键词/动作/提示词等其余字段不动)。
      // "c:<名>"(选了分类器路由自身)= 跟随它在路由页里配的目标,不重写
      // (重写会变成自引用死循环,expand_route_targets 会跳过)。
      if (v.startsWith("r:")) {
        r.targets = [{ upstream: "", models: [], model: null, route: v.slice(2) }];
      } else if (v.startsWith("c:")) {
        // 无改动:分类器路由已存在(值只能来自现有分类器路由),targets 保持原样。
      } else if (v.startsWith("m:")) {
        const rest = v.slice(2);
        const bar = rest.indexOf("|");
        const up = bar >= 0 ? rest.slice(0, bar) : rest;
        const mdl = bar >= 0 ? rest.slice(bar + 1) : null;
        r.targets = [
          mdl
            ? { upstream: up, models: [mdl], model: null, route: null }
            : { upstream: up, models: [], model: null, route: null },
        ];
      }
      // 记住/清除「跟随自身」的显式选择(回显用,配置与 c: 同形时区分不了)。
      try {
        if (v.startsWith("c:")) localStorage.setItem(CLASSIFIER_SEL_STORE_KEY, v.slice(2));
        else localStorage.removeItem(CLASSIFIER_SEL_STORE_KEY);
      } catch {}
      await invoke("save_config", { config: cfg });
      // 同步写 Claude Code settings.json 的 CLAUDE_CODE_AUTO_MODE_MODEL
      // (选完立即生效,不用再点 Claude Code 卡片的「应用」)。
      try {
        await invoke("sync_claude_auto_mode_model");
      } catch (e2) {
        setStatus(t("status_error") + ": " + String(e2), true);
      }
      cur = v; // 记住已生效的选择,后续取消可回退到这里。
      setStatus(
        t("classifier_model_applied").replace(
          "{v}",
          sel.options[sel.selectedIndex]?.textContent || v
        ),
        false
      );
      renderRoutes();
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
    }
    sel.disabled = false;
  });
  // 下拉单独占满(field 容器内),放 Claude Code 卡片的表单区。
  return field("classifier_model_title", sel);
}

// ---- Agent 页:默认路由快捷行 ----
// 选中一条普通路由(非安全分类器)后,Claude Code 启动的默认模型 =
// `<route_prefix>/<路由名>`:请求带着这个名字进来,网关剥前缀直接命中该路由。
// **选完即生效**(无应用按钮):写进 server.default_route 落盘 + 热重载,
// 同时把 Claude Code settings.json 的 ANTHROPIC_MODEL / ANTHROPIC_DEFAULT_OPUS_MODEL
// 改成前缀名(set_default_route 命令一并完成)。选「不指定」= 清掉配置键,
// 下次 apply 恢复为生效模型清单的第一个。
function buildDefaultRouteField() {
  const sel = el("select");
  // 当前值:status.server.default_route(loadAll 时并入 cfg.server)。
  const cur = (cfg.server && cfg.server.default_route) || "";
  // 「不指定」:Claude 默认模型用生效模型清单的第一个。
  const none = el("option", null, t("default_route_none"));
  none.value = "";
  sel.append(none);
  // 候选 = 普通路由(非分类器、有名字)。
  const routeNames = (cfg.routes || [])
    .filter((r) => r.kind !== "classifier" && r.name)
    .map((r) => r.name);
  routeNames.forEach((n) => {
    const o = document.createElement("option");
    o.value = n;
    o.textContent = n;
    sel.append(o);
  });
  sel.value = cur;
  if (sel.value !== cur) sel.value = ""; // 配置里的路由已被删:回退到不指定。

  // 选完即生效。
  sel.addEventListener("change", async () => {
    const v = sel.value || "";
    sel.disabled = true;
    try {
      await invoke("set_default_route", { route: v || null });
      cfg.server.default_route = v || null;
      setStatus(
        v
          ? t("default_route_applied").replace("{v}", v)
          : t("default_route_cleared"),
        false
      );
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
      sel.value = cur; // 失败回退到原选择。
    }
    sel.disabled = false;
    cur = sel.value; // 成功后记住新选择(供下次失败回退)。
  });
  return field("default_route_title", sel);
}

// agy 默认模型下拉的当前选择。**模块级**——apply 处理器在 renderAgents 里,
// 局部变量它拿不到(ReferenceError: agyModelSelection is not defined),
// 由 buildAntigravityModelField 初始化、下拉 change 时更新。
let agyModelSelection = null;

// ---- Agent 页:agy 默认模型快捷行(Antigravity CLI 卡片) ----
// agy 的启动默认模型存在 `~/.gemini/antigravity-cli/settings.json` 顶层 `model`
// 键(customModels 里的 key,即网关公开名):启动后首个请求就用它,网关路由
// 按公开名直接命中。**选完即生效**(无应用按钮):调 set_antigravity_model
// 直接改文件。候选 = 生效模型清单(/v1/models 同款:供应商有效模型 + 发布的路由),
// 与 apply 写进 customModels 的清单一致。选「不指定」= 删键,下次 apply 恢复清单第一个。
function buildAntigravityModelField() {
  const sel = el("select");
  // 当前值:agy settings.json 顶层 model(get_client_configs 返回 current_model)。
  const client = agentClients.find((x) => x.key === "antigravity");
  const cur = (client && client.current_model) || "";
  agyModelSelection = (client && client.current_model) || "";
  const none = el("option", null, t("antigravity_model_none"));
  none.value = "";
  sel.append(none);
  // 候选 = 生效模型清单(与 apply 写入 customModels 的清单同源)。
  const candidates = antigravityModelCandidates();
  candidates.forEach((m) => {
    const o = document.createElement("option");
    o.value = m.id;
    o.textContent = m.provider && !m.id.startsWith(m.provider + "/")
      ? `${m.provider}/${m.id}`
      : m.id;
    sel.append(o);
  });
  sel.value = cur;
  if (sel.value !== cur) sel.value = ""; // 配置里的模型已不在清单:回退到不指定。

  // 选完即生效。
  sel.addEventListener("change", async () => {
    const v = sel.value || "";
    sel.disabled = true;
    try {
      await invoke("set_antigravity_model", { model: v || null });
      if (client) client.current_model = v || null;
      agyModelSelection = v || null;
      setStatus(
        v
          ? t("antigravity_model_applied").replace("{v}", v)
          : t("antigravity_model_cleared"),
        false
      );
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
      sel.value = cur; // 失败回退到原选择。
    }
    sel.disabled = false;
    cur = sel.value; // 成功后记住新选择(供下次失败回退)。
  });
  return field("antigravity_model_title", sel);
}

// agy 默认模型的候选清单:与 apply 写进 customModels 的生效模型同源。
// 优先用网关当前发布清单(gateway_effective_models);拉不到时从内存配置
// 按同样规则推导(供应商有效模型 + 普通路由前缀名)。
function antigravityModelCandidates() {
  const prefix = (cfg.server && cfg.server.route_prefix) || "Linx";
  const out = [];
  (cfg.upstreams || [])
    .filter((u) => u.enabled !== false)
    .forEach((u) => {
      validModelsOf(u.name).forEach((m) => {
        const meta = (u.model_meta || {})[m] || {};
        const pubName = (meta.alias && String(meta.alias).trim()) || m;
        out.push({ id: pubName, provider: u.name });
      });
    });
  const pm = (cfg.server && cfg.server.publish_models) || { providers: false, routes: true };
  const pubProviders = pm.providers !== false;
  const pubRoutes = pm.routes !== false;
  if (pubRoutes) {
    (cfg.routes || [])
      .filter((r) => r.kind !== "classifier" && r.enabled !== false && r.name)
      .forEach((r) => out.push({ id: `${prefix}/${r.name}`, provider: prefix }));
  }
  // 只发布供应商模型时不重复添加路由(上面已按开关拼好);只保留去重后的清单。
  const seen = new Set();
  return out.filter((m) => (seen.has(m.id) ? false : (seen.add(m.id), true)));
}

// ---- 设置 ----
function renderSettings() {
  const form = document.getElementById("settingsForm");
  form.innerHTML = "";
  const s = cfg.server || (cfg.server = {});
  const lg = cfg.logging || (cfg.logging = {});

  form.append(field("label_host", textInput(s.host, (v) => (s.host = v))));
  form.append(field("label_port", textInput(s.port, (v) => (s.port = Number(v) || 8787))));
  form.append(field("label_proxy", textInput(s.proxy, (v) => (s.proxy = v || null), "placeholder_proxy")));
  // 路由发布为模型时的对外前缀(留空 = Linx),单独占一行。
  const routePrefixField = field(
    "label_route_prefix",
    textInput(s.route_prefix, (v) => (s.route_prefix = v || null), "placeholder_route_prefix")
  );
  routePrefixField.classList.add("full-row");
  form.append(routePrefixField);

  // ---- 发布模型:AI 供应商 / 路由(至少选一个,默认只发布路由) ----
  const pm = s.publish_models || (s.publish_models = { providers: false, routes: true });
  const pubCard = el("div", "full-row");
  pubCard.append(el("h3", null, t("publish_models_title")));
  const pubHint = el("div", "hint", t("publish_models_hint"));
  // 取消勾选时若会导致两项全空,则阻止并把另一项勾上(至少选一个)。
  const guardPublish = (key, checked) => {
    pm[key] = checked;
    if (!pm.providers && !pm.routes) {
      const other = key === "providers" ? "routes" : "providers";
      pm[other] = true;
      setStatus(t("publish_models_at_least_one"), true);
    }
    renderSettings();
  };
  const mkPub = (key, labelKey) => {
    const lab = el("label", "target-model-item");
    const cb = el("input");
    cb.type = "checkbox";
    cb.checked = !!pm[key];
    cb.addEventListener("change", () => guardPublish(key, cb.checked));
    lab.append(cb, document.createTextNode(t(labelKey)));
    return lab;
  };
  pubCard.append(mkPub("providers", "publish_models_providers"));
  pubCard.append(mkPub("routes", "publish_models_routes"));
  pubCard.append(pubHint);
  form.append(pubCard);

  // ---- 本机对外 URL ----
  // 网关监听 0.0.0.0 时,局域网内其它设备也能用这些地址访问。
  const urls = (status && status.local_urls) || [];
  const urlCard = el("div", "local-url-card full-row");
  urlCard.append(el("h3", null, t("local_urls_title")));
  if (urls.length) {
    const list = el("div", "local-url-list");
    urls.forEach((u) => {
      const row = el("div", "local-url-row");
      const txt = el("code", "local-url-text", u);
      row.append(txt);
      // 复制按钮。
      const copy = el("button", "btn small ghost", t("btn_copy"));
      copy.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(u);
          setStatus(t("copied"), false);
        } catch (e) {
          setStatus(String(e), true);
        }
      });
      row.append(copy);
      list.append(row);
    });
    urlCard.append(list);
  } else {
    urlCard.append(el("div", "hint", t("local_urls_none")));
  }
  urlCard.append(el("div", "hint", t("local_urls_hint")));
  form.append(urlCard);

  // ---- 数据目录 ----
  // 配置/日志/用量/备份的根目录:默认安装目录下 data\,可改为任意位置
  // (保存 = 后端写指针文件 + 整体迁移)。「可输入、可选择、可选默认」:
  // 输入框直接手敲路径;「浏览…」走原生目录选择对话框(tauri-plugin-dialog);
  // 「恢复默认」= 清空输入并按默认语义保存(后端 dir="" 删指针)。
  const dataCard = el("div", "local-url-card full-row");
  dataCard.append(el("h3", null, t("data_dir_title")));
  const curDataDir = (status && status.data_dir) || "";
  const dataBtnRow = el("div", "local-url-row");
  const dataInput = el("input");
  dataInput.type = "text";
  dataInput.className = "full-width";
  // 输入框直接显示当前生效路径,可编辑(改完点「迁移到新位置」)。
  dataInput.value = curDataDir;
  dataInput.placeholder = t("data_dir_default_value");
  dataBtnRow.append(dataInput);
  const dataBrowse = el("button", "btn small", t("data_dir_browse"));
  dataBrowse.addEventListener("click", async () => {
    try {
      // 原生目录选择:预定位到当前目录(不存在则输入框里的值),取消返回 null。
      const picked = await window.__TAURI__.dialog.open({
        directory: true,
        multiple: false,
        defaultPath: curDataDir || undefined,
      });
      if (picked) dataInput.value = picked;
    } catch (e) {
      setStatus(t("data_dir_browse_failed") + " " + String(e), true);
    }
  });
  const dataSave = el("button", "btn small", t("data_dir_save"));
  // 回车 = 点「迁移到新位置」(输入框里改完路径直接回车提交)。
  dataInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") dataSave.click();
  });
  const doSaveDataDir = async (dir) => {
    if (!confirm(t("data_dir_confirm").replace("{dir}", dir || t("data_dir_default_value")))) return;
    dataSave.disabled = true;
    dataReset.disabled = true;
    try {
      const moved = await invoke("set_data_dir", { dir });
      setStatus(t("data_dir_moved").replace("{dir}", moved), false);
      await loadAll();
    } catch (e) {
      setStatus(String(e), true);
    } finally {
      dataSave.disabled = false;
      dataReset.disabled = false;
    }
  };
  dataSave.addEventListener("click", async () => {
    const dir = dataInput.value.trim();
    if (!dir || dir === curDataDir) {
      // 空值 = 恢复默认语义(与「恢复默认」同路);没改也不必重迁。
      if (!dir) await doSaveDataDir("");
      return;
    }
    await doSaveDataDir(dir);
  });
  const dataReset = el("button", "btn small ghost", t("data_dir_reset"));
  dataReset.addEventListener("click", async () => {
    if (!confirm(t("data_dir_reset_confirm"))) return;
    dataReset.disabled = true;
    try {
      const moved = await invoke("set_data_dir", { dir: "" });
      setStatus(t("data_dir_reset_done").replace("{dir}", moved), false);
      await loadAll();
    } catch (e) {
      setStatus(String(e), true);
    } finally {
      dataReset.disabled = false;
    }
  });
  dataBtnRow.append(dataBrowse, dataSave, dataReset);
  dataCard.append(dataBtnRow);
  const dataHint = el("div", "hint", t("data_dir_hint"));
  dataCard.append(dataHint);
  form.append(dataCard);

  // ---- 本机密钥管理(多条具名密钥) ----
  const keyCard = el("div", "local-key-card full-row");
  const keyHead = el("div", "panel-head");
  keyHead.append(el("h3", null, t("local_keys_title")));
  const addKey = el("button", "btn small", t("btn_add_key"));
  addKey.addEventListener("click", () => {
    s.local_keys = s.local_keys || [];
    s.local_keys.push({ name: "", key: "", enabled: true });
    renderSettings();
  });
  keyHead.append(addKey);
  keyCard.append(keyHead);
  s.local_keys = s.local_keys || [];
  if (!s.local_keys.length) {
    keyCard.append(el("div", "hint", t("local_keys_empty")));
  }
  s.local_keys.forEach((k, ki) => {
    const row = el("div", "local-key-row");
    // 启用开关。
    const enLab = el("label", "target-model-item");
    const cb = el("input");
    cb.type = "checkbox";
    cb.checked = k.enabled !== false;
    cb.addEventListener("change", () => (k.enabled = cb.checked));
    enLab.append(cb, document.createTextNode(t("label_enabled")));
    row.append(enLab);
    // 名称。
    const nameInput = textInput(k.name || "", (v) => (k.name = v));
    nameInput.classList.add("local-key-name");
    nameInput.placeholder = t("local_key_name_placeholder");
    row.append(nameInput);
    // 密钥值(脱敏显示)。
    const keyInput = secretInput(k.key || "", (v) => (k.key = v));
    keyInput.classList.add("local-key-value");
    row.append(keyInput);
    // 删除。
    const del = el("button", "btn small danger icon-btn", "×");
    del.title = t("btn_delete");
    del.addEventListener("click", () => {
      s.local_keys.splice(ki, 1);
      renderSettings();
    });
    row.append(del);
    keyCard.append(row);
  });
  keyCard.append(el("div", "hint", t("local_keys_hint")));
  form.append(keyCard);

  // 旧版逗号分隔的客户端密钥(兼容保留)。
  form.append(
    field(
      "label_api_keys",
      textInput((s.api_keys || []).join(","), (v) => {
        s.api_keys = v
          .split(",")
          .map((x) => x.trim())
          .filter(Boolean);
      })
    )
  );
  form.append(
    field(
      "label_retention_days",
      textInput(lg.retention_days, (v) => (lg.retention_days = Number(v) || 10))
    )
  );
  // 默认压缩上下文长度(token):模型未配置窗口但勾了压缩时用它,默认 200K。
  const dcwField = field(
    "label_default_compact_window",
    textInput(s.default_compact_window, (v) => (s.default_compact_window = Number(v) || 200000))
  );
  dcwField.classList.add("full-row");
  form.append(dcwField);
  form.append(el("div", "hint full-row", t("default_compact_window_hint")));
  // 主流模型上下文长度速查:紧跟默认压缩长度,方便对照填值。
  form.append(renderModelContextRef());
  form.append(field("label_log_dir", textInput(lg.dir, (v) => (lg.dir = v || null))));
  // 记录请求/返回内容:开启后日志条目带 input/output 文本,日志详情可查看。
  const bodiesLab = el("label", "target-model-item full-row");
  const bodiesCb = el("input");
  bodiesCb.type = "checkbox";
  bodiesCb.checked = !!lg.log_bodies;
  bodiesCb.addEventListener("change", () => (lg.log_bodies = bodiesCb.checked));
  bodiesLab.append(bodiesCb, document.createTextNode(t("label_log_bodies")));
  form.append(bodiesLab);
  // 主题(皮肤):默认跟随系统。
  const themeSel = selectInput(
    [
      ["system", t("theme_system")],
      ["light", t("theme_light")],
      ["dark", t("theme_dark")],
    ],
    themeMode,
    (v) => setTheme(v)
  );
  themeSel.id = "themeSelect";
  const themeField = field("theme", themeSel);
  themeField.classList.add("full-row");
  form.append(themeField);

  // 字体大小:小 / 标准 / 大(立即生效,存 localStorage)。
  const fontSel = selectInput(
    [
      ["small", t("font_small")],
      ["normal", t("font_normal")],
      ["large", t("font_large")],
    ],
    fontSizeMode,
    (v) => setFontSize(v)
  );
  fontSel.id = "fontSizeSelect";
  const fontField = field("font_size", fontSel);
  fontField.classList.add("full-row");
  form.append(fontField);

  // 启动方式:仅托盘 / 显示窗口(默认仅托盘)。
  const gui = cfg.gui || (cfg.gui = { start_minimized: true });
  const startSel = selectInput(
    [
      ["tray", t("gui_start_tray")],
      ["window", t("gui_start_window")],
    ],
    gui.start_minimized === false ? "window" : "tray",
    (v) => (gui.start_minimized = v === "tray")
  );
  const startField = field("gui_start", startSel);
  startField.classList.add("full-row");
  form.append(startField);
  form.append(el("div", "hint full-row", t("gui_start_hint")));

  // 更新包来源已挪到「更新」页(renderUpdateSources),设置页不再重复。

  // 安全分类器已改为路由页里的特殊路由(见 renderRoutes),设置页不再单独配置。
  document.getElementById("configPath").textContent =
    "配置文件:" + (status && status.config_path ? status.config_path : "");
}

// ---- 主流模型上下文长度速查 ----
// 只读参考数据(2026-12 整理,单位:千 token;以厂商官方页为准,仅供参考)。
// ext 列标注模型家族/来源,过滤时一并匹配。
// mm = 多模态输入(图像/音频/视频):true 支持 / false 不支持(纯文本)。
const MODEL_CONTEXT_REFERENCE = [
  // Anthropic Claude(全系列支持图像输入)
  { name: "claude-opus-5.5", window: 200, mm: true, ext: "Anthropic" },
  { name: "claude-sonnet-5.5", window: 200, mm: true, ext: "Anthropic" },
  { name: "claude-haiku-5.5", window: 200, mm: true, ext: "Anthropic" },
  { name: "claude-opus-4.5", window: 200, mm: true, ext: "Anthropic" },
  { name: "claude-sonnet-4.5", window: 1000, mm: true, ext: "Anthropic (1M beta)" },
  { name: "claude-haiku-4.5", window: 200, mm: true, ext: "Anthropic" },
  { name: "claude-opus-4.1", window: 200, mm: true, ext: "Anthropic" },
  { name: "claude-sonnet-4", window: 1000, mm: true, ext: "Anthropic (1M beta)" },
  { name: "claude-3-7-sonnet", window: 200, mm: true, ext: "Anthropic" },
  // OpenAI(4o 起支持图像输入;o3/o4-mini 支持图像+文档)
  { name: "gpt-5.2", window: 400, mm: true, ext: "OpenAI" },
  { name: "gpt-5.1", window: 400, mm: true, ext: "OpenAI" },
  { name: "gpt-5", window: 400, mm: true, ext: "OpenAI" },
  { name: "gpt-5-mini", window: 400, mm: true, ext: "OpenAI" },
  { name: "gpt-4.1", window: 1000, mm: true, ext: "OpenAI" },
  { name: "gpt-4.1-mini", window: 1000, mm: true, ext: "OpenAI" },
  { name: "gpt-4o", window: 128, mm: true, ext: "OpenAI" },
  { name: "o3", window: 200, mm: true, ext: "OpenAI" },
  { name: "o4-mini", window: 200, mm: true, ext: "OpenAI" },
  // Google Gemini(原生多模态:图像/音频/视频输入)
  { name: "gemini-3-pro", window: 1000, mm: true, ext: "Google" },
  { name: "gemini-3-flash", window: 1000, mm: true, ext: "Google" },
  { name: "gemini-2.5-pro", window: 1000, mm: true, ext: "Google" },
  { name: "gemini-2.5-flash", window: 1000, mm: true, ext: "Google" },
  { name: "gemini-2.0-flash", window: 1000, mm: true, ext: "Google" },
  // DeepSeek(2026-12 官方定价页:V4 系列,1M 上下文;官方 Vision 指南:
  // deepseek-flash 接受图像输入,v4-pro 为纯文本)
  { name: "deepseek-flash (V4.1-Flash)", window: 1000, mm: true, ext: "DeepSeek (思考/非思考双模式,支持图像)" },
  { name: "deepseek-v4-pro", window: 1000, mm: false, ext: "DeepSeek" },
  // Qwen(旗舰版支持图像输入;开源 235b 文本版不支持)
  { name: "qwen3-max", window: 256, mm: true, ext: "Alibaba" },
  { name: "qwen3-235b-a22b", window: 128, mm: false, ext: "Alibaba (开源版)" },
  { name: "qwen-plus", window: 128, mm: true, ext: "Alibaba" },
  { name: "qwen-turbo", window: 1000, mm: true, ext: "Alibaba" },
  // xAI(Grok 支持图像输入)
  { name: "grok-4", window: 256, mm: true, ext: "xAI" },
  { name: "grok-4-fast", window: 2000, mm: true, ext: "xAI" },
  { name: "grok-3", window: 131, mm: false, ext: "xAI" },
  // 其他
  { name: "kimi-k2", window: 256, mm: false, ext: "Moonshot" },
  { name: "moonshot-v1-128k", window: 128, mm: false, ext: "Moonshot" },
  // 智谱 GLM(2026-12 官方文档:GLM-5 系列,1M 上下文)
  { name: "glm-5.4", window: 1000, mm: true, ext: "Zhipu (New,多模态输入)" },
  { name: "glm-5.3", window: 1000, mm: false, ext: "Zhipu (始终思考)" },
  { name: "glm-5.3-flash", window: 1000, mm: true, ext: "Zhipu (视觉+稀疏注意力)" },
  { name: "glm-5.2", window: 1000, mm: false, ext: "Zhipu (长任务旗舰)" },
  { name: "doubao-1.5-pro", window: 256, mm: true, ext: "ByteDance" },
  // MiniMax(2026-12 官方:M4 原生多模态 1M 上下文;M3 支持图像+视频输入)
  { name: "minimax-m4", window: 1000, mm: true, ext: "MiniMax (原生多模态,2.74T 参数)" },
  { name: "minimax-m3.1-flash", window: 1000, mm: false, ext: "MiniMax ( Flat 定价)" },
  { name: "minimax-m3", window: 1000, mm: true, ext: "MiniMax (图像+视频输入,稀疏注意力)" },
  { name: "minimax-m2.7", window: 200, mm: false, ext: "MiniMax" },
  { name: "llama-4-scout", window: 10000, mm: true, ext: "Meta" },
  { name: "llama-4-maverick", window: 1000, mm: true, ext: "Meta" },
  { name: "mistral-large", window: 128, mm: false, ext: "Mistral" },
];

// 渲染速查卡片:标题 + 过滤输入 + 表格(模型 | 上下文 | 备注)。
function renderModelContextRef() {
  const card = el("div", "full-row model-ctx-ref");
  card.append(el("h3", null, t("model_ctx_ref_title")));
  card.append(el("div", "hint", t("model_ctx_ref_hint")));
  const filter = textInput("", () => {});
  filter.placeholder = t("model_ctx_ref_filter");
  filter.id = "modelCtxRefFilter";
  filter.addEventListener("input", () => fillTable());
  card.append(filter);
  const tableWrap = el("div", "model-ctx-table-wrap");
  card.append(tableWrap);

  const fillTable = () => {
    const kw = filter.value.trim().toLowerCase();
    const rows = MODEL_CONTEXT_REFERENCE.filter(
      (m) => !kw || m.name.toLowerCase().includes(kw) || m.ext.toLowerCase().includes(kw)
    );
    tableWrap.innerHTML = "";
    const table = el("table", "model-ctx-table");
    const thead = document.createElement("thead");
    thead.innerHTML = `<tr><th>${t("model_ctx_col_name")}</th><th>${t("model_ctx_col_window")}</th><th>${t("model_ctx_col_mm")}</th><th>${t("model_ctx_col_ext")}</th></tr>`;
    table.append(thead);
    const tbody = document.createElement("tbody");
    rows.forEach((m) => {
      const tr = document.createElement("tr");
      const fmt = m.window >= 1000 ? `${(m.window / 1000).toFixed(0)}M` : `${m.window}K`;
      const mm = m.mm ? t("model_ctx_mm_yes") : t("model_ctx_mm_no");
      tr.innerHTML = `<td><code>${m.name}</code></td><td>${fmt}</td><td class="model-ctx-mm">${mm}</td><td>${m.ext}</td>`;
      tbody.append(tr);
    });
    table.append(tbody);
    if (!rows.length) {
      tableWrap.append(el("div", "hint", t("model_ctx_ref_none")));
    }
    tableWrap.append(table);
  };
  fillTable();
  return card;
}

// ---- 数据流转图 ----
// 画出「端口接入 → 路由 → AI 供应商」的链路。
// 路由与 AI 供应商阶段**只显示实际调用过的**条目(来自 route_hit 日志事件),
// 且每条路由 / 每个 AI 供应商(含其被调用的模型)独占一个框。
// 高亮分两档:
// - 正在流经(最新一条 route_hit)→ flow-hit(亮色背景);
// - 历史流经(近期日志里命中过)→ flow-hit-old(浅色描边,保留历史轨迹)。
function renderFlowDiagram() {
  const box = document.getElementById("flowDiagram");
  if (!box) return;
  box.innerHTML = "";

  // 窗口尺寸变化后重画(连线几何跟随布局);面板隐藏时不重画,
  // 切回日志页时 refreshLogs 会重新渲染。
  if (!box.dataset.resizeBound) {
    box.dataset.resizeBound = "1";
    window.addEventListener("resize", () => {
      if (cfg && box.offsetParent) renderFlowDiagram();
    });
  }

  // 正在流经 = 最新一条 route_hit;历史流经 = 更早的 route_hit(最多保留 20 条)。
  // routeHits 列表按时间正序维护,见 refreshLogs。
  const hits = Array.isArray(routeHits) ? routeHits : [];

  const stage = (cls, title, detail) => {
    const d = el("div", "flow-stage " + cls);
    d.append(el("div", "flow-stage-title", title));
    if (detail) d.append(el("div", "flow-stage-detail", detail));
    return d;
  };

  // 端口接入。
  const s = cfg.server || {};
  const portStage = stage("flow-port", t("flow_port"), `${s.host || "127.0.0.1"}:${s.port || 8787}`);
  box.append(portStage);

  // 路由:每条**实际命中过**的路由一个独立框,框内显示路由名、
  // 匹配条件摘要与目标(供应商/模型);最新一条亮色,更早的浅描边。
  const routeByName = new Map();
  (cfg.routes || []).forEach((r) => {
    if (r.kind !== "classifier" && r.name) routeByName.set(r.name, r);
  });
  // 只显示**实际流经**的路由(route_hit 里出现过的),不做引用链展开——
  // 没经过的路由(哪怕被引用)不画。按首次命中顺序去重,最新的排最前。
  const entries = [];
  const seenNames = new Set();
  for (let i = hits.length - 1; i >= 0; i--) {
    const h = hits[i];
    if (!h.route || seenNames.has(h.route)) continue;
    seenNames.add(h.route);
    entries.push({ name: h.route, cls: i === hits.length - 1 ? "flow-hit" : "flow-hit-old" });
  }
  // 路由阶段:**无外框**(去掉「路由」阶段卡片),只有内部的具体路由小卡片,
  // 直接排在布局流里与相邻阶段对齐。卡片级连线收集器见 drawFlowConnectors。
  const routeStage = el("div", "flow-stage flow-route flow-route-bare");
  // 卡片级连线用的收集器:路由卡片名 + (路由→供应商)连线,见 drawFlowConnectors。
  const cardLinks = [];
  entries.forEach(({ name, cls }) => {
    const r = routeByName.get(name);
    const card = el("div", "flow-card");
    card.classList.add(cls);
    card.dataset.route = name;
    // 「路由」徽章挂在卡片上(绝对定位右上角);路由名单独一行,
    // 目标摘要("上游/模型 → ...")另起一行——同行会顶到徽章重叠。
    card.append(el("span", "flow-badge", t("flow_badge_route")));
    const head = el("div", "flow-item");
    head.append(el("span", "flow-item-name", name));
    card.append(head);
    // 目标摘要单独一行(与路由名分开;同 "上游/模型 → ..." 会与右上角「路由」徽章重叠)。
    // 该路由本次(最近一条命中它的请求)实际流经的目标。
    const hit = hits.findLast((h) => h.route === name);
    const dests = (hit && Array.isArray(hit.targets) ? hit.targets : [])
      .map((d) => `${d.upstream}/${d.model}`)
      .join(" → ");
    if (dests) {
      const di = el("div", "flow-item");
      di.append(el("span", "flow-item-cond", dests));
      card.append(di);
    }
    // 匹配条件摘要(有配置才显示)。
    if (r) {
      const mm = r.match || {};
      const conds = [];
      if (mm.model) conds.push("=" + mm.model);
      if ((mm.model_prefix || []).length) conds.push(mm.model_prefix.join("/"));
      if ((mm.client_ip || []).length) conds.push("IP:" + mm.client_ip.join(","));
      if ((mm.network || []).length) conds.push("WiFi:" + mm.network.join(","));
      if (mm.has_image === true) conds.push("IMG");
      else if (mm.has_image === false) conds.push("NOIMG");
      if (r.master) conds.push("master:" + r.master);
      if (conds.length) {
        const ci = el("div", "flow-item");
        ci.append(el("span", "flow-item-cond", conds.join(" · ")));
        card.append(ci);
      }
    }
    routeStage.append(card);
    // 卡片级连线:该路由(最近一次命中)的目标供应商,一对一线。
    // (hit 已在上面取过:最近一条命中该路由的 route_hit 事件。)
    const ups = new Set(
      (hit && Array.isArray(hit.targets) ? hit.targets : [])
        .map((d) => d.upstream)
        .filter(Boolean)
    );
    ups.forEach((up) => cardLinks.push({ from: name, to: up, hit: cls === "flow-hit" }));
  });
  if (!entries.length) routeStage.append(el("div", "flow-item", "—"));
  box.append(routeStage);

  // AI 供应商:每个**实际被调用过**的供应商一个独立框,框内列被调用的
  // 具体模型(带调用标记:最新亮色/历史浅描边);从未调用的不显示。
  const upStage = el("div", "flow-stage flow-upstream");
  upStage.append(el("div", "flow-stage-title", t("flow_upstream")));
  // 按供应商归组所有命中目标里的模型,保持最新优先顺序。
  const usedModels = new Map(); // upstream -> [model, ...](最新在前,去重)
  hits.forEach((h, i) => {
    if (!Array.isArray(h.targets)) return;
    h.targets.forEach((d) => {
      if (!d.upstream || !d.model) return;
      if (!usedModels.has(d.upstream)) usedModels.set(d.upstream, []);
      const list = usedModels.get(d.upstream);
      if (!list.includes(d.model)) list.unshift(d.model);
    });
  });
  const pairKey = (up, m) => `${up}\u0000${m}`;
  const hitPairs = new Set();   // 正在流经(最后一条请求的目标)
  const oldPairs = new Set();   // 历史流经
  hits.forEach((h, i) => {
    if (!Array.isArray(h.targets)) return;
    const isCur = i === hits.length - 1;
    h.targets.forEach((d) => {
      const k = pairKey(d.upstream, d.model);
      if (isCur) hitPairs.add(k);
      else oldPairs.add(k);
    });
  });
  const upByName = new Map();
  (cfg.upstreams || []).forEach((u) => upByName.set(u.name, u));
  usedModels.forEach((models, upName) => {
    const u = upByName.get(upName) || {};
    const card = el("div", "flow-card");
    if (models.some((m) => hitPairs.has(pairKey(upName, m)))) card.classList.add("flow-hit");
    else card.classList.add("flow-hit-old");
    card.dataset.upstream = upName;
    // 「供应商」徽章挂卡片右上角(与路由卡片一致);供应商名一行,模型列表另起。
    card.append(el("span", "flow-badge", t("flow_badge_provider")));
    const head = el("div", "flow-item");
    head.append(el("span", "flow-item-name", upName));
    if (u.enabled === false) head.append(el("span", "flow-item-off", "✕"));
    card.append(head);
    const mList = el("div", "flow-models");
    models.forEach((m) => {
      const mi = el("div", "flow-item flow-model-item");
      mi.append(el("span", "flow-item-cond", m));
      const pk = pairKey(upName, m);
      if (hitPairs.has(pk)) mi.classList.add("flow-hit");
      else if (oldPairs.has(pk)) mi.classList.add("flow-hit-old");
      mList.append(mi);
    });
    card.append(mList);
    upStage.append(card);
  });
  if (!usedModels.size) upStage.append(el("div", "flow-item", "—"));
  box.append(upStage);

  // 模型返回。
  const respStage = stage("flow-response", t("flow_response"), t("tab_logs"));
  box.append(respStage);

  // 软连接线:阶段间 + 路由卡片→供应商卡片直连(SVG 贝塞尔曲线铺在底层,
  // 替代原来的硬 "→" 文本箭头)。正在流经(最新命中)的线亮色,其余灰色。
  drawFlowConnectors(box, cardLinks);
}

// 在 box 上铺一层 SVG 画连线:两类——
// 1) 相邻 flow-stage 边缘中点之间的阶段级曲线(布局骨架);
// 2) cardLinks 里的路由卡片→供应商卡片**一对一曲线**(直连,不经过阶段框中转,
//    像引用箭头那样从路由框直接拉到供应商框)。
// 几何按当前布局计算(box 必须可见,面板隐藏时 offsetParent 为 null 跳过)。
function drawFlowConnectors(box, cardLinks = []) {
  if (!box.offsetParent) return;
  const stages = [...box.querySelectorAll(".flow-stage")];
  const cards = new Map();
  box.querySelectorAll(".flow-card").forEach((c) => {
    if (c.dataset.route) cards.set("r:" + c.dataset.route, c);
    if (c.dataset.upstream) cards.set("u:" + c.dataset.upstream, c);
  });
  if (!stages.length) return;
  const boxRect = box.getBoundingClientRect();
  const svgNS = "http://www.w3.org/2000/svg";
  let svg = box.querySelector("svg.flow-links");
  if (svg) svg.remove();
  svg = document.createElementNS(svgNS, "svg");
  svg.setAttribute("class", "flow-links");
  svg.setAttribute("width", boxRect.width);
  svg.setAttribute("height", boxRect.height);
  svg.setAttribute("viewBox", `0 0 ${boxRect.width} ${boxRect.height}`);
  // 阶段级连线的锚定辅助:路由阶段已无外框(flow-route-bare),从它连出的线
  // 锚自阶段容器右缘;普通阶段锚阶段框边缘。连入路由阶段的线按**每张卡片**
  // 各自锚定(见下方 segs),不走这里。返回 {x, y}。
  const anchorFor = (st, side) => {
    const r = st.getBoundingClientRect();
    if (st.classList.contains("flow-route-bare") && side === "right") {
      return { x: r.right - boxRect.left, y: r.top + r.height / 2 - boxRect.top };
    }
    return {
      x: (side === "left" ? r.left : r.right) - boxRect.left,
      y: r.top + r.height / 2 - boxRect.top,
    };
  };
  // 最新阶段对(正在流经)亮色:第一个 flow-hit 的阶段与它的前一个。
  const hitIdx = stages.findIndex((st) => st.querySelector(".flow-card.flow-hit, .flow-item.flow-hit"));
  stages.forEach((st, i) => {
    if (i === 0) return;
    // 路由→供应商段由卡片级直连替代(见下):阶段框之间不再拉阶段级线。
    if (st.classList.contains("flow-upstream")) return;
    const prev = stages[i - 1];
    const p1 = anchorFor(prev, "right");
    const hit = hitIdx === i;
    // 路由阶段:为其中**每张**路由卡片各画一条入线(上一阶段右缘 → 卡片左缘
    // 中点)——只锚第一张会让第二张起的卡片(如用户报告的「图片」路由)没有连线。
    if (st.classList.contains("flow-route-bare")) {
      const cardsIn = [...st.querySelectorAll(".flow-card")];
      if (!cardsIn.length) {
        cardsIn.push(st); // 无卡片(占位「—」)时退回容器左缘。
      }
      cardsIn.forEach((c) => {
        const cr = c.getBoundingClientRect();
        const x2 = cr.left - boxRect.left;
        const y2 = cr.top + cr.height / 2 - boxRect.top;
        const cardHit = hit && c.classList.contains("flow-hit");
        const mx = (p1.x + x2) / 2;
        const path = document.createElementNS(svgNS, "path");
        path.setAttribute("d", `M ${p1.x} ${p1.y} C ${mx} ${p1.y}, ${mx} ${y2}, ${x2} ${y2}`);
        path.setAttribute("class", "flow-link" + (cardHit ? " flow-link-hit" : ""));
        const dot = document.createElementNS(svgNS, "circle");
        dot.setAttribute("cx", x2);
        dot.setAttribute("cy", y2);
        dot.setAttribute("r", 3);
        dot.setAttribute("class", "flow-link-dot" + (cardHit ? " flow-link-hit" : ""));
        svg.append(path, dot);
      });
      return;
    }
    const p2 = anchorFor(st, "left");
    const x1 = p1.x;
    const y1 = p1.y;
    const x2 = p2.x;
    const y2 = p2.y;
    // 控制点在两端水平中点:产生横向 S 型平滑曲线。
    const mx = (x1 + x2) / 2;
    const path = document.createElementNS(svgNS, "path");
    path.setAttribute("d", `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`);
    path.setAttribute("class", "flow-link" + (hit ? " flow-link-hit" : ""));
    // 端点小圆点(终点),像参考图那样的软连线收尾。
    const dot = document.createElementNS(svgNS, "circle");
    dot.setAttribute("cx", x2);
    dot.setAttribute("cy", y2);
    dot.setAttribute("r", 3);
    dot.setAttribute("class", "flow-link-dot" + (hit ? " flow-link-hit" : ""));
    svg.append(path, dot);
  });
  // 卡片级直连:路由卡片右缘 → 供应商卡片左缘,一对一曲线(引用箭头样式)。
  // 起终点锚在卡片垂直中点;命中段亮色。同一对卡片只连一条(去重)。
  const seenPairs = new Set();
  cardLinks.forEach(({ from, to, hit }) => {
    const a = cards.get("r:" + from);
    const b = cards.get("u:" + to);
    if (!a || !b) return;
    const key = from + "\u0000" + to;
    if (seenPairs.has(key)) return;
    seenPairs.add(key);
    const ra = a.getBoundingClientRect();
    const rb = b.getBoundingClientRect();
    const x1 = ra.right - boxRect.left;
    const y1 = ra.top + ra.height / 2 - boxRect.top;
    const x2 = rb.left - boxRect.left;
    const y2 = rb.top + rb.height / 2 - boxRect.top;
    const mx = (x1 + x2) / 2;
    const path = document.createElementNS(svgNS, "path");
    path.setAttribute("d", `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`);
    path.setAttribute("class", "flow-link flow-link-card" + (hit ? " flow-link-hit" : ""));
    const dot = document.createElementNS(svgNS, "circle");
    dot.setAttribute("cx", x2);
    dot.setAttribute("cy", y2);
    dot.setAttribute("r", 3);
    dot.setAttribute("class", "flow-link-dot" + (hit ? " flow-link-hit" : ""));
    svg.append(path, dot);
  });
  box.append(svg);
}

// ---- 日志 ----
// 近期请求实际命中的路由与目标(route_hit 日志事件),按时间正序,
// 数据流转图用它区分「正在流经」(最后一条)与「历史流经」的路径。
// 每条带 key:`route:<路由名>`;targets = [{upstream, model}]。
let routeHits = [];

// 找到 element 所在链上真正产生滚动的容器(overflowY 为 auto/scroll 且内容超高)。
// 日志页里 #logsList 自身 overflow:auto 但高度不受限,实际滚动的是 .content。
function scrollAncestorOf(elm) {
  for (let n = elm; n && n !== document.body; n = n.parentElement) {
    const oy = getComputedStyle(n).overflowY;
    if ((oy === "auto" || oy === "scroll") && n.scrollHeight > n.clientHeight + 1) return n;
  }
  return null;
}

// 日志筛选:命中任一可见字段(协议/模型/供应商/路由/事件/状态/模式)或
// 详情内容(input/output/body/matched/msg)即保留该行。详情内容让用户能
// 用「请求里出现过的关键词」反查是哪次请求。
function logEntryHit(entry, kw) {
  const fields = [
    entry.client,
    entry.model,
    entry.upstream,
    entry.route,
    entry.event,
    entry.mode,
    entry.next,
    entry.status != null ? String(entry.status) : "",
    entry.input,
    entry.output,
    entry.body,
    entry.matched,
    entry.msg,
  ];
  if (Array.isArray(entry.targets)) {
    fields.push(entry.targets.map((d) => `${d.upstream}/${d.model}`).join(" → "));
  }
  return fields.some((v) => v && String(v).toLowerCase().includes(kw));
}

// 筛选命中详情内容时,取第一处命中片段(前后各留 40 字符,压平空白)。
function logMatchSnippet(entry, kw) {
  for (const key of ["input", "output", "body", "matched", "msg"]) {
    const s = entry[key] ? String(entry[key]) : "";
    if (!s) continue;
    const at = s.toLowerCase().indexOf(kw);
    if (at >= 0) {
      const start = Math.max(0, at - 40);
      const end = Math.min(s.length, at + kw.length + 40);
      return (start > 0 ? "…" : "") + s.slice(start, end).replace(/\s+/g, " ") + (end < s.length ? "…" : "");
    }
  }
  return "";
}

// 日志页「路由」下拉:候选项 = 配置里的路由(有名字的,普通 + 分类器——分类器
// 命中/判定日志也带 route)∪ 日志里实际流经过的路由(route_hit 事件,配置可能
// 已删但历史日志还在)。每次 refreshLogs 重建选项但**保留当前选中值**(值不在
// 候选里时——如配置删除后清空日志——回退到「全部路由」)。
// 3 秒轮询的增量路径每轮都调这里:候选拼签名,**没变就不重建**(重建一个
// 正被用户点开的 <select> 还会把它收起,滚动中的重绘纯属打断)。
let routeFilterSig = null;
function syncRouteFilterOptions(logs) {
  const sel = document.getElementById("logsRouteFilter");
  if (!sel) return;
  const keep = sel.value || "";
  const names = [];
  const seen = new Set();
  const push = (n) => {
    if (!n || seen.has(n)) return;
    seen.add(n);
    names.push(n);
  };
  (cfg?.routes || []).forEach((r) => push(r.name?.trim() || ""));
  (Array.isArray(logs) ? logs : []).forEach((e) => {
    if (e && e.event === "route_hit" && e.route) push(e.route);
  });
  // 签名 = 候选序列 + 当前选中值(选中项不在候选里要回退,也得重建)。
  const sig = names.join("\u0000") + "\u0000#" + keep;
  if (sig === routeFilterSig) return;
  routeFilterSig = sig;
  sel.innerHTML = "";
  const all = el("option", null, t("log_route_filter_all"));
  all.value = "";
  sel.append(all);
  names.forEach((n) => {
    const o = el("option", null, n);
    o.value = n;
    sel.append(o);
  });
  sel.value = keep;
  if (sel.value !== keep) sel.value = ""; // 选中项已不在候选里:回退全部。
}

// 「加载更多」(文件日志按需分页):内存日志有限,更早的记录在文件里。
// 显示窗口:切进日志页默认只渲染最新 10 条(2026-12-24:几百行全量渲染是
// 切页卡顿的大头,巨行场景尤其明显);「加载更多」把窗口扩大一档并把
// 更早的历史从文件读进来。fileLoadedLogs = 已从文件加载的条目(旧→新),
// 3 秒重建时与内存日志拼接;全部读完(返回不足一批)后按钮收起。
// 「清空日志」重置:清空后重新从内存积累,已加载的文件条目也不再显示。
let fileLoadedLogs = [];
let fileLogsExhausted = false;
// 显示窗口:当前渲染的条数上限(只影响渲染,内存/缓存不动)。
const LOGS_DISPLAY_DEFAULT = 10;
const LOGS_DISPLAY_STEP = 50; // 「加载更多」每次扩 50 条
let logsDisplayCap = LOGS_DISPLAY_DEFAULT;
// 切页后待重建标记:显示窗口重置了但页隐藏,下轮轮询到页时重建一次。
let logsPendingRebuild = false;

// 把「加载更多」行拼到列表底部。`currentShown` = 当前过滤后的完整列表
// (null = 列表为空);还有更早内容(窗口没开满或文件没读尽)时显示按钮。
function appendLoadMoreRow(list, currentShown) {
  // 窗口还没开满(shown 被截断):按钮只是就地扩窗口,不碰文件。
  if (currentShown && currentShown.length > logsDisplayCap) {
    const row = el("div", "logs-load-more");
    const btn = el("button", "btn small ghost", t("logs_load_more"));
    btn.addEventListener("click", () => {
      logsDisplayCap += LOGS_DISPLAY_STEP;
      captureLogAnchorAndRerender();
    });
    row.append(btn);
    list.append(row);
    return;
  }
  // 窗口内已全部显示:继续从文件读更早的历史(每批 50)。
  if (fileLogsExhausted) return;
  const row = el("div", "logs-load-more");
  const btn = el("button", "btn small ghost", t("logs_load_more"));
  btn.addEventListener("click", () => loadMoreFileLogs(currentShown));
  row.append(btn);
  list.append(row);
}

// 就地扩窗口后的重建(保留当前滚动锚,防止点按钮后视口跳顶)。
function captureLogAnchorAndRerender() {
  const list = document.getElementById("logsList");
  const scroller = scrollAncestorOf(list);
  const anchor = captureLogAnchor(scroller, list);
  renderLogsFull(fileLoadedLogs.concat(logsCache ? logsCache.entries : []), anchor);
}

// 点「加载更多」(窗口已开满,文件还有更早的):以当前最旧一条的 time 为界,
// 从文件日志再读一批更早的,prepend 进 fileLoadedLogs 并立即重建列表。
// 返回不足一批 = 文件读尽,收起按钮。
async function loadMoreFileLogs(currentShown) {
  // 先扩一档窗口(让本批读进来的历史可见),再读文件。
  logsDisplayCap += LOGS_DISPLAY_STEP;
  const oldest = currentShown && currentShown.length ? currentShown[0] : null;
  const before = logTimeSecs(oldest && oldest.time) || 0;
  // 点击即给反馈(2026-12-18):后端扫描可能要几秒(小时文件很大),按钮
  // 变「加载中…」并禁用,防止重复点;收到结果恢复文案与可用。
  const row = document.querySelector("#logsList .logs-load-more");
  const btn = row ? row.querySelector("button") : null;
  const origText = btn ? btn.textContent : "";
  if (btn) {
    btn.textContent = t("logs_loading");
    btn.disabled = true;
  }
  try {
    const batch = await invoke("get_file_logs_before", { before, count: 50 });
    if (!Array.isArray(batch) || batch.length === 0) {
      fileLogsExhausted = true;
      // 按钮读尽后消失,给出原因(不然看起来像按钮坏了——2026-12-18 用户反馈
      // "没加载更多按钮了":文件里本就没有比内存环更旧的行)。
      setStatus(t("logs_load_more_none"), false);
    } else {
      // 后端返回新→旧(本批内);fileLoadedLogs 维持**旧→新**总序:新一批
      // (比已加载的更旧)反转后 prepend 到头部。
      fileLoadedLogs = batch.slice().reverse().concat(fileLoadedLogs);
      if (batch.length < 50) {
        fileLogsExhausted = true;
        setStatus(t("logs_load_more_end"), false);
      }
    }
    await refreshLogs();
  } catch (e) {
    setStatus(String(e), true);
  } finally {
    // refreshLogs 可能整表重建(按钮被换新),只在旧按钮还在时恢复文案;
    // 读尽(exhausted)时按钮已消失,无需恢复。
    if (btn && !fileLogsExhausted && btn.isConnected) {
      btn.textContent = origText;
      btn.disabled = false;
    }
  }
}

// 内存日志客户端缓存(2026-12-18 增量轮询):{entries(旧→新), lastSeq,
// firstSeq}。3 秒轮询走 get_logs_since(lastSeq) 只拉新条目,IPC 体积从
// "整环克隆"(log_bodies 开着时 500 条 × 数百 KB)降到 KB 级。null = 没有
// 缓存(首次/清空后/mock 缺 get_logs_since),走 get_logs 全量。
// 注意:测试 mock 往往只有 get_logs——get_logs_since 缺 handler 时 invoke
// 返回 null,此时回退旧全量路径,行为与旧版一致。
let logsCache = null;
// 过滤/文件日志场景整表重建的"内容签名":签名没变(条目数与过滤条件都
// 没变)就不重建——日志页 3 秒轮询在此场景此前每轮全量重建几百行表格 +
// 流转图连线,连点几分钟窗口就"未响应"。全量路径渲染后也更新它。
let lastLogsRenderSig = null;
// 大字段关键词匹配缓存(get_log_matches 的结果):键 = 关键词 + 路由 +
// 条目数(新日志进来即作废,防旧结果误配新条目)。bigMatchTimer = 查询
// 防抖句柄(在跑时不再重复发)。
let bigMatchCache = { kw: null, route: null, count: -1, hits: null };
let bigMatchTimer = null;
// 每小时用量图/用量统计的"数据签名":数据没变就不重建 DOM(3 秒轮询的
// 两个常驻 invoke,数据不变时重建纯属浪费)。
let lastHourlySig = null;
let lastUsageSig = null;

// 全量重建渲染(渲染逻辑主体,输入 all = 旧→新完整列表)。
function renderLogsFull(all, anchor) {
  const list = document.getElementById("logsList");
  // 从日志里收集 route_hit 事件(最多 20 条),供流转图高亮。
  // 「加载更多」读进来的文件日志条目(route_hit)也参与。
  const found = [];
  for (let i = all.length - 1; i >= 0 && found.length < 20; i--) {
    const e = all[i];
    if (e && e.event === "route_hit" && e.route) {
      found.unshift({
        key: `route:${e.route}`,
        route: e.route,
        time: e.time,
        targets: Array.isArray(e.targets) ? e.targets : [],
      });
    }
  }
  routeHits = found;
  if (cfg) renderFlowDiagram();
  // 路由下拉:选项 = 配置里的路由(有名字的,含分类器——分类器命中也带 route)
  // + 日志里实际流经过的路由(route_hit,配置可能已删)。保持选中项不变。
  syncRouteFilterOptions(all);
  // 筛选:关键词为空显示全部;有关键词时只留命中行,计数显示匹配数。
  // 路由下拉选中时叠加「route 字段 = 选中路由」过滤(请求行与事件行都带 route)。
  // 骨架模式(2026-12-24 晚):input/output/body 不在前端,关键词对这些
  // 大字段的匹配走后端 get_log_matches(返回命中的 seq 集合,结果按
  // 关键词缓存,轮询期间复用);骨架字段(matched/msg/摘要列)仍本地过滤。
  const filterInput = document.getElementById("logsFilter");
  const kw = (filterInput ? filterInput.value : "").trim().toLowerCase();
  const routeSel = document.getElementById("logsRouteFilter");
  const routePick = routeSel ? routeSel.value || "" : "";
  const routeOk = (e) => !routePick || (e && e.route === routePick);
  // 大字段命中集合(异步补):首帧先按骨架字段过滤,后端结果回来后重渲。
  // 缓存键 = kw + route_pick;条目数变化(新日志)时缓存作废。
  let bigHits = bigMatchCache.kw === kw && bigMatchCache.route === routePick && bigMatchCache.count === all.length
    ? bigMatchCache.hits
    : null;
  const localHit = (e) => !kw || logEntryHit(e, kw);
  // bigHits 已有:骨架字段没命中的条目,seq 在集合里也算命中。
  // bigHits 未有(首帧/缓存作废):先只按骨架过滤,同时后台查询。
  const hitFn = (e) => routeOk(e) && (localHit(e) || (bigHits && bigHits.has(e && e.seq)));
  const matched = (kw || routePick) ? all.filter((e) => e && hitFn(e)) : all.filter(Boolean);
  document.getElementById("logCount").textContent = (kw || routePick)
    ? t("log_count_filtered").replace("{n}", String(matched.length)).replace("{m}", String(all.length))
    : all.length + " 条";
  if (kw && !bigHits && bigMatchTimer === null) {
    // 启动后端大字段匹配(防抖:输入停止 300ms 后查一次)。
    bigMatchTimer = setTimeout(async () => {
      bigMatchTimer = null;
      try {
        const seqs = await invoke("get_log_matches", { keyword: kw, routePick: routePick || null });
        bigMatchCache = { kw, route: routePick, count: all.length, hits: new Set(seqs || []) };
      } catch {
        bigMatchCache = { kw, route: routePick, count: all.length, hits: new Set() };
      }
      // 结果回来重渲一次(命中数会上升)。
      if (document.querySelector(".side-item.active")?.dataset.tab === "logs") refreshLogs();
    }, 300);
  }
  // 日志列表头(流转图下方)的左侧标题。
  document.getElementById("logsListTitle").textContent = t("logs_list_title");
  if (!all.length) {
    list.innerHTML = "";
    list.append(el("div", "hint", t("log_empty")));
    appendLoadMoreRow(list, null);
    return;
  }
  if (!matched.length) {
    list.innerHTML = "";
    list.append(el("div", "hint", t("log_filter_none")));
    return;
  }
  // 显示窗口:只渲染最新 logsDisplayCap 条(切进页面默认 10,「加载更多」
  // 每次扩 50)。截断在**新端**生效——列表是最新在上,旧端留给「加载更多」。
  // 增量轮询的新条目始终立即可见(它们在窗口内)。
  const shown = matched.length > logsDisplayCap ? matched.slice(matched.length - logsDisplayCap) : matched;
  const table = el("table", "log-table");
  const thead = el("thead");
  const htr = el("tr");
  ["log_col_time", "log_col_client", "log_col_model", "log_col_upstream", "log_col_status", "log_col_mode", "log_col_detail"].forEach(
    (k) => htr.append(el("th", null, t(k)))
  );
  thead.append(htr);
  table.append(thead);
  const tbody = el("tbody");
  const activeKw = kw;
  shown
    .slice()
    .reverse()
    .forEach((entry) => {
      tbody.append(buildLogRow(entry, activeKw, bigHits));
    });
  table.append(tbody);
  list.innerHTML = "";
  list.append(table);
  // 「加载更多」按钮行:表格底部(旧端)。窗口未开满就地扩,开满后读文件。
  appendLoadMoreRow(list, matched);
  // 重建完成:把重建前视口顶部的行滚回原视口位置,滚动不跳动。
  // 行数变少(日志被清)时锚行不存在,自然保持顶部,不强行恢复。
  if (anchor) {
    const rows = list.querySelectorAll("tbody tr");
    const sc2 = scrollAncestorOf(list);
    const at = rows.length - 1 - anchor.fromEnd;
    if (at >= 0 && sc2) {
      // 相对调整:当前 scrollTop +(锚行现在的视口偏移 − 期望偏移)。
      // 恒等于恢复到锚定时刻的位置(行当前偏移里的 scrollTop 与外层
      // 相加时抵消),清空塌陷把 scrollTop 钳小过也一样成立。绝对赋值
      // 只在 scrollTop 恰好被钳到 0 时碰巧正确——上方内容变高后(如
      // 用量统计面板)清空不再钳到 0,绝对赋值会把位置写成 0,表现
      // 为"刷新弹回顶部"。
      sc2.scrollTop += rows[at].getBoundingClientRect().top - sc2.getBoundingClientRect().top - anchor.vp;
    }
  }
}

// 构造一行日志的 <tr>(全量重建与增量插入共用,保证两种路径渲染一致)。
function buildLogRow(entry, kw, bigHits) {
  const tr = el("tr");
  tr.append(el("td", null, formatTime(entry.time)));
  // 事件类日志(route_hit / upstream_failover / classifier_hit 等):
  // 没有常规的 协议/状态/模式 字段,在协议列显示事件名、供应商列显示路由名,
  // 状态列显示目标摘要,让日志表能读懂数据流向。
  if (entry.event) {
    tr.append(el("td", null, entry.event));
    tr.append(el("td", null, entry.model || ""));
    tr.append(el("td", null, entry.route || entry.upstream || entry.next || ""));
    tr.append(el("td", null, ""));
    const evText =
      entry.event === "route_hit" && Array.isArray(entry.targets)
        ? entry.targets.map((d) => `${d.upstream}/${d.model}`).join(" → ")
        : entry.mode || "";
    tr.append(el("td", null, evText));
  } else {
    tr.append(el("td", null, entry.client || ""));
    tr.append(el("td", null, entry.model || ""));
    tr.append(el("td", null, entry.upstream || ""));
    const st = el("td", null, String(entry.status ?? ""));
    st.className = (entry.status >= 200 && entry.status < 300) ? "status-2xx" : "status-err";
    tr.append(st);
    tr.append(el("td", null, entry.mode || ""));
  }
  // 详情列:骨架模式下所有请求条目都显示「详情」按钮——点击时按需拉
  // 完整条目(get_log_entry,单条几 ms);有大字段明文的(详情拉过/
  // 旧 mock)直接弹。筛选命中详情内容时,在详情列上方给出命中片段。
  const tdD = el("td", "log-detail-cell");
  // 命中片段:骨架模式下大字段不在前端——骨架字段命中(或无关键词)时
  // 照常显示片段;仅大字段命中(本地 logEntryHit 不中、seq 在后端结果里)
  // 时显示「命中详情」徽标,点详情看内容。
  const snippet = kw ? logMatchSnippet(entry, kw) : "";
  if (snippet) {
    const sp = el("pre", "log-match-snippet", snippet);
    sp.title = snippet;
    tdD.append(sp);
  } else if (kw && bigHits && bigHits.has(entry && entry.seq) && !logEntryHit(entry, kw)) {
    tdD.append(el("span", "log-hit-badge", "⟐ " + t("log_detail_btn")));
  }
  // route_hit 等事件行没有详情可看,不显示按钮(与旧版有明文才显示一致)。
  const isRequestRow = entry.event !== "route_hit";
  if (isRequestRow) {
    const btnD = el("button", "btn small ghost", t("log_detail_btn"));
    btnD.addEventListener("click", () => openLogDetail(entry));
    tdD.append(btnD);
  }
  tr.append(tdD);
  return tr;
}

async function refreshLogs() {
  try {
    const list = document.getElementById("logsList");
    // 每小时用量图:数据源是后端 get_hourly_requests(文件日志聚合),与
    // 内存日志列表解耦——由调用方(切页/轮询)单独触发,不依赖 get_logs 成败。
    renderHourlyUsage();
    // 用量统计面板(独立数据源:后端聚合,不走请求日志)。
    loadUsageStats();
    // ---- 增量路径:有缓存时只拉新条目(3 秒轮询的主力) ----
    if (logsCache) {
      const inc = await invoke("get_logs_since", { afterSeq: logsCache.lastSeq });
      if (inc && typeof inc === "object" && Array.isArray(inc.entries)) {
        // 作废判定:客户端要增量补的区间(lastSeq 之前的部分)被后端挤出
        // —— first_seq > lastSeq + 1 说明环里已没有客户端认识的连续起点
        // (例:客户端 lastSeq=5,环里只剩 seq≥7 → 补不上)。仅 first_seq
        // 前进但 ≤ lastSeq+1 时,挤掉的都是客户端已有的旧条目,缓存照用
        // (高位流水号模型:关注连续性,不关注头部位置)。
        // 作废不再全量重拉(2026-12-24 无响应事故):巨行场景环 30 秒挤出
        // 一段,客户端跟进不及 → 作废 → get_logs 全量(后端锁内解压整环,
        // 数秒)→ 3 秒后又作废 → 每次全量都是一次卡顿 + GB 级临时分配。
        // 改为**对齐式续传**:作废时把缓存起点直接跳到环内最旧(旧条目
        // 本来就被挤出,前端也没有它们——显示上少一段,但 3 秒轮询恢复
        // 增量,零卡顿;历史靠「加载更多」从文件读,不受影响)。
        if (inc.entries.length === 0 && inc.first_seq > logsCache.lastSeq + 1 && inc.last_seq > 0) {
          logsCache.entries = [];
          logsCache.firstSeq = inc.first_seq;
          logsCache.lastSeq = inc.first_seq - 1; // 下轮 afterSeq 从环起点续
        } else if (inc.entries.length > 0) {
          // 新条目接在缓存尾(旧→新);同步水位与环起点。
          logsCache.entries = logsCache.entries.concat(inc.entries);
          logsCache.lastSeq = inc.last_seq;
          logsCache.firstSeq = inc.first_seq;
        } else {
          // 无新条目:只同步水位(后端环可能空转/刚清空)。
          logsCache.lastSeq = Math.max(logsCache.lastSeq, inc.last_seq || 0);
          // 环被清空(first_seq=0 且 last_seq=0):客户端缓存作废重新对齐。
          if (inc.last_seq === 0 && inc.first_seq === 0 && logsCache.entries.length) {
            logsCache = null;
          }
        }
      } else if (inc === null || inc === undefined) {
        // mock 缺 get_logs_since:回退旧全量路径(行为与旧版一致)。
        logsCache = null;
      }
      if (logsCache) {
        const kw = (document.getElementById("logsFilter")?.value || "").trim().toLowerCase();
        const routePick = document.getElementById("logsRouteFilter")?.value || "";
        // 切页重置了显示窗口(logsPendingRebuild):下一轮轮询强制重建一次,
        // 把窗口截断应用上;之后签名机制照常省渲染。
        if (logsPendingRebuild) {
          logsPendingRebuild = false;
          lastLogsRenderSig = ""; // 强制下面两条路径重建。
        }
        if (kw || routePick || fileLoadedLogs.length) {
          // 过滤中/有文件日志:整表重建(**仅当有新条目或过滤条件变化**——
          // 此前每 3 秒无条件重建几百行的表 + 流转图,是日志页"未响应"的
          // 大头;空转轮询现在直接跳过渲染)。签名含大字段命中缓存状态:
          // get_log_matches 回来后(bigMatchCache 变化)也要重渲一次。
          const sig = `${kw}\u0000${routePick}\u0000${fileLoadedLogs.length}\u0000${logsCache.entries.length}\u0000${logsDisplayCap}\u0000${bigMatchCache.kw === kw && bigMatchCache.route === routePick ? bigMatchCache.hits.size : -1}`;
          if (sig !== lastLogsRenderSig) {
            lastLogsRenderSig = sig;
            const scroller = scrollAncestorOf(list);
            const anchor = captureLogAnchor(scroller, list);
            renderLogsFull(fileLoadedLogs.concat(logsCache.entries), anchor);
          }
        } else if (inc && inc.entries.length > 0) {
          // 无过滤:增量 DOM——新条目(时间倒序渲染 = 插表头,旧→新依次
          // prepend 使最新一行在最上),旧行不动,视口天然稳定。
          const tbody = list.querySelector("#logsList tbody");
          if (tbody) {
            for (const entry of inc.entries) {
              if (!entry) continue;
              // 增量插入时无大字段命中集合(过滤路径下轮询走整表重建,
              // 不会到这里);kw 读当前输入框——保持与全量渲染一致。
              const curKw = (document.getElementById("logsFilter")?.value || "").trim().toLowerCase();
              tbody.prepend(buildLogRow(entry, curKw, null));
            }
            // 行数超显示窗口时从表尾(最旧)摘行。窗口语义与 renderLogsFull
            // 一致:切进页面默认 10 条,「加载更多」扩窗。窗口比后端环容量
            // (500)小时这里就是真正的截断点;用户扩到 500+ 后与环对齐。
            while (tbody.children.length > logsDisplayCap) {
              tbody.removeChild(tbody.lastElementChild);
            }
            const cnt = document.getElementById("logCount");
            if (cnt) cnt.textContent = (fileLoadedLogs.length + logsCache.entries.length) + " 条";
            syncRouteFilterOptions(logsCache.entries);
            updateRouteHitsIncremental(inc.entries);
            // 「加载更多」行是 tbody 的兄弟节点,摘行不影响它;窗口未开满时
            // 它的语义由 appendLoadMoreRow 在全量重建时决定,增量路径不重建。
          } else {
            // 列表还是空态(此前无日志):转全量渲染。
            const scroller = scrollAncestorOf(list);
            const anchor = captureLogAnchor(scroller, list);
            renderLogsFull(fileLoadedLogs.concat(logsCache.entries), anchor);
          }
        }
        return;
      }
    }
    // ---- 全量路径:首次/清空后/mock 缺增量命令 ----
    // mock 缺命令时 invoke 返回 null:按空列表处理(concat(null) 会静默
    // 产出 [null],让列表渲染出一条空行)。
    const logs = (await invoke("get_logs")) || [];
    // 渲染后尝试建立增量缓存:get_logs_since(0) 返回当前环水位(last_seq/
    // first_seq)。真实后端两个命令都在 → 下一轮轮询起走增量;mock 只给了
    // get_logs 时本命令返回 null → 不建缓存,轮询继续走全量(旧行为)。
    // 缓存条目用 get_logs 的结果(同一把锁下的同一份数据,水位紧随其后,
    // 中间插进来的新条目下一轮增量会补上——seq 水位比对保证不重不漏)。
    try {
      const wm = await invoke("get_logs_since", { afterSeq: 0 });
      if (wm && typeof wm === "object" && Array.isArray(wm.entries)) {
        logsCache = {
          entries: logs.slice(),
          lastSeq: wm.last_seq || 0,
          firstSeq: wm.first_seq || 0,
        };
      }
    } catch (_) { /* 建不了缓存就维持全量轮询 */ }
    // 「加载更多」从文件日志读的更早条目放头部(旧→新),内存日志接在后面
    // (后端 push 追加 = 也是旧→新):all = 纯时间升序,渲染 reverse 后整体
    // 时间倒序(最新在最上),加载的旧数据在列表底部。「清空」时一并重置。
    const all = fileLoadedLogs.concat(logs);
    // 列表每 3 秒全量重建:清空瞬间内容高度塌掉,滚动容器(.content)的
    // scrollTop 被钳到 0,表现为"往下滚动会弹回最上面"。重建前记住视口
    // 顶部第一行可见行的「距底部序号」(新日志插在列表最前,旧行距底部
    // 序号不变,滚动锚的是内容而不是行号),重建后把它滚回原视口位置。
    const scroller = scrollAncestorOf(list);
    const anchor = captureLogAnchor(scroller, list);
    // 全量渲染后同步内容签名:这样下一轮增量轮询在无新条目时不会再来一遍
    // 全量重建(签名含条目数,新日志进来会变化,照常触发渲染)。
    lastLogsRenderSig = `${(document.getElementById("logsFilter")?.value || "").trim().toLowerCase()}\u0000${document.getElementById("logsRouteFilter")?.value || ""}\u0000${fileLoadedLogs.length}\u0000${all.length}\u0000${logsDisplayCap}\u0000${(() => { const k = (document.getElementById("logsFilter")?.value || "").trim().toLowerCase(); const r = document.getElementById("logsRouteFilter")?.value || ""; return bigMatchCache.kw === k && bigMatchCache.route === r ? bigMatchCache.hits.size : -1; })()}`;
    logsPendingRebuild = false;
    renderLogsFull(all, anchor);
  } catch (e) {
    setStatus(String(e), true);
  }
}

// 重建前记住视口顶部第一行可见行的位置(滚动锚定,渲染后恢复)。
function captureLogAnchor(scroller, list) {
  if (!scroller || scroller.scrollTop <= 0) return null;
  const scRect = scroller.getBoundingClientRect();
  const prevRows = list.querySelectorAll("tbody tr");
  for (let i = 0; i < prevRows.length; i++) {
    if (prevRows[i].getBoundingClientRect().bottom >= scRect.top) {
      return {
        // 距底部序号:0 = 最旧一行(表尾)。旧条目只增不减,该序号稳定。
        fromEnd: prevRows.length - 1 - i,
        // 行顶相对视口顶(可为负 = 行的上半截滚出视口)。
        vp: prevRows[i].getBoundingClientRect().top - scRect.top,
      };
    }
  }
  return null;
}

// 增量路径下的 route_hit 集合维护:新条目里出现新的 route_hit 就插进
// routeHits(保持时间正序、去重、最多 20 条),并重画流转图。
function updateRouteHitsIncremental(newEntries) {
  const known = new Set(routeHits.map((r) => r.key + ":" + r.time));
  const fresh = [];
  for (const e of newEntries) {
    if (e && e.event === "route_hit" && e.route) {
      const key = `route:${e.route}`;
      const k = key + ":" + e.time;
      if (!known.has(k)) {
        known.add(k);
        fresh.push({
          key,
          route: e.route,
          time: e.time,
          targets: Array.isArray(e.targets) ? e.targets : [],
        });
      }
    }
  }
  if (fresh.length) {
    routeHits = routeHits.concat(fresh).slice(-20);
    if (cfg) renderFlowDiagram();
  }
}

function formatTime(t) {
  if (!t) return "";
  const s = String(t);
  // 后端给的是 "t<unix秒>"。
  if (s.startsWith("t")) {
    const secs = Number(s.slice(1));
    if (secs) return new Date(secs * 1000).toLocaleTimeString();
  }
  return s;
}

// 日志时间 → unix 秒;解析失败返回 null。
function logTimeSecs(t) {
  const s = String(t || "");
  if (s.startsWith("t")) {
    const n = Number(s.slice(1));
    return Number.isFinite(n) && n > 0 ? n : null;
  }
  const d = Date.parse(s);
  return Number.isFinite(d) ? Math.floor(d / 1000) : null;
}

// ---- 用量统计(按天 / 密钥 / 模型聚合,含成本)----
// 数据来自后端 UsageStore(内存环 + 落盘),与请求日志相互独立。

// token 数格式化:大数用 k/M 缩写,避免表格列爆宽。
function fmtTokens(n) {
  const v = Number(n) || 0;
  if (v >= 1e9) return (v / 1e9).toFixed(2) + "G";
  if (v >= 1e6) return (v / 1e6).toFixed(2) + "M";
  if (v >= 1e4) return (v / 1e3).toFixed(1) + "k";
  return String(v);
}

// 耗时格式化:ms → 830ms / 1.2s / 2m05s。
function fmtDuration(ms) {
  const v = Number(ms) || 0;
  if (v >= 60000) {
    const m = Math.floor(v / 60000);
    const s = Math.round((v % 60000) / 1000);
    return `${m}m${String(s).padStart(2, "0")}s`;
  }
  if (v >= 1000) return (v / 1000).toFixed(1) + "s";
  return v + "ms";
}

// 成本格式化:精确到 4 位小数(小成本请求 0.00003 也看得到),$0 显示 $0。
function fmtCost(v) {
  const n = Number(v) || 0;
  if (n === 0) return "$0";
  return "$" + (n >= 1 ? n.toFixed(2) : n.toFixed(n >= 0.01 ? 4 : 6));
}

// 一张聚合表:名称 + 请求/错误/输入/输出/缓存读/缓存写/耗时/成本。
function renderUsageTable(tableId, rows, nameHeader) {
  const table = document.getElementById(tableId);
  if (!table) return;
  table.innerHTML = "";
  if (!rows.length) {
    const tr = el("tr");
    const td = el("td", "hint", t("usage_none"));
    td.colSpan = 10;
    tr.append(td);
    table.append(tr);
    return;
  }
  const thead = el("thead");
  const htr = el("tr");
  [nameHeader, "usage_col_requests", "usage_col_errors", "usage_col_input", "usage_col_output", "usage_col_cache_read", "usage_col_cache_write", "usage_col_hit_rate", "usage_col_duration", "usage_col_cost"].forEach((k) =>
    htr.append(el("th", null, t(k)))
  );
  thead.append(htr);
  table.append(thead);
  const tbody = el("tbody");
  for (const r of rows) {
    const tr = el("tr");
    tr.append(el("td", null, r.name || "-"));
    tr.append(el("td", null, String(r.requests ?? 0)));
    const errTd = el("td", null, String(r.errors ?? 0));
    if ((r.errors ?? 0) > 0) errTd.className = "status-err";
    tr.append(errTd);
    tr.append(el("td", null, fmtTokens(r.input_tokens)));
    tr.append(el("td", null, fmtTokens(r.output_tokens)));
    tr.append(el("td", null, fmtTokens(r.cache_read_tokens)));
    tr.append(el("td", null, fmtTokens(r.cache_write_tokens)));
    // 缓存命中率:cache_read / (input + cache_read + cache_write)。恒 0%
    // = 上游没吃到缓存(csii vLLM 不回填计量,或模型不支持)——大上下文
    // 长会话的成本高企的直接原因,一眼可见。无缓存数据时显示 —(不是 0%,
    // 避免误导:0% 也可能是真的全 miss,列上用 title 区分)。
    const promptTotal = (Number(r.input_tokens) || 0) + (Number(r.cache_read_tokens) || 0) + (Number(r.cache_write_tokens) || 0);
    const hitRate = promptTotal > 0 ? (Number(r.cache_hit_rate) || 0) : null;
    const hitTd = el("td", null, hitRate == null ? "—" : Math.round(hitRate * 100) + "%");
    if (hitRate != null && hitRate < 0.3 && promptTotal > 1e6) {
      // 大输入量 + 低命中率:提示这是成本大头(有 prompt cache 的上游能省 80%+)。
      hitTd.title = t("usage_hit_rate_low_hint");
      hitTd.className = "status-warn";
    }
    tr.append(hitTd);
    tr.append(el("td", null, fmtDuration(r.duration_ms)));
    // 成本列:有计价才显示金额;存在无计价请求时提示部分未计价。
    const costTd = el("td", null, r.priced === r.requests ? fmtCost(r.cost_usd) : `${fmtCost(r.cost_usd)} *`);
    if (r.priced !== r.requests) costTd.title = t("usage_uncosted");
    tr.append(costTd);
    tbody.append(tr);
  }
  table.append(tbody);
}

async function loadUsageStats() {
  try {
    const stats = await invoke("get_usage_stats");
    // 数据签名:聚合结果没变就不重建三张表(3 秒轮询空转跳过)。
    const sig = JSON.stringify(stats);
    if (sig === lastUsageSig) return;
    lastUsageSig = sig;
    const hint = document.getElementById("usageHint");
    const total = (stats && stats.total) || {};
    if (hint) {
      hint.textContent = `${total.requests ?? 0} ${t("usage_requests_suffix")}`;
    }
    renderUsageTable("usageByDay", (stats && stats.by_day) || [], "usage_col_day");
    renderUsageTable("usageByKey", (stats && stats.by_key) || [], "usage_col_key");
    renderUsageTable("usageByModel", (stats && stats.by_model) || [], "usage_col_model");
  } catch (e) {
    // 统计拉取失败不打扰主流程,只在提示行显示。
    const hint = document.getElementById("usageHint");
    if (hint) hint.textContent = String(e);
  }
}

// 每小时用量柱状图:显示当天 00:00 起各小时请求数 + token 统计。
// 数据源 = 后端 `get_hourly_requests`(从**文件日志**聚合当天逐小时请求量,
// tokens 从 usage 落盘文件聚合,同一命令返回)——不再依赖内存日志,内存环
// 重启即空,重启后上午的量就没了(文件按天\小时落盘、保留 10 天,数据一直在)。
// 前端只传本地时区的今天 00:00 与当前时间(unix 秒),分桶在后端做;
// `day_start`/`now` 都按本机时钟,后端不猜时区。
async function renderHourlyUsage() {
  const box = document.getElementById("hourlyUsage");
  if (!box) return;
  const hint = document.getElementById("hourlyUsageHint");
  const now = Math.floor(Date.now() / 1000);
  // 当天 00:00(本地时区):先取本地今天 Y/M/D,再折回 unix 秒——不能直接
  // now - now % 86400,那是按 UTC 天切分的,时区偏移会让 00:00 错位。
  const nd = new Date();
  const dayStart = new Date(nd.getFullYear(), nd.getMonth(), nd.getDate()).getTime() / 1000;
  let buckets, total, tokens;
  try {
    const agg = await invoke("get_hourly_requests", {
      dayStart: Math.floor(dayStart),
      now,
    });
    buckets = Array.isArray(agg.hours) ? agg.hours : [];
    total = Number(agg.total) || 0;
    tokens = agg.tokens || null;
  } catch (e) {
    // 命令失败(旧后端/异常):显示空态,不打断日志页刷新。
    if (hint) hint.textContent = t("hourly_usage_none");
    return;
  }
  const HOURS = Math.max(1, buckets.length);
  const hourStart = now - (now % 3600);
  // 图表指标:请求数(默认)/ 输入 token / 输出 token(下拉切换,localStorage
  // 记忆)。token 维度用 hourly_tokens 的逐小时分桶——"哪个小时在烧 token"
  // 比请求数直观得多(1 轮 190k 的会话 = 1 条请求)。
  const metric = (() => {
    try { return localStorage.getItem("hourly-metric") || "requests"; } catch { return "requests"; }
  })();
  const metricSel = document.getElementById("hourlyMetric");
  if (metricSel && metricSel.value !== metric) metricSel.value = metric;
  const tokHours = tokens && Array.isArray(tokens.hours) ? tokens.hours : null;
  const values = buckets.map((v, i) => {
    if (metric === "requests" || !tokHours || !tokHours[i]) return v;
    return Number(tokHours[i][metric]) || 0;
  });
  const max = Math.max(...values, 1);
  // 数据签名:分桶/指标/总数都没变就不重建(3 秒轮询,数据不变时重建 17 列
  // 柱状 DOM 纯属浪费)。「now」小时列的高亮随钟点走,并进签名;
  // token 总量也并进签名(请求数不变但 token 变了——上游计入 usage——要重画)。
  const tokIn = tokens ? Number(tokens.input) || 0 : 0;
  const tokOut = tokens ? Number(tokens.output) || 0 : 0;
  const sig = JSON.stringify(buckets) + "|" + total + "|" + hourStart + "|" + tokIn + "|" + tokOut + "|" + metric;
  if (sig === lastHourlySig) return;
  lastHourlySig = sig;
  box.innerHTML = "";
  if (!total) {
    if (hint) hint.textContent = t("hourly_usage_none");
    return;
  }
  if (hint) {
    // 主提示:总请求数 + 全窗口 token(输入/输出,k/M 缩写)。旧后端没有
    // tokens 字段时不追加(显示为 — 不如不显示)。
    const tokPart = tokens
      ? ` · ${t("usage_col_input")} ${fmtTokens(tokIn)} · ${t("usage_col_output")} ${fmtTokens(tokOut)}`
      : "";
    hint.textContent = `${total} ${t("hourly_usage_total_suffix").replace("(近 24 小时)", "").replace("(last 24h)", "")}${tokPart}`.trim();
  }
  for (let i = 0; i < HOURS; i++) {
    const v = values[i] || 0;
    const hourDate = new Date((dayStart + i * 3600) * 1000);
    const hh = String(hourDate.getHours()).padStart(2, "0") + ":00";
    const col = el("div", "hourly-col" + (dayStart + i * 3600 === hourStart ? " now" : ""));
    const bar = el("div", "hourly-bar");
    bar.style.height = v ? `${Math.max((v / max) * 100, 4)}%` : "2px";
    // 柱顶数值:token 指标用缩写(190k/1.2M),请求数原样。
    const count = el("div", "hourly-count", v ? (metric === "requests" ? String(v) : fmtTokens(v)) : "");
    const label = el("div", "hourly-label", hh);
    // 悬停 title:请求数 + 该小时的输入/输出 token(有数据才带)。
    const ht = tokens && tokens.hours && tokens.hours[i];
    const tokTitle = ht
      ? `\n${t("usage_col_input")} ${fmtTokens(ht.input)} · ${t("usage_col_output")} ${fmtTokens(ht.output)}`
      : "";
    col.title = `${hourDate.toLocaleDateString()} ${hh} — ${v}${tokTitle}`;
    col.append(count, bar, label);
    box.append(col);
  }
}

// 每小时图指标切换:记住偏好并立即重画(下一次 3 秒轮询前就见效)。
document.addEventListener("change", (ev) => {
  const sel = ev.target && ev.target.id === "hourlyMetric" ? ev.target : null;
  if (!sel) return;
  try { localStorage.setItem("hourly-metric", sel.value); } catch { /* ignore */ }
  lastHourlySig = null; // 强制重建
  renderHourlyUsage();
});

// 日志详情弹窗:查看该次请求的输入(用户消息)与模型返回文本。
// 骨架模式(2026-12-24 晚):表格条目只带骨架字段,input/output/body 在
// 后端——点击「详情」时按条目上的 seq 调 get_log_entry 补全(单条几 ms,
// 封存条目走后端解析缓存)。已有明文(拉过/事件行)直接渲染。
async function openLogDetail(entry) {
  let full = entry;
  const needFetch = entry.seq != null && entry.input == null && entry.output == null && entry.body == null;
  if (needFetch) {
    try {
      const got = await invoke("get_log_entry", { seq: entry.seq });
      if (got) full = got;
    } catch (e) {
      setStatus(String(e), true); // 拉失败按骨架渲染,不弹空窗。
    }
  }
  const overlay = el("div", "modal-overlay");
  const modal = el("div", "modal log-detail-modal");
  const head = el("div", "modal-head");
  head.append(el("h3", null, t("log_detail_title")));
  const closeBtn = el("button", "btn ghost small", "✕");
  head.append(closeBtn);
  modal.append(head);

  const body = el("div", "modal-body");
  // 摘要行:时间 / 协议 / 模型 / 供应商 / 状态。
  const meta = el("div", "log-detail-meta");
  const bits = [
    formatTime(entry.time),
    entry.client || entry.event || "",
    entry.model || "",
    entry.upstream || entry.route || "",
    entry.status != null ? t("log_col_status") + " " + entry.status : "",
  ].filter(Boolean);
  meta.append(el("span", "hint", bits.join("  ·  ")));
  body.append(meta);

  const section = (label, text) => {
    const sec = el("div", "log-detail-section");
    const headRow = el("div", "log-detail-sec-head");
    headRow.append(el("h4", null, label));
    // 复制按钮:把该段文本复制到剪贴板(空内容不显示按钮)。
    if (text) {
      const copyBtn = el("button", "btn ghost small log-detail-copy", t("btn_copy"));
      copyBtn.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(text);
        } catch {
          // WebView 剪贴板不可用时的兜底:选中文本走 execCommand。
          const ta = el("textarea");
          ta.value = text;
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          document.body.append(ta);
          ta.select();
          document.execCommand("copy");
          ta.remove();
        }
        copyBtn.textContent = t("copied");
        setTimeout(() => (copyBtn.textContent = t("btn_copy")), 1500);
      });
      headRow.append(copyBtn);
    }
    sec.append(headRow);
    const pre = el("pre", "log-detail-text", text || t("log_detail_empty"));
    sec.append(pre);
    return sec;
  };
  body.append(section(t("log_detail_input"), full.input));
  body.append(section(t("log_detail_output"), full.output));
  // upstream_error 事件的错误体。
  if (full.body) body.append(section(t("log_detail_error"), full.body));
  modal.append(body);

  const close = () => overlay.remove();
  closeBtn.addEventListener("click", close);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) close();
  });
  overlay.append(modal);
  document.body.append(overlay);
}

// ---- 加载/保存 ----
async function loadAll() {
  try {
    status = await invoke("get_status");
    cfg = {
      server: {
        ...(status.server || {}),
        // 本机密钥(脱敏显示):留空/掩码值原样回传,后端保留原值。
        local_keys: status.local_keys || [],
      },
      upstreams: status.upstreams || [],
      routes: status.routes || [],
      plugins: status.plugins || [],
      // 旧版独立分类器配置块:原样透传保存(新配置里分类器是路由页的特殊路由)。
      classifier: status.classifier || { enabled: false, block_keywords: [], action: "block" },
      logging: status.logging || {
        enabled: true,
        keep_lines: 500,
        file_enabled: true,
        retention_days: 10,
        dir: null,
        log_bodies: false,
      },
      gui: status.gui || { start_minimized: true },
      update: status.update || { url: null, local_dir: null, check_interval_hours: null, proxy: null },
    };
    // 密钥脱敏显示:后端掩码格式为 "abcd****wxyz",密码框中以圆点显示。
    // 含 **** 的掩码值原样保留(保存时后端视为未修改,不写回真实密钥);
    // 用户填了新值则用新值。
    renderUpstreams();
    renderRoutes();
    renderPlugins();
    renderSettings();
    document.getElementById("serverInfo").textContent =
      `http://${status.server.host}:${status.server.port}`;
    setStatus(t("status_loaded"), false);
  } catch (e) {
    setStatus(String(e), true);
  }
}

async function saveAll() {
  try {
    await invoke("save_config", { config: cfg });
    setStatus(t("status_ok"), false);
    await loadAll();
  } catch (e) {
    setStatus(t("status_error") + ": " + String(e), true);
  }
}

// 保存整份配置(路由/插件/设置页的「保存」按钮用;AI 供应商有独立的单卡片保存)。
function saveRoutes() {
  return saveAll();
}

// ---- 语言切换后重绘 ----
function onLangChanged() {
  if (cfg) {
    renderUpstreams();
    renderRoutes();
    renderPlugins();
    renderSettings();
  }
  applyTheme();
  // 语言变了 → 数据签名里不含语言,先作废各处"数据没变就跳过"的缓存,
  // 让 refreshLogs/loadUsageStats 真正重绘(表头/按钮/提示都是新语言)。
  lastLogsRenderSig = null;
  lastUsageSig = null;
  lastHourlySig = null;
  // 用量页在当前页签时:表头/提示是 JS 填的,重扫一次换语言。
  if (document.querySelector(".side-item.active")?.dataset.tab === "projects") {
    loadProjectUsage();
  }
  // 更新页「已下载」行:版本文本是 JS 填的(不在 data-i18n 表里),
  // 切语言后重填一次占位由 applyI18n 管,这里补已下载态。
  if (document.getElementById("downloadedVersion")?.classList.contains("hidden") === false) {
    refreshDownloadedRow();
  }
  if (document.querySelector(".side-item.active")?.dataset.tab === "logs") {
    refreshLogs();
    loadUsageStats();
  } else {
    // 不在日志页也要更新下拉的 title 与「全部路由」占位(选项由 refreshLogs 重建)。
    const sel = document.getElementById("logsRouteFilter");
    if (sel) {
      sel.title = t("log_route_filter_title");
      if (sel.firstElementChild) sel.firstElementChild.textContent = t("log_route_filter_all");
    }
  }
}

// ---- 侧边栏显隐 ----
function setSidebarHidden(hidden) {
  document.querySelector(".layout").classList.toggle("sidebar-hidden", hidden);
  try {
    localStorage.setItem("agent-sidebar-hidden", hidden ? "1" : "0");
  } catch (e) {
    /* 隐私模式下 localStorage 不可用,忽略 */
  }
}

function initSidebar() {
  let hidden = false;
  try {
    hidden = localStorage.getItem("agent-sidebar-hidden") === "1";
  } catch (e) {
    /* ignore */
  }
  setSidebarHidden(hidden);
  const btn = document.getElementById("toggleSidebar");
  btn.title = t("sidebar_toggle");
  btn.addEventListener("click", () => {
    setSidebarHidden(!document.querySelector(".layout").classList.contains("sidebar-hidden"));
  });
}

// ---- 启动 ----
function main() {
  initLang();
  initTheme();
  initFontSize();
  setupTabs();
  initSidebar();

  document.getElementById("langSelect").addEventListener("change", (e) => setLang(e.target.value));
  // 主题下拉在设置面板里,由 renderSettings() 动态创建并绑定 setTheme。
  // 全局「保存配置」已取消:每个 AI 供应商卡片有自己的保存按钮。
  document.getElementById("reloadBtn").addEventListener("click", loadAll);
  // 日志页「清空」按钮:清空内存日志并立即刷新(文件日志保留)。
  document.getElementById("clearLogsBtn").addEventListener("click", async () => {
    try {
      await invoke("clear_logs");
      // 「加载更多」状态一并重置:已从文件加载的条目不再显示,可重新加载。
      fileLoadedLogs = [];
      fileLogsExhausted = false;
      // 显示窗口回到默认:清空后从最新 10 条重新看起。
      logsDisplayCap = LOGS_DISPLAY_DEFAULT;
      // 增量缓存作废:后端序号清零重新计数,必须全量重拉。
      logsCache = null;
      await refreshLogs();
      setStatus(t("log_cleared"), false);
    } catch (e) {
      setStatus(t("status_error") + ": " + String(e), true);
    }
  });
  // 日志筛选输入:输入即过滤(列表每 3 秒重建,筛选词保留在输入框里持续生效)。
  let logsFilterTimer = null;
  document.getElementById("logsFilter").addEventListener("input", () => {
    if (logsFilterTimer) clearTimeout(logsFilterTimer);
    // 轻防抖:连续按键只触发一次重建。
    logsFilterTimer = setTimeout(() => {
      logsFilterTimer = null;
      if (document.querySelector(".side-item.active")?.dataset.tab === "logs") refreshLogs();
    }, 200);
  });
  // 路由下拉:切选项立即重建列表(与关键词筛选叠加)。
  const routeFilterSel = document.getElementById("logsRouteFilter");
  routeFilterSel.title = t("log_route_filter_title");
  routeFilterSel.addEventListener("change", () => {
    if (document.querySelector(".side-item.active")?.dataset.tab === "logs") refreshLogs();
  });
  // Agent 面板:重新读取各客户端配置状态。
  document.getElementById("reloadAgents").addEventListener("click", loadAgentClients);
  // 用量页(按项目):时间范围切换/重新加载都重读(重新加载 = 强制重扫落盘)。
  const projRange = document.getElementById("projectRange");
  if (projRange) projRange.addEventListener("change", () => {
    // 范围变了:会话子表按旧范围缓存作废(展开状态保留,数据重查)。
    clearProjectSessionCache();
    loadProjectUsage();
  });
  const reloadProjects = document.getElementById("reloadProjects");
  if (reloadProjects) reloadProjects.addEventListener("click", rescanProjectUsage);

  document.getElementById("clearSensitiveBtn").addEventListener("click", async () => {
    if (!confirm(t("confirm_delete_all_sensitive"))) return;
    try {
      await invoke("clear_sensitive_logs");
      await renderSensitivePanel();
      setStatus(t("status_ok"), false);
    } catch (e) {
      setStatus(String(e), true);
    }
  });

  document.getElementById("addBlockedBtn").addEventListener("click", openBlockedSearchModal);

  // 更新页:检查更新 / 更新并重启 / 重启应用 / 复制诊断信息 / 重启以更新。
  document.getElementById("checkUpdateBtn").addEventListener("click", checkUpdate);
  document.getElementById("updateRestartBtn").addEventListener("click", updateAndRestart);
  document.getElementById("applyDownloadedBtn").addEventListener("click", applyDownloaded);
  // 已下载状态卡内的「检查」:无包时该按钮可见,点了等同「检查更新」按钮。
  document.getElementById("checkUpdateInlineBtn").addEventListener("click", checkUpdate);
  document.getElementById("copyBugInfoBtn").addEventListener("click", copyBugInfo);
  document.getElementById("restartAppBtn").addEventListener("click", async () => {
    if (!confirm(t("restart_confirm"))) return;
    try {
      setStatus(t("restarting"), false);
      await invoke("restart_app");
      // invoke 成功后旧进程很快退出,页面随之销毁;若几秒后还在(新进程没起来),
      // 说明重启失败,提示用户手动重开。
      setTimeout(() => setStatus(t("restart_failed"), true), 5000);
    } catch (e) {
      setStatus(t("restart_failed") + ": " + String(e), true);
    }
  });

  document.getElementById("addUpstream").addEventListener("click", () => {
    // 弹窗新建:填好保存后才进列表,不再先插一条空卡片铺在下面。
    const u = {
      name: "new-" + (cfg.upstreams.length + 1),
      enabled: true,
      protocol: "",
      base_url: "",
      api_key: "",
      headers: {},
      query: {},
      models: [],
      model_meta: {},
      default_model: null,
      timeout_secs: 0,
      plugin: null,
      proxy: null,
      extra_body: {},
    };
    cfg.upstreams.push(u);
    openUpstreamModal(u, true);
  });

  document.getElementById("addRoute").addEventListener("click", () => {
    // 弹窗新建:与 AI 供应商一致——填好保存才进列表,取消不留空卡片。
    const r = {
      name: null,
      match: {},
      upstream: cfg.upstreams[0]?.name || "",
      model: null,
      targets: [{ upstream: cfg.upstreams[0]?.name || "", models: [], model: null, route: null }],
      protocol: null,
      priority: 0,
      master: null,
      kind: null,
      keywords: [],
      action: "block",
      prompt: null,
    };
    cfg.routes.push(r);
    openRouteModal(r, true);
  });

  // 添加一条安全分类器路由(特殊路由):同样弹窗新建,保存才进列表。
  document.getElementById("addClassifierRoute").addEventListener("click", () => {
    const r = {
      name: t("route_kind_classifier"),
      match: {},
      upstream: "",
      model: null,
      targets: [{ upstream: cfg.upstreams[0]?.name || "", models: [], model: null, route: null }],
      protocol: null,
      priority: 0,
      master: null,
      kind: "classifier",
      keywords: [],
      action: "block",
      prompt: null,
    };
    cfg.routes.push(r);
    openRouteModal(r, true);
  });

  document.getElementById("addPlugin").addEventListener("click", () => {
    cfg.plugins.push({
      name: "plugin-" + (cfg.plugins.length + 1),
      kind: "upstream",
      command: "",
      args: [],
      env: {},
      cwd: null,
      protocol: null,
      timeout_secs: 120,
    });
    renderPlugins();
  });

  loadAll();
  // 日志页签定时刷新(含用量统计)。renderHourlyUsage 已在 refreshLogs 里
  // 调用(两边都有 10s 后端缓存 + 前端签名去重,这里不再重复调,省一次 IPC)。
  logTimer = setInterval(() => {
    if (document.querySelector(".side-item.active")?.dataset.tab === "logs") {
      refreshLogs();
    }
  }, 3000);
}

document.addEventListener("DOMContentLoaded", main);
