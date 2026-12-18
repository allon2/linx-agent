// 更新页「更新包来源」卡片:字段在更新页(不在设置页)、保存落盘、
// placeholder 正确(回归:下载 URL 的占位键缺失曾显示原始键名)。
// 2026-12-15:下载 URL 输入框与访问令牌输入框已撤——更新源下拉
// (自动模式/GitHub/CNB)覆盖常规场景,配置字段 update.url/update.token
// 保留(手工编辑配置文件仍生效,保存时表单不清掉它们)。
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
    save_config: async (args) => {
      window.__SAVED_CFG__ = args.config;
    },
  });
  await page.locator('button[data-tab="update"]').click();
}

test('更新包来源卡片在更新页且不在设置页', async ({ page }) => {
  await setupUpdate(page);
  await expect(page.locator('#updateSourcesCard')).toBeVisible();
  await expect(page.locator('#updateSourceSelect')).toBeVisible();
  // 下载 URL 输入框已撤(2026-12-15):更新源下拉覆盖全部场景。
  await expect(page.locator('#updateUrlInput')).toHaveCount(0);
  await expect(page.locator('#updateLocalDirInput')).toBeVisible();
  await expect(page.locator('#updateIntervalInput')).toBeVisible();
  await expect(page.locator('#updateProxyInput')).toBeVisible();
  await expect(page.locator('#updateSaveBtn')).toBeVisible();
  // 更新源下拉:三个选项 = 自动模式(默认)/ GitHub / CNB(「自定义 URL」
  // 已删,与 auto 行为等价)。
  const opts = await page.locator('#updateSourceSelect option').allTextContents();
  expect(opts).toHaveLength(3);
  expect(opts[0]).toContain('自动');
  expect(opts[1]).toContain('GitHub');
  expect(opts[2]).toContain('CNB');
  // 设置页没有更新包来源卡片(挪走后不重复)。
  await page.locator('button[data-tab="settings"]').click();
  await expect(page.locator('#settingsForm')).not.toContainText('更新包来源');
});

// 更新源下拉:缺省 = 自动模式回显;保存后配置里 source 反映选择。
test('更新源下拉:默认自动模式,保存写 source', async ({ page }) => {
  await setupUpdate(page);
  // 无 source 配置(老配置)回显 = 自动模式。
  await expect(page.locator('#updateSourceSelect')).toHaveValue('auto');
  // 保存:source 落配置。
  await page.locator('#updateSourceSelect').selectOption('github');
  await page.locator('#updateSaveBtn').click();
  await page.waitForFunction(() => window.__SAVED_CFG__ || null);
  const upd = await page.evaluate(() => window.__SAVED_CFG__.update);
  expect(upd.source).toBe('github');
});

// 回归(2026-12-15):get_status 的 update 段曾漏 source 字段——配置里存的
// cnb 重启后回显成自动模式,再点保存把 source 洗掉。get_status 回传 source
// 后,重启(重新 loadAll)必须原样回显。
test('重启回显:get_status 带 source 时下拉原样回显(不再归 auto)', async ({ page }) => {
  await setupUpdate(page, {
    update: { source: 'cnb', url: null, local_dir: null, check_interval_hours: 24 },
  });
  await expect(page.locator('#updateSourceSelect')).toHaveValue('cnb');
  // 模拟重启:reload 回默认页,重新 loadAll(get_status 再来一遍,source 仍是
  // cnb),再点「更新」tab 渲染下拉——值必须还是 cnb。
  await page.reload();
  await page.locator('button[data-tab="update"]').click();
  await expect(page.locator('#updateSourceSelect')).toHaveValue('cnb');
  // 老配置存过 custom(已删选项):回显归 auto,行为等价。
  await setupUpdate(page, {
    update: { source: 'custom', url: 'https://example.com/rel', check_interval_hours: 24 },
  });
  await expect(page.locator('#updateSourceSelect')).toHaveValue('auto');
});

// 下载 URL 输入框已撤:配置里的 update.url 不在表单展示/编辑,保存时原值
// 保留(手工编辑配置文件的自定义地址不受表单保存影响)。
test('下载 URL 字段已撤:输入框不存在,保存时配置 url 保留', async ({ page }) => {
  await setupUpdate(page, {
    update: { source: null, url: 'https://example.com/hand-edited', check_interval_hours: 24 },
  });
  await expect(page.locator('#updateUrlInput')).toHaveCount(0);
  await expect(page.locator('label[data-i18n="update_url"]')).toHaveCount(0);
  // 改别的字段 + 保存:url 不被表单清掉。
  await page.locator('#updateProxyInput').fill('http://127.0.0.1:7890');
  await page.locator('#updateSaveBtn').click();
  await page.waitForFunction(() => window.__SAVED_CFG__ || null);
  const upd = await page.evaluate(() => window.__SAVED_CFG__.update);
  expect(upd.url).toBe('https://example.com/hand-edited');
  expect(upd.proxy).toBe('http://127.0.0.1:7890');
});

