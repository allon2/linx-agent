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
  await expect(first.locator('td').nth(0)).toHaveText('notes-web');
  await expect(first.locator('td').nth(1)).toHaveText('12');
  await expect(first.locator('td').nth(2)).toHaveText('131');
  // 3.09M / 1.8M / 20.07M(缓存 = 读+写)/ 771.93k;费用 $38.18。
  await expect(first.locator('td').nth(3)).toHaveText('3.09M');
  await expect(first.locator('td').nth(4)).toHaveText('1.80M');
  await expect(first.locator('td').nth(5)).toHaveText('20.07M');
  await expect(first.locator('td').nth(6)).toHaveText('771.9k');
  await expect(first.locator('td').nth(7)).toHaveText('$38.18');
  // 第二行:费用 None → 「—」;项目名 title 带完整路径。
  const second = rows.nth(1);
  await expect(second.locator('td').nth(7)).toHaveText('—');
  await expect(second.locator('td').nth(0)).toHaveAttribute('title', /chan\.py$/);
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
