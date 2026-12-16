// @ts-check
const { defineConfig, devices } = require('@playwright/test');
const path = require('path');

// 首页地址按配置文件自身位置解析(../index.html),经环境变量传给 helpers.js——
// 不硬编码盘符,主检出与 worktree(C:\...\下载更新)都能跑;此前写死 F 盘
// file:// 路径,worktree 里改了 app.js 测的还是主检出的旧代码(表现为
// "测试全红但改动明明已做")。不能放 helpers.js 里用 import.meta:helpers
// 被 Playwright 按 CJS 转译,import.meta 直接语法错误。
process.env.INDEX_URL =
  'file:///' + path.resolve(__dirname, '..', 'index.html').replace(/\\/g, '/');

module.exports = defineConfig({
  testDir: '.',
  // 全量跑时不并行，避免多个 page 同时操作 localStorage / DOM 互相干扰；
  // 单个 spec 内部的 test 串行执行，模拟真实用户顺序操作。
  fullyParallel: false,
  maxFailures: 10,
  reporter: process.env.CI ? 'github' : 'list',
  use: {
    baseURL: 'http://localhost:5173',
    trace: 'on-first-retry',
    screenshot: 'only-on-failure',
    // 语言现在按操作系统自动适配(navigator.language):测试用例用中文文案定位,
    // 统一固定 zh-CN,避免跟随测试机/浏览器默认 locale 变成英文找不到元素。
    locale: 'zh-CN',
    // 文件方式打开首页（纯静态前端，无构建步骤）；如需本地服务器可改用 webServer。
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'] },
    },
  ],
});
