// 模型选择器（buildModelsPicker）功能测试。
//
// 覆盖：手动添加模型、关键词过滤、全选仅作用于过滤后可见行、
// 「有效」与「选中」双列同源（meta.valid）、删除所有模型、批量测试红/绿行、
// 「有效」过滤复选框（勾上只显示有效模型）。
import { test, expect } from '@playwright/test';
import { loadPage, setMock, INDEX_URL } from './helpers.js';

// 往 cfg.upstreams 里插一条带模型的供应商，并打开其编辑弹窗。
async function openUpstreamEdit(page, { name = 'UpA', models = ['m1', 'm2', 'm3'], meta } = {}) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name, enabled: true, protocol: 'openai', base_url: 'http://x', api_key: '', models, model_meta: meta || {} }],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_upstream: async () => undefined,
    save_config: async () => undefined,
  });

  // 点供应商名称打开编辑弹窗（编辑场景，isNew=false，深拷贝草稿）。
  await page.locator('.upstream-row .name-text').first().click();
  await expect(page.locator('.modal.upstream-modal')).toBeVisible();
  return page.locator('.modal.upstream-modal');
}

test('手动添加模型：在模型表格输入框回车/点添加后新行出现', async ({ page }) => {
  const modal = await openUpstreamEdit(page, { models: [] });
  const input = modal.locator('.model-input-row input');
  await input.fill('new-model');
  await input.press('Enter');
  await expect(modal.locator('.model-table tbody tr.model-row')).toHaveCount(1);
  await expect(modal.locator('.model-table .cell-input').first()).toHaveValue('new-model');
});

test('关键词过滤：只显示命中行，非命中行 display none', async ({ page }) => {
  const modal = await openUpstreamEdit(page, { models: ['alpha-model', 'beta-model', 'gamma-model'] });
  const filter = modal.locator('.model-toolbar .model-filter.inline');
  await filter.fill('beta');
  // 过滤后只剩 beta-model 可见（hidden 行仍在 DOM 里，用 :visible 计数）。
  const visibleRows = modal.locator('.model-table tbody tr.model-row:visible');
  await expect(visibleRows).toHaveCount(1);
  await expect(visibleRows.first().locator('td').first().locator('.cell-input')).toHaveValue('beta-model');
  // 清空过滤恢复。
  await filter.fill('');
  await expect(modal.locator('.model-table tbody tr.model-row')).toHaveCount(3);
});

test('全选仅勾选过滤后可见行：过滤掉的行不被勾选', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{
        name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://x', api_key: '',
        models: ['visible-a', 'visible-b', 'hidden-c'],
        model_meta: { 'hidden-c': { valid: false, alias: null, context_window: null, free: false, multimodal: false, compact: false } }
      }],
      routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true }, update: { url: null, local_dir: null },
    },
    save_upstream: async () => undefined,
    save_config: async () => undefined,
  });
  await page.locator('.upstream-row .name-text').first().click();
  const modal = page.locator('.modal.upstream-modal');
  await expect(modal).toBeVisible();
  const filter = modal.locator('.model-toolbar .model-filter.inline');
  await filter.fill('visible');
  // 现在只剩 visible-a、visible-b 两行可见。
  const visibleRows = modal.locator('.model-table tbody tr.model-row:visible');
  await expect(visibleRows).toHaveCount(2);
  // hidden-c 原始未勾选（valid=false）。
  const hiddenRow = modal.locator('.model-table tbody tr.model-row:not(:visible)').last();
  await expect(hiddenRow.locator('td').nth(3).locator('input')).not.toBeChecked();
  await modal.locator('.model-toolbar button:has-text("全选")').click();
  for (const row of await visibleRows.all()) {
    await expect(row.locator('td').nth(3).locator('input')).toBeChecked(); // valid 列
    await expect(row.locator('td').nth(10).locator('input')).toBeChecked(); // selected 列
  }
  // 清空过滤后，hidden-c 仍未被勾选（全选只碰可见行）。
  await filter.fill('');
  await expect(modal.locator('.model-table tbody tr.model-row')).toHaveCount(3);
  // 表格按名称排序（hidden-c 排最前），按模型名定位 hidden-c 行。
  const allRows = await modal.locator('.model-table tbody tr.model-row').all();
  const rowNames2 = await modal.locator('.model-table tbody tr.model-row td:first-child input').evaluateAll(
    (els) => els.map((e) => e.value)
  );
  await expect(allRows[rowNames2.indexOf('hidden-c')].locator('td').nth(3).locator('input')).not.toBeChecked();
});

