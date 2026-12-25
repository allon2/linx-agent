// 用量页(按项目)测试:本机 Claude Code 会话转录统计。
//
// 数据源 = 后端命令 get_claude_project_usage(解析 ~/.claude/projects 的
// 转录 jsonl,把 assistant 行 usage 归到 cwd 项目)。前端只渲染返回行:
// 列 = 项目/会话/对话/输入/输出/缓存/推理/估算费用。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

const STATUS = {
  server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
  upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
  routes: [], plugins: [], local_keys: [],
  logging: { retention_days: 10, log_bodies: false, dir: null },
  gui: { start_minimized: true }, update: { url: null, local_dir: null },
};

const MOCK_ROWS = [
  {
    project: 'notes-web', cwd: 'C:\\code\\notes-web',
    sessions: 12, user_turns: 131,
    input_tokens: 3090000, output_tokens: 1800000,
    cache_read_tokens: 20070000, cache_write_tokens: 0,
    thinking_tokens: 771930, cost_usd: 38.18,
  },
  {
    project: 'chan.py', cwd: 'E:\\OpenSource\\books\\czsc_all\\chan.py',
    sessions: 3, user_turns: 45,
    input_tokens: 120000, output_tokens: 9000,
    cache_read_tokens: 30000, cache_write_tokens: 0,
    thinking_tokens: 0, cost_usd: null,
  },
];

async function loadProjects(page, rows) {
  await loadPage(page, {
    get_status: STATUS,
    // 新返回 = {rows, updated};兼容裸数组(mock 简写)。
    get_claude_project_usage: { rows, updated: Math.floor(Date.now() / 1000) },
  });
  await page.locator('button[data-tab="projects"]').click();
}

test('表格渲染:项目行/缩位 token/费用列(无价显示 —)', async ({ page }) => {
  await loadProjects(page, MOCK_ROWS);
  const rows = page.locator('#projectsUsage tbody tr');
  await expect(rows).toHaveCount(2);
  const first = rows.first();
  // 首列 = 箭头 + 项目名(toHaveText 全文含箭头;用toContainText 查名)。
  await expect(first.locator('td').nth(0)).toContainText('notes-web');
  await expect(first.locator('td').nth(1)).toHaveText('12');
  await expect(first.locator('td').nth(2)).toHaveText('131');
  // 3.09M / 1.8M / 20.07M(缓存 = 读+写)/ 771.93k;费用 $38.18。
  await expect(first.locator('td').nth(3)).toHaveText('3.09M');
  await expect(first.locator('td').nth(4)).toHaveText('1.80M');
  await expect(first.locator('td').nth(5)).toHaveText('20.07M');
  await expect(first.locator('td').nth(6)).toHaveText('771.9k');
  await expect(first.locator('td').nth(7)).toHaveText('$38.18');
  // 第二行:费用 None → 「—」;项目名 title 带完整路径(title 挂在整行 tr)。
  const second = rows.nth(1);
  await expect(second.locator('td').nth(7)).toHaveText('—');
  await expect(second).toHaveAttribute('title', /chan\.py$/);
});

test('空数据:显示未找到转录提示', async ({ page }) => {
  await loadProjects(page, []);
  await expect(page.locator('#projectsUsage')).toHaveText(/没有找到 Claude Code 会话转录/);
});

test('提示行:项目数 + 总 token + 总费用', async ({ page }) => {
  await loadProjects(page, MOCK_ROWS);
  const hint = await page.locator('#projectUsageHint').textContent();
  expect(hint).toContain('2');
  expect(hint).toContain('≈$38.18');
});

// ---- 可折叠会话明细(2026-12-25) ----

const MOCK_SESSIONS = [
  { session_id: '5197af40-4f67-4275', title: '修复折叠表的滚动锚定', first_day: '2026-12-24', last_ts: 1766999400, user_turns: 89, input_tokens: 380000000, output_tokens: 420000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.42 },
  { session_id: '2c400cfb-85e3-497f', title: '测试分类器 是否超时', first_day: '2026-12-24', last_ts: 1766910000, user_turns: 60, input_tokens: 132000000, output_tokens: 180000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.18 },
];

