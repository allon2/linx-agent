// 「拉取模型」编排:拉取成功 → **立即弹选择框**,有效性测试转后台,
// 结果落地后就地着色弹窗行;测试慢于应用时不误杀(未测模型默认 valid:true,
// 结果写回草稿 model_meta 纠正)。回归:nvidia 上百模型同步测曾把弹窗卡
// "测试中…"几分钟,用户以为没反应。
// 弹窗为与编辑弹窗同款的 11 列表格(模型|别名|上下文|有效|免费|单价×2|
// 图片|多模态|压缩|选中),列值随应用写入 model_meta。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

const UPSTREAMS = [{
  name: 'nvidia', enabled: true, protocol: 'openai',
  base_url: 'https://integrate.api.nvidia.com/v1', api_key: '', models: [], model_meta: {},
}];

async function setup(page, extra = {}) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: UPSTREAMS,
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
      ...extra,
    },
    save_config: async () => undefined,
    // 保存供应商:捕获草稿(挂 window,供用例断言落盘内容)。
    save_upstream: async (args) => { window.__SAVED_UPSTREAM__ = args; return undefined; },
    ...extra,
  });
  // 打开编辑弹窗。
  await page.locator('.upstream-row .name-text').first().click();
  await expect(page.locator('.modal.upstream-modal')).toBeVisible();
}

// 选择弹窗里按模型名找行:名字在 span.model-name-cell 里,逐格取值比对。
const rowByName = (page, modelName) =>
  page.evaluateHandle((name) => {
    return [...document.querySelectorAll('.model-picker-modal .model-table tbody tr')].find((tr) =>
      tr.querySelector('td .model-name-cell')?.textContent === name
    ) || null;
  }, modelName);

// 应用后编辑弹窗表格里等某行带上 model-invalid 样式(= meta.valid=false)。
async function waitInvalidRow(page, modelName, timeout = 5000) {
  await page.waitForFunction(
    (name) => {
      const trs = [...document.querySelectorAll('.upstream-modal .model-table tbody tr')];
      return trs.some((tr) => {
        const inp = tr.querySelector('input.cell-input');
        return inp && inp.value === name && /model-test-fail|model-invalid/.test(tr.className);
      });
    },
    modelName,
    { timeout },
  );
}

// 拉取慢、测试更慢:弹窗必须在测试结束前就出现(不等 test_models 返回)。
test('拉取后立即弹选择框:测试转后台,弹窗不等 test_models', async ({ page }) => {
  await setup(page, {
    fetch_models: async () => {
      window.__FETCH_AT__ = Date.now();
      return ['m-fast', 'm-slow', 'm-dead'];
    },
    test_models: async (args) => {
      window.__TEST_RESOLVE__ = window.__TEST_RESOLVE__ || [];
      // 挂住不返回:标记已被调用即可,由测试用例稍后手动放行。
      window.__TEST_CALLED__ = true;
      return new Promise((resolve) => { window.__RELEASE_TEST__ = () => resolve([
        { model: 'm-fast', ok: true, status: 200 },
        { model: 'm-slow', ok: true, status: 200 },
        { model: 'm-dead', ok: false, status: 404, error: 'nope' },
      ]); });
    },
  });
  await page.locator('.models-actions button').first().click();
  // 选择弹窗立即出现(test_models 还挂着),表格 11 列、3 行。
  // 行必须是普通 <tr>(不带 flex 的 .model-item,否则 td 错位、与表头对不齐)。
  const picker = page.locator('.modal.model-picker-modal');
  await expect(picker).toBeVisible({ timeout: 3000 });
  await expect(page.locator('.model-picker-modal .model-table thead th')).toHaveCount(11);
  await expect(page.locator('.model-picker-modal .model-table tbody tr.picker-row')).toHaveCount(3);
  await expect(page.locator('.model-picker-modal tbody tr.model-item')).toHaveCount(0);
  // 测试中:行无着色。
  await expect(page.locator('.model-picker-modal tbody tr.picker-row.model-test-ok')).toHaveCount(0);
  await expect(page.locator('.model-picker-modal tbody tr.picker-row.model-test-fail')).toHaveCount(0);
  // 放行测试结果:行就地着色 + 「有效」列同步勾选,不重建弹窗。
  await page.evaluate(() => window.__RELEASE_TEST__());
  await expect(page.locator('.model-picker-modal tbody tr.picker-row.model-test-ok')).toHaveCount(2);
  await expect(page.locator('.model-picker-modal tbody tr.picker-row.model-test-fail')).toHaveCount(1);
  const deadRow = await rowByName(page, 'm-dead');
  const deadValid = await deadRow.evaluate((tr) => tr.querySelectorAll('td.cell-center input[type=checkbox]')[0].checked);
  expect(deadValid).toBe(false);
});

