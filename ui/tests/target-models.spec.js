// 路由目标模型表格：容灾顺序 ↑/↓ 与勾选状态交互测试。
//
// 回归背景 1：勾选处理器会把 tg.models 替换成新数组，而表格渲染曾用
// 渲染时捕获的旧数组快照（stale closure），导致点 ↑/↓ 重绘时勾选状态
// 被"还原"、行顺序也不按容灾顺序显示。
//
// 回归背景 2：↑/↓ 原本只对已选模型生效。现在表格显示目标级模型全序
//（tg.model_order，已选+未选混排），任意行都可 ↑/↓ 移动；
// 勾选集合(tg.models) = 全序中已选模型的子序列，移动不改勾选、勾选不移动行。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

// 构造一个已有一条路由（目标 UpA，已选 a1/a2，未选 a3）的配置，打开路由面板。
async function setupRouteWithPickedModels(page) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [
        {
          name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '',
          models: ['a1', 'a2', 'a3'],
          model_meta: {
            a1: { valid: true },
            a2: { valid: true },
            a3: { valid: true },
          },
        },
      ],
      routes: [
        {
          name: 'R1', match: {}, upstream: 'UpA', model: null,
          targets: [{ upstream: 'UpA', models: ['a1', 'a2'], model: null, route: null }],
          protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null,
        },
      ],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
  });
  await page.locator('button[data-tab="routes"]').click();
  // 展开第一条路由卡片（卡片头部的第一个箭头；目标框箭头在 .target-box 内）。
  const card = page.locator('#panel-routes .card').first();
  await card.locator('> .card-head .collapse-arrow').click();
  // 展开第一个目标框。
  const targetBox = card.locator('.target-box').first();
  await targetBox.locator('.collapse-arrow').click();
  return targetBox;
}

// 读取模型表格当前行序（第一列模型名输入框的 value）。
async function rowNames(table) {
  return table.locator('tbody tr td:first-child input').evaluateAll(
    (els) => els.map((e) => e.value)
  );
}

// 第 n 行（1-based）第 8 列的「选中」复选框。
const pickedCb = (table, n) =>
  table.locator(`tbody tr:nth-child(${n}) td:nth-child(8) input[type="checkbox"]`);

// 第 n 行（1-based）的 ↑ / ↓ 按钮。
const upBtn = (table, n) =>
  table.locator(`tbody tr:nth-child(${n}) .icon-btn:has-text("↑")`);
const downBtn = (table, n) =>
  table.locator(`tbody tr:nth-child(${n}) .icon-btn:has-text("↓")`);

test('初始按全序显示：已选(a1,a2)在前，未选(a3)在后', async ({ page }) => {
  const box = await setupRouteWithPickedModels(page);
  const table = box.locator('.target-model-table');
  expect(await rowNames(table)).toEqual(['a1', 'a2', 'a3']);
  await expect(pickedCb(table, 1)).toBeChecked();
  await expect(pickedCb(table, 2)).toBeChecked();
  await expect(pickedCb(table, 3)).not.toBeChecked();
});

test('未选中的行也可参与 ↑/↓：移动不改勾选，容灾链只含已选子序列', async ({ page }) => {
  const box = await setupRouteWithPickedModels(page);
  const table = box.locator('.target-model-table');
  // 第 3 行（a3，未选）上移：全序变 a1,a3,a2——未选行可移动。
  await upBtn(table, 3).click();
  await page.waitForTimeout(50);
  expect(await rowNames(table)).toEqual(['a1', 'a3', 'a2']);
  // 移动不改勾选：a3 仍未选，a1/a2 仍勾选。
  await expect(pickedCb(table, 1)).toBeChecked(); // a1
  await expect(pickedCb(table, 2)).not.toBeChecked(); // a3
  await expect(pickedCb(table, 3)).toBeChecked(); // a2
  // 顺序按钮按全序位置禁用/启用:a1 在首位(↑禁用),未选的 a3 在中间(↑↓都可用)。
  await expect(upBtn(table, 1)).toBeDisabled();
  await expect(upBtn(table, 2)).toBeEnabled();
  await expect(downBtn(table, 2)).toBeEnabled();
  await expect(downBtn(table, 1)).toBeEnabled();
});

