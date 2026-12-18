// 前端自动化测试共享工具。
//
// 前端 app.js 在脚本顶层执行 `const { invoke } = window.__TAURI__.core;`，
// 纯浏览器环境下没有 Tauri 运行时，必须在页面加载前注入 __TAURI__ mock，
// 否则页面加载即报错，所有测试无法进行。
//
// 方案：把 mock 数据直接内嵌到 addInitScript 的**字符串脚本**中，使
// __TAURI_MOCK__ 在页面脚本（app.js / loadAll）执行前就已就绪。invoke
// 每次调用都实时读取 window.__TAURI_MOCK__，运行中也可通过 setMock 修改。

// 序列化 mock 表：函数值用 __FN__: 前缀 + toString()，在页面内 eval 还原。
function serializeMock(mock) {
  const out = {};
  for (const [k, v] of Object.entries(mock || {})) {
    if (typeof v === 'function') {
      out[k] = '__FN__:' + v.toString();
    } else {
      out[k] = v;
    }
  }
  return out;
}

// 在每个页面导航前注入：构造 window.__TAURI__ 并预置 __TAURI_MOCK__。
// 返回一个字符串（Playwright 会原样注入页面），字符串里 serialized 已被
// JSON.stringify 写死，不依赖任何闭包变量。
export const tauriInitScript = (mock = {}) => {
  const serialized = JSON.stringify(serializeMock(mock));
  return `
    (() => {
      const rebuilt = {};
      const raw = ${JSON.stringify(serialized)};
      for (const [k, v] of Object.entries(JSON.parse(raw))) {
        if (typeof v === 'string' && v.startsWith('__FN__:')) {
          // eslint-disable-next-line no-eval
          rebuilt[k] = eval('(' + v.slice(7) + ')');
        } else {
          rebuilt[k] = v;
        }
      }
      window.__TAURI_MOCK__ = rebuilt;
      window.__TAURI__ = {
        core: {
          invoke: async (cmd, args) => {
            const handler = (window.__TAURI_MOCK__ || {})[cmd];
            if (typeof handler === 'function') return handler(args);
            if (handler !== undefined) return handler;
            // 默认兜底。
            if (cmd === 'get_status') {
              return {
                server: {
                  host: '127.0.0.1',
                  port: 8787,
                  local_urls: [],
                  local_keys: [],
                  proxy: null,
                  route_prefix: null,
                  publish_models: { providers: false, routes: true },
                },
                upstreams: [],
                routes: [],
                plugins: [],
                local_keys: [],
                logging: { retention_days: 10, log_bodies: false, dir: null },
                gui: { start_minimized: true },
                update: { url: null, local_dir: null },
              };
            }
            if (cmd === 'get_version') {
              return { version: '0.0.20261205012151', build_ts: 1733355701, os: 'Windows 10', arch: 'x64', app_exe: '' };
            }
            if (cmd === 'get_client_configs') return [];
            if (cmd === 'gateway_effective_models') return [];
            if (cmd === 'list_wifi_networks') return [];
            if (cmd === 'current_wifi_ssid') return null;
            if (cmd === 'get_usage_stats') {
              return { total: { name: '', requests: 0, errors: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, body_bytes: 0, duration_ms: 0, cost_usd: 0, priced: 0 }, by_day: [], by_key: [], by_model: [] };
            }
            // 「加载更多」(文件日志分页):默认兜底 = 没有更早的文件日志。
            if (cmd === 'get_file_logs_before') return [];
            return null;
          },
        },
        // 事件 mock:注册进 callbacks 表,测试里直接调用模拟 Rust 侧 emit。
        event: {
          callbacks: {},
          listen: async (name, cb) => {
            (window.__TAURI__.event.callbacks[name] =
              window.__TAURI__.event.callbacks[name] || []).push(cb);
            return () => {};
          },
          emit: async () => {},
        },
        // 原生对话框 mock:测试里用 setMockDialog 注入返回路径(取消=null)。
        dialog: {
          open: async (opts) => (window.__TAURI_MOCK_DIALOG__ || { open: null }).openResult ?? null,
        },
      };
    })();
  `;
};

// 运行中修改 mock（页面已加载后可用；不跨 reload）。
export function setMock(page, mock = {}) {
  const serializable = serializeMock(mock);
  return page.evaluate((m) => {
    const rebuilt = {};
    for (const [k, v] of Object.entries(m || {})) {
      if (typeof v === 'string' && v.startsWith('__FN__:')) {
        // eslint-disable-next-line no-eval
        rebuilt[k] = eval('(' + v.slice(7) + ')');
      } else {
        rebuilt[k] = v;
      }
    }
    window.__TAURI_MOCK__ = rebuilt;
  }, serializable);
}

// 设置原生目录对话框的返回值(「浏览…」按钮用):传 null = 模拟用户取消。
export function setMockDialogPick(page, path) {
  return page.evaluate((p) => {
    window.__TAURI_MOCK_DIALOG__ = { openResult: p };
  }, path);
}

// 在页面加载前注入 mock 并打开首页，等待 app.js 渲染完成。
export async function loadPage(page, mock = {}) {
  await page.addInitScript(tauriInitScript(mock));
  await page.goto(INDEX_URL);
  await page.waitForFunction(() => document.getElementById('serverInfo') !== null);
}

// 应用首页地址:playwright.config.js 按自身位置算好(__dirname 相对路径,
// 主检出/worktree 都对)写进 INDEX_URL 环境变量,这里只读——helpers 被
// Playwright 按 CJS 转译,import.meta 在这里不可用(见 config 注释)。
export const INDEX_URL = process.env.INDEX_URL || 'file:///F:/pythonlogs/agent/ui/index.html';
