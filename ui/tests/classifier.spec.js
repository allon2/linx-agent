// 安全分类器路由（kind=classifier）与 Agent 分类器模型快捷行测试。
import { test, expect } from '@playwright/test';
import { loadPage, setMock, INDEX_URL } from './helpers.js';

async function openRoutesPanel(page) {
  await page.locator('button[data-tab="routes"]').click();
}

async function setupWithClassifier(page) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [
        { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['claude-guard'], model_meta: {} },
      ],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
    sync_claude_auto_mode_model: async () => undefined,
  });
}

test('添加安全分类器路由：kind=classifier，卡片加绿色边框与徽章，关键词可编辑', async ({ page }) => {
  await setupWithClassifier(page);
  await openRoutesPanel(page);
  await page.locator('#addClassifierRoute').click();
  await expect(page.locator('.modal.route-modal')).toBeVisible();
  const modal = page.locator('.modal.route-modal');
  // 弹窗里关键词输入框存在（label 含「关键词」）。
  await expect(modal.locator('.field:has-text("关键词") input')).toBeVisible();
  // 动作下拉存在。
  await expect(modal.locator('select').first()).toBeVisible();
  // 取消关闭弹窗，不留空卡片。
  await modal.locator('.modal-foot button:has-text("取消")').click();
  await expect(page.locator('.modal.route-modal')).toBeHidden();
});

test('路由卡片切换种类为安全分类器：出现关键词/动作/提示词字段', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: [], model_meta: {} }],
      routes: [{ name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [], model: null, route: null }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null }],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
  });
  await openRoutesPanel(page);
  // 路由卡片默认折叠，先展开（点名称/箭头）。
  const card = page.locator('#panel-routes .card').first();
  await card.locator('.collapse-arrow:not(.target-arrow)').click();
  await page.waitForTimeout(50);
  await card.locator('.route-kind-select').selectOption('classifier');
  await page.waitForTimeout(100);
  // 点击种类会重绘卡片，重新取第一条卡片。
  await expect(page.locator('#panel-routes .card.classifier-card')).toHaveCount(1);
  await expect(page.locator('#panel-routes .card').first().locator('.field:has-text("关键词") input')).toBeVisible();
});

test('Agent 页：安全分类器模型下拉选模型后，状态提示“已更新"', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [
        { name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['claude-guard'], model_meta: {} },
      ],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
    sync_claude_auto_mode_model: async () => undefined,
    get_client_configs: async () => [
      { key: 'claude', display: 'Claude Code', path: '~/.claude/settings.json', base_url: null },
    ],
  });
  // 先创建一条分类器路由。
  await openRoutesPanel(page);
  await page.locator('#addClassifierRoute').click();
  const modal = page.locator('.modal.route-modal');
  await modal.locator('.field:has-text("关键词") input').first().fill('badword');
  await modal.locator('.modal-foot button:has-text("保存")').click();
  await expect(modal).toBeHidden();
  // 进入 Agent 页。
  await page.locator('button[data-tab="agents"]').click();
  await expect(page.locator('#panel-agents')).not.toHaveClass(/hidden/);
  // Claude Code 卡片里的分类器模型下拉。
  const classifierField = page.locator('.field:has-text("安全分类器模型") select');
  await expect(classifierField).toBeVisible();
  // 选完即生效：确认对话框自动接受（弹的 confirm）。
  page.once('dialog', (d) => d.accept());
  await classifierField.selectOption('m:UpA|claude-guard');
  // 等状态栏出现“安全分类器模型已更新”。
  await page.waitForTimeout(300);
  await expect(page.locator('#statusText')).toContainText('安全分类器模型已更新');
});
