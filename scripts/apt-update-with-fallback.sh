#!/usr/bin/env bash
# apt-get update,带微软源抖动兜底(默认保留,失败才退备份)。
#
# runner 预置的 packages.microsoft.com 源偶发 403 "no longer signed"
# (2026-12-16 linux-arm64 实证:CDN 抖动,半小时前同镜像还正常),而
# apt-get update 只要任一源失败就整体退出 100,挂掉整个 job。
#
# 策略:**默认保留微软源**(runner 标配状态不动);瞬态抖动先快速重试,
# 连续失败才退回备份路径——把含该域名的源文件挪到 /etc/apt/disabled-sources/
# 再 update 一次。本仓库要装的包全部来自 Ubuntu 官方源,微软源索引缺失
# 毫无影响;备份路径下若仍失败,照常让步骤红(真实网络问题值得暴露)。
#
# 用法:bash scripts/apt-update-with-fallback.sh
set -e

# 备份动作:把 packages.microsoft.com 的源文件(.list 一行式 / .sources
# deb822 都覆盖)挪出 sources.list.d,update 不再访问该域名。
disable_ms_sources() {
  sudo mkdir -p /etc/apt/disabled-sources
  while IFS= read -r f; do
    echo "禁用抖动源: $f"
    sudo mv "$f" /etc/apt/disabled-sources/
  done < <(grep -l 'packages.microsoft.com' \
    /etc/apt/sources.list.d/*.list /etc/apt/sources.list.d/*.sources 2>/dev/null || true)
}

# 默认路径:微软源在场,正常 update;瞬态抖动快速重试(3 次,间隔 5s)。
ok=0
for i in 1 2 3; do
  if sudo apt-get update; then ok=1; break; fi
  echo "apt-get update 第 $i 次失败(疑似 packages.microsoft.com 抖动),重试…"
  sleep 5
done

# 备份路径:连续失败才禁用微软源(默认不禁),再 update 一次。
if [ "$ok" != "1" ]; then
  echo "连续 3 次失败 → 禁用 packages.microsoft.com 源后重试(备份路径)"
  disable_ms_sources
  sudo apt-get update
fi
