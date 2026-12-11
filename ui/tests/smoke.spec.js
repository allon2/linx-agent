// Smoke tests: 页面加载、语言切换、主题切换、侧边栏显隐、Tab 切换。
// 这些测试只依赖纯前端 DOM，mock 后端 invoke 返回最小状态即可。
import { test, expect } from '@playwright/test';
import { loadPage, setMock, INDEX_URL } from './helpers.js';

test.beforeEach(async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
  });
});

test('首页加载：标题、侧边栏、顶栏、状态栏都存在', async ({ page }) => {
  await expect(page).toHaveTitle(/Linx Agent/);
  await expect(page.locator('.side-item.active')).toHaveCount(1);
  await expect(page.locator('#toggleSidebar')).toBeVisible();
  await expect(page.locator('#statusText')).toHaveText('已加载');
});

test('语言切换：切到英文后侧边栏文案变英文，再切回中文', async ({ page }) => {
  const langSelect = page.locator('#langSelect');
  await langSelect.selectOption('en');
  await expect(page.locator('button[data-tab="upstreams"]')).toHaveText('AI Providers');
  await langSelect.selectOption('zh');
  await expect(page.locator('button[data-tab="upstreams"]')).toHaveText('AI 供应商');
});

test('语言自适应：无存储记录时跟随浏览器语言(zh-CN→中文, en-US→英文)', async ({ page }) => {
  // zh-CN(配置 locale):下拉当前值 = zh,界面中文。
  await expect(page.locator('#langSelect')).toHaveValue('zh');
  await expect(page.locator('button[data-tab="upstreams"]')).toHaveText('AI 供应商');
});

test('语言自适应：英文浏览器(en-US)且无存储记录时默认英文', async ({ browser }) => {
  const ctx = await browser.newContext({ locale: 'en-US' });
  const page = await ctx.newPage();
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
  });
  await expect(page.locator('#langSelect')).toHaveValue('en');
  await expect(page.locator('button[data-tab="upstreams"]')).toHaveText('AI Providers');
  // 手动切回中文后写入 localStorage,再加载保持中文(不跟随系统)。
  await page.locator('#langSelect').selectOption('zh');
  await page.reload();
  await expect(page.locator('#langSelect')).toHaveValue('zh');
  await ctx.close();
});

test('主题切换：data-theme 属性随设置面板下拉切换', async ({ page }) => {
  // 先打开设置面板。
  await page.locator('button[data-tab="settings"]').click();
  const themeSel = page.locator('#themeSelect');
  await expect(themeSel).toBeVisible();
  await themeSel.selectOption('dark');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await themeSel.selectOption('light');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
});

test('侧边栏显隐：点 ☰ 隐藏/显示，localStorage 记录', async ({ page }) => {
  const layout = page.locator('.layout');
  await expect(layout).not.toHaveClass(/sidebar-hidden/);
  await page.locator('#toggleSidebar').click();
  await expect(layout).toHaveClass(/sidebar-hidden/);
  await page.locator('#toggleSidebar').click();
  await expect(layout).not.toHaveClass(/sidebar-hidden/);
});

test('Tab 切换：点击不同菜单项对应面板显隐', async ({ page }) => {
  await page.locator('button[data-tab="routes"]').click();
  await expect(page.locator('#panel-routes')).not.toHaveClass(/hidden/);
  await expect(page.locator('#panel-upstreams')).toHaveClass(/hidden/);
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#panel-logs')).not.toHaveClass(/hidden/);
  await expect(page.locator('#panel-routes')).toHaveClass(/hidden/);
});

test('添加并删除 AI 供应商：点添加打开弹窗，保存后列表出现', async ({ page }) => {
  await page.locator('#addUpstream').click();
  // 弹窗出现。
  await expect(page.locator('.modal.upstream-modal')).toBeVisible();
  // 供应商名称由表单自动生成（new-N），直接保存即可。
  await page.locator('.modal.upstream-modal button:has-text("保存")').click();
  await expect(page.locator('.modal.upstream-modal')).toBeHidden();
  await expect(page.locator('.upstream-row')).toContainText('new-1');

  // 删除。
  page.on('dialog', (d) => d.accept());
  await page.locator('.upstream-row .btn.danger').first().click();
  await expect(page.locator('.upstream-row')).toHaveCount(0);
});
