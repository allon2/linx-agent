// 设置页：发布模型至少一项保护、本机密钥管理、SSID 多选、数据流转图、日志。
import { test, expect } from '@playwright/test';
import { loadPage, setMock, setMockDialogPick, INDEX_URL } from './helpers.js';

async function setupSettings(page, extraMock = {}) {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: ['http://127.0.0.1:8787'], local_keys: [] },
      upstreams: [],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
      ...extraMock,
    },
    save_config: async () => undefined,
  });
  await page.locator('button[data-tab="settings"]').click();
}

// 找到「发布模型」卡片：含 h3 文案 "发布模型" 的 .full-row。
function pubCard(page) {
  return page.locator('.full-row').filter({ has: page.locator('h3:has-text("发布模型")') });
}

test('发布模型：取消最后一项时自动把另一项勾上并提示“至少选一项”', async ({ page }) => {
  await setupSettings(page);
  const card = pubCard(page);
  await expect(card).toBeVisible();
  const cbs = card.locator('input[type="checkbox"]');
  await expect(cbs).toHaveCount(2);
  // 默认 routes=true, providers=false。
  await expect(cbs.first()).not.toBeChecked(); // providers
  await expect(cbs.nth(1)).toBeChecked(); // routes
  // 取消 routes -> 会触发 guardPublish 把 providers 勾回（routes 保持未选，至少一项即可）。
  page.on('dialog', (d) => d.accept());
  await cbs.nth(1).uncheck();
  await page.waitForTimeout(50);
  await expect(cbs.first()).toBeChecked(); // providers 被勾回
  await expect(cbs.nth(1)).not.toBeChecked(); // routes 保持未选
});

test('本机密钥管理：添加密钥行，编辑名称/密钥，删除行', async ({ page }) => {
  await setupSettings(page);
  const keyCard = page.locator('.local-key-card');
  await expect(keyCard).toBeVisible();
  await keyCard.locator('button:has-text("添加密钥")').click();
  await page.waitForTimeout(50);
  const rows = keyCard.locator('.local-key-row');
  await expect(rows).toHaveCount(1);
  const nameInput = rows.first().locator('.local-key-name');
  await nameInput.fill('MyKey');
  const keyInput = rows.first().locator('.local-key-value');
  await keyInput.fill('sk-test1234');
  await expect(nameInput).toHaveValue('MyKey');
  await expect(keyInput).toHaveValue('sk-test1234');
  // 删除（需确认）。
  page.on('dialog', (d) => d.accept());
  await rows.first().locator('.btn.small.danger.icon-btn').click();
  await expect(keyCard.locator('.local-key-row')).toHaveCount(0);
});

test('SSID 多选：点按钮展开列表，勾选后按钮显示已选数量', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: [], model_meta: {} }],
      routes: [],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async () => undefined,
    list_wifi_networks: async () => ['HomeWiFi', 'OfficeWiFi', 'GuestWiFi'],
    current_wifi_ssid: async () => 'HomeWiFi',
  });
  // SSID 按钮在路由页的目标框条件区里，先打开路由面板再新建路由。
  await page.locator('button[data-tab="routes"]').click();
  await page.locator('#addRoute').click();
  const modal = page.locator('.modal.route-modal');
  const targetBox = modal.locator('.target-box').first();
  await targetBox.locator('.collapse-arrow').click();
  // 展开条件区。
  await targetBox.locator('.target-row button:has-text("条件")').click();
  await page.waitForTimeout(50);
  const ssidBtn = targetBox.locator('.ssid-btn');
  await expect(ssidBtn).toBeVisible();
  await ssidBtn.click();
  await page.waitForTimeout(100);
  const panel = targetBox.locator('.ssid-panel');
  await expect(panel).toBeVisible();
  await panel.locator('input[type="checkbox"]').first().check(); // HomeWiFi
  await expect(ssidBtn).toHaveText(/已选 1 个网络.*HomeWiFi/);
});

