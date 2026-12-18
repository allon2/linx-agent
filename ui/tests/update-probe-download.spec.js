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
  // 结论文案在「已下载」卡状态行(2026-12-18 移入卡片),版本卡结果行清空。
  await expect(page.locator('#downloadedPlaceholder')).toContainText('已是最新');
  await expect(page.locator('#updateCheckResult')).toHaveText('');
  const calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls.filter((c) => c.cmd === 'start_update_download')).toHaveLength(0);
});

// 本机已有更新包(asset_url 空):「已下载」行亮版本,不发起下载。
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
  // 结论在「已下载」卡:「0.0.2099… 已下载」+「重启并更新」按钮(不再写版本卡结果行)。
  await expect(page.locator('#downloadedVersion')).toContainText('已下载');
  await expect(page.locator('#applyDownloadedBtn')).toBeVisible();
  await expect(page.locator('#updateCheckResult')).toHaveText('');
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
  // 版本卡结果行不写(2026-12-18:结论全进「已下载」卡)。
  await expect(page.locator('#updateCheckResult')).toHaveText('');
  // 「已下载」卡片状态行亮发现提示(不等下载完)。
  await expect(page.locator('#downloadedDlHint')).toBeVisible();
  await expect(page.locator('#downloadedDlHint')).toContainText('发现新版本 0.0.20991231000000');
  await expect(page.locator('#downloadedDlHint')).toContainText('正在后台下载');
  // 轮询后完成:「已下载」行亮起;卡片下载提示清掉。
  await expect(page.locator('#downloadedRow')).toBeVisible();
  await expect(page.locator('#downloadedDlHint')).toHaveClass(/hidden/);
  await expect(page.locator('#downloadedVersion')).toBeVisible();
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

// 进度行位置:在「已下载」卡片内部、状态行(重启并更新)的下一行(2026-12-17 挪位)。
test('下载进度行在已下载卡片内,位于状态行下一行', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'CNB Release: x',
      asset_url: 'https://cnb.cool/asset-url-example',
    }),
    start_update_download: async () => ({ started: true }),
    update_download_status: async () => ({ downloading: true, received: 9437184, total: 18874368, version: '0.0.20991231000000' }),
  });
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#downloadProgressText')).toContainText('正在下载 0.0.20991231000000');
  // 结构断言:进度块是已下载卡的直接子节点,且排在状态行(.udc-row)之后。
  const inside = await page.evaluate(() => {
    const card = document.getElementById('downloadedRow');
    const prog = document.getElementById('downloadProgress');
    if (!card || !prog || prog.parentElement !== card) return false;
    const kids = [...card.children];
    return kids.indexOf(prog) > kids.indexOf(card.querySelector('.udc-row'));
  });
  expect(inside).toBe(true);
  // 状态行的动作按钮文案 = 「重启并更新」。
  await expect(page.locator('#downloadedRow .udc-row #applyDownloadedBtn')).toHaveText('重启并更新');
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
  await expect(page.locator('#downloadedDlHint')).toContainText('正在后台下载');
  await expect(page.locator('#updateCheckResult')).toContainText('下载中断', { timeout: 10000 });
});

// 竞态回归(2026-12-16):后端置 downloading 前要先探测(1~3s),期间轮询
// 读到 idle(downloading=false 且无 done/error)不是"下载完了"——旧逻辑
// 立即停轮询,进度条再也出不来(表现为"没有下载进度")。现在 idle 继续等。
test('轮询先读到 idle:不终止,后续 downloading/完成照常显示', async ({ page }) => {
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
      const n = window.__POLL_N__;
      // 第 1、2 轮:探测还没完,状态槽 idle(无 downloading/done/error)。
      if (n <= 2) return { downloading: false, done: false, error: null, received: 0, total: 0 };
      // 第 3 轮:探测完,进入下载。
      if (n === 3) return { downloading: true, done: false, error: null, received: 4194304, total: 18874368, version: '0.0.20991231000000' };
      // 第 4 轮:完成。
      return { downloading: false, done: true, version: '0.0.20991231000000', received: 0, total: 0 };
    },
    check_downloaded: () => ({ downloaded: true, version: '0.0.20991231000000', path: 'D:/x.exe' }),
  });
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#downloadedDlHint')).toContainText('正在后台下载');
  // 第 3 轮的 downloading 状态要能显示出来(旧逻辑第 1 轮就死了)。
  await expect(page.locator('#downloadProgressText')).toContainText('正在下载 0.0.20991231000000', { timeout: 10000 });
  await expect(page.locator('#updateCheckResult')).toContainText('下载完成', { timeout: 10000 });
  await expect(page.locator('#downloadedRow')).toBeVisible();
});

