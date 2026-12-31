// 托盘悬浮用量卡片(ui/tray-usage.html + tray-usage.js)测试。
//
// 覆盖:三行卡片渲染(token 缩写/成本格式化/失败后缀)、今日 00:00 的 since
// 参数、失败请求后缀、无数据占位、主题跟随。页面脚本顶层直接 invoke +
// listen(真实 Tauri 环境),纯浏览器下靠 helpers 的 __TAURI__ mock。
import { test, expect } from '@playwright/test';
import { tauriInitScript, INDEX_URL } from './helpers.js';

// 托盘卡片页面地址(与 INDEX_URL 同目录,file:// 直开)。
const TRAY_URL = INDEX_URL.replace(/index\.html$/, 'tray-usage.html');

// 打开卡片页面并注入 mock(不等待主页面元素,等卡片三行就绪)。
async function loadTrayPage(page, mock = {}) {
  await page.addInitScript(tauriInitScript(mock));
  await page.goto(TRAY_URL);
  await page.waitForFunction(() => document.getElementById('card') !== null);
}

// 捕获 invoke 参数(get_tray_usage 的 since)。
function spyInvoke(page) {
  return page.evaluate(() => {
    window.__invoked = [];
    const orig = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (cmd, args) => {
      window.__invoked.push({ cmd, args });
      return orig(cmd, args);
    };
  });
}

test('卡片渲染三行:应用名 / 今日 token(输入·输出) / ≈费用 · 请求数', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 767, errors: 0,
      input_tokens: 61_000_000, output_tokens: 1_000_000,
      cache_read_tokens: 0, cache_write_tokens: 0,
      body_bytes: 0, duration_ms: 0, cost_usd: 7.71, priced: 767,
    },
  });
  const card = page.locator('#card');
  await expect(card.locator('.app')).toHaveText('Linx Agent');
  // 61M + 1M = 62M(与 Magpie 截图同款格式)。全部输入无缓存(全 0)→
  // 命中率 0%(prompt_total = input + cache_read + cache_write > 0 就显示)。
  await expect(card.locator('#todayLine')).toHaveText('今天: 62.00M token (输入 61.00M · 输出 1.00M) · 缓存命中率 0%');
  await expect(card.locator('#costLine')).toHaveText('≈$7.71 · 767 个请求');
});

test('invoke get_tray_usage 带本地今天 00:00 的 since', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 0, errors: 0, input_tokens: 0, output_tokens: 0,
      cache_read_tokens: 0, cache_write_tokens: 0, body_bytes: 0,
      duration_ms: 0, cost_usd: 0, priced: 0,
    },
  });
  await spyInvoke(page);
  // 触发一次 show 事件(模拟 Rust 托盘 Enter)。
  await page.evaluate(() => {
    window.__TAURI__.event.callbacks['tray-usage-show'].forEach((cb) => cb({ payload: 1 }));
  });
  await page.waitForFunction(() => (window.__invoked || []).some((i) => i.cmd === 'tray_usage_ready'));
  const calls = await page.evaluate(() => window.__invoked.filter((i) => i.cmd === 'get_tray_usage'));
  const last = calls[calls.length - 1];
  expect(last.args.since).toBeGreaterThan(0);
  // since 应是本地零点:与当前时间差在 24h 内,且秒级对齐(00:00:00)。
  const now = Date.now() / 1000;
  expect(now - last.args.since).toBeLessThan(86400);
  expect(last.args.since % 60).toBe(0);
  const d = new Date(last.args.since * 1000);
  expect(d.getHours()).toBe(0);
  expect(d.getMinutes()).toBe(0);
  expect(d.getSeconds()).toBe(0);
});

test('有失败请求:费用行带暗红「N 失败」后缀', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 10, errors: 2,
      input_tokens: 15_000, output_tokens: 500,
      cache_read_tokens: 0, cache_write_tokens: 0,
      body_bytes: 0, duration_ms: 0, cost_usd: 0.5, priced: 10,
    },
  });
  const costLine = page.locator('#costLine');
  await expect(costLine).toContainText('≈$0.5000 · 10 个请求');
  await expect(costLine.locator('.err')).toHaveText(' · 2 失败');
});