test('有效与选中双列同源：勾选有效则选中也勾，取消则两列都取消并加 model-invalid 类', async ({ page }) => {
  const modal = await openUpstreamEdit(page, { models: ['m1'] });
  const row = modal.locator('.model-table tbody tr.model-row').first();
  const validCb = row.locator('td').nth(3).locator('input');
  const selCb = row.locator('td').nth(10).locator('input');
  // 默认都选中。
  await expect(validCb).toBeChecked();
  await expect(selCb).toBeChecked();
  // 取消有效。
  await validCb.uncheck();
  await expect(selCb).not.toBeChecked();
  await expect(row).toHaveClass(/model-invalid/);
  // 再勾选选中列 -> 有效也恢复，类移除。
  await selCb.check();
  await expect(validCb).toBeChecked();
  await expect(row).not.toHaveClass(/model-invalid/);
});

test('删除所有模型：确认后清空表格与 meta', async ({ page }) => {
  const modal = await openUpstreamEdit(page, { models: ['m1', 'm2'] });
  // 页面的 confirm 需显式接受。
  page.on('dialog', (d) => d.accept());
  await modal.locator('.model-toolbar button:has-text("删除所有模型")').click();
  await expect(modal.locator('.model-table tbody tr.model-row')).toHaveCount(0);
  await expect(modal.locator('.model-table tbody td.hint')).toContainText('尚未选择模型');
});

test('批量测试：mock ok 则行绿 + 有效勾上；mock fail 则行红 + 有效取消 + title 带错误', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://x', api_key: '', models: ['ok-m', 'bad-m'], model_meta: {} }],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_upstream: async () => undefined,
    save_config: async () => undefined,
    // test_models 返回数组，对应 upstream.models 逐个结果(带 model 字段,
    // 与后端 server::test_models 契约一致——前端按 r.model 归位)。
    test_models: async (args) => {
      const models = (args && args.upstream && args.upstream.models) || [];
      return models.map((m) => ({ model: m, ok: m === 'ok-m', error: m === 'bad-m' ? '401 Unauthorized' : undefined }));
    },
  });
  await page.locator('.upstream-row .name-text').first().click();
  const modal = page.locator('.modal.upstream-modal');
  await expect(modal).toBeVisible();

  await modal.locator('.model-toolbar button:has-text("批量测试")').click();
  // 等状态栏出现测试完成提示。
  await page.waitForFunction(() => document.getElementById('statusText').textContent.includes('批量测试完成'));

  const rows = modal.locator('.model-table tbody tr.model-row');
  await expect(rows).toHaveCount(2);
  // 表格默认按名称排序（bad-m 在前,ok-m 在后），按模型名求行索引更稳。
  const all = await rows.all();
  const names = await rows.locator('td:first-child input').evaluateAll(
    (els) => els.map((e) => e.value)
  );
  const okRow = all[names.indexOf('ok-m')];
  const badRow = all[names.indexOf('bad-m')];
  // ok-m:行绿 + 有效勾上。
  await expect(okRow).toHaveClass(/model-test-ok/);
  await expect(okRow.locator('td').nth(3).locator('input')).toBeChecked();
  // bad-m:行红 + 有效取消 + title 带错误详情。
  await expect(badRow).toHaveClass(/model-test-fail/);
  await expect(badRow.locator('td').nth(3).locator('input')).not.toBeChecked();
  const failTitle = await badRow.getAttribute('title');
  expect(failTitle).toContain('401');
});

