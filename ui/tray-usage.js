// 托盘悬浮用量卡片页面脚本。
//
// 数据流:
// 1. Rust 托盘 Enter/Move 事件 → emit `tray-usage-show`(payload = show 代次 gen);
// 2. 页面收到后 invoke `get_tray_usage`(参数 since = 本地「今天 00:00」unix 秒
//    ——时区归前端,零误差),渲染 Magpie 风格三行卡片:
//    应用名 / 今日 token(输入·输出) / ≈费用 · 请求数;
// 3. 渲染完 invoke `tray_usage_ready(gen)`,Rust 校验 gen 未过期才定位显示
//    ——渲染期间又来新 show 时旧回执作废,不闪旧数据。
//
// 窗口本身 Rust 建时就配好:无边框/置顶/不抢焦点/鼠标穿透/skip taskbar,
// 页面只管渲染。文案走 i18n.js(与主窗口同 localStorage 偏好),主题跟随
// 主窗口写下的 agent-theme(卡片只读不写)。

(function () {
  // 动态取 invoke(不顶层解构):测试里包装 window.__TAURI__.core.invoke
  // 才能拦到;真实环境无差别。
  function invoke(cmd, args) {
    return window.__TAURI__.core.invoke(cmd, args);
  }

  // 当前已受理的 show 代次(渲染完成回执带它,Rust 侧比对防过期)。
  let shownGen = 0;
  // 渲染流水线:同一时刻只跑一个渲染任务,渲染中再来的 show 记为待办。
  let rendering = false;
  let pendingGen = 0;

  // ---- 本地「今天 00:00」(unix 秒)。时区归前端:本机进程,前端时钟即本机时区。
  function localDayStart() {
    const d = new Date();
    d.setHours(0, 0, 0, 0);
    return Math.floor(d.getTime() / 1000);
  }

  // ---- 格式化(与 app.js 同口径,独立实现避免整包拉入主页面逻辑)----
  function fmtTokens(n) {
    const v = Number(n) || 0;
    if (v >= 1e9) return (v / 1e9).toFixed(2) + "G";
    if (v >= 1e6) return (v / 1e6).toFixed(2) + "M";
    if (v >= 1e4) return (v / 1e3).toFixed(1) + "k";
    return String(v);
  }

  function fmtCost(v) {
    const n = Number(v) || 0;
    if (n === 0) return "$0";
    return "$" + (n >= 1 ? n.toFixed(2) : n.toFixed(n >= 0.01 ? 4 : 6));
  }

  // ---- 渲染:按一份 total 聚合 JSON 填三行 ----
  function render(stats) {
    const req = Number(stats.requests) || 0;
    const inTok = Number(stats.input_tokens) || 0;
    const outTok = Number(stats.output_tokens) || 0;
    const crTok = Number(stats.cache_read_tokens) || 0;
    const cwTok = Number(stats.cache_write_tokens) || 0;
    const totalTok = inTok + outTok;
    const cost = Number(stats.cost_usd) || 0;
    const errors = Number(stats.errors) || 0;

    // 缓存命中率后缀放**费用行**(「· 命中 0%」):卡片宽 260px、行样式
    // nowrap+ellipsis,today 行顶满宽度后拼后缀必被截(2026-12-31 两连坑:
    // 先截「缓存命中率」,缩短输入/输出全称后 163.42M 量级仍截「输出」)。
    // today 行本身要用**最短写法**(「今天 163.42M (入 162.9M · 出 573k)」
    // ≈220px,最坏 999.99M 量级也 ≤220px,内容区 ~238px 放得下);
    // 费用行短,命中率放它后面安全。
    const promptTotal = inTok + crTok + cwTok;
    const hit = promptTotal > 0 ? Math.round((crTok / promptTotal) * 100) : null;
    document.getElementById("todayLine").textContent =
      t("tray_today") + " " + fmtTokens(totalTok) + " (" +
      t("tray_input_short") + " " + fmtTokens(inTok) + " · " +
      t("tray_output_short") + " " + fmtTokens(outTok) + ")";

    const costLine = document.getElementById("costLine");
    costLine.textContent = "≈" + fmtCost(cost) + " · " + req + " " + t("tray_requests");
    // 命中率后缀(费用行,红色失败提示之前)。
    if (hit != null) {
      const span = document.createElement("span");
      span.className = "muted";
      span.textContent = " · " + t("tray_hit_rate") + " " + hit + "%";
      costLine.append(span);
    }
    // 有失败请求时给个暗红后缀提示(不挤占版面)。
    const old = costLine.querySelector(".err");
    if (old) old.remove();
    if (errors > 0) {
      const err = document.createElement("span");
      err.className = "err";
      err.textContent = " · " + errors + " " + t("tray_errors");
      // 悬停明细:按「状态码 上游名 ×条数」分组(后端已聚好,最多 4 组),
      // 如 "500 csii ×2, 429 nvidia ×1"。无明细(旧后端)不加 title。
      const detail = Array.isArray(stats.error_detail) ? stats.error_detail : [];
      if (detail.length) {
        err.title = detail
          .map((d) => {
            const [code, ...rest] = String(d.key || "").split(" ");
            const up = rest.join(" ") || "-";
            const n = Number(d.count) || 0;
            // status 0 = 连接失败(超时/拒连),单独标注。
            return code === "0"
              ? `${up} 连接失败 ×${n}`
              : `${up} ${code} ×${n}`;
          })
          .join("\n");
      }
      costLine.append(err);
    }
  }

  // ---- 渲染任务:带代次;渲染完成后回发 ready ----
  async function renderTask(gen) {
    rendering = true;
    try {
      let stats = null;
      let failed = false;
      try {
        stats = await invoke("get_tray_usage", { since: localDayStart() });
      } catch (e) {
        // 网关未就绪等场景:显示占位(悬浮卡片没有报错出口)。
        failed = true;
      }
      if (gen === shownGen) {
        if (failed) {
          document.getElementById("todayLine").textContent = t("tray_no_data");
          document.getElementById("costLine").textContent = "";
        } else if (stats) {
          render(stats);
          try {
            await invoke("tray_usage_ready", { gen });
          } catch (e) {
            /* ready 回执失败不影响(下一轮 Move 会重试) */
          }
        }
      }
    } finally {
      rendering = false;
      // 渲染期间来了新 show:续跑待办。
      if (pendingGen > gen && pendingGen <= shownGen) {
        const next = pendingGen;
        pendingGen = 0;
        renderTask(next);
      }
    }
  }

  // ---- Rust → 页面:托盘 Enter/Move 发来的「要显示」----
  window.__TAURI__.event.listen("tray-usage-show", (ev) => {
    const gen = Number(ev.payload) || 0;
    if (gen <= shownGen) return; // 过期代次
    shownGen = gen;
    if (rendering) {
      pendingGen = gen; // 渲染中:记为待办,当前任务收尾时续跑
      return;
    }
    renderTask(gen);
  });

  // ---- 主题:读主窗口写下的 localStorage 偏好(同 WebView 分区直接可读)。
  // 卡片只读不写;监听 storage 变化跟随主窗口切换。
  function applyThemeLocal() {
    let mode = null;
    try {
      mode = localStorage.getItem("agent-theme");
    } catch (e) {
      /* ignore */
    }
    let dark = mode === "dark";
    if (mode !== "light" && mode !== "dark") {
      dark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    }
    document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
  }

  // ---- 启动:initLang 填语言(卡片文案用 t() 取),渲染一次兜底
  // (gen=0 低于 Rust 计数器时 ready 会被忽略——显示由首个真实 show 接管;
  // 若 show 先到而 listen 未注册,这次兜底渲染 + Rust 侧下一轮 Move 重发
  // 也能把卡片带出来)。
  try {
    initLang();
  } catch (e) {
    /* i18n 初始化失败用默认文案 */
  }
  applyThemeLocal();
  window.addEventListener("storage", (ev) => {
    if (ev.key === "agent-theme" || ev.key === "agent-lang") {
      applyThemeLocal();
      try {
        initLang();
      } catch (e) {
        /* ignore */
      }
    }
  });
  renderTask(0);
})();
