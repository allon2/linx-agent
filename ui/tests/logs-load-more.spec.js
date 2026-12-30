// 日志页「加载更多」:2026-12-18 起请求列表默认只显示内存保留的日志
// (get_logs 不再自动回退文件日志尾),列表底部「加载更多」按钮按需从
// 文件日志读 10 条更早的(get_file_logs_before)放到列表最下面;
// 数据按时间倒序渲染(最新在最上),加载的旧数据在底部;
// 文件读尽(返回不足 10 条)按钮收起;「清空」重置分页状态。
//
// **数据顺序(与真实后端一致)**:内存环 list.push 尾追 = get_logs 返回
// **旧→新**;渲染 shown.slice().reverse() = 时间倒序。mock 必须照此语义,
// 否则测的是不存在的排序(此前 mock 写成新→旧,排序 bug 没测出来)。
//
// 注意:setMock 的函数值经 toString + 页内 eval 还原,**拿不到 spec 模块
// 作用域**(helpers.js 注释)——mock 函数体必须自包含,时间基准与造行
// 逻辑在函数体里现算,跨页共享的计数放 window.*。
import { test, expect } from '@playwright/test';
import { loadPage, setMock } from './helpers.js';

// 内存日志 10 条,旧→新(push 追加语义):mem-9 最旧 … mem-0 最新。
function memLogs(n) {
  const BASE = Math.floor(Date.now() / 1000);
  const arr = [];
  for (let i = 0; i < n; i++) {
    // i = 0 最旧(B-n),i = n-1 最新(B-1)。
    arr.push({
      time: 't' + (BASE - n + i),
      client: 'claude-code',
      model: 'gpt-mem-' + (n - 1 - i),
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

test('加载更多:默认只显内存日志,点击从文件读10条放最下面', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async (args) => {
      // 函数体自包含(页内 eval 还原,拿不到 spec 作用域)。
      // 返回新→旧(后端语义):file-0 最新(比内存最旧 mem-9 还旧 1 秒)…
      // file-9 最旧。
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
  // 时间倒序:mem-0(最新)在表头,mem-9(最旧)在表尾。
  let models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  expect(models[0]).toBe('gpt-mem-0');
  expect(models[9]).toBe('gpt-mem-9');
  // 「加载更多」按钮可见,点击。
  const btn = page.locator('.logs-load-more button');
  await expect(btn).toBeVisible();
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(20);
  // 加载的数据在**最下面**,时间倒序整体保持:
  // [mem-0..mem-9(新→旧), file-0..file-9(新→旧)]。
  models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  expect(models[0]).toBe('gpt-mem-0');
  expect(models[9]).toBe('gpt-mem-9');
  expect(models[10]).toBe('gpt-file-0');
  expect(models[19]).toBe('gpt-file-9');
  // 后端调用参数:before = 当前显示最旧一条(mem-9)的时间,count = 50
  // (2026-12-24 起一批从 10 条提到 50 条)。
  const calls = await page.evaluate(() => window.__CALLS__);
  expect(calls.length).toBe(1);
  const B = Math.floor(Date.now() / 1000);
  expect(calls[0].before).toBeGreaterThan(B - 30); // mem-9 ≈ 现在-9 秒
  expect(calls[0].before).toBeLessThan(B);
  expect(calls[0].count).toBe(50);
});

test('加载更多:第二次点击拼第二批,返回不足50条按钮收起', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async () => {
      // 函数体自包含;第 1 次返回 50 条(file-0..49),第 2 次返回 3 条
      // (file-60..62,更旧,读尽)。都按后端语义新→旧返回。
      // 2026-12-24 起一批 50 条,不足 50 = 文件读尽、按钮收起。
      window.__CALL2__ = (window.__CALL2__ || 0) + 1;
      const B = Math.floor(Date.now() / 1000);
      const first = window.__CALL2__ === 1;
      const n = first ? 50 : 3;
      const off = first ? 0 : 60;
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
  await expect(page.locator('#logsList tbody tr')).toHaveCount(60);
  // 第二批:3 条(不足 50)→ 拼到最下面 + 按钮收起。
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(63);
  await expect(page.locator('.logs-load-more')).toHaveCount(0);
  const models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  // 时间倒序:mem-0 最新在表头;第二批(最旧)在表尾,file-62 最旧在最后一行。
  expect(models[0]).toBe('gpt-mem-0');
  expect(models[60]).toBe('gpt-file-60');
  expect(models[62]).toBe('gpt-file-62');
});

test('清空日志:重置分页状态,重新点加载还能读文件', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    // 页内 eval 还原:处理函数体自包含(内联 memLogs 语义,旧→新)。
    get_logs: async () => {
      if (window.__CLEARED__) return [];
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 10; i++) {
        arr.push({
          time: 't' + (B - 10 + i),
          client: 'claude-code',
          model: 'gpt-mem-' + (9 - i),
          upstream: 'up',
          status: 200,
          mode: 'forward',
        });
      }
      return arr;
    },
    get_file_logs_before: async () => {
      // 函数体自包含:每次都返回 50 条(满批,不读尽),新→旧。
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 50; i++) {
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
  await expect(page.locator('#logsList tbody tr')).toHaveCount(60);
  // 清空:内存 + 已加载的文件条目都清掉。
  await page.locator('#clearLogsBtn').click();
  await expect(page.locator('#logsList')).toContainText('暂无请求');
  // 内存模拟清空后(get_logs 返回空)。
  await setMock(page, { get_logs: [] });
  await page.waitForTimeout(100);
  // 再点加载:又能读到文件(分页状态重置,按钮回来了)。
  await expect(page.locator('.logs-load-more button')).toBeVisible();
});

// 读尽反馈(2026-12-18):文件里没有更早记录时按钮消失要有原因提示——
// 真实场景:内存环 500 条的第一条恰好是文件第二行,文件里比它更旧的只有
// 一行无 time 的 config_reload,点「加载更多」返回 0 条,按钮无声消失像坏了。
test('读尽:返回 0 条时按钮消失并提示"没有更早的记录"', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async () => [],
  });
  await openLogs(page);
  const btn = page.locator('.logs-load-more button');
  await btn.click();
  // 按钮消失 + 状态栏给原因。
  await expect(page.locator('.logs-load-more')).toHaveCount(0);
  await expect(page.locator('#statusText')).toContainText('没有更早的记录');
});

