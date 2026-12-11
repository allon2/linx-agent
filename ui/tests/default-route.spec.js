// Agent 页「默认路由」快捷行(set_default_route)与分类器下拉含分类器路由测试。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

function baseStatus() {
  return {
    server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
    upstreams: [
      { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m-1'], model_meta: {} },
    ],
    routes: [
      // 普通路由 + 分类器路由(目标引用普通路由)。
      { name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: ['m-1'], model: null, route: null }], protocol: null, priority: 1, master: null, kind: null, keywords: [], action: 'block', prompt: null },
      { name: '安全分类器', match: {}, upstream: '', model: null, targets: [{ upstream: '', models: [], model: null, route: 'R1' }], protocol: null, priority: 0, master: null, kind: 'classifier', keywords: ['badword'], action: 'model', prompt: null },
    ],
    plugins: [],
    local_keys: [],
    logging: { retention_days: 10, log_bodies: false, dir: null },
    gui: { start_minimized: true },
    update: { url: null, local_dir: null },
  };
}

async function openAgents(page, { status = {}, mocks = {} } = {}) {
  await loadPage(page, {
    get_status: { ...baseStatus(), ...status },
    get_client_configs: async () => [
      { key: 'claude', display: 'Claude Code', path: '~/.claude/settings.json', base_url: null },
    ],
    ...mocks,
  });
  await page.locator('button[data-tab="agents"]').click();
  await expect(page.locator('#panel-agents')).not.toHaveClass(/hidden/);
}

test('默认路由下拉:候选只含普通路由,含「不指定」', async ({ page }) => {
  await openAgents(page);
  const sel = page.locator('.field:has-text("默认路由") select');
  await expect(sel).toBeVisible();
  // 「不指定」+ R1;分类器路由不进默认路由候选。
  const labels = await sel.locator('option').allTextContents();
  expect(labels.some((l) => l.includes('不指定'))).toBeTruthy();
  expect(labels).toContain('R1');
  expect(labels).not.toContain('安全分类器');
});

test('默认路由:选中路由后调 set_default_route 且状态提示已更新', async ({ page }) => {
  await openAgents(page, {
    status: { server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [], default_route: null } },
    mocks: {
      set_default_route: async (args) => {
        // mock 在页面上下文里跑,用 window 记录调用(Node 侧闭包带不进来)。
        (window.__setDefaultRouteCalls = window.__setDefaultRouteCalls || []).push(args.route);
        return undefined;
      },
    },
  });
  const sel = page.locator('.field:has-text("默认路由") select');
  await sel.selectOption('R1');
  await expect(page.locator('#statusText')).toContainText('默认路由已更新');
  const calls = await page.evaluate(() => window.__setDefaultRouteCalls || []);
  expect(calls).toEqual(['R1']);
  // 回显当前值。
  await expect(sel).toHaveValue('R1');
});

test('默认路由:当前值从 status.server.default_route 回显', async ({ page }) => {
  await openAgents(page, {
    status: { server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [], default_route: 'R1' } },
  });
  await expect(page.locator('.field:has-text("默认路由") select')).toHaveValue('R1');
});

test('默认路由:set_default_route 失败时回退原选择并报错', async ({ page }) => {
  await openAgents(page, {
    status: { server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [], default_route: 'R1' } },
    mocks: {
      set_default_route: async () => {
        throw new Error('boom');
      },
    },
  });
  const sel = page.locator('.field:has-text("默认路由") select');
  await sel.selectOption('');
  await expect(page.locator('#statusText')).toContainText('boom');
  await expect(sel).toHaveValue('R1');
});

test('安全分类器模型下拉:列出分类器路由本身(跟随其配置)', async ({ page }) => {
  await openAgents(page);
  const sel = page.locator('.field:has-text("安全分类器模型") select');
  await expect(sel).toBeVisible();
  // 分类器路由「安全分类器」出现在候选里,值 = c:安全分类器,当前选中(目标引用 R1 不再是单路由/单模型可反解的形态?)——
  // 目标 = 引用 R1,可反解为 r:R1;但分类器路由本身也应可选。
  const values = await sel.locator('option').allTextContents();
  expect(values.some((l) => l.includes('安全分类器'))).toBeTruthy();
  // 目标 = 单目标引用 R1 → 反解为 r:R1,当前值是 R1。
  await expect(sel).toHaveValue('r:R1');
});

test('安全分类器模型下拉:多目标分类器路由回显为跟随自身(c:)', async ({ page }) => {
  const st = baseStatus();
  st.routes[1].targets = [
    { upstream: 'UpA', models: ['m-1'], model: null, route: null },
    { upstream: '', models: [], model: null, route: 'R1' },
  ];
  await openAgents(page, { status: st });
  const sel = page.locator('.field:has-text("安全分类器模型") select');
  // 多目标无法反解为单引用/单模型:回显为 c:安全分类器(跟随路由页配置)。
  await expect(sel).toHaveValue('c:安全分类器');
});

test('安全分类器模型下拉:显式选「安全分类器」后切页回来仍回显 c:(不被配置反解冲掉)', async ({ page }) => {
  await openAgents(page, {
    mocks: {
      save_config: async (args) => {
        // mock 在页面上下文里跑,记录到 window(Node 侧变量带不进来)。
        (window.__savedConfigs = window.__savedConfigs || []).push(args.config);
        return undefined;
      },
      sync_claude_auto_mode_model: async () => undefined,
    },
  });
  const sel = page.locator('.field:has-text("安全分类器模型") select');
  // 初始:目标 = 单引用 R1 → 反解 r:R1。
  await expect(sel).toHaveValue('r:R1');
  // 显式选「安全分类器」(跟随自身):确认对话框自动接受。
  page.once('dialog', (d) => d.accept());
  await sel.selectOption('c:安全分类器');
  await expect(page.locator('#statusText')).toContainText('安全分类器模型已更新');
  // 配置未变(targets 保持引用 R1)——保存的就是原配置。
  const saved = await page.evaluate(() => window.__savedConfigs || []);
  expect(saved).toHaveLength(1);
  // 切到路由页再切回来(触发 renderAgents 重绘),回显仍是 c:安全分类器。
  await page.locator('button[data-tab="routes"]').click();
  await page.locator('button[data-tab="agents"]').click();
  await expect(page.locator('.field:has-text("安全分类器模型") select')).toHaveValue('c:安全分类器');
});