test('批量测试全失败：必须 alert 弹窗带错误详情(状态栏被弹窗遮住,表现为"没反应")', async ({ page }) => {
  // 回归(事故 2026-12-14,复发多次):上游密钥失效时全部模型 401,
  // 编辑弹窗盖着底部状态栏,错误只写状态栏 = 用户看到"点了没反应"。
  // 修复后:全失败必须弹 alert,文案带「0/N 个有效」与首个错误详情。
  const dialogMessages = [];
  let dialogResolved;
  const dialogShown = new Promise((r) => (dialogResolved = r));
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://x', api_key: '', models: ['bad-1', 'bad-2'], model_meta: {} }],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_upstream: async () => undefined,
    save_config: async () => undefined,
    test_models: async (args) => {
      const models = (args && args.upstream && args.upstream.models) || [];
      return models.map((m) => ({ model: m, ok: false, status: 401, error: '401 Unauthorized: invalid api key' }));
    },
  });
  page.on('dialog', async (d) => {
    dialogMessages.push(d.message());
    await d.accept();
    dialogResolved();
  });
  await page.locator('.upstream-row .name-text').first().click();
  const modal = page.locator('.modal.upstream-modal');
  await expect(modal).toBeVisible();
  await modal.locator('.model-toolbar button:has-text("批量测试")').click();
  await dialogShown;
  // 状态栏带错误(红色)。
  await page.waitForFunction(() => document.getElementById('statusText').textContent.includes('0/2 个有效'));
  // 弹窗出现过且带错误详情。
  expect(dialogMessages.length).toBeGreaterThanOrEqual(1);
  expect(dialogMessages[0]).toContain('0/2 个有效');
  expect(dialogMessages[0]).toContain('401 Unauthorized');
});

test('「有效」过滤复选框：勾上只显示有效模型，批量测试判死的行即时隐藏', async ({ page }) => {
  // 批量测试把 bad-m 判死 → 勾「有效」过滤 → bad-m 消失、ok-m 保留;
  // 取消勾选 → bad-m 回来(配置不动)。表格里手改「有效」列也即时显隐。
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://x', api_key: '', models: ['ok-m', 'bad-m'], model_meta: {} }],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_upstream: async () => undefined,
    save_config: async () => undefined,
    test_models: async (args) => {
      const models = (args && args.upstream && args.upstream.models) || [];
      return models.map((m) => ({ model: m, ok: m === 'ok-m', error: m === 'bad-m' ? '401 Unauthorized' : undefined }));
    },
  });
  page.on('dialog', (d) => d.accept());
  await page.locator('.upstream-row .name-text').first().click();
  const modal = page.locator('.modal.upstream-modal');
  await expect(modal).toBeVisible();
  const rows = modal.locator('.model-table tbody tr.model-row');
  await expect(rows).toHaveCount(2);

  // 批量测试:ok-m 有效、bad-m 判死。
  await modal.locator('.model-toolbar button:has-text("批量测试")').click();
  await page.waitForFunction(() => document.getElementById('statusText').textContent.includes('批量测试完成'));

  // 勾「有效」过滤复选框 → 只有 ok-m 可见。
  const validFilter = modal.locator('.model-toolbar .valid-filter input');
  await validFilter.check();
  await expect(rows).toHaveCount(2); // DOM 行不删,只是隐藏
  const visibleNames = async () => {
    const out = [];
    for (const r of await rows.all()) {
      if ((await r.evaluate((el) => el.style.display)) !== 'none') {
        out.push(await r.locator('td:first-child input').inputValue());
      }
    }
    return out;
  };
  expect(await visibleNames()).toEqual(['ok-m']);

  // 取消勾选 → bad-m 回来。
  await validFilter.uncheck();
  expect((await visibleNames()).sort()).toEqual(['bad-m', 'ok-m']);

  // 过滤开着时手改「有效」列:取消 ok-m 的有效 → 该行也隐藏。
  await validFilter.check();
  const all = await rows.all();
  const names = await rows.locator('td:first-child input').evaluateAll(
    (els) => els.map((e) => e.value)
  );
  const okRow = all[names.indexOf('ok-m')];
  await okRow.locator('td').nth(3).locator('input').uncheck();
  expect(await visibleNames()).toEqual([]);
});

