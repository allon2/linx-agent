// 本地打 NSIS 安装包(setup.exe)的入口脚本。
//
// 背景:免安装更新包(`npm run build`)的版本号 = exe 里的 `agent-build-ts=`
// 编译标记(编译机本地时间);NSIS 安装包的版本号来自 tauri.conf.json 的
// version(0.0.0 占位),安装包元数据(添加/删除程序、安装界面)都用它——
// 直接打会得到 0.0.0 的安装包。本脚本对齐 release.yml 的 CI 先例,用
// `--config` 把真实版本(0.0.<时间戳>)注入。
//
// 版本一致性的关键:两遍编译之间用 **AGENT_BUILD_TS_OVERRIDE 把时间戳钉死**
// (CI 多平台打版用的就是它,build.rs 优先读它)。第一遍若重编,时间戳是
// 新的;读出该时间戳后,第二遍(NSIS)连同它内部的重编(实测 `--config`
// 注入会让 tauri CLI 改写 bundle 配置、build.rs 重跑、时间戳刷新——纯
// `--no-bundle` + `--bundles nsis` 两遍并不构成 no-op)都被钉在同一时间戳,
// 安装包版本 = exe 编译标记,严格同值。不做钉死的话第二遍重编出的 exe 带
// 新时间戳,版本元数据却是旧值,自更新按编译标记比对会出错。
//
// 用法:
//   npm run build              # 先出免安装包(推荐,两步产物同源)
//   npm run build:setup        # 再出 NSIS 安装包
//   npm run build:setup 也可单独跑(内部会先编一次免安装 exe 取时间戳)。

import { readFileSync, existsSync, readdirSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const targetDir = join(root, "src-tauri", "target");
const mainExe = join(
  targetDir,
  "release",
  process.platform === "win32" ? "linx-agent.exe" : "linx-agent",
);
const buildTsFile = join(targetDir, ".build-ts");

// 通过 node 直接跑 tauri CLI 的 JS 入口(绕开 npx.cmd 的 shell 引号地狱,
// --config 的 JSON 参数原样传递,Windows/macOS/Linux 通用)。
const tauriCli = join(root, "node_modules", "@tauri-apps", "cli", "tauri.js");

function runTauri(args, extraEnv = {}) {
  console.log(
    `[build-setup] tauri ${args.join(" ")}${
      Object.keys(extraEnv).length ? `  (env: ${Object.entries(extraEnv).map(([k, v]) => `${k}=${v}`).join(" ")})` : ""
    }`,
  );
  const r = spawnSync(process.execPath, [tauriCli, ...args], {
    stdio: "inherit",
    cwd: root,
    env: { ...process.env, ...extraEnv },
  });
  if (r.status !== 0) process.exit(r.status ?? 1);
}

function runNode(script, args = [], extraEnv = {}) {
  console.log(`[build-setup] node ${script} ${args.join(" ")}`);
  const r = spawnSync(process.execPath, [script, ...args], {
    stdio: "inherit",
    cwd: root,
    env: { ...process.env, ...extraEnv },
  });
  if (r.status !== 0) process.exit(r.status ?? 1);
}

// 从 exe 二进制里搜 `agent-build-ts=` 标记(与 postbuild.mjs / updater.rs 同源)。
function stampFromBinary(exePath) {
  try {
    const buf = readFileSync(exePath);
    const marker = Buffer.from("agent-build-ts=");
    const pos = buf.indexOf(marker);
    if (pos < 0) return null;
    let end = pos + marker.length;
    while (end < buf.length && buf[end] >= 0x30 && buf[end] <= 0x39) end++;
    const digits = buf.slice(pos + marker.length, end).toString("ascii");
    return /^\d{8,}$/.test(digits) ? digits : null;
  } catch {
    return null;
  }
}

// 兜底:build.rs 写的时间戳文件(target/.build-ts)。
function stampFromFile() {
  try {
    const s = readFileSync(buildTsFile, "utf8").trim();
    return /^\d+$/.test(s) ? s : null;
  } catch {
    return null;
  }
}

// major.minor 从 Cargo.toml 读(不写死)。
function versionMM() {
  const m = readFileSync(join(root, "src-tauri", "Cargo.toml"), "utf8").match(
    /^\s*version\s*=\s*"([^"]+)"/m,
  );
  const seg = (m?.[1] ?? "0.0.0").split(".");
  return `${seg[0] || "0"}.${seg[1] || "0"}`;
}

// 第 1 遍:确保免安装 exe 存在且与当前源码一致(没改就 cargo no-op,
// 时间戳保持不变;有现成产物时这一步仍然要跑——tauri build --no-bundle
// 在 no-op 情况下秒回,顺带保证 exe 一定在)。
runTauri(["build", "--no-bundle"]);
runNode(join(root, "scripts", "postbuild.mjs"));

let ts = stampFromBinary(mainExe) || stampFromFile();
if (!ts) {
  console.error(
    "[build-setup] 取不到编译时间戳:免安装包 exe 缺 agent-build-ts= 标记,且无 .build-ts 文件",
  );
  process.exit(1);
}
const version = `${versionMM()}.${ts}`;
console.log(`[build-setup] 安装包版本: ${version}`);

// 第 2 遍:出 NSIS 安装包。--config 注入真实版本(安装包元数据);
// AGENT_BUILD_TS_OVERRIDE 钉死时间戳——第二遍即使重编(CI 同款机制,
// build.rs 优先读 Override),exe 里的编译标记也是同一个值。
runTauri(
  ["build", "--bundles", "nsis", "--config", JSON.stringify({ version })],
  { AGENT_BUILD_TS_OVERRIDE: ts },
);

// 找最新出的安装包,重排为规范名 linx-agent-<mm>.<ts>-setup.exe。
const nsisDir = join(targetDir, "release", "bundle", "nsis");
let setupSrc = null;
let setupMtime = 0;
for (const name of existsSync(nsisDir) ? readdirSync(nsisDir) : []) {
  if (!name.toLowerCase().endsWith("-setup.exe")) continue;
  const p = join(nsisDir, name);
  const m = statSync(p).mtimeMs;
  if (m > setupMtime) {
    setupMtime = m;
    setupSrc = p;
  }
}
if (!setupSrc) {
  console.error("[build-setup] NSIS 出包目录里找不到 *-setup.exe(检查 tauri build 输出)");
  process.exit(1);
}
runNode(join(root, "scripts", "postbuild.mjs"), ["--setup", setupSrc]);
console.log(`[build-setup] 完成:安装包版本 ${version}`);
