// 用量统计面板(loadUsageStats / renderUsageTable)测试。
//
// 覆盖:三张聚合表(按天/密钥/模型)渲染、token 缩写、耗时/成本格式化、
// 未计价标记(*)、空数据占位。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

// 构造一条聚合行。
function agg(name, extra = {}) {
  return {
    name,
    requests: 3,
    errors: 0,
    input_tokens: 0,
    output_tokens: 0,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    cache_hit_rate: 0,
    body_bytes: 0,
    duration_ms: 0,
    cost_usd: 0,
    priced: 3,
    ...extra,
  };
}

async function loadWithStats(page, stats) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    get_usage_stats: stats,
    get_logs: async () => [],
  });
  await page.locator('button[data-tab="logs"]').click();
  // 等任一表渲染出数据行(空数据时是占位行,也行)。
  await expect(page.locator('#usageStats')).toBeVisible();
}

test('三张表渲染:按天/密钥/模型各一行,列齐全', async ({ page }) => {
  const day = agg('2026-12-13', { requests: 10, priced: 10, errors: 1, input_tokens: 2500, output_tokens: 15000, duration_ms: 830, cost_usd: 0.5 });
  const key = agg('my-key', { priced: 3, cost_usd: 1.25 });
  const model = agg('claude-sonnet-5', { priced: 3, input_tokens: 1234567 });
  await loadWithStats(page, { total: day, by_day: [day], by_key: [key], by_model: [model] });
  // 按天表:名称 + 请求数。
  const dayTable = page.locator('#usageByDay');
  await expect(dayTable.locator('tbody tr')).toHaveCount(1);
  await expect(dayTable.locator('tbody td').first()).toHaveText('2026-12-13');
  await expect(dayTable.locator('tbody td').nth(1)).toHaveText('10');
  // 错误列标红类。
  await expect(dayTable.locator('tbody td').nth(2)).toHaveText('1');
  await expect(dayTable.locator('tbody td').nth(2)).toHaveClass(/status-err/);
  // token 缩写:2500 原样、15000 → 15.0k。
  await expect(dayTable.locator('tbody td').nth(3)).toHaveText('2500');
  await expect(dayTable.locator('tbody td').nth(4)).toHaveText('15.0k');
  // 命中率列(第 7 列,缓存读写后):2500 input + 0 缓存 → 0%。
  await expect(dayTable.locator('tbody td').nth(7)).toHaveText('0%');
  // 耗时 830ms、成本 $0.50(金额 < 1 时保留 4 位小数)。
  await expect(dayTable.locator('tbody td').nth(8)).toHaveText('830ms');
  await expect(dayTable.locator('tbody td').nth(9)).toHaveText('$0.5000');
  // 按密钥表、按模型表各一行;大 token 用 M 缩写。
  await expect(page.locator('#usageByKey tbody td').first()).toHaveText('my-key');
  await expect(page.locator('#usageByModel tbody td').first()).toHaveText('claude-sonnet-5');
  await expect(page.locator('#usageByModel tbody td').nth(3)).toHaveText('1.23M');
});

test('未计价请求:成本列带 * 且 title 提示', async ({ page }) => {
  const row = agg('partial-model', { requests: 3, priced: 2, cost_usd: 0.01 });
  await loadWithStats(page, { total: row, by_day: [row], by_key: [], by_model: [row] });
  const costTd = page.locator('#usageByDay tbody td').nth(9);
  await expect(costTd).toHaveText('$0.0100 *');
  expect(await costTd.getAttribute('title')).toBeTruthy();
});

test('空数据显示「暂无数据」占位', async ({ page }) => {
  const empty = { total: agg(''), by_day: [], by_key: [], by_model: [] };
  await loadWithStats(page, empty);
  for (const id of ['usageByDay', 'usageByKey', 'usageByModel']) {
    await expect(page.locator(`#${id} td.hint`)).toContainText('暂无数据');
  }
});

test('价格列出现在模型表格(输入单价/输出单价,免费列后)', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: { m1: { alias: null, context_window: null, valid: true, free: false, image: false, multimodal: false, compact: false, input_price: 3, output_price: 15 } } }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
  });
  await page.locator('.upstream-row .name-text').first().click();
  const modal = page.locator('.modal.upstream-modal');
  await expect(modal).toBeVisible();
  // 表头含两个价格列,紧跟「免费」。
  const headers = await modal.locator('.model-table thead th').allTextContents();
  const freeIdx = headers.findIndex((h) => h.includes('免费'));
  expect(headers[freeIdx + 1]).toContain('输入单价');
  expect(headers[freeIdx + 2]).toContain('输出单价');
  // 行内价格输入框带配置值。
  const row = modal.locator('.model-table tbody tr.model-row').first();
  await expect(row.locator('td').nth(5).locator('input')).toHaveValue('3');
  await expect(row.locator('td').nth(6).locator('input')).toHaveValue('15');
  // 选中列已后移到 nth(10)。
  await expect(row.locator('td').nth(10).locator('input')).toBeChecked();
});

test('低命中率:大输入 + 命中 < 30% 标警示色,小输入不标', async ({ page }) => {
  // 2500 input + 0 缓存:prompt_total < 1M,不标。
  const small = agg('small', { requests: 3, priced: 3, input_tokens: 2500, cache_hit_rate: 0 });
  await loadWithStats(page, { total: small, by_day: [small], by_key: [], by_model: [] });
  await expect(page.locator('#usageByDay tbody td').nth(7)).toHaveText('0%');
  await expect(page.locator('#usageByDay tbody td').nth(7)).not.toHaveClass(/status-warn/);
  // 61M input + 0 缓存(今天 csii 的画像):0% + 大输入 → status-warn + 提示。
  const big = agg('big', { requests: 645, priced: 645, input_tokens: 61_000_000, cache_hit_rate: 0 });
  await loadWithStats(page, { total: big, by_day: [big], by_key: [], by_model: [] });
  const hitTd = page.locator('#usageByDay tbody td').nth(7);
  await expect(hitTd).toHaveText('0%');
  await expect(hitTd).toHaveClass(/status-warn/);
  expect(await hitTd.getAttribute('title')).toBeTruthy();
});