// 测试完成先于「应用」:结果写进 meta.valid(死模型应用后表格里就标无效)。
test('测试完成后应用:meta.valid 按实测值落(死模型不误标有效)', async ({ page }) => {
  await setup(page, {
    fetch_models: async () => ['m-ok', 'm-dead'],
    test_models: async () => [
      { model: 'm-ok', ok: true, status: 200 },
      { model: 'm-dead', ok: false, status: 500, error: 'boom' },
    ],
  });
  await page.locator('.models-actions button').first().click();
  const picker = page.locator('.modal.model-picker-modal');
  await expect(picker).toBeVisible();
  // 等后台测试落地(着色出现)。
  await expect(page.locator('.model-picker-modal tbody tr.picker-row.model-test-fail')).toHaveCount(1);
  await expect(page.locator('.model-picker-modal tbody tr.picker-row.model-test-ok')).toHaveCount(1);
  // 给 m-ok 填别名与输入单价(弹窗内可编辑,应用后落 meta)。
  const okRow = await rowByName(page, 'm-ok');
  await okRow.evaluate((tr) => {
    tr.querySelectorAll('td input.cell-input')[0].value = 'OK公开名'; // 别名列
    tr.querySelectorAll('td input.cell-input')[2].value = '3.5'; // 输入单价列
  });
  // 勾选全部并应用。
  await page.locator('.model-picker-modal .modal-foot button', { hasText: '全选' }).click();
  await page.locator('.model-picker-modal .modal-foot button', { hasText: '应用' }).click();
  await expect(picker).toBeHidden();
  // 编辑弹窗表格(应用后重绘):死模型行带无效样式。
  await waitInvalidRow(page, 'm-dead');
  // 保存:落盘草稿里 m-dead valid=false、m-ok valid=true 且带别名/单价。
  await page.locator('.modal.upstream-modal .modal-foot button', { hasText: '保存' }).click();
  await page.waitForFunction(() => window.__SAVED_UPSTREAM__ !== undefined, null, { timeout: 5000 });
  const saved = await page.evaluate(() => window.__SAVED_UPSTREAM__.upstream);
  expect(saved.model_meta['m-dead'].valid).toBe(false);
  expect(saved.model_meta['m-ok'].valid).toBe(true);
  expect(saved.model_meta['m-ok'].alias).toBe('OK公开名');
  expect(saved.model_meta['m-ok'].input_price).toBe(3.5);
  expect(saved.models).toEqual(expect.arrayContaining(['m-ok', 'm-dead']));
});