test('数据流转图：无请求时各阶段显示“—”；有 route_hit 后出现路由/供应商框', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [{ name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null }],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    get_logs: async () => [
      { event: 'route_hit', route: 'R1', time: 't' + Math.floor(Date.now() / 1000), targets: [{ upstream: 'UpA', model: 'm1' }] },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForTimeout(200);
  const box = page.locator('#flowDiagram');
  await expect(box).toBeVisible();
  // 安全分类器阶段已从流转图移除(即使配置里有关键词也不画)。
  await expect(page.locator('.flow-stage.flow-classifier')).toHaveCount(0);
  // 路由阶段只显示实际命中的路由框（R1），供应商阶段单独是 UpA 框。
  await expect(page.locator('.flow-stage.flow-route .flow-card')).toHaveCount(1);
  await expect(page.locator('.flow-stage.flow-route .flow-card')).toContainText('R1');
  // 供应商阶段显示被调用的供应商框。
  await expect(page.locator('.flow-stage.flow-upstream .flow-card')).toHaveCount(1);
  await expect(page.locator('.flow-stage.flow-upstream .flow-card')).toContainText('UpA');
  // 软连接线:阶段级(端口→路由、供应商→模型返回)+ 卡片级直连(路由卡片→供应商卡片)。
  const links = page.locator('#flowDiagram svg.flow-links path.flow-link');
  await expect(links).toHaveCount(3);
  // 路由→供应商段不再有阶段级线:阶段级只有 2 条,卡片直连 1 条。
  await expect(page.locator('#flowDiagram svg.flow-links path.flow-link-card')).toHaveCount(1);
  // 亮色 2 条:端口→路由阶段线 + 最新命中的卡片直连。
  await expect(page.locator('#flowDiagram svg.flow-links path.flow-link-hit')).toHaveCount(2);
  // 端点圆点与曲线一一对应。
  await expect(page.locator('#flowDiagram svg.flow-links circle.flow-link-dot')).toHaveCount(3);
});

test('数据流转图：只显示实际流经的路由，引用链不展开（配置里有但没命中的路由不画）', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      // R1 的目标引用了 R2;但请求只命中 R1 → 只画 R1,R2 不出现。
      routes: [
        { name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }], route: 'R2' }], protocol: null, priority: 1, master: null, kind: null, keywords: [], action: 'block', prompt: null },
        { name: 'R2', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null },
      ],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    get_logs: async () => [
      { event: 'route_hit', route: 'R1', time: 't' + Math.floor(Date.now() / 1000), targets: [{ upstream: 'UpA', model: 'm1' }] },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForTimeout(200);
  const routeCards = page.locator('.flow-stage.flow-route .flow-card');
  await expect(routeCards).toHaveCount(1);
  await expect(routeCards.first()).toContainText('R1');
  // R2 没流经:不画。
  await expect(page.locator('.flow-stage.flow-route .flow-card', { hasText: 'R2' })).toHaveCount(0);
  // 无引用跳卡片(↳ 标记不存在)。
  await expect(page.locator('.flow-stage.flow-route .collapse-arrow')).toHaveCount(0);
});

test('数据流转图：连线路径是平滑贝塞尔（C 指令），几何覆盖相邻阶段间隙', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [{ name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null }],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    get_logs: async () => [
      { event: 'route_hit', route: 'R1', time: 't' + Math.floor(Date.now() / 1000), targets: [{ upstream: 'UpA', model: 'm1' }] },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForTimeout(200);
  const d = await page.locator('#flowDiagram svg.flow-links path.flow-link').first().getAttribute('d');
  // M 起点 + C 两组控制点 = 三次贝塞尔平滑曲线。
  expect(d).toMatch(/^M [\d.]+ [\d.]+ C [\d.]+ [\d.]+, [\d.]+ [\d.]+, [\d.]+ [\d.]+$/);
  // 曲线终点 x 大于起点 x(阶段从左到右排列,连线横向跨越间隙)。
  const nums = d.match(/[\d.]+/g).map(Number);
  expect(nums[4]).toBeGreaterThan(nums[0]);
});

