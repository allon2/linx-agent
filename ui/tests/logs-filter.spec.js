// 日志筛选:请求列表头部的筛选输入框,按关键词过滤日志行。
// 命中范围 = 协议/模型/供应商/路由/事件/状态/模式 + 详情内容(input/output/body)。
// 命中详情内容时详情列显示命中片段;计数显示「匹配 n / 共 m 条」。
import { test, expect } from '@playwright/test';
import { loadPage, setMock } from './helpers.js';

// 时间基准:第 i 条 time = BASE - i(0 = 最新)。
const BASE = Math.floor(Date.now() / 1000);
function makeLogs() {
  return [
    {
      time: 't' + (BASE - 1),
      client: 'claude-code',
      model: 'gpt-4o',
      upstream: 'openai-main',
      status: 200,
      mode: 'forward',
      input: '请帮我写一首关于春天的诗',
      output: '春风拂面花开早……',
    },
    {
      time: 't' + (BASE - 2),
      client: 'codex',
      model: 'deepseek-chat',
      upstream: 'deepseek-cn',
      status: 500,
      mode: 'forward',
      input: 'fix the failing unit test',
      output: '',
      body: 'upstream connect error',
    },
    {
      time: 't' + (BASE - 3),
      client: 'claude-code',
      model: 'claude-sonnet-5',
      upstream: 'anthropic-1',
      status: 200,
      mode: 'forward',
      input: '总结这份季度报告',
      output: '本季度营收增长……',
    },
    // 事件类条目:route_hit,无 client/status 字段。
    {
      time: 't' + (BASE - 4),
      event: 'route_hit',
      route: 'img-route',
      targets: [{ upstream: 'gemini-1', model: 'gemini-2.5-flash' }],
    },
  ];
}

async function openLogs(page, logs = makeLogs()) {
  await loadPage(page, { get_logs: logs });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
}

function rows(page) {
  return page.locator('#logsList tbody tr');
}

test('无筛选词:显示全部日志,计数为总条数', async ({ page }) => {
  await openLogs(page);
  await expect(rows(page)).toHaveCount(4);
  await expect(page.locator('#logCount')).toHaveText('4 条');
});

test('按模型名筛选:只留匹配行,计数显示匹配数/总数', async ({ page }) => {
  await openLogs(page);
  await page.locator('#logsFilter').fill('deepseek');
  // 输入防抖 200ms 后重建。
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText('deepseek-chat');
  await expect(page.locator('#logCount')).toHaveText('匹配 1 / 共 4 条');
});

test('筛选详情内容:命中 input/output/body,详情列显示命中片段', async ({ page }) => {
  await openLogs(page);
  // 命中 input 文本。
  await page.locator('#logsFilter').fill('春天');
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText('gpt-4o');
  await expect(page.locator('#logsList .log-match-snippet')).toContainText('春天');
  // 命中 body 错误文本。
  await page.locator('#logsFilter').fill('connect error');
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText('deepseek-chat');
  // 计数已更新。
  await expect(page.locator('#logCount')).toHaveText('匹配 1 / 共 4 条');
});

test('筛选事件类条目:route_hit 的路由名/目标可命中', async ({ page }) => {
  await openLogs(page);
  await page.locator('#logsFilter').fill('img-route');
  await expect(rows(page)).toHaveCount(1);
  await expect(rows(page).first()).toContainText('route_hit');
});

test('无匹配时显示「无匹配请求」提示', async ({ page }) => {
  await openLogs(page);
  await page.locator('#logsFilter').fill('不存在的关键词xyz');
  await expect(page.locator('#logsList')).toContainText('无匹配请求');
  await expect(page.locator('#logCount')).toHaveText('匹配 0 / 共 4 条');
});

test('清空筛选词:恢复全部行(输入事件触发重建)', async ({ page }) => {
  await openLogs(page);
  await page.locator('#logsFilter').fill('gpt-4o');
  await expect(rows(page)).toHaveCount(1);
  await page.locator('#logsFilter').fill('');
  await expect(rows(page)).toHaveCount(4);
  await expect(page.locator('#logCount')).toHaveText('4 条');
});

test('筛选词在定时刷新(列表重建)后保留并持续生效', async ({ page }) => {
  await openLogs(page);
  await page.locator('#logsFilter').fill('claude');
  await expect(rows(page)).toHaveCount(2);
  // 追加一条新日志后触发 refreshLogs(重新点页签,与定时刷新同入口)。
  const logs = makeLogs();
  logs.push({
    time: 't' + BASE,
    client: 'claude-code',
    model: 'claude-opus-5',
    upstream: 'anthropic-2',
    status: 200,
    mode: 'forward',
  });
  await setMock(page, { get_logs: logs });
  await page.locator('button[data-tab="logs"]').click();
  // 筛选词仍在输入框里,新日志(也含 claude)一并匹配,共 3 行。
  await expect(page.locator('#logsFilter')).toHaveValue('claude');
  await expect(rows(page)).toHaveCount(3);
  await expect(page.locator('#logCount')).toHaveText('匹配 3 / 共 5 条');
});