test('供应商表单布局：名称独占首行，协议在密钥之后（名称→地址→密钥→协议）', async ({ page }) => {
  const modal = await openUpstreamEdit(page, { name: 'UpA', models: [] });
  const labels = modal.locator('.form-grid .field:not(.full-row) > label');
  const texts = await labels.allTextContents();
  // 前三个可见字段:地址 → 密钥 → 协议(名称独占首行不计入顺序比较)。
  expect(texts.slice(0, 3)).toEqual(['地址', '密钥', '协议']);
  // 名称行在最顶部且占满整行。
  const nameField = modal.locator('.form-grid .field.full-row').first();
  await expect(nameField.locator('label')).toHaveText('名称');
  await expect(nameField.locator('input')).toHaveValue('UpA');
  // 名称输入会写入草稿:改名后保存,save_upstream 收到新名。
  await page.evaluate(() => {
    window.__TAURI_MOCK__.save_upstream = async (args) => {
      window.__LAST_SAVE_UPSTREAM__ = args && args.upstream;
    };
  });
  await nameField.locator('input').fill('Renamed');
  await modal.locator('.modal-foot button:has-text("保存")').click();
  await page.waitForFunction(() => document.getElementById('statusText').textContent.length > 0);
  const saved = await page.evaluate(() => window.__LAST_SAVE_UPSTREAM__ || null);
  expect(saved && saved.name).toBe('Renamed');
});

test('批量测试两轮并行：有效性 + 图片测试同时发起(串行实现的总时长是两轮之和,会超时)', async ({ page }) => {
  // 回归(事故 2026-12-14):并发化后用户反馈"比串行批量测试还慢"。
  // 前端此前先 await 有效性整批、再 await 图片整批,总时长 = 两轮之和;
  // 修复后 Promise.all 并行。两个 mock 各 sleep 1200ms,若串行总时长 >2s,
  // 本测试默认超时(Playwright action 超时 5s?整体 30s)会挂——用计时断言更直观。
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://x', api_key: '', models: ['m1', 'm2'], model_meta: {} }],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_upstream: async () => undefined,
    save_config: async () => undefined,
    test_models: async (args) => {
      const models = (args && args.upstream && args.upstream.models) || [];
      await new Promise((r) => setTimeout(r, 1200));
      return models.map((m) => ({ model: m, ok: true }));
    },
    test_models_image: async (args) => {
      const models = (args && args.upstream && args.upstream.models) || [];
      await new Promise((r) => setTimeout(r, 1200));
      return models.map((m) => ({ model: m, ok: m === 'm1' }));
    },
  });
  await page.locator('.upstream-row .name-text').first().click();
  const modal = page.locator('.modal.upstream-modal');
  await expect(modal).toBeVisible();

  // 记录两个 invoke 的发起时间:并行则间隔接近 0,串行则间隔 ≥1200ms。
  await page.evaluate(() => {
    window.__INVOKE_TIMES__ = [];
    for (const cmd of ['test_models', 'test_models_image']) {
      const orig = window.__TAURI_MOCK__[cmd];
      window.__TAURI_MOCK__[cmd] = async (args) => {
        window.__INVOKE_TIMES__.push({ cmd, at: Date.now() });
        return orig(args);
      };
    }
  });
  await modal.locator('.model-toolbar button:has-text("批量测试")').click();
  await page.waitForFunction(() => document.getElementById('statusText').textContent.includes('批量测试完成'));
  const times = await page.evaluate(() => window.__INVOKE_TIMES__);
  expect(times.map((x) => x.cmd).sort()).toEqual(['test_models', 'test_models_image']);
  const gap = Math.abs(times[0].at - times[1].at);
  // 串行实现里第二次发起要等第一轮完成(1200ms),并行实现间隔应在几十 ms 内。
  expect(gap).toBeLessThan(600);

  // 两轮结果都正确落列:m1 全绿,m2 有效但图片列未勾。
  const rows = modal.locator('.model-table tbody tr.model-row');
  const all = await rows.all();
  const names = await rows.locator('td:first-child input').evaluateAll((els) => els.map((e) => e.value));
  const m1 = all[names.indexOf('m1')];
  const m2 = all[names.indexOf('m2')];
  await expect(m1).toHaveClass(/model-test-ok/);
  await expect(m1).toHaveClass(/model-test-image-ok/);
  await expect(m1.locator('td').nth(7).locator('input')).toBeChecked();
  await expect(m2).toHaveClass(/model-test-ok/);
  await expect(m2).toHaveClass(/model-test-image-fail/);
  await expect(m2.locator('td').nth(7).locator('input')).not.toBeChecked();
});