test('路由编辑弹窗：标题旁有路由名称输入框，改名后保存生效', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [{ name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null }],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    save_config: async (args) => {
      window.__SAVED_CFG__ = args.config;
    },
  });
  await page.locator('button[data-tab="routes"]').click();
  // 路由卡片默认折叠,折叠态名称是 .name-text(限定路由面板,避开供应商卡片)。
  await page.locator('#routesList .name-text').first().click();
  const modal = page.locator('.modal.route-modal');
  await expect(modal).toBeVisible();
  // 标题旁的「路由名称」标签 + 输入框预填当前路由名。
  const nameInput = modal.locator('.modal-head .route-name-input');
  await expect(modal.locator('.modal-head .route-name-label')).toHaveText('路由名称');
  await expect(nameInput).toBeVisible();
  await expect(nameInput).toHaveValue('R1');
  // 改名后保存:save_config 收到的配置里路由名已更新。
  await nameInput.fill('Renamed-R');
  await modal.locator('.modal-foot button:has-text("保存")').click();
  await page.waitForFunction(() => document.getElementById('statusText').textContent.length > 0);
  const saved = await page.evaluate(() => window.__SAVED_CFG__ || null);
  expect(saved && saved.routes[0].name).toBe('Renamed-R');
});

test('数据流转图：卡片级直连从路由卡片右缘到供应商卡片左缘', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [{ name: 'R1', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null }],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    get_logs: async () => [
      { event: 'route_hit', route: 'R1', time: 't' + Math.floor(Date.now() / 1000), targets: [{ upstream: 'UpA', model: 'm1' }] },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForTimeout(200);
  // 直连曲线起点 = 路由卡片右缘,终点 = 供应商卡片左缘(卡片边缘,不是阶段框)。
  const geo = await page.evaluate(() => {
    const box = document.getElementById('flowDiagram');
    const path = box.querySelector('path.flow-link-card');
    const nums = path.getAttribute('d').match(/[\d.]+/g).map(Number);
    const rCard = box.querySelector('.flow-card[data-route]').getBoundingClientRect();
    const uCard = box.querySelector('.flow-card[data-upstream]').getBoundingClientRect();
    const boxRect = box.getBoundingClientRect();
    return {
      x1: nums[0], y1: nums[1], x2: nums[6], y2: nums[7],
      routeRight: rCard.right - boxRect.left,
      upLeft: uCard.left - boxRect.left,
      routeMidY: rCard.top + rCard.height / 2 - boxRect.top,
    };
  });
  expect(Math.abs(geo.x1 - geo.routeRight)).toBeLessThan(2);
  expect(Math.abs(geo.x2 - geo.upLeft)).toBeLessThan(2);
  expect(Math.abs(geo.y1 - geo.routeMidY)).toBeLessThan(2);
});

test('数据流转图：多张路由卡片每张都有来自端口接入的入线', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [{ name: 'UpA', enabled: true, protocol: 'openai', base_url: 'http://a', api_key: '', models: ['m1'], model_meta: {} }],
      routes: [
        { name: 'RA', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 1, master: null, kind: null, keywords: [], action: 'block', prompt: null },
        { name: 'RB', match: {}, upstream: 'UpA', model: null, targets: [{ upstream: 'UpA', models: [{ upstream: 'UpA', model: 'm1' }] }], protocol: null, priority: 0, master: null, kind: null, keywords: [], action: 'block', prompt: null },
      ],
      plugins: [],
      local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    get_logs: async () => [
      { event: 'route_hit', route: 'RA', time: 't' + Math.floor(Date.now() / 1000), targets: [{ upstream: 'UpA', model: 'm1' }] },
      { event: 'route_hit', route: 'RB', time: 't' + (Math.floor(Date.now() / 1000) - 60), targets: [{ upstream: 'UpA', model: 'm1' }] },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForTimeout(200);
  const geo = await page.evaluate(() => {
    const box = document.getElementById('flowDiagram');
    const boxRect = box.getBoundingClientRect();
    // 阶段级连线 = 非 .flow-link-card 的线;终点应逐张覆盖每张路由卡片左缘。
    const stageLinks = [...box.querySelectorAll('path.flow-link:not(.flow-link-card)')];
    const ends = stageLinks.map((p) => {
      const n = p.getAttribute('d').match(/[\d.]+/g).map(Number);
      return { x: n[6], y: n[7] };
    });
    const cardLefts = [...box.querySelectorAll('.flow-card[data-route]')].map((c) => {
      const r = c.getBoundingClientRect();
      return { x: r.left - boxRect.left, y: r.top + r.height / 2 - boxRect.top };
    });
    return { ends, cardLefts };
  });
  // 每张路由卡片左缘中点(±2px)都有一条阶段级入线;数一数命中数 = 卡片数
  // (阶段级线里还有 upstream→response 的一条,按终点匹配天然排除)。
  const hitCards = geo.cardLefts.filter((cl) =>
    geo.ends.some((e) => Math.abs(e.x - cl.x) < 2 && Math.abs(e.y - cl.y) < 2));
  expect(hitCards).toHaveLength(geo.cardLefts.length);
});