// 托盘/静默检查发起的后台下载(不写 GUI 状态槽的兜底行也没拦住):打开
// 更新页时轮询接管,进度照画,完成亮「已下载」行。
test('打开更新页接管进行中的下载:进度照画,完成亮已下载行', async ({ page }) => {
  await setupUpdate(page, {
    // 打开更新页第一次问:正在下载(托盘发起,version 有值)。
    update_download_status: async () => {
      window.__POLL_N__ = (window.__POLL_N__ || 0) + 1;
      if (window.__POLL_N__ < 3) {
        return { downloading: true, done: false, error: null, received: 4194304, total: 18874368, version: '0.0.20991231000000' };
      }
      return { downloading: false, done: true, version: '0.0.20991231000000', received: 0, total: 0 };
    },
    check_downloaded: () => ({ downloaded: true, version: '0.0.20991231000000', path: 'D:/x.exe' }),
  });
  // 切到更新页即触发 refreshUpdatePanel → 接管轮询;卡片状态行亮下载提示。
  // **不写 #updateCheckResult**(2026-12-18:那是按钮动作的结果行,自动发现
  // 的下载不占它——否则打开更新页就"无缘无故"多一行提示)。
  await expect(page.locator('#downloadProgressText')).toContainText('正在下载 0.0.20991231000000', { timeout: 10000 });
  await expect(page.locator('#downloadedDlHint')).toBeVisible();
  await expect(page.locator('#downloadedDlHint')).toContainText('正在后台下载');
  await expect(page.locator('#updateCheckResult')).toHaveText('');
  // 完成:进度条/卡片提示收,「已下载」行亮起(不经动作结果行)。
  await expect(page.locator('#downloadedRow')).toBeVisible();
  await expect(page.locator('#downloadedDlHint')).toHaveClass(/hidden/);
  await expect(page.locator('#updateCheckResult')).toHaveText('');
});

// 「更新并重启」(2026-12-16 重构):确认后转后台下载(带进度条),下载完成
// **自动 apply_downloaded 换文件重启**——不再 apply_update 黑盒等待。
test('更新并重启:下载带进度,完成后自动 apply_downloaded', async ({ page }) => {
  await setupUpdate(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'CNB Release: x',
      asset_url: 'https://cnb.cool/asset-url-example',
    }),
    start_update_download: async () => {
      window.__STARTED__ = true;
      return { started: true };
    },
    update_download_status: async () => {
      window.__POLL_N__ = (window.__POLL_N__ || 0) + 1;
      if (window.__POLL_N__ < 3) {
        return { downloading: true, done: false, error: null, received: 9437184, total: 18874368, version: '0.0.20991231000000' };
      }
      return { downloading: false, done: true, version: '0.0.20991231000000', received: 0, total: 0 };
    },
    check_downloaded: () => ({ downloaded: true, version: '0.0.20991231000000', path: 'D:/x.exe' }),
    apply_downloaded: async () => {
      window.__AUTO_APPLIED__ = true;
      return null;
    },
  });
  page.once('dialog', (d) => d.accept());
  await page.locator('#updateRestartBtn').click();
  await expect(page.locator('#downloadProgressText')).toContainText('正在下载 0.0.20991231000000', { timeout: 10000 });
  await expect(page.locator('#downloadProgressText')).toContainText('9.0 MB');
  // 卡片状态行:下载时亮发现提示,自动应用时换「正在应用更新并重启」。
  await expect(page.locator('#downloadedDlHint')).toContainText('正在后台下载');
  await page.waitForFunction(() => window.__AUTO_APPLIED__ === true, null, { timeout: 10000 });
  // 自动装时文案走「正在应用更新并重启…」。
  await expect(page.locator('#updateCheckResult')).toContainText('正在应用更新并重启');
  await expect(page.locator('#downloadedDlHint')).toContainText('正在应用更新并重启');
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
