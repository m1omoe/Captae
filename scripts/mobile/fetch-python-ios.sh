#!/usr/bin/env bash
# iOS 完整版（M6，见 docs/IOS-FULL.md）要的两样东西，下载好放在 target/mobile/ 下（不入库）：
#   target/mobile/python/Python.xcframework   BeeWare 的 CPython 3.13（PEP 730 官方 iOS 支持包；
#                                              标准库在 xcframework/lib/python3.13，二进制模块在各 slice 的
#                                              lib-<arch>/python3.13/lib-dynload，构建时由
#                                              apps/ios/scripts/install-python-stdlib.sh 装进 App）
#   target/mobile/ytdlp/yt-dlp.pyz            yt-dlp 官方 zipapp（纯 Python，进程里 import 用）
#
# 版本都钉死、都校验：
#   - BeeWare 支持包：官方没给 SHA256，下面这个是 2026-11-28 第一次下载时算出来的，换版本要重新算。
#   - yt-dlp：和桌面端同一个版本（scripts/fetch-sidecars.sh 的 YTDLP_VER），用官方 SHA2-256SUMS 核对。
# iOS 不许 App 内更新代码：yt-dlp 不能像桌面端那样自动更新，升级靠改这里的版本号重新打包。
#
# 用法：scripts/mobile/fetch-python-ios.sh [--force]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$ROOT/target/mobile"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
FORCE="${1:-}"

PY_TAG="3.13-b14"
PY_FILE="Python-3.13-iOS-support.b14.tar.gz"
PY_URL="https://github.com/beeware/Python-Apple-support/releases/download/$PY_TAG/$PY_FILE"
PY_SHA256="8b5cb76ef8d8a2946052479358eeec9d54b4496cb60920e175ec1489b5cf7963"

YTDLP_VER="2026.10.26"
YTDLP_BASE="https://github.com/yt-dlp/yt-dlp/releases/download/$YTDLP_VER"

# ---------- CPython ----------
if [[ "$FORCE" == "--force" || ! -d "$OUT/python/Python.xcframework/lib" ]]; then
  echo "下载 BeeWare Python $PY_TAG …"
  curl -fsSL "$PY_URL" -o "$TMP/$PY_FILE"
  got="$(shasum -a 256 "$TMP/$PY_FILE" | awk '{print $1}')"
  if [[ "$got" != "$PY_SHA256" ]]; then
    echo "Python 支持包校验失败（期望 ${PY_SHA256}，实际 ${got}）" >&2
    exit 1
  fi
  rm -rf "$OUT/python"
  mkdir -p "$OUT/python"
  tar --no-same-owner -xzf "$TMP/$PY_FILE" -C "$OUT/python"
  echo "  Python.xcframework 就位（SHA256 核对通过）"
else
  echo "Python 已在 $OUT/python，跳过（--force 重新下）"
fi

# BeeWare 把 module.modulemap 放在 Python.framework/Headers/ 里，Swift 显式模块扫描
# 只认 Modules/module.modulemap，缺了它 import Python 报
# "unable to resolve module dependency: 'Python'"（Actions #14 实测）。
# 但也不能原样搬：原文件写的是普通 module 声明，搬进 Modules/ 后 clang 按
# framework 模块处理、伞头文件 Python.h 找不到（#15 实测）。生成时把首行改成
# framework module 声明，其余（伞头、export、link、exclude 名单）照旧。
for fw in "$OUT/python/Python.xcframework"/*/Python.framework; do
  if [[ -f "$fw/Headers/module.modulemap" ]]; then
    mkdir -p "$fw/Modules"
    sed '1s/^module Python {/framework module Python {/' \
      "$fw/Headers/module.modulemap" > "$fw/Modules/module.modulemap"
    echo "  已生成 Modules/module.modulemap（framework 声明）：$fw"
  fi
done

# ---------- yt-dlp ----------
if [[ "$FORCE" == "--force" || ! -f "$OUT/ytdlp/yt-dlp.pyz" || "$(cat "$OUT/ytdlp/version" 2>/dev/null)" != "$YTDLP_VER" ]]; then
  echo "下载 yt-dlp ${YTDLP_VER}（zipapp）…"
  curl -fsSL "$YTDLP_BASE/yt-dlp" -o "$TMP/yt-dlp.pyz"
  curl -fsSL "$YTDLP_BASE/SHA2-256SUMS" -o "$TMP/SHA2-256SUMS"
  want="$(awk '$2=="yt-dlp"{print $1}' "$TMP/SHA2-256SUMS")"
  got="$(shasum -a 256 "$TMP/yt-dlp.pyz" | awk '{print $1}')"
  if [[ -z "$want" || "$got" != "$want" ]]; then
    echo "yt-dlp 校验失败（期望 ${want}，实际 ${got}）" >&2
    exit 1
  fi
  mkdir -p "$OUT/ytdlp"
  cp "$TMP/yt-dlp.pyz" "$OUT/ytdlp/yt-dlp.pyz"
  echo "$YTDLP_VER" > "$OUT/ytdlp/version"
  # CA 证书包：iOS 上的 CPython 没有系统证书路径，ssl 要靠 SSL_CERT_FILE 指一个（curl.se 的 Mozilla 包，随每次重新下载更新，不钉版本）
  curl -fsSL "https://curl.se/ca/cacert.pem" -o "$OUT/ytdlp/cacert.pem"
  echo "  yt-dlp.pyz 就位（SHA256 核对通过）+ cacert.pem"
else
  echo "yt-dlp 已在 $OUT/ytdlp，跳过（--force 重新下）"
fi

echo "完成："
du -sh "$OUT/python" "$OUT/ytdlp" | sed 's/^/  /'