test('读尽:返回不足 50 条时加载进列表并提示"已加载到最早"', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async () => {
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 4; i++) {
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
  const btn = page.locator('.logs-load-more button');
  await btn.click();
  await expect(page.locator('#logsList tbody tr')).toHaveCount(14);
  await expect(page.locator('.logs-load-more')).toHaveCount(0);
  await expect(page.locator('#statusText')).toContainText('已加载到最早');
});

// 异步反馈(2026-12-18):点击后按钮立即变「加载中…」并禁用(后端扫描
// 大文件要几秒,没有 loading 态用户以为假死、连点重复请求);收到结果恢复。
test('点击加载:按钮先变加载中并禁用,完成后恢复', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(10) });
  await setMock(page, {
    get_logs: memLogs(10),
    get_file_logs_before: async () => {
      // 模拟慢后端:600ms 后才返回(新→旧 50 条,2026-12-24 起一批 50)。
      await new Promise((r) => setTimeout(r, 600));
      const B = Math.floor(Date.now() / 1000);
      const arr = [];
      for (let i = 0; i < 50; i++) {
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
  const btn = page.locator('.logs-load-more button');
  await btn.click();
  // 立即(不等待 invoke 返回):加载中 + disabled。
  await expect(btn).toHaveText('加载中…');
  await expect(btn).toBeDisabled();
  // 完成后:恢复文案与可用,数据进列表。
  await expect(page.locator('#logsList tbody tr')).toHaveCount(60, { timeout: 5000 });
  await expect(btn).toHaveText('加载更多');
  await expect(btn).toBeEnabled();
});
