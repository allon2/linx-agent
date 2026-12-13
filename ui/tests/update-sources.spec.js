// 更新页「更新包来源」卡片:字段在更新页(不在设置页)、保存落盘、
// placeholder 正确(回归:下载 URL 的占位键缺失曾显示原始键名)。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

async function setupUpdate(page, extra = {}) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null, check_interval_hours: 24 },
      ...extra,
    },
    save_config: async (args) => {
      window.__SAVED_CFG__ = args.config;
    },
  });
  await page.locator('button[data-tab="update"]').click();
}

test('更新包来源卡片在更新页且不在设置页', async ({ page }) => {
  await setupUpdate(page);
  await expect(page.locator('#updateSourcesCard')).toBeVisible();
  await expect(page.locator('#updateUrlInput')).toBeVisible();
  await expect(page.locator('#updateLocalDirInput')).toBeVisible();
  await expect(page.locator('#updateIntervalInput')).toBeVisible();
  await expect(page.locator('#updateProxyInput')).toBeVisible();
  await expect(page.locator('#updateSaveBtn')).toBeVisible();
  // 设置页没有更新包来源卡片(挪走后不重复)。
  await page.locator('button[data-tab="settings"]').click();
  await expect(page.locator('#settingsForm')).not.toContainText('更新包来源');
});

test('更新包来源:回显配置值,保存后 save_config 收到改动', async ({ page }) => {
  await setupUpdate(page, {
    update: { url: 'https://example.com/rel', local_dir: 'D:/pkgs', check_interval_hours: 12, proxy: 'http://127.0.0.1:7890' },
  });
  await expect(page.locator('#updateUrlInput')).toHaveValue('https://example.com/rel');
  await expect(page.locator('#updateLocalDirInput')).toHaveValue('D:/pkgs');
  await expect(page.locator('#updateIntervalInput')).toHaveValue('12');
  await expect(page.locator('#updateProxyInput')).toHaveValue('http://127.0.0.1:7890');
  // 改动 + 保存:save_config 收到的 update 段反映新值。
  await page.locator('#updateUrlInput').fill('https://new.example.com/rel');
  await page.locator('#updateIntervalInput').fill('0');
  await page.locator('#updateProxyInput').fill('socks5://127.0.0.1:1080');
  await page.locator('#updateSaveBtn').click();
  await page.waitForFunction(() => window.__SAVED_CFG__ || null);
  const upd = await page.evaluate(() => window.__SAVED_CFG__.update);
  expect(upd.url).toBe('https://new.example.com/rel');
  expect(upd.local_dir).toBe('D:/pkgs');
  expect(upd.check_interval_hours).toBe(0);
  expect(upd.proxy).toBe('socks5://127.0.0.1:1080');
});

test('更新包来源 placeholder:URL 与扫描目录各有正确占位文案(不再显示键名)', async ({ page }) => {
  await setupUpdate(page);
  const urlPh = await page.locator('#updateUrlInput').getAttribute('placeholder');
  const dirPh = await page.locator('#updateLocalDirInput').getAttribute('placeholder');
  const proxyPh = await page.locator('#updateProxyInput').getAttribute('placeholder');
  // URL 占位 = GitHub Releases 提示;目录占位 = 路径示例;代理占位 = 地址示例,互不串。
  expect(urlPh).toContain('https://github.com/allon2/linx-agent/releases');
  expect(dirPh.replace(/\\/g, '/')).toContain('target/release');
  expect(proxyPh).toContain('http://127.0.0.1:7890');
  // 不应出现未翻译的键名。
  expect(urlPh).not.toMatch(/^update_/);
  expect(dirPh).not.toMatch(/^update_/);
  expect(proxyPh).not.toMatch(/^update_/);
});
