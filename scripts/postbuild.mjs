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
// 用法:node scripts/postbuild.mjs [exe路径,默认 target/release/linx-agent.exe]

import { readFileSync, copyFileSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
// Windows 产物是 linx-agent.exe,macOS/Linux 是无扩展名的 linx-agent;
// 带版本号的更新包名保持同款扩展名(linux/macos 无后缀)。
const binExt = process.platform === "win32" ? ".exe" : "";
const exe =
  process.argv[2] ||
  join(here, "..", "src-tauri", "target", "release", `linx-agent${binExt}`);

if (!existsSync(exe)) {
  console.error(`[postbuild] 找不到编译产物: ${exe}`);
  process.exit(1);
}

// 从 exe 二进制里搜 `agent-build-ts=` 标记,取后面的十进制数字。
function stampFromBinary() {
  try {
    const buf = readFileSync(exe);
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
function stampFromFile() {
  for (const p of [join(dirname(exe), ".build-ts"), join(dirname(exe), "..", ".build-ts")]) {
    if (!existsSync(p)) continue;
    const s = readFileSync(p, "utf8").trim();
    if (/^\d+$/.test(s)) return s;
  }
  return null;
}

const ts = stampFromBinary() || stampFromFile();
if (!ts) {
  console.error(
    "[postbuild] 取不到编译时间戳:exe 里没有 agent-build-ts= 标记,也没有 .build-ts 文件(build.rs 应在编译时写入)"
  );
  process.exit(1);
}

// major.minor 从 Cargo.toml 读(版本三段的前两段不写死,Cargo.toml 是单一来源)。
function versionMM() {
  const manifest = join(here, "..", "src-tauri", "Cargo.toml");
  const m = readFileSync(manifest, "utf8").match(/^\s*version\s*=\s*"([^"]+)"/m);
  const seg = (m?.[1] ?? "0.0.0").split(".");
  return `${seg[0] || "0"}.${seg[1] || "0"}`;
}

const versioned = join(dirname(exe), `linx-agent-${versionMM()}.${ts}${binExt}`);
copyFileSync(exe, versioned);
console.log(`[postbuild] 已生成更新包: ${versioned}`);
