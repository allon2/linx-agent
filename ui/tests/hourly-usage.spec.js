// 每小时用量柱状图(renderHourlyUsage)测试。
//
// 数据源 = 后端命令 get_hourly_requests(文件日志聚合当天逐小时请求量),
// 2026-12-17 起不再从内存日志(get_logs)分桶——内存环重启即空,重启后
// 上午的量就没了;文件日志按天\小时落盘,数据一直在。
//
// 回归背景(更早):图原为「近 24 小时」滚动窗口,改为当天 00:00 起;
// 2026-12-17 又从内存日志改文件聚合(重启不丢)。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

// 构造 get_hourly_requests 的返回:hours[0..h) 有数。
function aggAtHours(hourCounts, total) {
  return { day_start: 0, hours: hourCounts, total: total ?? hourCounts.reduce((a, c) => a + c, 0) };
}

async function loadWithAgg(page, agg) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    // 后端按前端传的 day_start/now 分桶,这里直接返回现成桶——前端只管画。
    // mock 值走对象直传(helpers serializeMock 只对函数做 __FN__ 包装)。
    get_hourly_requests: agg,
  });
  await page.locator('button[data-tab="logs"]').click();
  const cols = page.locator('#hourlyUsage .hourly-col');
  await expect(cols).not.toHaveCount(0);
  return cols;
}

test('柱数 = 后端返回的 hours 长度,数值逐柱对应,提示总数', async ({ page }) => {
  const nHours = new Date().getHours() + 1; // 00:00 → 当前小时
  const counts = new Array(nHours).fill(0);
  counts[0] = 5;
  counts[nHours - 1] = 2;
  const cols = await loadWithAgg(page, aggAtHours(counts));
  await expect(cols).toHaveCount(nHours);
  // 第一根柱 = 00:00,数值 5;最后一根 = 当前小时(.now),数值 2。
  await expect(cols.first().locator('.hourly-label')).toHaveText('00:00');
  await expect(cols.first().locator('.hourly-count')).toHaveText('5');
  await expect(cols.last()).toHaveClass(/now/);
  await expect(cols.last().locator('.hourly-count')).toHaveText('2');
  // 提示行总数 = 7。
  const hint = await page.locator('#hourlyUsageHint').textContent();
  expect(hint).toContain('7');
});

test('带 tokens:提示行追加输入/输出 token,悬停 title 带该小时 token', async ({ page }) => {
  const nHours = new Date().getHours() + 1;
  const counts = new Array(nHours).fill(0);
  counts[0] = 2;
  const agg = aggAtHours(counts);
  // tokens 与 hours 同长度对齐(后端 hourly_tokens 的返回)。
  agg.tokens = {
    hours: counts.map((_, i) => ({ input: i === 0 ? 25000 : 0, output: i === 0 ? 15000 : 0 })),
    input: 25000,
    output: 15000,
    cache_read: 0,
    cache_write: 0,
  };
  const cols = await loadWithAgg(page, agg);
  await expect(cols).toHaveCount(nHours);
  // 提示行:总请求数 + 输入 25.0k · 输出 15.0k(fmtTokens 缩写)。
  const hint = await page.locator('#hourlyUsageHint').textContent();
  expect(hint).toContain('输入 25.0k');
  expect(hint).toContain('输出 15.0k');
  // 悬停 title:第 0 小时带该小时的 token。
  const title = await cols.first().getAttribute('title');
  expect(title).toContain('输入 25.0k');
  expect(title).toContain('输出 15.0k');
});

test('不带 tokens(旧后端):提示行不追加 token 段', async ({ page }) => {
  const nHours = new Date().getHours() + 1;
  const counts = new Array(nHours).fill(0);
  counts[0] = 3;
  const cols = await loadWithAgg(page, aggAtHours(counts));
  await expect(cols).toHaveCount(nHours);
  const hint = await page.locator('#hourlyUsageHint').textContent();
  expect(hint).toContain('3');
  expect(hint).not.toContain('输入');
});

test('全部为 0 时显示「暂无请求」,不画柱', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    get_hourly_requests: async () => ({ day_start: 0, hours: [0, 0, 0], total: 0 }),
  });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#hourlyUsageHint')).toHaveText('暂无请求');
  await expect(page.locator('#hourlyUsage .hourly-col')).toHaveCount(0);
});

test('命令失败(旧后端)显示「暂无请求」且不打断日志页', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    get_hourly_requests: async () => { throw new Error('no such command'); },
  });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#hourlyUsageHint')).toHaveText('暂无请求');
  // 日志列表本体照常渲染(空列表占位文案)。
  await expect(page.locator('#logsList')).toBeVisible();
});

test('向 get_hourly_requests 传本地今天 00:00 与当前时间(unix 秒)', async ({ page }) => {
  // 函数会被序列化进页面,闭包变量拿不出来;参数写 window.__CAPTURED__ 作侧通道。
  const probe = async (args) => {
    window.__CAPTURED__ = args;
    return { day_start: 0, hours: [1], total: 1 };
  };
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    get_hourly_requests: probe,
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForFunction(() => window.__CAPTURED__ !== null && window.__CAPTURED__ !== undefined);
  const args = await page.evaluate(() => window.__CAPTURED__);
  const nd = new Date();
  const dayStart = Math.floor(new Date(nd.getFullYear(), nd.getMonth(), nd.getDate()).getTime() / 1000);
  expect(args.dayStart).toBe(dayStart);
  // now 与页面时钟差 < 10s(容测试执行延迟)。
  expect(Math.abs(args.now - Math.floor(Date.now() / 1000))).toBeLessThan(10);
});

test('指标切换:输入 token 视图柱顶数值 = 该小时输入缩写,偏好落 localStorage', async ({ page }) => {
  const nHours = new Date().getHours() + 1;
  const counts = new Array(nHours).fill(0);
  counts[0] = 1;
  const agg = aggAtHours(counts);
  agg.tokens = {
    hours: counts.map((_, i) => ({ input: i === 0 ? 190_000 : 0, output: i === 0 ? 500 : 0 })),
    input: 190_000,
    output: 500,
    cache_read: 0,
    cache_write: 0,
  };
  const cols = await loadWithAgg(page, agg);
  // 默认请求数视图:柱顶 = 1。
  await expect(cols.first().locator('.hourly-count')).toHaveText('1');
  // 切到「输入」:柱顶 = 190k(fmtTokens 缩写),提示行不变。
  await page.locator('#hourlyMetric').selectOption('input');
  await expect(page.locator('#hourlyUsage .hourly-col').first().locator('.hourly-count')).toHaveText('190.0k');
  // 偏好记住:重载后仍为输入视图。
  const stored = await page.evaluate(() => localStorage.getItem('hourly-metric'));
  expect(stored).toBe('input');
  await page.reload();
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#hourlyUsage .hourly-col').first().locator('.hourly-count')).toHaveText('190.0k');
  // 切回请求数视图。
  await page.locator('#hourlyMetric').selectOption('requests');
  await expect(page.locator('#hourlyUsage .hourly-col').first().locator('.hourly-count')).toHaveText('1');
});
