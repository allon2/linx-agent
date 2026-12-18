// 更新页已下载状态卡(Magpie 式独立卡片,常驻):
//   有包 → 「<版本> 已下载」+「重启以更新」按钮(点击调 apply_downloaded,
//          不做网络检查、不重新下载);
//   无包/查询失败 → 「暂无已下载的更新包」+「检查」按钮(点击走 checkUpdate)。
// 卡片永远可见,两种状态整组切换。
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
    ...extra,
  });
  await page.locator('button[data-tab="update"]').click();
}

test('本机无已下载包:行常驻,占位文案+行内「检查」可见,版本与「重启以更新」隐藏', async ({ page }) => {
  await setupUpdate(page, {
    check_downloaded: () => ({ downloaded: false }),
  });
  await expect(page.locator('#downloadedRow')).toBeVisible();
  await expect(page.locator('#downloadedPlaceholder')).toBeVisible();
  await expect(page.locator('#downloadedPlaceholder')).toContainText('暂无已下载的更新包');
  await expect(page.locator('#checkUpdateInlineBtn')).toBeVisible();
  await expect(page.locator('#checkUpdateInlineBtn')).toHaveText('检查');
  await expect(page.locator('#downloadedVersion')).toBeHidden();
  await expect(page.locator('#applyDownloadedBtn')).toBeHidden();
});

test('无包态点卡内「检查」:等同检查更新按钮(check_update 被调)', async ({ page }) => {
  await setupUpdate(page, {
    check_downloaded: () => ({ downloaded: false }),
    check_update: async (args) => {
      window.__CHECKED__ = true;
      return { available: false };
    },
  });
  await page.locator('#checkUpdateInlineBtn').click();
  await page.waitForFunction(() => window.__CHECKED__ === true, null, { timeout: 5000 });
  // 结论进「已下载」卡状态行(2026-12-18),版本卡结果行留空。
  await expect(page.locator('#downloadedPlaceholder')).toContainText('已是最新');
});

test('有已下载包:行显示「<版本> 已下载」与「重启以更新」,占位与「检查」隐藏', async ({ page }) => {
  await setupUpdate(page, {
    check_downloaded: () => ({
      downloaded: true,
      build_ts: 20261213144943,
      version: '0.0.20261213144943',
      path: 'D:/programs/linx-agent/update/linx-agent-0.0.20261213144943.exe',
    }),
  });
  const row = page.locator('#downloadedRow');
  await expect(row).toBeVisible();
  // 有包:占位+「检查」让位,版本+「重启以更新」亮起。
  await expect(page.locator('#downloadedPlaceholder')).toBeHidden();
  await expect(page.locator('#checkUpdateInlineBtn')).toBeHidden();
  await expect(page.locator('#downloadedVersion')).toHaveText('0.0.20261213144943 已下载');
  await expect(page.locator('#applyDownloadedBtn')).toBeVisible();
  // 悬停提示带包路径。
  await expect(page.locator('#downloadedVersion')).toHaveAttribute('title', /update[/\\]linx-agent/);
});

test('点「重启以更新」:确认后调 apply_downloaded', async ({ page }) => {
  await setupUpdate(page, {
    check_downloaded: () => ({
      downloaded: true,
      build_ts: 20261213144943,
      version: '0.0.20261213144943',
      path: 'D:/programs/linx-agent/update/linx-agent-0.0.20261213144943.exe',
    }),
    apply_downloaded: () => {
      // 注意:mock 函数被序列化进页面执行,Node 侧闭包变量不通——
      // 用页面全局做标记,断言走 page.evaluate(update-sources 同款)。
      window.__APPLY_DONE__ = true;
      return null;
    },
  });
  page.once('dialog', (d) => d.accept());
  await page.locator('#applyDownloadedBtn').click();
  await page.waitForFunction(() => window.__APPLY_DONE__ === true, null, { timeout: 5000 });
  const done = await page.evaluate(() => window.__APPLY_DONE__ === true);
  expect(done).toBe(true);
});

test('已下载包存在但 check_downloaded 报错:卡片常驻显示占位+「检查」,不抛未捕获异常', async ({ page }) => {
  await setupUpdate(page, {
    check_downloaded: () => {
      throw new Error('scan failed');
    },
  });
  await expect(page.locator('#downloadedRow')).toBeVisible();
  await expect(page.locator('#downloadedPlaceholder')).toBeVisible();
  await expect(page.locator('#checkUpdateInlineBtn')).toBeVisible();
  await expect(page.locator('#downloadedVersion')).toBeHidden();
  await expect(page.locator('#applyDownloadedBtn')).toBeHidden();
});