// 测试未完成就「应用」:未测模型不误杀(保持默认 valid:true),后台完成后
// 结果写回 model_meta。
test('测试未完成先应用:未测模型默认有效,结果落地后纠正 meta', async ({ page }) => {
  await setup(page, {
    fetch_models: async () => ['m-late-ok', 'm-late-dead'],
    test_models: async () => new Promise((resolve) => { window.__RELEASE_TEST__ = () => resolve([
      { model: 'm-late-ok', ok: true, status: 200 },
      { model: 'm-late-dead', ok: false, status: 403, error: 'x' },
    ]); }),
  });
  await page.locator('.models-actions button').first().click();
  const picker = page.locator('.modal.model-picker-modal');
  await expect(picker).toBeVisible();
  // 不等测试(还挂着),直接全选应用。
  await page.locator('.model-picker-modal .modal-foot button', { hasText: '全选' }).click();
  await page.locator('.model-picker-modal .modal-foot button', { hasText: '应用' }).click();
  await expect(picker).toBeHidden();
  // 应用后弹窗关闭,refreshTestMarks 变空操作(overlay.isConnected=false)——
  // 放行测试不应报错。
  await page.evaluate(() => window.__RELEASE_TEST__());
  // 后台完成写回草稿 meta 并重绘表格(onTested=refreshModelsPicker):
  // m-late-dead 行变无效样式;m-late-ok 保持有效。
  await waitInvalidRow(page, 'm-late-dead');
  await page.waitForFunction(() => {
    const trs = [...document.querySelectorAll('.upstream-modal .model-table tbody tr')];
    const row = trs.find((tr) => tr.querySelector('input.cell-input')?.value === 'm-late-ok');
    return row && !/model-test-fail|model-invalid/.test(row.className);
  }, null, { timeout: 5000 });
  // 保存:纠正后的 meta 落盘(m-late-dead 的 valid=false)。
  await page.locator('.modal.upstream-modal .modal-foot button', { hasText: '保存' }).click();
  await page.waitForFunction(() => window.__SAVED_UPSTREAM__ !== undefined, null, { timeout: 5000 });
  const meta = await page.evaluate(() => window.__SAVED_UPSTREAM__.upstream.model_meta);
  expect(meta['m-late-dead'].valid).toBe(false);
  expect(meta['m-late-ok'].valid).toBe(true);
});

// ---- 表头点击排序 ----
// 弹窗表格 11 列表头全部可点排序:升序 → 降序 → 取消(回拉取顺序)。
// 排序按行内实时值,DOM 重排不动勾选状态;空值(上下文/单价)垫底。
// 顺序断言辅助:当前可见行的模型名序列。
const orderOf = (page) =>
  page.evaluate(() =>
    [...document.querySelectorAll('.model-picker-modal .model-table tbody tr')]
      .filter((tr) => tr.style.display !== 'none')
      .map((tr) => tr.querySelector('.model-name-cell')?.textContent)
  );

