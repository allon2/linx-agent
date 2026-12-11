// 路由级「生效/失效」滑动开关测试:切换即落盘、卡片半透明、编辑弹窗草稿联动。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

function baseStatus() {
  return {
    server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
    upstreams: [
      { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m-1'], model_meta: {} },
    ],
    routes: [
      { name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: ['m-1'], model: null, route: null }], protocol: null, priority: 1, master: null, kind: null, keywords: [], action: 'block', prompt: null },
    ],
    plugins: [],
    local_keys: [],
    logging: { retention_days: 10, log_bodies: false, dir: null },
    gui: { start_minimized: true },
    update: { url: null, local_dir: null },
  };
}

async function openRoutes(page, mocks = {}) {
  await loadPage(page, {
    get_status: baseStatus(),
    save_config: async () => undefined,
    ...mocks,
  });
  await page.locator('button[data-tab="routes"]').click();
}

test('路由开关:默认生效,关闭后落盘且卡片半透明', async ({ page }) => {
  const saved = [];
  await openRoutes(page, {
    save_config: async (args) => {
      (window.__saved = window.__saved || []).push(args.config);
      return undefined;
    },
  });
  const card = page.locator('#panel-routes .card').first();
  await expect(card).not.toHaveClass(/disabled/);
  // 卡片头部的滑动开关(第一个 slide-switch)。
  const sw = card.locator('.card-head .slide-switch input');
  await expect(sw).toBeChecked();
  await sw.click();
  await expect(card).toHaveClass(/disabled/);
  // 开关文案变「失效」,配置里 enabled=false 已落盘。
  await expect(card.locator('.card-head .slide-switch-text')).toHaveText('失效');
  const savedConfigs = await page.evaluate(() => window.__saved || []);
  expect(savedConfigs).toHaveLength(1);
  expect(savedConfigs[0].routes[0].enabled).toBe(false);
});

test('路由开关:保存失败回滚到生效', async ({ page }) => {
  await openRoutes(page, {
    save_config: async () => {
      throw new Error('disk full');
    },
  });
  const card = page.locator('#panel-routes .card').first();
  await card.locator('.card-head .slide-switch input').click();
  await expect(page.locator('#statusText')).toContainText('disk full');
  // 回滚:卡片回到生效态。
  await expect(card).not.toHaveClass(/disabled/);
  await expect(card.locator('.card-head .slide-switch input')).toBeChecked();
});

test('路由开关:重新加载后失效状态回显(半透明+开关关)', async ({ page }) => {
  const st = baseStatus();
  st.routes[0].enabled = false;
  await loadPage(page, {
    get_status: st,
    save_config: async () => undefined,
  });
  await page.locator('button[data-tab="routes"]').click();
  const card = page.locator('#panel-routes .card').first();
  await expect(card).toHaveClass(/disabled/);
  await expect(card.locator('.card-head .slide-switch input')).not.toBeChecked();
});
