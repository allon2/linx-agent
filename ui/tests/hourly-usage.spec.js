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
