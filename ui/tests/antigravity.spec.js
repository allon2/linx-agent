// Agent 页:Antigravity CLI(agy)客户端卡片。
// 卡片由 client_status() 的 key=antigravity 自动渲染;apply 走通用的
// apply_client_config(后端写 settings.json + 用户环境变量)。
// 本文件只测前端卡片行为(渲染/写入调用/提示文案),后端写入逻辑在 Rust 单测。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

function baseStatus() {
  return {
    server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
    upstreams: [
      { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m-1'], model_meta: {} },
    ],
    routes: [],
    plugins: [],
    local_keys: [],
    logging: { retention_days: 10, log_bodies: false, dir: null },
    gui: { start_minimized: true },
    update: { url: null, local_dir: null },
  };
}

async function openAgents(page, { mocks = {} } = {}) {
  await loadPage(page, {
    get_status: baseStatus(),
    get_client_configs: async () => [
      { key: 'claude', display: 'Claude Code', path: '~/.claude/settings.json', base_url: null },
      { key: 'antigravity', display: 'Antigravity CLI', path: '~/.gemini/antigravity-cli/settings.json', base_url: null },
    ],
    ...mocks,
  });
  await page.locator('button[data-tab="agents"]').click();
  await expect(page.locator('#panel-agents')).not.toHaveClass(/hidden/);
}

test('Antigravity 卡片:按 client_status 渲染,带环境变量提示', async ({ page }) => {
  await openAgents(page);
  const card = page.locator('#agentsList .card:has-text("Antigravity CLI")');
  await expect(card).toBeVisible();
  // 环境变量对新终端生效的提示(防止「写完没反应」的困惑)。
  await expect(card.locator('.antigravity-note')).toContainText('GEMINI_API_KEY');
  // 地址输入框默认填当前网关地址。
  await expect(card.locator('input[type="text"], input:not([type])').first()).toHaveValue(/127\.0\.0\.1:8787/);
});

test('Antigravity 卡片:点写入调用 apply_client_config 并带上生效模型清单', async ({ page }) => {
  await openAgents(page, {
    mocks: {
      gateway_effective_models: async () => [
        { id: 'Linx/route-1', provider: 'Linx' },
        { id: 'm-1', provider: 'UpA' },
      ],
      apply_client_config: async (args) => {
        // mock 在页面上下文里跑,用 window 记录调用(Node 侧闭包带不进来)。
        (window.__applyCalls = window.__applyCalls || []).push(args);
        return 'modelProvider + customModels(2) + 环境变量 GEMINI_API_KEY/GOOGLE_GEMINI_BASE_URL(新开终端生效)';
      },
    },
  });
  const card = page.locator('#agentsList .card:has-text("Antigravity CLI")');
  page.once('dialog', (d) => d.accept());
  await card.locator('button:has-text("写入网关配置")').click();
  await expect(page.locator('#statusText')).toContainText('已写入');
  const calls = await page.evaluate(() => window.__applyCalls || []);
  expect(calls).toHaveLength(1);
  expect(calls[0].client).toBe('antigravity');
  // 生效模型清单原样传给后端(id/provider 由后端拼 agy 的 modelName/label)。
  expect(calls[0].models).toHaveLength(2);
  expect(calls[0].models[0].id).toBe('Linx/route-1');
});

test('Antigravity 卡片:还原备份先弹备份历史,选一份还原带 stamp', async ({ page }) => {
  await openAgents(page, {
    mocks: {
      list_client_backups: async (args) => {
        (window.__listCalls = window.__listCalls || []).push(args.client);
        return [
          { stamp: 1733700000, path: '~/.agent-gateway/client-backups/antigravity/1733700000/settings.json', mtime: 1733700000 },
          { stamp: 1733712345, path: '~/.agent-gateway/client-backups/antigravity/1733712345/settings.json', mtime: 1733712345 },
        ];
      },
      restore_client_config: async (args) => {
        (window.__restoreCalls = window.__restoreCalls || []).push(args);
        return 'Antigravity CLI 配置已从备份还原';
      },
    },
  });
  const card = page.locator('#agentsList .card:has-text("Antigravity CLI")');
  // 点「还原备份」→ 弹出备份历史(此时还没有还原调用)。
  page.once('dialog', (d) => d.accept());
  await card.locator('button:has-text("还原备份")').click();
  const modal = page.locator('.agent-backups-modal');
  await expect(modal).toBeVisible();
  await expect(modal).toContainText('备份历史');
  // 两份备份各带一行 + 还原按钮。
  await expect(modal.locator('tbody tr')).toHaveCount(2);
  // 路径列只显示文件名(此前 el() 误用渲染成 [object HTMLElement]),完整路径放悬浮 title。
  const pathCell = modal.locator('tbody tr').first().locator('code.agent-path');
  await expect(pathCell).toHaveText('settings.json');
  await expect(pathCell).toHaveAttribute('title', /client-backups\/antigravity\/1733700000\/settings\.json$/);
  await expect(modal.locator('tbody tr').first()).not.toContainText('[object');
  expect(await page.evaluate(() => window.__restoreCalls || [])).toEqual([]);
  // 点第二份(最新)的「还原」→ restore_client_config 带上该份的 stamp。
  await modal.locator('tbody tr').nth(1).locator('button:has-text("还原")').click();
  await expect(page.locator('#statusText')).toContainText('已从备份还原');
  const calls = await page.evaluate(() => window.__restoreCalls || []);
  expect(calls).toHaveLength(1);
  expect(calls[0].client).toBe('antigravity');
  expect(calls[0].stamp).toBe(1733712345);
  // 弹窗已关闭。
  await expect(modal).toHaveCount(0);
});

test('备份历史为空时显示空提示,不出现还原按钮', async ({ page }) => {
  await openAgents(page, {
    mocks: {
      list_client_backups: async () => [],
    },
  });
  const card = page.locator('#agentsList .card:has-text("Antigravity CLI")');
  await card.locator('button:has-text("还原备份")').click();
  const modal = page.locator('.agent-backups-modal');
  await expect(modal).toBeVisible();
  await expect(modal).toContainText('没有可用的备份');
  await expect(modal.locator('button:has-text("还原")')).toHaveCount(0);
});

test('备份行「查看配置」:弹出该份备份内容(只读)', async ({ page }) => {
  await openAgents(page, {
    mocks: {
      list_client_backups: async () => [
        { stamp: 1733700000, path: '~/.agent-gateway/client-backups/antigravity/1733700000/settings.json', mtime: 1733700000 },
      ],
      read_client_backup: async (args) => {
        (window.__readCalls = window.__readCalls || []).push(args);
        return {
          path: '~/.agent-gateway/client-backups/antigravity/1733700000/settings.json',
          bytes: 42,
          content: '{"modelProvider":"gemini"}',
        };
      },
    },
  });
  const card = page.locator('#agentsList .card:has-text("Antigravity CLI")');
  await card.locator('button:has-text("还原备份")').click();
  // 点「查看配置」→ 内容弹窗显示备份文本。
  await page.locator('.agent-backups-modal').locator('button:has-text("查看配置")').click();
  const view = page.locator('.agent-backups-modal:has(.agent-backup-content)');
  await expect(view).toBeVisible();
  await expect(view.locator('.agent-backup-content')).toHaveText('{"modelProvider":"gemini"}');
  // 字节数与请求参数(带 stamp)。
  await expect(view).toContainText('42 字节');
  const calls = await page.evaluate(() => window.__readCalls || []);
  expect(calls).toEqual([{ client: 'antigravity', stamp: 1733700000 }]);
  // 关闭内容弹窗后回到备份历史弹窗(两层独立弹窗,查看层只关自己)。
  await view.locator('button:has-text("✕")').click();
  await expect(page.locator('.agent-backups-modal')).toHaveCount(1);
  await expect(page.locator('.agent-backups-modal')).toContainText('备份历史');
});
