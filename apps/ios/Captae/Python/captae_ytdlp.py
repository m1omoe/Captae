# Captae iOS 完整版的 yt-dlp 桥（进程内 Python，见 docs/IOS-FULL.md）。
#
# 为什么这样写（都是从在 iOS 上真跑过 yt-dlp 的项目里学的，见设计文档）：
# - yt-dlp 是纯 Python：把官方 zipapp（yt-dlp.pyz）放进 sys.path 就能 import，不需要子进程。
#   桥（PythonBridge.swift）启动解释器时把 .pyz 的路径放进 CAPTAE_YTDLP_PYZ，这里加进 sys.path。
# - iOS 起不了子进程（subprocess 会直接 OSError），所以全程不用 yt-dlp 的下载器和后处理器：
#   这里只做「读取信息」（extract_info、不下载），真正的下载由 Rust 核心的直链 / HLS 引擎做。
# - 没有 ffmpeg：只能选音视频合一的单个格式（progressive），分开的视频 / 音频流要合并，没 ffmpeg 合不了。
# - YouTube 的 JS 验证（n-sig）要外部 JS 运行时，Deno / Node / Bun 都没有 iOS 版；
#   按 yt-dlp-ios（a-Shell 版）的实测结论改用不需要 JS 运行时、也不需要 PO Token 的客户端。
#   2026-11-29 真机首测教训：只用 visionos/web_safari/web_embedded 时合一格式为 0
#   （这三个客户端只给分开的自适应流）；合一的 progressive 格式（如 itag 18 的 360p MP4）
#   要靠 ios/android/mweb/web 这几个客户端带出来，yt-dlp 会把各客户端的格式合并，
#   所以整串都列上。代价：不合并音视频时 YouTube 多数视频最高只有 360p 合一格式，
#   更高清要等 ffmpeg 合并（见设计文档的已知限制）。
# - iOS 不许 App 内更新代码：yt-dlp 不能自更新，版本随 App 打包（fetch-python-ios.sh 固定版本和 SHA256）。
#
# 对外只有 probe(url) 一个函数：返回 JSON 字符串，Rust 侧（crates/captae-mobile 的 YtDlpHost）解析。
# JSON 字段是 yt-dlp info 的子集：title / duration / thumbnail / uploader / is_live /
# formats[]（只留音视频合一的：format_id / url / ext / height / width / filesize / tbr）。
# 出错时抛异常，桥那边把异常文本包成 MobileError 给界面。

import json
import os
import sys

_pyz = os.environ.get("CAPTAE_YTDLP_PYZ")
if _pyz and _pyz not in sys.path:
    sys.path.insert(0, _pyz)

import yt_dlp  # noqa: E402


def _ydl_opts():
    return {
        "quiet": True,
        "no_warnings": True,
        "noplaylist": True,
        "socket_timeout": 30,
        # 不写任何文件（App 沙盒里 bundle 只读，缓存也别落盘）
        "cachedir": False,
        # YouTube：避开要 JS 运行时的客户端（见文件头）
        "extractor_args": {
            "youtube": {
                "player_client": [
                    "ios",
                    "android",
                    "mweb",
                    "web",
                    "visionos",
                    "web_safari",
                    "web_embedded",
                ],
            }
        },
    }


def _single_file_formats(info):
    """只留音视频合一的格式（vcodec、acodec 都不是 none），按高度从高到低。"""
    out = []
    for f in info.get("formats") or []:
        if not f.get("url"):
            continue
        if f.get("vcodec") in (None, "none") or f.get("acodec") in (None, "none"):
            continue
        out.append(
            {
                "format_id": f.get("format_id"),
                "url": f["url"],
                "ext": f.get("ext"),
                "height": f.get("height"),
                "width": f.get("width"),
                "filesize": f.get("filesize") or f.get("filesize_approx"),
                "tbr": f.get("tbr"),
            }
        )
    out.sort(key=lambda f: (f.get("height") or 0, f.get("tbr") or 0), reverse=True)
    return out


def probe(url):
    """读取信息（不下载），返回 JSON 字符串。"""
    with yt_dlp.YoutubeDL(_ydl_opts()) as ydl:
        info = ydl.extract_info(url, download=False)
    if info is None:
        raise RuntimeError("yt-dlp 没有读到这个链接的信息")
    # 播放列表只取第一条（noplaylist 一般已经处理了，这里兜底）
    if info.get("_type") == "playlist":
        entries = [e for e in (info.get("entries") or []) if e]
        if not entries:
            raise RuntimeError("这个播放列表是空的")
        info = entries[0]
    result = {
        "title": info.get("title"),
        "duration": info.get("duration"),
        "thumbnail": info.get("thumbnail"),
        "uploader": info.get("uploader"),
        "is_live": bool(info.get("is_live")),
        "extractor": info.get("extractor"),
        "webpage_url": info.get("webpage_url") or url,
        "formats": _single_file_formats(info),
    }
    return json.dumps(result, ensure_ascii=False)