test('项目行可点:展开插入会话子表(懒加载一次),再点收起', async ({ page }) => {
  await loadPage(page, {
    get_status: STATUS,
    get_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    get_claude_project_sessions: MOCK_SESSIONS,
  });
  await page.locator('button[data-tab="projects"]').click();
  // 初始:只有 2 个项目行,无子表。
  await expect(page.locator('#projectsUsage tbody tr.proj-row')).toHaveCount(2);
  await expect(page.locator('.proj-session-table')).toHaveCount(0);
  // 点第一行展开:子表出现,会话按时间倒序。
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table')).toHaveCount(1);
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(2);
  await expect(page.locator('.proj-session-table tbody tr').first()).toContainText('修复折叠表的滚动锚定');
  await expect(page.locator('.proj-session-table tbody tr').nth(1)).toContainText('测试分类器');
  // 箭头状态。
  await expect(page.locator('tr.proj-row').first().locator('.proj-caret')).toHaveText('▾');
  // 收起:子表消失。
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table')).toHaveCount(0);
  await expect(page.locator('tr.proj-row').first().locator('.proj-caret')).toHaveText('▸');
});

test('懒加载缓存:重复展开只打一次后端;重扫后作废', async ({ page }) => {
  await loadPage(page, {
    get_status: STATUS,
    get_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    rescan_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    // 计数在**页面侧**(mock 函数经 toString→eval 还原到页面上下文,
    // 引用 node 侧闭包变量会 ReferenceError)。
    get_claude_project_sessions: (args) => {
      window.__sessCalls = (window.__sessCalls || 0) + 1;
      return [
        { session_id: '5197af40', title: 't1', first_day: '2026-12-24', last_ts: 1766999400, user_turns: 89, input_tokens: 380000000, output_tokens: 420000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.42 },
        { session_id: '2c400cfb', title: 't2', first_day: '2026-12-24', last_ts: 1766910000, user_turns: 60, input_tokens: 132000000, output_tokens: 180000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.18 },
      ];
    },
  });
  await page.locator('button[data-tab="projects"]').click();
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(2);
  const calls1 = await page.evaluate(() => window.__sessCalls || 0);
  expect(calls1).toBe(1);
  // 收起再展开:走缓存,不再 invoke。
  await page.locator('tr.proj-row').first().click();
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(2);
  const calls2 = await page.evaluate(() => window.__sessCalls || 0);
  expect(calls2).toBe(1);
  // 「重新加载」(重扫):缓存作废,展开中的项目重查。
  await page.locator('#reloadProjects').click();
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(2);
  const calls3 = await page.evaluate(() => window.__sessCalls || 0);
  expect(calls3).toBe(2);
});

test('会话标题缺省:无标题显示 —,悬浮看完整 ID', async ({ page }) => {
  await loadPage(page, {
    get_status: STATUS,
    get_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    get_claude_project_sessions: [
      { session_id: 'abc-123', title: '', first_day: '2026-12-24', last_ts: 1766999400, user_turns: 3, input_tokens: 1000, output_tokens: 500, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: null },
    ],
  });
  await page.locator('button[data-tab="projects"]').click();
  await page.locator('tr.proj-row').first().click();
  const titleTd = page.locator('.proj-session-table tbody tr').first().locator('td').first();
  await expect(titleTd).toHaveText('—');
  await expect(titleTd).toHaveAttribute('title', /abc-123/);
});

test('范围内无会话:子表显示空态提示', async ({ page }) => {
  await loadPage(page, {
    get_status: STATUS,
    get_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    get_claude_project_sessions: [],
  });
  await page.locator('button[data-tab="projects"]').click();
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table')).toContainText('该日期范围内没有会话');
});

// ---- 会话删除(2026-12-25) ----

