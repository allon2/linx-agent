// 检查更新 = 探测(轻量,不下载) → 有新版立即给结论 → 后台下载 + 轮询状态。
// 2026-12-15 重构:旧版「检查更新」同步下载整包(120s 总超时,慢链路必超时),
// 现在探测秒回、下载转后台(流式 + 30s 停滞看门狗),完成后亮「已下载」行。
import { test, expect } from '@playwright/test';
import { loadPage, setMock } from './helpers.js';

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

// 无新版本:显示「已是最新」,不发起后台下载。
test('探测无新版:已是最新,不调 start_update_download', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'check_update', ...args });
      return { available: false };
    },
    start_update_download: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'start_update_download', ...args });
      return { started: true };
    },
  });
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#updateCheckResult')).toContainText('已是最新');
  const calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls.filter((c) => c.cmd === 'start_update_download')).toHaveLength(0);
});

// 本机已有更新包(asset_url 空):提示可「重启以更新」,不发起下载。
test('探测到本机已有包:提示重启以更新,不调 start_update_download', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: '本机扫描',
      asset_url: '',
    }),
    check_downloaded: () => ({
      downloaded: true,
      version: '0.0.20991231000000',
      path: 'D:/programs/linx-agent/update/linx-agent-0.0.20991231000000.exe',
    }),
    start_update_download: async () => {
      window.__STARTED_DL__ = true;
      return { started: true };
    },
  });
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#updateCheckResult')).toContainText('重启以更新');
  const started = await page.evaluate(() => window.__STARTED_DL__ === true);
  expect(started).toBe(false);
});

// 线上有新版:立即显示「正在后台下载」结论 + 发起后台下载 + 轮询到完成后
// 亮「已下载」行。核心新行为——不等下载完才给提示。
test('线上有新版:先显示后台下载结论,轮询完成后亮已下载行', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'CNB Release: linx-agent-0.0.20991231000000.exe',
      asset_url: 'https://cnb.cool/asset-url-example',
    }),
    start_update_download: async () => ({ started: true }),
    update_download_status: async () => {
      // 第一次问还在下载,第二次问完成——用页面全局计数(Node 侧闭包不通)。
      window.__POLL_N__ = (window.__POLL_N__ || 0) + 1;
      if (window.__POLL_N__ < 2) return { downloading: true, done: false };
      return { downloading: false, done: true, version: '0.0.20991231000000' };
    },
    check_downloaded: () => ({
      downloaded: true,
      version: '0.0.20991231000000',
      path: 'D:/programs/linx-agent/update/linx-agent-0.0.20991231000000.exe',
    }),
  });
  await page.locator('#checkUpdateBtn').click();
  // 结论先出(不等下载完):「正在后台下载」。
  await expect(page.locator('#updateCheckResult')).toContainText('正在后台下载');
  // 轮询后完成:提示下载完成 + 「已下载」行亮起。
  await expect(page.locator('#updateCheckResult')).toContainText('下载完成', { timeout: 10000 });
  await expect(page.locator('#downloadedRow')).toBeVisible();
});

// 下载进度行:轮询拿到 downloading + received/total 时,进度区显示
// 「正在下载 <版本> … <p>% · 已下载 / 总大小 · 速度」,完成后整区隐藏。
test('下载中:进度行显示版本/百分比/字节/速度,完成后隐藏', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'CNB Release: x',
      asset_url: 'https://cnb.cool/asset-url-example',
    }),
    start_update_download: async () => ({ started: true }),
    update_download_status: async () => {
      window.__POLL_N__ = (window.__POLL_N__ || 0) + 1;
      // 第 1 轮:0 字节(速度无基数);第 2 轮:4MB(2s 间隔 → 2MB/s);
      // 第 3 轮:一半;第 4 轮:完成。
      const n = window.__POLL_N__;
      if (n === 1) return { downloading: true, received: 0, total: 18874368 };
      if (n === 2) return { downloading: true, received: 4194304, total: 18874368, version: '0.0.20991231000000' };
      if (n === 3) return { downloading: true, received: 9437184, total: 18874368, version: '0.0.20991231000000' };
      return { downloading: false, done: true, version: '0.0.20991231000000', received: 0, total: 0 };
    },
    check_downloaded: () => ({ downloaded: true, version: '0.0.20991231000000', path: 'D:/x.exe' }),
  });
  await page.locator('#checkUpdateBtn').click();
  const text = page.locator('#downloadProgressText');
  // 第 2 轮起有速度与百分比(22% = 4MB/18MB)。
  await expect(text).toContainText('正在下载 0.0.20991231000000');
  await expect(text).toContainText('4.0 MB / 18.0 MB');
  await expect(text).toContainText('MB/s');
  // 第 3 轮:50%。
  await expect(text).toContainText('50%');
  // 完成后:进度区整体隐藏。
  await expect(page.locator('#updateCheckResult')).toContainText('下载完成', { timeout: 10000 });
  await expect(page.locator('#downloadProgress')).toHaveClass(/hidden/);
});

// 总大小未知(total=0,服务器没给 Content-Length):不显示百分比,
// 只显示已下载字节,进度条走条纹流动示意。
test('下载中:总大小未知时只显示已下载字节,无百分比', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'CNB Release: x',
      asset_url: 'https://cnb.cool/asset-url-example',
    }),
    start_update_download: async () => ({ started: true }),
    update_download_status: async () => {
      window.__POLL_N__ = (window.__POLL_N__ || 0) + 1;
      if (window.__POLL_N__ < 3) {
        return { downloading: true, received: 2097152, total: 0, version: '0.0.20991231000000' };
      }
      return { downloading: false, done: true, version: '0.0.20991231000000', received: 0, total: 0 };
    },
    check_downloaded: () => ({ downloaded: false }),
  });
  await page.locator('#checkUpdateBtn').click();
  const text = page.locator('#downloadProgressText');
  await expect(text).toContainText('正在下载 0.0.20991231000000');
  await expect(text).toContainText('2.0 MB');
  await expect(text).not.toContainText('%');
  const bar = page.locator('#downloadProgressBar');
  await expect(bar).toHaveClass(/udp-indeterminate/);
  await expect(page.locator('#updateCheckResult')).toContainText('下载完成', { timeout: 10000 });
  await expect(page.locator('#downloadProgress')).toHaveClass(/hidden/);
});

// 下载失败:轮询收到 error → 提示失败。
test('后台下载失败:显示错误', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'CNB Release: x',
      asset_url: 'https://cnb.cool/asset-url-example',
    }),
    start_update_download: async () => ({ started: true }),
    update_download_status: async () => ({ downloading: false, done: false, error: '下载中断' }),
  });
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#updateCheckResult')).toContainText('正在后台下载');
  await expect(page.locator('#updateCheckResult')).toContainText('下载中断', { timeout: 10000 });
});

// 「更新并重启」:本机已有包(asset_url 空)→ 确认后调 apply_downloaded,
// 不联网不 apply_update。
test('更新并重启:本机已有包走 apply_downloaded', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: '本机扫描',
      asset_url: '',
    }),
    apply_downloaded: () => {
      window.__APPLY_DONE__ = true;
      return null;
    },
  });
  page.once('dialog', (d) => d.accept());
  await page.locator('#updateRestartBtn').click();
  await page.waitForFunction(() => window.__APPLY_DONE__ === true, null, { timeout: 5000 });
  const done = await page.evaluate(() => window.__APPLY_DONE__ === true);
  expect(done).toBe(true);
});
