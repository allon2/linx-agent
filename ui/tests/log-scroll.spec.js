// 日志页滚动稳定性:refreshLogs 每 3 秒全量重建列表,清空瞬间滚动容器
// (.content)的 scrollTop 被浏览器钳回 0,表现为"往下滚动会弹回最上面"。
// 修复:重建前记住视口顶部第一行(按「距底部序号」锚定,新日志插在列表
// 最前不影响旧行序号),重建后把该行滚回原视口位置。
//
// **显示窗口注意**(2026-12-24 起切进日志页只渲染最新 10 条):滚动测试
// 必须先把窗口扩到能容纳全部行——点「加载更多」就地扩窗(不碰文件,每批
// +50),或直接在 mock 的 get_file_logs_before 兜底([])下反复点扩窗。
// 80 行要点 2 次(10 → 60 → 110)。扩窗重建走 captureLogAnchorAndRerender
// 同样带滚动锚,锚定行为与轮询重建一致。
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
      route: 'r1',
    });
  }
  return arr;
}

// 打开日志页并等表格渲染完成;把显示窗口扩到 ≥ rows 条
// (点「加载更多」就地扩窗,每批 +50;mock 无文件日志,读尽不会误触发)。
async function openLogsExpanded(page, rows) {
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
  for (let cap = 10; cap < rows; cap += 50) {
    await page.locator('.logs-load-more button').click();
  }
  await expect(page.locator('#logsList tbody tr')).toHaveCount(rows);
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
  await openLogsExpanded(page, 80);
  const content = page.locator('.content');

  // 往下滚动到中部并确认生效。
  await page.evaluate(() => { document.querySelector('.content').scrollTop = 800; });
  await expect(content).toHaveJSProperty('scrollTop', 800);

  // 触发一次全量重建:**不切页签**(切页会重置显示窗口到 10 条)、**不过滤**
  // (过滤后只剩 11 行,内容塌短,滚动位置必然钳 0,测不了锚定)。用路由
  // 下拉触发:全部行 route=r1,选中 r1 → 渲染签名变 → 轮询整表重建
  // (带滚动锚)→ 行集不变 → 位置应保持;切回「全部路由」再重建一次。
  await page.evaluate(() => {
    const sel = document.getElementById('logsRouteFilter');
    const opt = document.createElement('option');
    opt.value = 'r1';
    opt.textContent = 'r1';
    sel.append(opt);
    sel.value = 'r1';
  });
  // 等 3 秒轮询吃进 routePick 并重建(签名变;行数不变)。
  await page.waitForFunction(() => {
    const sc = document.querySelector('.content');
    return Math.abs(sc.scrollTop - 800) < 30 || Date.now() > (window.__T0 || 0) + 7000;
  }, null, { timeout: 9000 }).catch(() => {});
  await page.evaluate(() => { window.__T0 = Date.now(); });
  const st1 = await content.evaluate((e) => e.scrollTop);
  expect(Math.abs(st1 - 800)).toBeLessThan(30);
  await page.evaluate(() => {
    const sel = document.getElementById('logsRouteFilter');
    sel.value = '';
  });
  await expect(page.locator('#logCount')).toHaveText('80 条', { timeout: 8000 });

  // 滚动位置应保持(±30px 容差),而不是被钳回 0。
  const st = await content.evaluate((e) => e.scrollTop);
  expect(Math.abs(st - 800)).toBeLessThan(30);
});

test('刷新时有新日志插到列表顶部:旧内容的视口位置保持不动', async ({ page }) => {
  await openLogsExpanded(page, 80);
  await page.evaluate(() => { document.querySelector('.content').scrollTop = 800; });

  const before = await topVisibleRow(page);
  expect(before).not.toBeNull();

  // 追加 10 条新日志(渲染在最前)后等 3 秒轮询触发刷新——同样不切页签,
  // 显示窗口保持 80 条,新条目插表头、锚定恢复旧行视口位置。
  await setMock(page, { get_logs: makeLogs(90) });
  await expect(page.locator('#logCount')).toHaveText('90 条', { timeout: 8000 });

  // 同一行内容应仍在视口顶部附近(±30px),内容不跳动。
  const after = await topVisibleRow(page);
  expect(after).not.toBeNull();
  expect(after.model).toBe(before.model);
  expect(Math.abs(after.offset - before.offset)).toBeLessThan(30);
});

test('停在顶部时刷新:不强行恢复,新日志自然可见', async ({ page }) => {
  // 不扩窗(10 条窗口即可——本测试只关心"没滚动就保持 0",扩窗时点按钮
  // 会把页面滚到底部,反而破坏"顶部"前提)。
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
  // 路由筛选切换触发两次重建,顶部应保持 scrollTop 0(锚定只恢复非零滚动)。
  await page.evaluate(() => {
    const sel = document.getElementById('logsRouteFilter');
    const opt = document.createElement('option');
    opt.value = 'r1';
    opt.textContent = 'r1';
    sel.append(opt);
    sel.value = 'r1';
  });
  await page.waitForTimeout(3500);
  await page.evaluate(() => {
    document.getElementById('logsRouteFilter').value = '';
  });
  await expect(page.locator('#logCount')).toHaveText('80 条', { timeout: 8000 });
  await expect(page.locator('.content')).toHaveJSProperty('scrollTop', 0);
});
