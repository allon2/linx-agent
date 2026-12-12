#!/usr/bin/env bash
# 交叉编译场景的手工 AppImage 组装(linux-arm64 用)。
#
# 背景:tauri-bundler 打 AppImage 要执行 ARM 版 linuxdeploy 及其插件,在
# qemu-user 模拟下 plugin-appimage 探测阶段直接 abort(qemu 8.2 无解)。
# 本脚本全程只用 x86 工具(dpkg-deb/squashfs-tools),不执行任何 ARM 二进制:
#   1. 解 deb 到 AppDir(tauri 的 deb 打包产物 usr/ 结构齐全:bin/lib/图标/桌面文件)
#   2. 放 AppRun(aarch64 版,从 tauri-apps/binary-releases 下载,与 bundler 同源;
#      AppRun 是运行时才执行的 ARM 二进制,打包阶段不需要跑它)
#   3. mksquashfs(x86 原生)压 AppDir,4KiB 对齐后拼在 AppImage runtime 前缀后
#   4. runtime 取 AppImageKit 官方 aarch64 type2 runtime(github AppImage/AppImageKit)
#
# 用法:build-appimage-cross.sh <triple> <ts> [major.minor]
#   例:build-appimage-cross.sh aarch64-unknown-linux-gnu 20261212150000 1.0
#   major.minor 省略时从 src-tauri/Cargo.toml 读(版本前两段不写死)。
# 产物:src-tauri/target/<triple>/release/bundle/appimage/linx-agent_<mm>.<ts>_aarch64.AppImage
set -euo pipefail

TRIPLE="$1"
TS="$2"
APP_ARCH=aarch64

# 版本前两段:参数给了用参数;否则从 Cargo.toml 的 package.version 读前两段。
if [ $# -ge 3 ] && [ -n "$3" ]; then
  MM="$3"
else
  MM=$(grep -m1 -E '^\s*version\s*=\s*"' src-tauri/Cargo.toml | sed -E 's/.*"([0-9]+)\.([0-9]+)\..*"/\1.\2/')
fi

td="src-tauri/target/$TRIPLE/release"
deb_dir="$td/bundle/deb"
out_dir="$td/bundle/appimage"
mkdir -p "$out_dir"

# deb 包名形如 linx-agent_<mm>.<ts>_arm64.deb
deb=$(ls "$deb_dir"/linx-agent_"$MM"."$TS"_arm64.deb | head -1)
echo "[appimage-cross] deb = $deb"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
appdir="$work/linx-agent.AppDir"
mkdir -p "$appdir"

# 1. 解 deb(tauri deb 的 data 目录 = usr/bin,usr/lib,usr/share,...)
dpkg-deb -x "$deb" "$appdir"
echo "[appimage-cross] 解包完成:$(find "$appdir" -name 'linx-agent' -o -name '*.desktop' | head -3 | tr '\n' ' ')"

# 2. 桌面文件与图标路径:desktop 的 Exec 通常是 linx-agent(bin 已在 usr/bin)
#    AppImage 规范:图标放 usr/share/icons 已满足;AppRun 放根。
run=$(mktemp)
curl -sSL -o "$run" "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-aarch64"
chmod +x "$run"
cp "$run" "$appdir/AppRun"

# 3. runtime(AppImageKit 官方 aarch64 type2 runtime)
runtime="$work/runtime-aarch64"
curl -sSL -o "$runtime" "https://github.com/AppImage/AppImageKit/releases/download/continuous/runtime-aarch64"
chmod +x "$runtime"

# 4. mksquashfs:AppImage spec 要求 squashfs 起始偏移与 runtime 页对齐(4KiB)。
#    type2 runtime 自身大小对齐到 4KiB,所以直接 cat 即可(runtime 尾部有 padding)。
sq="$work/squashfs.img"
mksquashfs "$appdir" "$sq" -comp xz -all-root -noappend -quiet -no-progress

out="$out_dir/linx-agent_${MM}.${TS}_${APP_ARCH}.AppImage"
cat "$runtime" "$sq" > "$out"
chmod +x "$out"

# 校验:squashfs 起始偏移(runtime 大小)必须是 4096 的倍数
size=$(stat -c%s "$runtime")
rem=$((size % 4096))
if [ "$rem" -ne 0 ]; then
  echo "[appimage-cross] 警告:runtime 大小 $size 不是 4096 的倍数(偏移未对齐),AppImage 可能无法挂载" >&2
fi

echo "[appimage-cross] 已生成: $out ($(du -h "$out" | cut -f1), runtime=$size bytes, offset rem=$rem)"
