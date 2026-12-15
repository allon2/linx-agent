// 打包后处理:把编译产物复制成带版本号的文件名。
//
// `npm run build`(tauri build)完成后,把 target/release/linx-agent.exe 复制为
// <bin>-<major.minor>.<编译时间>.exe。major.minor 从 Cargo.toml 读(**不写死**,
// 改 Cargo.toml 版本号即全局生效);编译时间优先从 exe 二进制里读 `agent-build-ts=`
// 标记(main.rs 的 BUILD_STAMP 保证以明文存在,与自更新器 updater.rs 同源),
// 兜底读 build.rs 写的时间戳文件(target/release/.build-ts 或 target/.build-ts)。
// 带版本号的文件是「更新包」:网关「更新并重启」扫描到它后替换正在运行的
// 不带版本号 linx-agent.exe(成为正式版本),然后把它删掉。
//
// 用法:
//   node scripts/postbuild.mjs [exe路径,默认 target/release/linx-agent.exe]
//   node scripts/postbuild.mjs --setup <nsis-setup.exe 路径> [版本来源exe路径]
//     (--setup:重命名 NSIS 安装包为规范名 <bin>-<mm>.<ts>-setup.exe,
//      版本号与免安装包同源——安装包里没有编译标记,版本从免安装包 exe 读;
//      第二参数指定版本来源 exe,交叉编译(windows-arm64)时产物在
//      target/<triple>/release,默认路径 target/release 下没有,必须显式传)

import { readFileSync, copyFileSync, renameSync, existsSync, rmSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
// Windows 产物是 linx-agent.exe,macOS/Linux 是无扩展名的 linx-agent;
// 带版本号的更新包名保持同款扩展名(linux/macos 无后缀)。
const binExt = process.platform === "win32" ? ".exe" : "";

// 版本时间戳:优先从 exe 二进制里搜 `agent-build-ts=` 标记(main.rs 的
// BUILD_STAMP 保证以明文存在,与自更新器 updater.rs 同源)。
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

// 兜底:build.rs 写的时间戳文件(exe 旁边或 target 根目录)。
function stampFromFile(exePath) {
  for (const p of [join(dirname(exePath), ".build-ts"), join(dirname(exePath), "..", ".build-ts")]) {
    if (!existsSync(p)) continue;
    const s = readFileSync(p, "utf8").trim();
    if (/^\d+$/.test(s)) return s;
  }
  return null;
}

// major.minor 从 Cargo.toml 读(版本三段的前两段不写死,Cargo.toml 是单一来源)。
function versionMM() {
  const manifest = join(here, "..", "src-tauri", "Cargo.toml");
  const m = readFileSync(manifest, "utf8").match(/^\s*version\s*=\s*"([^"]+)"/m);
  const seg = (m?.[1] ?? "0.0.0").split(".");
  return `${seg[0] || "0"}.${seg[1] || "0"}`;
}

// --setup 分支:重命名 NSIS 安装包为规范名。tauri 出的安装包名是
// <productName>_<version>_<arch>-setup.exe(version 为 --config 注入的真实
// 版本)——保留它也能用,但与免安装包命名不同源;这里统一重排成
// linx-agent-<mm>.<ts>-setup.exe,版本号直接读免安装包 exe 的编译标记,
// 保证「安装包版本 = 免安装包版本」严格一致(同一次编译)。
// 用法:node scripts/postbuild.mjs --setup <tauri 生成的 setup 路径>
if (process.argv[2] === "--setup") {
  const setupPath = process.argv[3];
  // 版本来源 exe:默认原生 target/release/linx-agent(.exe);交叉编译
  // (arm64 setup 在 x64 runner 上产出)传第 4 参指定 target/<triple>/ 下的
  // 免安装包——安装包内无编译标记,版本必须从同一次编译的免安装包 exe 读。
  const mainExe = process.argv[4] || join(here, "..", "src-tauri", "target", "release", `linx-agent${binExt}`);
  if (!setupPath || !existsSync(setupPath)) {
    console.error(`[postbuild] --setup:找不到 NSIS 安装包: ${setupPath ?? "(未指定)"}`);
    process.exit(1);
  }
  // 版本号来源:免安装包 exe(编译标记)→ .build-ts 文件兜底。
  const ts = (existsSync(mainExe) && stampFromBinary(mainExe)) || stampFromFile(mainExe);
  if (!ts) {
    console.error("[postbuild] --setup:取不到编译时间戳(免安装包 exe 缺 agent-build-ts= 标记且无 .build-ts 文件)");
    process.exit(1);
  }
  const renamed = join(dirname(setupPath), `linx-agent-${versionMM()}.${ts}-setup${binExt}`);
  // 同名已存在(重复打版)先删,避免 rename 失败。
  try {
    if (existsSync(renamed)) rmSync(renamed);
  } catch {}
  renameSync(setupPath, renamed);
  console.log(`[postbuild] 已重命名安装包: ${renamed}`);
  process.exit(0);
}

const exe =
  process.argv[2] ||
  join(here, "..", "src-tauri", "target", "release", `linx-agent${binExt}`);

if (!existsSync(exe)) {
  console.error(`[postbuild] 找不到编译产物: ${exe}`);
  process.exit(1);
}

const ts = stampFromBinary(exe) || stampFromFile(exe);
if (!ts) {
  console.error(
    "[postbuild] 取不到编译时间戳:exe 里没有 agent-build-ts= 标记,也没有 .build-ts 文件(build.rs 应在编译时写入)"
  );
  process.exit(1);
}

const versioned = join(dirname(exe), `linx-agent-${versionMM()}.${ts}${binExt}`);
copyFileSync(exe, versioned);
console.log(`[postbuild] 已生成更新包: ${versioned}`);
