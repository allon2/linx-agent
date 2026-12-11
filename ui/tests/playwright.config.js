// @ts-check
const { defineConfig, devices } = require('@playwright/test');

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