test('勾选状态在 ↑/↓ 重绘后不还原', async ({ page }) => {
  const box = await setupRouteWithPickedModels(page);
  const table = box.locator('.target-model-table');
  // 取消第 2 行（a2）的勾选（a1 保持选中）。勾选不移动行。
  await pickedCb(table, 2).uncheck();
  await page.waitForTimeout(50);
  expect(await rowNames(table)).toEqual(['a1', 'a2', 'a3']);
  // 点第 3 行（a3，未选）的 ↑：全序变 a1,a3,a2。
  await upBtn(table, 3).click();
  await page.waitForTimeout(50);
  expect(await rowNames(table)).toEqual(['a1', 'a3', 'a2']);
  // 关键回归点:a2 已取消勾选,↑/↓ 重绘后勾选状态不能被"还原"。
  await expect(pickedCb(table, 1)).toBeChecked(); // a1
  await expect(pickedCb(table, 2)).not.toBeChecked(); // a3（未选）
  await expect(pickedCb(table, 3)).not.toBeChecked(); // a2（已取消）
});

test('勾选未选行：勾选集合按全序重建容灾链（新勾的模型按其全序位置参与容灾）', async ({ page }) => {
  const box = await setupRouteWithPickedModels(page);
  const table = box.locator('.target-model-table');
  // 先把未选的 a3 移到最前：全序 a3,a1,a2。
  await upBtn(table, 3).click();
  await upBtn(table, 2).click();
  await page.waitForTimeout(50);
  expect(await rowNames(table)).toEqual(['a3', 'a1', 'a2']);
  // 勾选 a3：容灾链应按全序 = a3,a1,a2。
  await pickedCb(table, 1).check();
  await page.waitForTimeout(50);
  // 勾选不移动行。
  expect(await rowNames(table)).toEqual(['a3', 'a1', 'a2']);
  // 通过行序与勾选状态验证:a3 在容灾链首位(全序第一)。
  await expect(pickedCb(table, 1)).toBeChecked();
  // 计数提示更新为 3。
  await expect(box.locator('.hint', { hasText: '已选' })).toContainText('3');
});

test('↓ 下移已选行交换容灾顺序并保持勾选状态', async ({ page }) => {
  const box = await setupRouteWithPickedModels(page);
  const table = box.locator('.target-model-table');
  // 第 1 行（a1，已选）下移：全序变 a2,a1,a3，容灾链 a2,a1。
  await downBtn(table, 1).click();
  await page.waitForTimeout(50);
  expect(await rowNames(table)).toEqual(['a2', 'a1', 'a3']);
  await expect(pickedCb(table, 1)).toBeChecked();
  await expect(pickedCb(table, 2)).toBeChecked();
  await expect(pickedCb(table, 3)).not.toBeChecked();
});

test('全序与勾选写入保存：移动未选行后 save_config 收到 model_order 与 models', async ({ page }) => {
  // 注意:mock 函数会被序列化进页面执行,测试侧闭包变量传不回来;
  // 调用记录写到页面全局,结束后 evaluate 读回。
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [
        {
          name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '',
          models: ['a1', 'a2', 'a3'], model_meta: {},
        },
      ],
      routes: [
        {
          name: 'R1', match: {}, upstream: 'UpA', model: null,
          targets: [{ upstream: 'UpA', models: ['a1'], model: null, route: null }],
          protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null,
        },
      ],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    // 卡片场景 autoSave=true,↑/↓ 与勾选都立即落盘;每次 config 追加到页面全局。
    save_config: async (args) => {
      window.__SAVE_CALLS__ = (window.__SAVE_CALLS__ || []).concat([args.config]);
    },
  });
  await page.locator('button[data-tab="routes"]').click();
  const card = page.locator('#panel-routes .card').first();
  await card.locator('> .card-head .collapse-arrow').click();
  const targetBox = card.locator('.target-box').first();
  await targetBox.locator('.collapse-arrow').click();
  const table = targetBox.locator('.target-model-table');
  // 未选行 a3 上移一行(第3→第2):全序 = a1,a3,a2;再把 a2 勾上(落盘)。
  // 勾选后容灾链 = 全序中已选子序: a1(位置1), a2(位置3) → a1,a2。
  await upBtn(table, 3).click();
  await page.waitForTimeout(100);
  await pickedCb(table, 3).check(); // a2 行(此时在第 3 行)
  await page.waitForTimeout(100);
  const calls = await page.evaluate(() => window.__SAVE_CALLS__ || []);
  expect(calls.length).toBeGreaterThan(0);
  const tg = calls[calls.length - 1].routes[0].targets[0];
  // 全序持久化。
  expect(tg.model_order).toEqual(['a1', 'a3', 'a2']);
  // 容灾链 = 全序中已选子序: a1, a2。
  expect(tg.models).toEqual(['a1', 'a2']);
});