test('失败明细悬停:title 按「上游 状态码 ×条数」分组,连接失败单独标注', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 10, errors: 3,
      input_tokens: 15_000, output_tokens: 500,
      cache_read_tokens: 0, cache_write_tokens: 0,
      body_bytes: 0, duration_ms: 0, cost_usd: 0.5, priced: 10,
      error_detail: [
        { key: '500 csii', count: 2 },
        { key: '429 nvidia', count: 1 },
        { key: '0 dead-up', count: 1 },
      ],
    },
  });
  const err = page.locator('#costLine .err');
  await expect(err).toHaveText(' · 3 失败');
  const title = await err.getAttribute('title');
  expect(title).toContain('csii 500 ×2');
  expect(title).toContain('nvidia 429 ×1');
  expect(title).toContain('dead-up 连接失败 ×1');
});

test('旧后端无 error_detail:失败后缀不带 title(不报错)', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 10, errors: 1,
      input_tokens: 15_000, output_tokens: 500,
      cache_read_tokens: 0, cache_write_tokens: 0,
      body_bytes: 0, duration_ms: 0, cost_usd: 0.5, priced: 10,
    },
  });
  const err = page.locator('#costLine .err');
  await expect(err).toHaveText(' · 1 失败');
  expect(await err.getAttribute('title')).toBeNull();
});

test('token 缩写:小数原样、万级 k、百万级 M', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 3, errors: 0,
      input_tokens: 2500, output_tokens: 15_000,
      cache_read_tokens: 0, cache_write_tokens: 0,
      body_bytes: 0, duration_ms: 0, cost_usd: 0, priced: 3,
    },
  });
  // 2500 + 15000 = 17500 → 17.5k;输入 2500 < 1万 → 原样(app.js 同口径)。
  // 有输入(prompt_total > 0)→ 命中率 0% 后缀。
  await expect(page.locator('#todayLine')).toHaveText('今天: 17.5k token (输入 2500 · 输出 15.0k) · 缓存命中率 0%');
  await expect(page.locator('#costLine')).toHaveText('≈$0 · 3 个请求');
});

test('invoke 失败:显示无数据占位,不抛错', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: async () => { throw new Error('gateway not ready'); },
  });
  // 兜底渲染(启动时 gen=0)会走失败分支。
  await expect(page.locator('#todayLine')).toHaveText('今天还没有请求');
});

test('过期代次被忽略:旧 show 不触发新渲染', async ({ page }) => {
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 1, errors: 0, input_tokens: 10, output_tokens: 0,
      cache_read_tokens: 0, cache_write_tokens: 0, body_bytes: 0,
      duration_ms: 0, cost_usd: 0, priced: 1,
    },
  });
  await spyInvoke(page);
  // gen=5 先到,gen=3 后到(过期)——只应渲染一次 gen=5。
  await page.evaluate(() => {
    window.__TAURI__.event.callbacks['tray-usage-show'].forEach((cb) => cb({ payload: 5 }));
  });
  await page.waitForFunction(() => (window.__invoked || []).some((i) => i.cmd === 'tray_usage_ready'));
  const before = await page.evaluate(() => window.__invoked.length);
  await page.evaluate(() => {
    window.__TAURI__.event.callbacks['tray-usage-show'].forEach((cb) => cb({ payload: 3 }));
  });
  await page.waitForTimeout(200);
  const after = await page.evaluate(() => window.__invoked.length);
  expect(after).toBe(before);
});

test('主题跟随 localStorage 的 agent-theme(浅色/深色)', async ({ page }) => {
  // agent-theme=light → data-theme=light。
  await page.addInitScript(() => {
    try { localStorage.setItem('agent-theme', 'light'); } catch (e) { /* ignore */ }
  });
  await loadTrayPage(page, {
    get_tray_usage: {
      name: 'since', requests: 1, errors: 0, input_tokens: 10, output_tokens: 0,
      cache_read_tokens: 0, cache_write_tokens: 0, body_bytes: 0,
      duration_ms: 0, cost_usd: 0, priced: 1,
    },
  });
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  // 未设置时跟随系统(Playwright chromium 默认 prefers-color-scheme: light)。
  await page.addInitScript(() => {
    try { localStorage.removeItem('agent-theme'); } catch (e) { /* ignore */ }
  });
  const page2 = await page.context().newPage();
  try {
    await loadTrayPage(page2, { get_tray_usage: { name: '', requests: 0, errors: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, body_bytes: 0, duration_ms: 0, cost_usd: 0, priced: 0 } });
    await expect(page2.locator('html')).toHaveAttribute('data-theme', 'light');
  } finally {
    await page2.close();
  }
});
