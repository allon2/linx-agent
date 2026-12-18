// 日志页「加载更多」:2026-12-18 起请求列表默认只显示内存保留的日志
// (get_logs 不再自动回退文件日志尾),列表底部「加载更多」按钮按需从
// 文件日志读 10 条更早的(get_file_logs_before)prepend 到旧端;
// 文件读尽(返回不足 10 条)按钮收起;「清空」重置分页状态。
//
// 注意:setMock 的函数值经 toString + 页内 eval 还原,**拿不到 spec 模块
// 作用域**(helpers.js 注释)——mock 函数体必须自包含,时间基准与造行
// 逻辑在函数体里现算,跨页共享的计数放 window.*。
import { test, expect } from '@playwright/test';
import { loadPage, setMock } from './helpers.js';

// 内存日志:10 条(列表默认就这么多)。BASE 用 Date.now()/1000 取整,
// 与页内 eval 的 mock 函数体各自现算——同一测试内秒级一致即可。
function memLogs(n) {
  const BASE = Math.floor(Date.now() / 1000);
  const arr = [];
  for (let i = 0; i < n; i++) {
    arr.push({
      time: 't' + (BASE - i),
      client: 'claude-code',
      model: 'gpt-mem-' + i,
      upstream: 'up',
      status: 200,
      mode: 'forward',
    });
  }
  return arr;
}

async function openLogs(page) {
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
}

test('加载更多:默认只显内存日志,点击从文件读10条拼在旧端', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async (args) => {
      // 函数体自包含(页内 eval 还原,拿不到 spec 作用域)。
      window.__CALLS__ = window.__CALLS__ || [];
      window.__CALLS__.push(args);
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 10; i++) {
        arr.push({
          time: 't' + (B - 100 - i),
          client: 'claude-code',
          model: 'gpt-file-' + i,
          upstream: 'up',
          status: 200,
          mode: 'forward',
        });
      }
      return arr;
    },
  });
  await openLogs(page);
  // 默认只显内存 10 条,无文件日志条目。
  await expect(page.locator('#logsList tbody tr')).toHaveCount(10);
  await expect(page.locator('#logsList')).toContainText('gpt-mem-9');
  await expect(page.locator('#logsList')).not.toContainText('gpt-file');
  // 「加载更多」按钮可见,点击。
  const btn = page.locator('.logs-load-more button');
  await expect(btn).toBeVisible();
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(20);
  // all(新→旧) = mem-0..mem-9 + file-0..file-9;渲染 = all.reverse()(旧在
  // 表头)→ [file-9..file-0, mem-9..mem-0]。
  const models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  expect(models[0]).toBe('gpt-file-9');
  expect(models[9]).toBe('gpt-file-0');
  expect(models[10]).toBe('gpt-mem-9');
  expect(models[19]).toBe('gpt-mem-0');
  // 后端调用参数:before = 内存最旧一条的时间,count = 10。
  const calls = await page.evaluate(() => window.__CALLS__);
  expect(calls.length).toBe(1);
  const B = Math.floor(Date.now() / 1000);
  expect(calls[0].before).toBeGreaterThan(B - 30); // 内存最旧 ≈ 现在-9 秒
  expect(calls[0].before).toBeLessThan(B);
  expect(calls[0].count).toBe(10);
});

test('加载更多:第二次点击拼第二批,返回不足10条按钮收起', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async () => {
      // 函数体自包含;第 1 次返回 10 条,第 2 次返回 3 条(读尽)。
      window.__CALL2__ = (window.__CALL2__ || 0) + 1;
      const B = Math.floor(Date.now() / 1000);
      const first = window.__CALL2__ === 1;
      const n = first ? 10 : 3;
      const off = first ? 0 : 20;
      const arr = [];
      for (let i = 0; i < n; i++) {
        arr.push({
          time: 't' + (B - 100 - off - i),
          client: 'claude-code',
          model: 'gpt-file-' + (off + i),
          upstream: 'up',
          status: 200,
          mode: 'forward',
        });
      }
      return arr;
    },
  });
  await openLogs(page);
  const btn = page.locator('.logs-load-more button');
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(20);
  // 第二批:3 条(不足 10)→ 拼进去 + 按钮收起。
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(23);
  await expect(page.locator('.logs-load-more')).toHaveCount(0);
  const models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  // all(新→旧) = mem + file批1(10条) + file批2(3条);渲染 reverse →
  // 批2(最旧)在表头:[file-22, file-21, file-20, file-9, ...]。
  expect(models[0]).toBe('gpt-file-22');
  expect(models[2]).toBe('gpt-file-20');
});

test('清空日志:重置分页状态,重新点加载还能读文件', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    // 页内 eval 还原:处理函数体自包含(内联 memLogs)。
    get_logs: async () => {
      if (window.__CLEARED__) return [];
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 10; i++) {
        arr.push({
          time: 't' + (B - i),
          client: 'claude-code',
          model: 'gpt-mem-' + i,
          upstream: 'up',
          status: 200,
          mode: 'forward',
        });
      }
      return arr;
    },
    get_file_logs_before: async () => {
      // 函数体自包含:每次都返回 10 条(不读尽)。
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 10; i++) {
        arr.push({
          time: 't' + (B - 100 - i),
          client: 'claude-code',
          model: 'gpt-file-' + i,
          upstream: 'up',
          status: 200,
          mode: 'forward',
        });
      }
      return arr;
    },
    clear_logs: async () => {
      window.__CLEARED__ = true;
      return undefined;
    },
  });
  await openLogs(page);
  const btn = page.locator('.logs-load-more button');
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(20);
  // 清空:内存 + 已加载的文件条目都清掉。
  await page.locator('#clearLogsBtn').click();
  await expect(page.locator('#logsList')).toContainText('暂无请求');
  // 内存模拟清空后(get_logs 返回空)。
  await setMock(page, { get_logs: [] });
  await page.waitForTimeout(100);
  // 再点加载:又能读到文件(分页状态重置,按钮回来了)。
  await expect(page.locator('.logs-load-more button')).toBeVisible();
});