test('日志页：空日志显示“暂无请求”，清空按钮存在', async ({ page }) => {
  await loadPage(page, {
    get_status: {
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [] },
      upstreams: [], routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
    },
    get_logs: async () => [],
    clear_logs: async () => undefined,
  });
  await page.locator('button[data-tab="logs"]').click();
  await page.waitForTimeout(200);
  await expect(page.locator('#logsList')).toContainText('暂无请求');
  await expect(page.locator('#clearLogsBtn')).toBeVisible();
});

// ---- 数据目录卡片 ----
// 2026-12-18 起输入框直接显示当前路径(可编辑),「浏览…」走原生目录选择
// (helpers 的 dialog mock),「恢复默认」仍走 set_data_dir 空串。

function dataCard(page) {
  return page.locator('.full-row').filter({ has: page.locator('h3:has-text("数据目录")') });
}

test('数据目录卡片:输入框显当前目录,浏览填入选择,迁移调命令', async ({ page }) => {
  await setupSettings(page, { data_dir: 'D:\\programs\\linx-agent\\data' });
  await setMock(page, { set_data_dir: async (args) => { window.__DD_ARGS__ = args; return 'X:\\new'; } });
  const card = dataCard(page);
  await expect(card).toBeVisible();
  // 输入框直接显示当前生效路径(可编辑)。
  const input = card.locator('input[type="text"]');
  await expect(input).toHaveValue('D:\\programs\\linx-agent\\data');
  // 「浏览…」:mock 对话框返回 Y:\picked → 输入框被填成它。
  await setMockDialogPick(page, 'Y:\\picked');
  await card.locator('button:has-text("浏览…")').click();
  await expect(input).toHaveValue('Y:\\picked');
  // 取消(null):输入框保持原值不动。
  await setMockDialogPick(page, null);
  await card.locator('button:has-text("浏览…")').click();
  await expect(input).toHaveValue('Y:\\picked');
  // 点迁移 → 命令带着浏览选中的路径被调。
  page.on('dialog', (d) => d.accept());
  await card.locator('button:has-text("迁移到新位置")').click();
  await page.waitForTimeout(200);
  const args = await page.evaluate(() => window.__DD_ARGS__);
  expect(args.dir).toBe('Y:\\picked');
});

test('数据目录卡片:恢复默认走 set_data_dir 空串,迁移后输入框刷新', async ({ page }) => {
  await setupSettings(page, { data_dir: 'D:\\programs\\linx-agent\\data' });
  let cur = 'D:\\programs\\linx-agent\\data';
  await setMock(page, {
    set_data_dir: async (args) => {
      window.__DD_ARGS__ = args;
      cur = args.dir || 'D:\\programs\\linx-agent\\data';
      return cur;
    },
    // 迁移成功后 loadAll() 会重取 get_status,返回 cur(模拟后端真实状态)。
    get_status: async () => ({
      server: { host: '127.0.0.1', port: 8787, local_urls: [], local_keys: [], route_prefix: null, publish_models: { providers: false, routes: true } },
      upstreams: [], routes: [], plugins: [], local_keys: [],
      logging: { retention_days: 10, log_bodies: false, dir: null },
      gui: { start_minimized: true },
      update: { url: null, local_dir: null },
      data_dir: cur,
    }),
  });
  const card = dataCard(page);
  page.on('dialog', (d) => d.accept());
  await card.locator('button:has-text("恢复默认")').click();
  await page.waitForTimeout(200);
  const args = await page.evaluate(() => window.__DD_ARGS__);
  expect(args.dir).toBe('');
  // 迁移后 loadAll 重取状态:输入框刷新为新目录。
  const input = card.locator('input[type="text"]');
  await expect(input).toHaveValue('D:\\programs\\linx-agent\\data');
  // 输入框清空后直接点「迁移到新位置」= 恢复默认语义(空串)。
  await input.fill('');
  await card.locator('button:has-text("迁移到新位置")').click();
  await page.waitForTimeout(200);
  const args2 = await page.evaluate(() => window.__DD_ARGS__);
  expect(args2.dir).toBe('');
});
