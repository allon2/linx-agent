// Agent 页「默认模型」快捷行(agy 启动默认,set_antigravity_model)测试。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

function baseStatus() {
  return {
    server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
    upstreams: [
      { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m-1'], model_meta: {} },
    ],
    routes: [
      // 普通路由(发布为模型进候选)+ 分类器路由(不进候选)。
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
      { key: 'antigravity', display: 'Antigravity CLI', path: '~/.gemini/antigravity-cli/settings.json', base_url: null },
    ],
    ...mocks,
  });
  await page.locator('button[data-tab="agents"]').click();
  await expect(page.locator('#panel-agents')).not.toHaveClass(/hidden/);
}

test('agy 默认模型下拉:候选含「不指定」+ 供应商模型 + 发布路由,不含分类器路由', async ({ page }) => {
  await openAgents(page);
  const sel = page.locator('.field:has-text("默认模型") select');
  await expect(sel).toBeVisible();
  const labels = await sel.locator('option').allTextContents();
  expect(labels.some((l) => l.includes('不指定'))).toBeTruthy();
  expect(labels.some((l) => l.includes('UpA/m-1'))).toBeTruthy();
  expect(labels).toContain('Linx/R1');
  // 分类器路由不进默认模型候选。
  expect(labels.some((l) => l.includes('安全分类器'))).toBeFalsy();
});

test('agy 默认模型:当前值从 get_client_configs 的 current_model 回显', async ({ page }) => {
  await loadPage(page, {
    get_status: baseStatus(),
    get_client_configs: async () => [
      { key: 'antigravity', display: 'Antigravity CLI', path: '~/.gemini/antigravity-cli/settings.json', base_url: null, current_model: 'Linx/R1' },
    ],
  });
  await page.locator('button[data-tab="agents"]').click();
  const sel = page.locator('.field:has-text("默认模型") select');
  await expect(sel).toHaveValue('Linx/R1');
});

test('agy 默认模型:选中后调 set_antigravity_model 且状态提示已更新', async ({ page }) => {
  await openAgents(page, {
    mocks: {
      set_antigravity_model: async (args) => {
        // mock 在页面上下文里跑,用 window 记录调用(Node 侧闭包带不进来)。
        (window.__setAgyModelCalls = window.__setAgyModelCalls || []).push(args.model);
        return undefined;
      },
    },
  });
  const sel = page.locator('.field:has-text("默认模型") select');
  await sel.selectOption('Linx/R1');
  await expect(page.locator('#statusText')).toContainText('agy 默认模型已更新');
  const calls = await page.evaluate(() => window.__setAgyModelCalls || []);
  expect(calls).toEqual(['Linx/R1']);
  await expect(sel).toHaveValue('Linx/R1');
});

test('agy 默认模型:选「不指定」传 null(删键,下次 apply 用清单第一个)', async ({ page }) => {
  await loadPage(page, {
    get_status: baseStatus(),
    get_client_configs: async () => [
      { key: 'antigravity', display: 'Antigravity CLI', path: '~/.gemini/antigravity-cli/settings.json', base_url: null, current_model: 'Linx/R1' },
    ],
    set_antigravity_model: async (args) => {
      (window.__setAgyModelCalls = window.__setAgyModelCalls || []).push(args.model);
      return undefined;
    },
  });
  await page.locator('button[data-tab="agents"]').click();
  const sel = page.locator('.field:has-text("默认模型") select');
  await sel.selectOption('');
  await expect(page.locator('#statusText')).toContainText('已取消 agy 默认模型');
  const calls = await page.evaluate(() => window.__setAgyModelCalls || []);
  expect(calls).toEqual([null]);
});

test('agy 默认模型:set_antigravity_model 失败时回退原选择并报错', async ({ page }) => {
  await loadPage(page, {
    get_status: baseStatus(),
    get_client_configs: async () => [
      { key: 'antigravity', display: 'Antigravity CLI', path: '~/.gemini/antigravity-cli/settings.json', base_url: null, current_model: 'Linx/R1' },
    ],
    set_antigravity_model: async () => {
      throw new Error('boom');
    },
  });
  await page.locator('button[data-tab="agents"]').click();
  const sel = page.locator('.field:has-text("默认模型") select');
  await sel.selectOption('');
  await expect(page.locator('#statusText')).toContainText('boom');
  await expect(sel).toHaveValue('Linx/R1');
});

test('agy 默认模型:配置里的模型不在候选清单时回退到「不指定」', async ({ page }) => {
  await loadPage(page, {
    get_status: baseStatus(),
    get_client_configs: async () => [
      { key: 'antigravity', display: 'Antigravity CLI', path: '~/.gemini/antigravity-cli/settings.json', base_url: null, current_model: 'gone/model' },
    ],
  });
  await page.locator('button[data-tab="agents"]').click();
  const sel = page.locator('.field:has-text("默认模型") select');
  await expect(sel).toHaveValue('');
});