test('删除:两段式确认后调 delete_claude_session 并用返回行重渲整表', async ({ page }) => {
  await loadPage(page, {
    get_status: STATUS,
    get_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    get_claude_project_sessions: (args) => {
      // mock 函数经 toString→eval 还原到**页面上下文**,不能引用
      // node 侧闭包(如 MOCK_SESSIONS)——数据必须内联。
      window.__calls = (window.__calls || []).concat('sess');
      return [
        { session_id: '5197af40-4f67-4275', title: '修复折叠表的滚动锚定', first_day: '2026-12-24', last_ts: 1766999400, user_turns: 89, input_tokens: 380000000, output_tokens: 420000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.42 },
        { session_id: '2c400cfb-85e3-497f', title: '测试分类器 是否超时', first_day: '2026-12-24', last_ts: 1766910000, user_turns: 60, input_tokens: 132000000, output_tokens: 180000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.18 },
      ];
    },
    delete_claude_session: (args) => {
      // 同上:页面侧函数,记录参数到 window(node 侧闭包不可达)。
      window.__delArgs = args;
      return {
        deleted: ['C:\\x\\a.jsonl'],
        updated: Math.floor(Date.now() / 1000),
        // 返回单项目行(内联,同 MOCK_ROWS[0] 内容)。
        rows: [{ project: 'notes-web', cwd: 'C:\\code\\notes-web', sessions: 12, user_turns: 131, input_tokens: 3090000, output_tokens: 1800000, cache_read_tokens: 20070000, cache_write_tokens: 0, thinking_tokens: 771930, cost_usd: 38.18 }],
      };
    },
  });
  await page.locator('button[data-tab="projects"]').click();
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(2);
  // 第一击:进入确认态(按钮文字变「确认删除?」),未调后端。
  const btn = page.locator('.proj-session-table tbody tr').first().locator('button');
  await btn.click();
  await expect(btn).toHaveText(/确认删除|Confirm delete/);
  // 第二击:真删;整表重渲(mock 返回 1 个项目;子表清缓存重查 2 行)。
  await btn.click();
  await expect(page.locator('#projectsUsage tbody tr.proj-row')).toHaveCount(1);
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(2);
  const delArgs = await page.evaluate(() => window.__delArgs || null);
  expect(delArgs).toBeTruthy();
  expect(delArgs.sessionId).toBe('5197af40-4f67-4275');
  expect(delArgs.projectKey).toBe('C:\\code\\notes-web');
});

test('删除:确认态超时复原;失败显示错误且按钮恢复', async ({ page }) => {
  await loadPage(page, {
    get_status: STATUS,
    get_claude_project_usage: { rows: MOCK_ROWS, updated: Math.floor(Date.now() / 1000) },
    get_claude_project_sessions: [
      { session_id: '5197af40-4f67-4275', title: 't1', first_day: '2026-12-24', last_ts: 1766999400, user_turns: 89, input_tokens: 380000000, output_tokens: 420000, cache_read_tokens: 0, cache_write_tokens: 0, thinking_tokens: 0, cost_usd: 0.42 },
    ],
    delete_claude_session: () => { throw new Error('boom'); },
  });
  await page.locator('button[data-tab="projects"]').click();
  await page.locator('tr.proj-row').first().click();
  await expect(page.locator('.proj-session-table tbody tr')).toHaveCount(1);
  const btn = page.locator('.proj-session-table tbody tr').first().locator('button');
  // 第一击进入确认态;等 3.5 秒超时自动复原(不真删)。
  await btn.click();
  await expect(btn).toHaveText(/确认删除|Confirm delete/);
  await expect(btn).toHaveText(/^(删除|Delete)$/, { timeout: 5000 });
  // 再走一遍确认 → 后端报错 → alert + 按钮恢复原状。
  await btn.click();
  await expect(btn).toHaveText(/确认删除|Confirm delete/);
  page.once('dialog', (d) => d.accept()); // alert 错误
  await btn.click();
  await expect(btn).toBeEnabled();
  await expect(btn).toHaveText(/^(删除|Delete)$/);
});