test('表头排序:模型名/上下文/勾选列,升-降-取消三轮', async ({ page }) => {
  await setup(page, {
    fetch_models: async () => [
      // 故意乱序 + 上下文长度差异 + 一个空上下文(垫底)。
      { id: 'zeta', context_window: 1000 },
      { id: 'alpha', context_window: 3000 },
      { id: 'mid', context_window: 2000 },
      { id: 'nolen' }, // 无上下文长度
    ],
    test_models: async () => [],
  });
  await page.locator('.models-actions button').first().click();
  const picker = page.locator('.modal.model-picker-modal');
  await expect(picker).toBeVisible();
  await expect(page.locator('.model-picker-modal tbody tr.picker-row')).toHaveCount(4);
  // 拉取顺序。
  expect(await orderOf(page)).toEqual(['zeta', 'alpha', 'mid', 'nolen']);

  // 模型名列:升序。
  await page.locator('.model-picker-modal thead th').nth(0).click();
  expect(await orderOf(page)).toEqual(['alpha', 'mid', 'nolen', 'zeta']);
  await expect(page.locator('.model-picker-modal thead th').nth(0)).toHaveClass(/sort-asc/);
  // 再点:降序。
  await page.locator('.model-picker-modal thead th').nth(0).click();
  expect(await orderOf(page)).toEqual(['zeta', 'nolen', 'mid', 'alpha']);
  await expect(page.locator('.model-picker-modal thead th').nth(0)).toHaveClass(/sort-desc/);
  // 第三点:取消排序,回到拉取顺序。
  await page.locator('.model-picker-modal thead th').nth(0).click();
  expect(await orderOf(page)).toEqual(['zeta', 'alpha', 'mid', 'nolen']);
  await expect(page.locator('.model-picker-modal thead th').nth(0)).not.toHaveClass(/sort-asc|sort-desc/);

  // 上下文长度列(数值):升序把空值(nolen)垫底;降序仍垫底。
  await page.locator('.model-picker-modal thead th').nth(2).click();
  expect(await orderOf(page)).toEqual(['zeta', 'mid', 'alpha', 'nolen']);
  await page.locator('.model-picker-modal thead th').nth(2).click();
  expect(await orderOf(page)).toEqual(['alpha', 'mid', 'zeta', 'nolen']);

  // 勾选列(有效):上一列停在下文降序(alpha, mid, zeta, nolen)。勾 mid 后
  // 升序 = 没勾在前(稳定保序:alpha, zeta, nolen),勾上的 mid 沉底;降序反转。
  const midRow = await rowByName(page, 'mid');
  await midRow.evaluate((tr) => { tr.querySelectorAll('td.cell-center input[type=checkbox]')[0].checked = true; });
  await page.locator('.model-picker-modal thead th').nth(3).click();
  expect(await orderOf(page)).toEqual(['alpha', 'zeta', 'nolen', 'mid']);
  await page.locator('.model-picker-modal thead th').nth(3).click();
  expect(await orderOf(page)).toEqual(['mid', 'alpha', 'zeta', 'nolen']);
});

// 排序 + 过滤叠加:过滤后排序只动可见行,勾选状态不丢。
test('排序与过滤叠加:勾选状态不丢,全选只中可见行', async ({ page }) => {
  await setup(page, {
    fetch_models: async () => ['b-one', 'a-two', 'c-three'],
    test_models: async () => [],
  });
  await page.locator('.models-actions button').first().click();
  const picker = page.locator('.modal.model-picker-modal');
  await expect(picker).toBeVisible();
  // 排序:模型名升序 → a-two, b-one, c-three。
  await page.locator('.model-picker-modal thead th').nth(0).click();
  expect(await orderOf(page)).toEqual(['a-two', 'b-one', 'c-three']);
  // 勾选 a-two(排序后位置第一)。
  const aRow = await rowByName(page, 'a-two');
  await aRow.evaluate((tr) => { tr.querySelector('td:last-child input[type=checkbox]').checked = true; });
  // 过滤 "two":只剩 a-two;全选只中它。
  await page.locator('.model-picker-modal .model-picker-filter-row input').fill('two');
  await page.locator('.model-picker-modal .modal-foot button', { hasText: '全选' }).click();
  // 清过滤并点「选中」列排序:勾选状态不丢——升序没勾在前(a-two 沉底),
  // 降序反转后 a-two 到顶。
  await page.locator('.model-picker-modal .model-picker-filter-row input').fill('');
  await page.locator('.model-picker-modal thead th').nth(10).click();
  expect(await orderOf(page)).toEqual(['b-one', 'c-three', 'a-two']);
  await page.locator('.model-picker-modal thead th').nth(10).click();
  expect(await orderOf(page)).toEqual(['a-two', 'b-one', 'c-three']);
  // 应用后只有 a-two 是新勾选(其余原本就不存在未勾)。
  await page.locator('.model-picker-modal .modal-foot button', { hasText: '应用' }).click();
  await expect(picker).toBeHidden();
  await page.locator('.modal.upstream-modal .modal-foot button', { hasText: '保存' }).click();
  await page.waitForFunction(() => window.__SAVED_UPSTREAM__ !== undefined, null, { timeout: 5000 });
  const saved = await page.evaluate(() => window.__SAVED_UPSTREAM__.upstream);
  expect(saved.models).toEqual(['a-two']);
});
