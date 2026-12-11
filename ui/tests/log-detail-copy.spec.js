// 日志详情弹窗:输入(用户消息)/模型返回 段落带「复制」按钮。
// 点击把该段文本写入剪贴板,按钮短暂变「已复制」;空段落不显示按钮。
import { test, expect } from '@playwright/test';
import { loadPage } from './helpers.js';

const BASE = Math.floor(Date.now() / 1000);

async function openLogs(page) {
  await loadPage(page, {
    get_logs: [
      {
        time: 't' + (BASE - 1),
        client: 'gemini',
        model: 'glm-5.3-flash',
        upstream: 'csii',
        status: 200,
        mode: 'translate gemini → openai',
        input: '<USER_REQUEST>hello</USER_REQUEST>',
        output: 'Hi there!',
      },
      {
        time: 't' + (BASE - 2),
        event: 'route_hit',
        route: 'img-route',
      },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
}

test('日志详情:输入/模型返回段落带复制按钮,点击写入剪贴板', async ({ page }) => {
  await openLogs(page);
  // 授予剪贴板权限(Chromium 需要显式授权)。
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
  // 列表倒序(最新在上):gemini 请求行在第二行。
  const row = page.locator('#logsList tbody tr').nth(1);
  await expect(row).toContainText('glm-5.3-flash');
  await row.locator('button:has-text("详情")').click();
  const modal = page.locator('.log-detail-modal');
  await expect(modal).toBeVisible();
  const sections = modal.locator('.log-detail-section');
  await expect(sections).toHaveCount(2);
  // 输入段:复制按钮存在,点击后剪贴板 = 该段文本。
  const inputCopy = sections.nth(0).locator('button.log-detail-copy');
  await expect(inputCopy).toHaveText('复制');
  await inputCopy.click();
  const clip1 = await page.evaluate(() => navigator.clipboard.readText());
  expect(clip1).toBe('<USER_REQUEST>hello</USER_REQUEST>');
  // 按钮短暂显示「已复制」后复原。
  await expect(inputCopy).toHaveText('已复制');
  await expect(inputCopy).toHaveText('复制', { timeout: 3000 });
  // 模型返回段:同样可复制。
  const outputCopy = sections.nth(1).locator('button.log-detail-copy');
  await outputCopy.click();
  const clip2 = await page.evaluate(() => navigator.clipboard.readText());
  expect(clip2).toBe('Hi there!');
});

test('日志详情:空段落不显示复制按钮(显示「无内容」)', async ({ page }) => {
  // 构造一条只有 input、没有 output 的日志:模型返回段无复制按钮。
  await loadPage(page, {
    get_logs: [
      {
        time: 't' + BASE,
        client: 'gemini',
        model: 'glm-5.3-flash',
        upstream: 'csii',
        status: 200,
        mode: 'forward',
        input: 'only input',
        output: '',
      },
    ],
  });
  await page.locator('button[data-tab="logs"]').click();
  await expect(page.locator('#logsList table')).toBeVisible();
  await page.locator('#logsList tbody tr').first().locator('button:has-text("详情")').click();
  const modal = page.locator('.log-detail-modal');
  const sections = modal.locator('.log-detail-section');
  await expect(sections).toHaveCount(2);
  // 输入段有复制按钮;模型返回段为空 → 只有「无内容」,没有按钮。
  await expect(sections.nth(0).locator('button.log-detail-copy')).toHaveCount(1);
  await expect(sections.nth(1).locator('button.log-detail-copy')).toHaveCount(0);
  await expect(sections.nth(1)).toContainText('无内容');
});
