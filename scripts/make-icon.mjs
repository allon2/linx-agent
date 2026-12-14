// 生成 Linx Agent 应用图标源图 app-icon.png(1024×1024,RGBA)。
//
// 设计:品牌橙(#d97757,与 ui/styles.css --accent 一致)圆角方块铺底 +
// 白色**双链环**(Linx = links:链起客户端与上游的两节链环,45° 对角
// 排布、上下交锁编织——上交叉左环在上、下交叉右环在上,真实链感)。
// 与界面 .logo 的中转语义一脉相承,但符号直接呼应品牌名。
//
// **圆角外 alpha = 0 透明**(不铺白底):托盘/任务栏深色背景下不再出现
// 白色方块,轮廓就是圆角方块本身;AA 边缘按覆盖度写 alpha 渐变。
//
// 用法:node scripts/make-icon.mjs  → 输出 scripts/icon-src/app-icon.png
// 之后 npx tauri icon scripts/icon-src/app-icon.png 生成全平台图标。
//
// 仅用 node 内置能力手写 PNG(Zlib deflate + CRC32),不依赖图像库。

import { writeFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const outPath = join(here, "icon-src", "app-icon.png");

const SIZE = 1024;
const BG_R = 0xd9, BG_G = 0x77, BG_B = 0x57; // 品牌橙(ui --accent)
const FG_R = 0xff, FG_G = 0xff, FG_B = 0xff; // 链环:纯白
const CORNER = 230; // 圆角半径(≈22%;托盘小尺寸下四角读得出圆润)

// ---------- 几何 ----------
// 圆角矩形 SDF 取反:值>0 在内部。
function roundedRectDist(x, y, cx, cy, hw, hh, r) {
  const dx = Math.abs(x - cx) - (hw - r);
  const dy = Math.abs(y - cy) - (hh - r);
  const ax = Math.max(dx, 0), ay = Math.max(dy, 0);
  return (Math.hypot(ax, ay) + Math.min(Math.max(dx, dy), 0)) * -1;
}

// 点到线段距离。
function segDist(px, py, x1, y1, x2, y2) {
  const dx = x2 - x1, dy = y2 - y1;
  const len2 = dx * dx + dy * dy;
  let t = ((px - x1) * dx + (py - y1) * dy) / len2;
  t = Math.max(0, Math.min(1, t));
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}

// 链环参数(链空间:链水平躺放,中心 (512,512))。
// 内洞分离的互扣:洞径 = 2*(R-T/2),洞缘间距 = 端距 - 洞径 > 0。
// 取 T=110、R=150(洞径 190)、端距 220(洞缘距 30,外廓交叠带 2R-220=80):
// 上下两处实壁咬口、洞不粘连,经典「两个链环相扣」。
const RING_R = 150;   // 环帽半径(外廓半高 = 150)
const RING_T = 110;   // 环壁厚
const A_X1 = 220, A_X2 = 410; // 环 A 芯线(长 190)
const B_X1 = 630, B_X2 = 820; // 环 B 芯线(端距 220)
const CHAIN_Y = 512;

// 屏幕坐标 → 链空间:绕中心旋转 -45°(链在屏幕上呈左上→右下对角)。
const COS = Math.SQRT1_2, SIN = Math.SQRT1_2;
function toChain(x, y) {
  const dx = x - SIZE / 2, dy = y - SIZE / 2;
  return [SIZE / 2 + dx * COS + dy * SIN, SIZE / 2 - dx * SIN + dy * COS];
}

// 链环「内部度」:值>0 在环壁内(环 = 芯线胶囊沿法向 ±T/2 的带)。
function ringDist(x, y, x1, x2) {
  const [qx, qy] = toChain(x, y);
  const core = segDist(qx, qy, x1, CHAIN_Y, x2, CHAIN_Y) - RING_R;
  return RING_T / 2 - Math.abs(core);
}

// 链环**外扩缝隙带**:值>0 在「环壁外扩 GAP」的环带内(不含环壁本体)。
// 编织时压环上/下层先铺这道底色缝,被压环与压环白墙之间有一道橙缝,
// 交叠关系一眼可读(白压白看不出编织,链节图标的标准画法)。
const WEAVE_GAP = 22;
function ringGapDist(x, y, x1, x2) {
  const [qx, qy] = toChain(x, y);
  const core = segDist(qx, qy, x1, CHAIN_Y, x2, CHAIN_Y) - RING_R;
  const outer = RING_T / 2 + WEAVE_GAP - Math.abs(core); // 外扩环带
  return Math.min(outer, Math.abs(core) - RING_T / 2);    // 不含本体:|core|>T/2
}

const AA = 3;
function smooth(d) {
  return Math.max(0, Math.min(1, d / AA));
}

// ---------- 像素循环 ----------
// 绘制顺序 = 编织。剪切分界线取**链空间 y = CHAIN_Y**(链轴):
// 链轴把屏幕分成两半——上交叉点(链空间 y≈512-R)在轴上方一侧,
// 下交叉点(链空间 y≈512+R)在另一侧,离轴都是整整一个 R,剪切边
// 远离交叉区。先画 A,再画 B(B 全局压 A),最后在「轴上方」半平面
// 重画 A → 上交叉 A 在上、下交叉 B 在上,真实链锁。
const raw = Buffer.alloc(SIZE * (SIZE * 4 + 1));
let p = 0;
for (let y = 0; y < SIZE; y++) {
  raw[p++] = 0; // PNG filter: None
  for (let x = 0; x < SIZE; x++) {
    const bg = roundedRectDist(x, y, SIZE / 2, SIZE / 2, SIZE / 2, SIZE / 2, CORNER);
    const bgA = Math.max(0, Math.min(1, bg / 3));
    // 圆角外:全透明(托盘不再有白方块)。
    let r = 255, g = 255, b = 255, a = 0;
    if (bgA > 0) {
      r = BG_R; g = BG_G; b = BG_B;
      a = bgA; // 覆盖度即 alpha:内部 1,AA 边缘渐变(软边,不混白,深底无白晕)
      r = BG_R; g = BG_G; b = BG_B;
      // 形状判定用原始屏幕坐标(ringDist 内部自己转链空间);
      // toChain 只为编织分界取一次链空间 y——不要把已转换坐标再传进
      // ringDist(会二次旋转 90°,链环变竖直)。
      const [, qy] = toChain(x, y);
      const dA = ringDist(x, y, A_X1, A_X2);
      const dB = ringDist(x, y, B_X1, B_X2);
      const aA = smooth(dA), aB = smooth(dB);
      // 环 A。
      if (aA > 0) {
        r += (FG_R - r) * aA; g += (FG_G - g) * aA; b += (FG_B - b) * aA;
      }
      // 环 B(压 A):铺 B 的外扩底色描边,但**只在链轴下方半平面**
      // (下交叉 B 在上,缝该切在 A 上;上半平面 B 在 A 下面,不能切)。
      if (qy >= CHAIN_Y) {
        const aGapB = smooth(ringGapDist(x, y, B_X1, B_X2));
        if (aGapB > 0) {
          r += (BG_R - r) * aGapB; g += (BG_G - g) * aGapB; b += (BG_B - b) * aGapB;
        }
      }
      if (aB > 0) {
        r += (FG_R - r) * aB; g += (FG_G - g) * aB; b += (FG_B - b) * aB;
      }
      // 链轴上方半平面 A 重画(编织:A 在上):先铺 A 的外扩底色描边
      // (把 B 切出橙缝),再画 A 白体。
      if (qy < CHAIN_Y) {
        const aGapA = smooth(ringGapDist(x, y, A_X1, A_X2));
        if (aGapA > 0) {
          r += (BG_R - r) * aGapA; g += (BG_G - g) * aGapA; b += (BG_B - b) * aGapA;
        }
        if (aA > 0) {
          r += (FG_R - r) * aA; g += (FG_G - g) * aA; b += (FG_B - b) * aA;
        }
      }
      // 圆角 AA 边缘:alpha 已按覆盖度写入,颜色不再往白混(透明底上混白
      // 会在深色托盘/任务栏出白晕);链环绘制的混色保持原样。
      // (a 在进入 if 分支时已 = bgA,无需再改。)
    }
    raw[p++] = Math.round(r);
    raw[p++] = Math.round(g);
    raw[p++] = Math.round(b);
    raw[p++] = Math.round(a * 255);
  }
}

// ---------- PNG 编码 ----------
function crc32(buf) {
  let table = crc32.table;
  if (!table) {
    table = crc32.table = new Int32Array(256);
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      table[n] = c;
    }
  }
  let c = -1;
  for (let i = 0; i < buf.length; i++) c = table[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
}
function chunk(type, data) {
  const out = Buffer.alloc(8 + data.length + 4);
  out.writeUInt32BE(data.length, 0);
  out.write(type, 4, "ascii");
  data.copy(out, 8);
  out.writeUInt32BE(crc32(Buffer.concat([Buffer.from(type, "ascii"), data])), 8 + data.length);
  return out;
}
const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(SIZE, 0);
ihdr.writeUInt32BE(SIZE, 4);
ihdr[8] = 8;  // bit depth
ihdr[9] = 6;  // color type: truecolor RGBA(圆角外透明)

const png = Buffer.concat([
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  chunk("IHDR", ihdr),
  chunk("IDAT", deflateSync(raw, { level: 9 })),
  chunk("IEND", Buffer.alloc(0)),
]);

mkdirSync(dirname(outPath), { recursive: true });
writeFileSync(outPath, png);
console.log(`[make-icon] wrote ${outPath} (${SIZE}x${SIZE})`);