test('更新包来源:回显配置值,保存后 save_config 收到改动', async ({ page }) => {
  await setupUpdate(page, {
    update: { source: 'cnb', url: 'https://example.com/rel', local_dir: 'D:/pkgs', check_interval_hours: 12, proxy: 'http://127.0.0.1:7890', token: 'cnb-tok-1' },
  });
  await expect(page.locator('#updateSourceSelect')).toHaveValue('cnb');
  // 下载 URL 输入框已撤:配置 url 不再回显到表单。
  await expect(page.locator('#updateUrlInput')).toHaveCount(0);
  await expect(page.locator('#updateLocalDirInput')).toHaveValue('D:/pkgs');
  await expect(page.locator('#updateIntervalInput')).toHaveValue('12');
  await expect(page.locator('#updateProxyInput')).toHaveValue('http://127.0.0.1:7890');
  // 改动 + 保存:save_config 收到的 update 段反映新值;url 不被表单清掉。
  await page.locator('#updateIntervalInput').fill('0');
  await page.locator('#updateProxyInput').fill('socks5://127.0.0.1:1080');
  await page.locator('#updateSaveBtn').click();
  await page.waitForFunction(() => window.__SAVED_CFG__ || null);
  const upd = await page.evaluate(() => window.__SAVED_CFG__.update);
  expect(upd.source).toBe('cnb');
  expect(upd.url).toBe('https://example.com/rel');
  expect(upd.local_dir).toBe('D:/pkgs');
  expect(upd.check_interval_hours).toBe(0);
  expect(upd.proxy).toBe('socks5://127.0.0.1:1080');
  expect(upd.token).toBe('cnb-tok-1');
});

// 访问令牌输入框已撤(2026-12-15):CNB 匿名网页通道可用后令牌不再必要。
// 输入框不存在;配置里已有 token 原样保留(表单不可见也不清掉),私有仓库
// 仍可手工写 update.token + ${ENV}。
test('令牌输入框已撤:无 #updateTokenInput,保存时配置 token 保留', async ({ page }) => {
  await setupUpdate(page, {
    update: { url: 'https://cnb.cool/allon2-2026/linx-agent/-/releases', token: 'tok-abc' },
  });
  await expect(page.locator('#updateTokenInput')).toHaveCount(0);
  await expect(page.locator('label[data-i18n="update_token"]')).toHaveCount(0);
  // 改别的字段 + 保存:token 不被表单清掉。
  await page.locator('#updateProxyInput').fill('http://127.0.0.1:7890');
  await page.locator('#updateSaveBtn').click();
  await page.waitForFunction(() => window.__SAVED_CFG__ || null);
  const upd = await page.evaluate(() => window.__SAVED_CFG__.update);
  expect(upd.token).toBe('tok-abc');
  expect(upd.proxy).toBe('http://127.0.0.1:7890');
});

test('更新包来源 placeholder:扫描目录/代理各有正确占位文案(不再显示键名)', async ({ page }) => {
  await setupUpdate(page);
  const dirPh = await page.locator('#updateLocalDirInput').getAttribute('placeholder');
  const proxyPh = await page.locator('#updateProxyInput').getAttribute('placeholder');
  // 目录占位 = 路径示例;代理占位 = 地址示例,互不串。
  expect(dirPh.replace(/\\/g, '/')).toContain('target/release');
  expect(proxyPh).toContain('http://127.0.0.1:7890');
  // 不应出现未翻译的键名。
  expect(dirPh).not.toMatch(/^update_/);
  expect(proxyPh).not.toMatch(/^update_/);
});

