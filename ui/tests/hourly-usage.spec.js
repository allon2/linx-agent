// 每小时用量柱状图(renderHourlyUsage)测试。
//
// 回归背景:图原为「近 24 小时」滚动窗口(当前小时往前 24 桶),
// 改为按当前时区当天 00:00 起到当前小时为止——柱数随时点变化,
// 00:00~00:59 只有 1 根柱;昨天及更早的请求不画入图,提示里计总数。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

// 构造一条指定小时(本地时区今天)的请求日志。entry.time 用 unix 秒格式("t"+秒)。
function logAtHour(h, extra = {}) {
  const nd = new Date();
  const dayStart = new Date(nd.getFullYear(), nd.getMonth(), nd.getDate()).getTime() / 1000;
  return {
    time: 't' + Math.floor(dayStart + h * 3600 + 60),
    event: 'route_hit',
    model: 'm1',
    ...extra,
  };
}

async function loadWithLogs(page, logs) {
  // mock 函数会被序列化成字符串进页面 eval,测试侧闭包(logs 参数)传不进去;
  // 把日志数组 JSON 内联进函数体,页面内直接返回它。
  const logsJson = JSON.stringify(logs);
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    get_logs: new Function(`return async () => ${logsJson};`)(),
  });
  await page.locator('button[data-tab="logs"]').click();
  const cols = page.locator('#hourlyUsage .hourly-col');
  await expect(cols).not.toHaveCount(0);
  return cols;
}

test('柱状图从当天 00:00 开始,柱数 = 已过小时数(当前小时含内)', async ({ page }) => {
  const cols = await loadWithLogs(page, [logAtHour(0), logAtHour(5)]);
  // 桶数 = 当前小时 - 00:00 + 1,随测试运行时点变化,但至少 1、不超过 24。
  const n = await cols.count();
  expect(n).toBeGreaterThanOrEqual(1);
  expect(n).toBeLessThanOrEqual(24);
  // 第一根柱一定是 00:00。
  await expect(cols.first().locator('.hourly-label')).toHaveText('00:00');
  // 最后一根柱 = 当前小时,带 .now 类。
  await expect(cols.last()).toHaveClass(/now/);
});

test('按小时分桶:请求计入其小时柱,悬停 title 带日期与数量', async ({ page }) => {
  const nowH = new Date().getHours();
  if (nowH === 0) {
    // 0 点时段无法测「不同小时分桶」,只验证 00:00 柱收到全部请求。
    const cols = await loadWithLogs(page, [logAtHour(0), logAtHour(0, { model: 'm2' })]);
    await expect(cols.first().locator('.hourly-count')).toHaveText('2');
    return;
  }
  // 当前小时桶用真实当前时间构造:若用 HH:01:00 这类固定偏移,测试在
  // 每小时第 1 分钟内运行时该时间戳在未来,会被渲染端的时钟偏差保护跳过。
  const cols = await loadWithLogs(page, [
    logAtHour(0),
    logAtHour(0),
    { time: 't' + Math.floor(Date.now() / 1000), event: 'route_hit', model: 'm1' },
  ]);
  const counts = await cols.locator('.hourly-count').allTextContents();
  // 00:00 柱 2 条;当前小时柱 1 条(冒烟:分桶不重叠)。
  expect(counts[0]).toBe('2');
  expect(counts[nowH]).toBe('1');
  // 其余柱无数字(0 条)。
  expect(counts.filter((c) => c === '').length).toBe(counts.length - 2);
  // title 含日期与数量。
  const title = await cols.first().getAttribute('title');
  expect(title).toContain('00:00');
  expect(title).toContain('2');
});

test('昨天及更早的请求不画柱,但计入提示总数', async ({ page }) => {
  // 25 小时前 = 昨天(个别时区边界下可能是前天,只需 < 今天 00:00 即可)。
  const oldTime = Math.floor(Date.now() / 1000) - 25 * 3600;
  const cols = await loadWithLogs(page, [logAtHour(0), { time: 't' + oldTime, event: 'route_hit' }]);
  // 柱里只有今天的 1 条。
  const counts = await cols.locator('.hourly-count').allTextContents();
  const totalInBars = counts.reduce((a, c) => a + (Number(c) || 0), 0);
  expect(totalInBars).toBe(1);
  // 提示含总数 2 与「更早」标记。
  const hint = await page.locator('#hourlyUsageHint').textContent();
  expect(hint).toContain('2');
  expect(hint).toContain('更早');
});

test('空日志显示「暂无请求」', async ({ page }) => {
  // 空日志:不经过 loadWithLogs 的「必须有柱」断言,直接加载。
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    get_logs: async () => [],
  });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#hourlyUsageHint')).toHaveText('暂无请求');
  await expect(page.locator('#hourlyUsage .hourly-col')).toHaveCount(0);
});
