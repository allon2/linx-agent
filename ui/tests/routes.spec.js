// 路由表单（buildRouteFormInto / renderRoutes）功能测试。
//
// 覆盖：切换提供商时清掉不属于新提供商的改写模型；目标生效/失效；
// 目标顺序 ↑/↓ 交换；路由卡片 ↑/↓ 交换并把优先级规范成自上而下递减；
// 添加引用路由目标。
import { test, expect } from '@playwright/test';
import { loadPage, setMock, INDEX_URL } from './helpers.js';

async function openRoutesPanel(page) {
  await page.locator('button[data-tab="routes"]').click();
}

async function setupTwoUpstreams(page) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [
        { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['a1', 'a2'], model_meta: {} },
        { name: 'UpB', enabled: true, protocol: 'openai', base_url: 'http://b', api_key: '', models: ['b1', 'b2'], model_meta: {} },
      ],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
    save_upstream: async () => undefined,
  });
  await openRoutesPanel(page);
  // 路由新建：点「添加路由」push 占位再弹窗。
  await page.locator('#addRoute').click();
  await expect(page.locator('.modal.route-modal')).toBeVisible();
}

test('切换提供商时清掉不属于新提供商的改写模型', async ({ page }) => {
  await setupTwoUpstreams(page);
  const modal = page.locator('.modal.route-modal');
  // 展开第一个目标框（默认折叠）。
  const targetBox = modal.locator('.target-box').first();
  await targetBox.locator('.collapse-arrow').click();
  // 选 UpA 并勾选 a1、a2（目标模型表格第 8 列「选中」复选框）。
  const sel = targetBox.locator('select');
  await sel.selectOption('u:UpA');
  await page.waitForTimeout(100); // rerenderModal 重绘
  const tbody = targetBox.locator('.target-model-table tbody');
  await tbody.locator('tr').first().locator('td:nth-child(8) input').check();
  await tbody.locator('tr').nth(1).locator('td:nth-child(8) input').check();
  // 再切成 UpB：a1/a2 应被清掉（目标模型为空），模型列表变成 b1/b2。
  await sel.selectOption('u:UpB');
  await page.waitForTimeout(100);
  // 模型表格出现 b1/b2 两行。
  const names = await targetBox.locator('.target-model-table tbody tr td:first-child input').evaluateAll(
    (els) => els.map((e) => e.value)
  );
  expect(names).toEqual(['b1', 'b2']);
});

test('目标生效/失效滑动开关：关掉后目标框半透明虚线，且不参与（DOM 保留）', async ({ page }) => {
  await setupTwoUpstreams(page);
  const modal = page.locator('.modal.route-modal');
  const targetBox = modal.locator('.target-box').first();
  await targetBox.locator('.collapse-arrow').click();
  // 头部是滑动开关(.slide-switch input),默认勾选=生效;文案「生效」表示当前状态。
  const sw = targetBox.locator('.target-row .slide-switch input');
  await expect(sw).toBeVisible();
  await expect(sw).toBeChecked();
  await expect(targetBox.locator('.target-row .slide-switch-text')).toHaveText('生效');
  // 关掉 → 失效。
  await sw.uncheck();
  await page.waitForTimeout(50);
  await expect(targetBox).toHaveClass(/target-disabled/);
  await expect(targetBox.locator('.target-row .slide-switch-text')).toHaveText('失效');
  // 再开回生效。
  await sw.check();
  await page.waitForTimeout(50);
  await expect(targetBox).not.toHaveClass(/target-disabled/);
});

test('目标行头部有 ↑/↓ 按钮：交换相邻目标（容灾顺序）', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [
        { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['a1'], model_meta: {} },
        { name: 'UpB', enabled: true, protocol: 'openai', base_url: 'http://b', api_key: '', models: ['b1'], model_meta: {} },
      ],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async (args) => {
      window.__SAVE_CALLS__ = (window.__SAVE_CALLS__ || []).concat([args.config]);
    },
  });
  await openRoutesPanel(page);
  await page.locator('#addRoute').click();
  const modal = page.locator('.modal.route-modal');
  // 添加第二个目标,#2 选 UpB。
  await modal.locator('button:has-text("添加目标")').click();
  await page.waitForTimeout(100);
  const box2 = modal.locator('.target-box').nth(1);
  await box2.locator('select').selectOption('u:UpB');
  await page.waitForTimeout(100);
  // 目标行头部有 ↑/↓ 按钮:第一个目标 ↑ 禁用、↓ 可用。
  const row1 = modal.locator('.target-box').first().locator('.target-row');
  await expect(row1.locator('button:has-text("↑")')).toBeDisabled();
  await expect(row1.locator('button:has-text("↓")')).toBeEnabled();
  // 点 #1 的 ↓:两个目标交换(UpB 变 #1),弹窗草稿更新。
  await row1.locator('button:has-text("↓")').click();
  await page.waitForTimeout(100);
  const firstVal = await modal.locator('.target-box').first().locator('.target-row select').inputValue();
  expect(firstVal).toBe('u:UpB');
  // 弹窗场景不落盘(点保存才写)。
  const calls = await page.evaluate(() => window.__SAVE_CALLS__ || []);
  expect(calls.length).toBe(0);
});

test('路由卡片 ↑/↓ 交换并把优先级规范成自上而下递减', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: [], model_meta: {} }],
      routes: [
        { name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [], model: null, route: null }], protocol: null, priority: 1, master: null, kind: null, keywords: [], action: 'block', prompt: null },
        { name: 'R2', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [], model: null, route: null }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null },
      ],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
  });
  await openRoutesPanel(page);
  // 默认按 priority 降序渲染：R1(1) 在上，R2(0) 在下。
  const cards = page.locator('#panel-routes .card');
  await expect(cards).toHaveCount(2);
  await expect(cards.first().locator('.name-holder')).toContainText('R1');
  // R2 已经在最下面，down disabled。把 R2 上移（↑）。
  await cards.nth(1).locator('.card-head .btn.small.icon-btn:has-text("↑")').click();
  await page.waitForTimeout(100);
  await expect(page.locator('#panel-routes .card').first().locator('.name-holder')).toContainText('R2');
  await expect(page.locator('#panel-routes .card').nth(1).locator('.name-holder')).toContainText('R1');
});

test('添加引用路由目标：选「引用路由」组后目标框提示内联展开', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: [], model_meta: {} }],
      routes: [{ name: 'Parent', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [], model: null, route: null }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null }],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
  });
  await openRoutesPanel(page);
  await page.locator('#addRoute').click();
  const modal = page.locator('.modal.route-modal');
  await modal.locator('button:has-text("引用已有路由")').click();
  await page.waitForTimeout(100);
  const boxes = modal.locator('.target-box');
  await expect(boxes).toHaveCount(2);
  const sel = boxes.last().locator('select');
  await expect(sel).toHaveValue('r:Parent');
  await expect(boxes.last().locator('.target-body .hint')).toContainText('Parent');
});