// 回归:表单改动未保存时,「检查更新」「更新并重启」必须按**页面当前值**跑,
// 不能回落配置里上次保存的旧值——用户填过代理后删掉没保存,点检查更新仍走
// 旧代理(表现为 403 rate limit:旧代理的出口 IP 被限流),删了就该直连。
test('检查更新/更新并重启带表单当前值:清空代理=传空串(直连),未保存的新值也生效', async ({ page }) => {
  // mock 函数在页面里 eval,不能引用 Node 侧闭包,记录走 window(与 __SAVED_CFG__ 同式)。
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null, check_interval_hours: 24, proxy: 'http://127.0.0.1:7890' },
    },
    save_config: async (args) => {
      window.__SAVED_CFG__ = args.config;
    },
    check_update: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'check_update', ...args });
      return { available: false };
    },
    apply_update: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'apply_update', ...args });
      return null;
    },
  });
  await page.locator('button[data-tab="update"]').click();
  // 回显配置里的旧代理。
  await expect(page.locator('#updateProxyInput')).toHaveValue('http://127.0.0.1:7890');
  // 删掉代理(不保存)→ 点「检查更新」。
  await page.locator('#updateProxyInput').fill('');
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#downloadedPlaceholder')).toContainText('已是最新');
  // 删除的代理必须显式传空串(直连),不能传 undefined(后端会回落配置旧值)。
  // 令牌同语义:表单没动 = 空串显式传(配置里也没有,None 与 "" 后端等价)。
  // source 同语义:下拉默认 auto,显式传"auto"(后端 Some("")= 回落配置,
  // 这里配置也没有,auto 与空串等价——按表单当前值传)。
  // url 不传(键缺席):下载 URL 输入框已撤,后端回落配置的 update.url。
  let calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls[0]).toEqual({ cmd: 'check_update', source: 'auto', localDir: '', proxy: '', token: '' });
  // 「更新并重启」:无更新时不弹确认、不调 apply_update / start_update_download。
  await page.locator('#updateRestartBtn').click();
  await expect(page.locator('#downloadedPlaceholder')).toContainText('已是最新');
  calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls.filter((c) => c.cmd === 'apply_update')).toHaveLength(0);
  expect(calls.filter((c) => c.cmd === 'start_update_download')).toHaveLength(0);
  // 有新版本(2026-12-16 起「更新并重启」= 后台下载带进度 + 下载完自动
  // apply_downloaded,不再 apply_update 一步到位黑盒)。asset_url 非空 =
  // 线上有包;为空走 apply_downloaded 本机包分支,见 probe-download 测试。
  await setMock(page, {
    check_update: async () => ({
      available: true,
      version: '0.0.20991231000000',
      source: 'test',
      asset_url: 'https://example.com/linx-agent-0.0.20991231000000.exe',
    }),
    start_update_download: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'start_update_download', ...args });
      return { started: true };
    },
    update_download_status: async () => {
      window.__POLL_N__ = (window.__POLL_N__ || 0) + 1;
      if (window.__POLL_N__ < 2) return { downloading: true, received: 1048576, total: 18874368, version: '0.0.20991231000000' };
      return { downloading: false, done: true, version: '0.0.20991231000000', received: 0, total: 0 };
    },
    check_downloaded: () => ({ downloaded: true, version: '0.0.20991231000000', path: 'D:/x.exe' }),
    apply_downloaded: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'apply_downloaded', ...args });
      return null;
    },
  });
  page.once('dialog', (d) => d.accept());
  await page.locator('#updateRestartBtn').click();
  // 下载中显示进度行;完成后自动调 apply_downloaded(换文件重启)。
  await expect(page.locator('#downloadProgressText')).toContainText('正在下载 0.0.20991231000000');
  await page.waitForFunction(() => (window.__UPD_CALLS__ || []).some((c) => c.cmd === 'apply_downloaded'), null, { timeout: 10000 });
  calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls.filter((c) => c.cmd === 'apply_update')).toHaveLength(0);
  const start = calls.filter((c) => c.cmd === 'start_update_download');
  expect(start).toHaveLength(1);
  // 表单当前值语义与「检查更新」一致。
  expect(start[0]).toEqual({ cmd: 'start_update_download', source: 'auto', localDir: '', proxy: '', token: '' });
  const applyDl = calls.filter((c) => c.cmd === 'apply_downloaded');
  expect(applyDl).toHaveLength(1);
  expect(applyDl[0]).toEqual({ cmd: 'apply_downloaded', localDir: '' });
});

// 更新源模式随表单当前值传给后端:未保存就点「检查更新」也要按下拉当前值跑
// (选 GitHub = 只用 GitHub,不回退;选 CNB = 只用镜像)。
test('检查更新带下拉当前值:切到 github/cnb 未保存也按该模式传 source', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { source: null, url: null, local_dir: null, check_interval_hours: 24 },
    },
    check_update: async (args) => {
      window.__UPD_CALLS__ = window.__UPD_CALLS__ || [];
      window.__UPD_CALLS__.push({ cmd: 'check_update', ...args });
      return { available: false };
    },
  });
  await page.locator('button[data-tab="update"]').click();
  await page.locator('#updateSourceSelect').selectOption('github');
  await page.locator('#checkUpdateBtn').click();
  await expect(page.locator('#downloadedPlaceholder')).toContainText('已是最新');
  let calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls[0].source).toBe('github');
  // 再切 CNB(不保存),再次检查也按新值传。
  await page.locator('#updateSourceSelect').selectOption('cnb');
  await page.locator('#checkUpdateBtn').click();
  calls = await page.evaluate(() => window.__UPD_CALLS__ || []);
  expect(calls[1].source).toBe('cnb');
});
