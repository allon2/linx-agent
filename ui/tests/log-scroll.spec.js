// 日志页滚动稳定性:refreshLogs 每 3 秒全量重建列表,清空瞬间滚动容器
// (.content)的 scrollTop 被浏览器钳回 0,表现为"往下滚动会弹回最上面"。
// 修复:重建前记住视口顶部第一行(按「距底部序号」锚定,新日志插在列表
// 最前不影响旧行序号),重建后把该行滚回原视口位置。
import { test, expect } from '@playwright/test';
import { loadPage, setMock } from './helpers.js';

// 时间基准(模块加载时的 unix 秒):makeLogs(n) 生成的第 i 条(0=最新)
// time = BASE - i、model = gpt-test-i。因此 makeLogs(90) 的后 80 条与
// makeLogs(80) 完全一致,前 10 条是"新到达"的日志。
const BASE = Math.floor(Date.now() / 1000);
function makeLogs(n) {
  const arr = [];
  for (let i = 0; i < n; i++) {
    arr.push({
      time: 't' + (BASE - i),
      client: 'claude-code',
      model: 'gpt-test-' + i,
      upstream: 'up-' + i,
      status: 200,
      mode: 'forward',
    });
  }
  return arr;
}

// 打开日志页并等表格渲染完成。
async function openLogs(page) {
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
}

// 读视口(.content)顶部第一行的模型名(表格第 3 列)与其相对视口顶的偏移。
function topVisibleRow(page) {
  return page.evaluate(() => {
    const sc = document.querySelector('.content');
    const scRect = sc.getBoundingClientRect();
    for (const tr of document.querySelectorAll('#logsList tbody tr')) {
      if (tr.getBoundingClientRect().bottom >= scRect.top) {
        return { model: tr.children[2].textContent, offset: tr.getBoundingClientRect().top - scRect.top };
      }
    }
    return null;
  });
}

test.beforeEach(async ({ page }) => {
  await loadPage(page, { get_logs: makeLogs(80) });
});

test('日志页往下滚动后刷新(列表重建)不弹回顶部', async ({ page }) => {
  await openLogs(page);
  const content = page.locator('.content');

  // 往下滚动到中部并确认生效。
  await page.evaluate(() => { document.querySelector('.content').scrollTop = 800; });
  await expect(content).toHaveJSProperty('scrollTop', 800);

  // 重新点日志页签触发 refreshLogs(与定时刷新同一入口),列表全量重建。
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logCount')).toHaveText('80 条');

  // 滚动位置应保持(±30px 容差),而不是被钳回 0。
  const st = await content.evaluate((e) => e.scrollTop);
  expect(Math.abs(st - 800)).toBeLessThan(30);
});

test('刷新时有新日志插到列表顶部:旧内容的视口位置保持不动', async ({ page }) => {
  await openLogs(page);
  await page.evaluate(() => { document.querySelector('.content').scrollTop = 800; });

  const before = await topVisibleRow(page);
  expect(before).not.toBeNull();

  // 追加 10 条新日志(渲染在最前)后触发刷新。
  await setMock(page, { get_logs: makeLogs(90) });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logCount')).toHaveText('90 条');

  // 同一行内容应仍在视口顶部附近(±30px),内容不跳动。
  const after = await topVisibleRow(page);
  expect(after).not.toBeNull();
  expect(after.model).toBe(before.model);
  expect(Math.abs(after.offset - before.offset)).toBeLessThan(30);
});

test('停在顶部时刷新:不强行恢复,新日志自然可见', async ({ page }) => {
  await openLogs(page);
  // 不滚动(scrollTop = 0),刷新后仍在顶部。
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logCount')).toHaveText('80 条');
  await expect(page.locator('.content')).toHaveJSProperty('scrollTop', 0);
});
