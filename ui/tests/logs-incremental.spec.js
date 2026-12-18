// 日志增量轮询(2026-12-18):3 秒轮询改走 get_logs_since(afterSeq) 只拉
// 新条目,IPC 体积从"整环克隆"(log_bodies 开着时 500 条 × 数百 KB)降到
// KB 级。前端 logsCache 维护 (entries 旧→新, lastSeq, firstSeq):
//   - 首次/logsCache 为 null:全量 get_logs(旧行为,兼容只 mock get_logs
//     的既有用例)——注意首次成功后**不建缓存**(只有 get_logs_since 成功
//     过才建,否则 mock 场景下轮询会拿不到数据)。
//     等等——首次就走 get_logs_since(0) 建缓存?不:前端约定全量路径调
//     get_logs(不建缓存),增量路径调 get_logs_since。真实后端两个命令都在,
//     首帧之后 3 秒轮询第一次调 get_logs_since(0) 拿全量+序号,建缓存。
//   - 有缓存:增量拉新,无过滤时增量 DOM(新行插表头),旧行不动;
//   - first_seq 前进(后端挤出了基准)= 缓存作废,下次全量重拉;
//   - get_logs_since 返回 null(测试 mock 缺 handler):回退全量路径。
//
// mock 函数体必须自包含(页内 eval 还原,拿不到 spec 模块作用域)。
// **数据顺序与真实后端一致**:get_logs / entries 都返回旧→新(push 尾追)。
import { test, expect } from '@playwright/test';
import { loadPage, setMock } from './helpers.js';

// 内存日志 n 条,旧→新(push 追加语义):i=0 最旧。
function memLogs(n, tag) {
  const BASE = Math.floor(Date.now() / 1000);
  const arr = [];
  for (let i = 0; i < n; i++) {
    arr.push({
      time: 't' + (BASE - n + i),
      client: 'claude-code',
      model: 'gpt-' + (tag || 'mem') + '-' + (n - 1 - i),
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

test('增量轮询:首次全量建缓存,新日志只增量插表头,旧行不动', async ({ page }) => {
  // 全量源(get_logs)+ 增量源(get_logs_since),序号水位共享。
  await loadPage(page, { get_logs: memLogs(5) });
  await setMock(page, {
    get_logs: memLogs(5),
    // 后端语义:entries = seq > afterSeq 的条目(旧→新),last_seq/first_seq
    // 为环水位。mock 里窗口滑动:每次轮询"新到"2 条,seq 递增。
    get_logs_since: async (args) => {
      const after = args.afterSeq || 0;
      const state = (window.__RING__ = window.__RING__ || {
        seq: 0,
        entries: [],
      });
      // 初始化环 = 全量 5 条(seq 1..5)。用 get_logs 的数据语义现造。
      if (state.entries.length === 0) {
        const B = Math.floor(Date.now() / 1000);
        for (let i = 0; i < 5; i++) {
          state.seq += 1;
          state.entries.push({
            seq: state.seq,
            time: 't' + (B - 5 + i),
            client: 'claude-code',
            model: 'gpt-mem-' + (5 - 1 - i),
            upstream: 'up',
            status: 200,
            mode: 'forward',
          });
        }
      }
      // 每次调用追加 2 条"新日志"(除第一次:第一次只是建缓存)。
      state.calls = (state.calls || 0) + 1;
      if (state.calls > 1) {
        const B = Math.floor(Date.now() / 1000);
        for (let i = 0; i < 2; i++) {
          state.seq += 1;
          const idx = state.seq - 6; // 0, 1, 2, ...
          state.entries.push({
            seq: state.seq,
            time: 't' + (B + state.calls) ,
            client: 'claude-code',
            model: 'gpt-new-' + idx,
            upstream: 'up',
            status: 200,
            mode: 'forward',
          });
        }
      }
      // 环容量 5:挤出头部(与后端 keep_lines 对齐)。
      while (state.entries.length > 5) state.entries.shift();
      const firstSeq = state.entries.length ? state.entries[0].seq : 0;
      return {
        entries: state.entries.filter((e) => e.seq > after).map(({ seq, ...e }) => e),
        last_seq: state.seq,
        first_seq: firstSeq,
      };
    },
  });
  await openLogs(page);
  // 全量首帧:5 条内存日志(时间倒序,最新在表头)。
  let models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  expect(models).toEqual(['gpt-mem-0', 'gpt-mem-1', 'gpt-mem-2', 'gpt-mem-3', 'gpt-mem-4']);
  // 等 3 秒轮询 tick:第一次 get_logs_since(0) 建缓存;第二条起每轮 +2 条
  // 新日志(gpt-new-N)增量插表头——3.4s 窗口里可能已跑到第 2 轮,断言
  // 「mem 5 条原样保留」而不是"没有新行"。
  await page.waitForTimeout(3400);
  models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  expect(models.slice(-5)).toEqual(['gpt-mem-0', 'gpt-mem-1', 'gpt-mem-2', 'gpt-mem-3', 'gpt-mem-4']);
  // 增量插入不动旧行:mem 之外的新行都是 gpt-new-*。
  for (const m of models.slice(0, -5)) expect(m).toMatch(/^gpt-new-/);
  // 最后一个 tick 后:最新一行是 gpt-new-*(插表头,旧行原样保留)。
  await expect(page.locator('#logsList tbody tr td:nth-child(3)').first()).toHaveText(/^gpt-new-/, { timeout: 8000 });
  models = await page.locator('#logsList tbody tr td:nth-child(3)').allTextContents();
  // 时间倒序(新→旧):新行都在前面,mem 5 条顺序不变地压在尾部。
  expect(models.slice(-5)).toEqual(['gpt-mem-0', 'gpt-mem-1', 'gpt-mem-2', 'gpt-mem-3', 'gpt-mem-4']);
  expect(models[0]).toMatch(/^gpt-new-/);
  expect(models.length).toBeGreaterThan(5);
});

test('增量轮询:mock 缺 get_logs_since 时回退全量,旧行为不变', async ({ page }) => {
  await loadPage(page, { get_logs: memLogs(5) });
  await setMock(page, {
    get_logs: memLogs(5),
    // 不给 get_logs_since:轮询每轮都全量重建(与旧版一致)。
  });
  await openLogs(page);
  await expect(page.locator('#logsList tbody tr')).toHaveCount(5);
  await expect(page.locator('#logCount')).toHaveText('5 条');
  // 轮询照常工作(全量路径),换数据源后 3 秒内生效。
  await setMock(page, { get_logs: memLogs(7, 'alt') });
  await expect(page.locator('#logsList tbody tr')).toHaveCount(7, { timeout: 8000 });
});
