# iOS 完整版（M6）：让 yt-dlp 这些「外部程序」在 iPhone 上跑

这个分支（`ios-full-m6`，fork 自 sol1560/Captae）做的事：给仓库里已有的 iOS 版
（`apps/ios`，原生 SwiftUI，上架版只能下直链 / M3U8 / 网页里写着的媒体地址）接上
作者在 `crates/captae-core/src/tools.rs` 里预留的 M6——**yt-dlp 在进程里的 Python 跑、
ffmpeg 调库函数**。本文记调研结论、接法和现在的进度。

## 先说清根上的限制

iOS 没有给 App 用的子进程：`fork` / `exec` / `posix_spawn` 都用不了，CPython 在 iOS 上
调 `subprocess` 直接抛 `OSError: [Errno 45] ios does not support processes`
（hermes-mobile 的 ADR-002 在 iOS 26.5 模拟器上实测过）。桌面版那套
「随包带 yt-dlp、ffmpeg、aria2c、deno 四个程序、起子进程去跑」在 iOS 上整套不成立，
Tauri 的 sidecar 机制同样是桌面限定。

所以唯一的路是**把外部程序改成进程内的库**，逐个看：

| 桌面端的程序 | iOS 上怎么办 | 结论 |
| --- | --- | --- |
| yt-dlp（Python） | 嵌 CPython 进 App 进程，yt-dlp 官方 zipapp 放进 `sys.path` 直接 import，只用它的 Python API | ✅ 本分支已接（只读信息，见下） |
| ffmpeg / ffprobe | 编成库：FFmpegKit 那套（把 `ffmpeg main` 改成进程内调用），或 Captae 核心自带的 Rust remux（M3U8 封装 MP4 已经在用） | ⏳ 没接：v1 靠「只选音视频合一的格式」绕开合并需求 |
| aria2c | 有人把 aria2 的 C++ API 嵌进 iOS App（flutter_aria2、AriaX 的完整版） | 不需要：核心没有 aria2 时本来就用 Rust 自己下直链 |
| deno（JS 运行时） | 没有 iOS 版；Node / Bun 同样没有 | ❌ 用别的办法绕（见「YouTube 的 JS 验证」） |
| python + faster-whisper（语音转文字） | CPython 能嵌（同 yt-dlp），但 faster-whisper 的 CTranslate2 没有 iOS 构建 | ❌ 本分支不做，手机版暂无转文字 |

## 别人是怎么做到的（调研，2026-11-28）

- **ytdlp_flutter**（pub.dev，statecs）：最接近的现成实现。iOS 路线就是
  「BeeWare Python-Apple-support 的 CPython 3.13（PEP 730 官方 iOS 支持）+ 打包 yt-dlp
  zipapp，进程内跑」。它总结的 iOS 约束和本分支一致：不能 `Ytdlp.update()`（App Store
  2.5.2 不许下可执行代码，yt-dlp 随 App 版本更新）、没有 FFmpeg 就只用单流格式、
  App 体积涨 20–40 MB。它的 `install_python_stdlib.sh` 是标准库进 App 的范本
  （本分支 `apps/ios/scripts/install-python-stdlib.sh` 按它和 BeeWare USAGE.md 重写）。
- **yt-dlp-ios**（yousif-toama，跑在 a-Shell 里）：证明 yt-dlp 本体在 iOS 的 Python 上
  能跑通各大网站；关键经验是 YouTube 的 JS 验证——它用 a-Shell 自带的 `jsc`
  （JavaScriptCore）注册成 yt-dlp 的 challenge solver。本分支没有 a-Shell 的 `jsc`
  命令可用，先用它验证过的另一条路：`visionos` 客户端不需要 JS 运行时、也不需要
  PO Token，格式能到 1080p60 以上，再加 `web_safari`、`web_embedded` 兜底
  （写在 `captae_ytdlp.py` 的 `extractor_args` 里）。
- **a-Shell / SW-DLT**（net00-1，1.1k star）：快捷指令 + a-Shell 的 shell 环境跑
  yt-dlp 和 gallery-dl，是「借别人的进程」路线——Captae 是独立 App，借不了，
  但它证明用户侧需求和 yt-dlp 在 iOS Python 上的兼容性都没问题。
- **FFmpegKit**（arthenica，已停更，有社区续维护的 fork）：ffmpeg 在 iOS 上跑的
  标准形态就是编成 xcframework 库、进程内 `FFmpegKit.execute("-i …")`。
  以后要给完整版加合并 / 转码，走这条。
- **flutter_aria2 / AriaX**：aria2 以 C++ 库 API 形式嵌进 iOS App 有先例；
  Captae 用不上（见上表）。

## 本分支的接法（顺着作者预留的缝）

作者的设计本来就是这么分的（`tools.rs` 的 `Runner` trait + `types.rs` 的平台注释）：
iOS 完整版和桌面一样「交给 yt-dlp」，只是 M6 才接上进程内的 Python，现在报 `tool` 错。
本分支没有另起炉灶，按这个缝接：

1. **Rust 侧**（`crates/captae-mobile/src/ytdlp.rs`，新增）：
   - 加一个 UniFFI 外部接口 `YtDlpHost`：宿主（Swift）实现 `probe(url) -> JSON`。
   - `MobileCore::set_ytdlp_host` 由 App 启动时调（`AppModel+Local.swift`，
     只在 `CAPTAE_FULL` 下）。
   - `probe`：完整版读网页时走宿主（同步慢调用放进 blocking 线程池），
     返回的格式映射成 `MobileProbe`（`resolved_url` = 最高一档音视频合一格式的直链，
     界面现有的「先 probe 再 add 直链」流程直接能用）。
   - `add`：直接拿网页链接加任务时（分享扩展待发列表那条路），在这里经宿主挑一档
     （按用户选的清晰度封顶），把任务换成那条直链、原网页记成来源并带 Referer，
     下载仍走核心的直链引擎——队列、暂停、素材库全是现成的。
2. **Python 侧**（`apps/ios/Captae/Python/captae_ytdlp.py`，新增）：
   只做 `extract_info(download=False)`，只留音视频合一的格式。YouTube 客户端
   按上面调研的结论指定。不用 yt-dlp 的下载器和后处理器（它们要子进程）。
3. **Swift 侧**（`apps/ios/Captae/Engine/PythonYtDlpHost.swift`，新增，只在
   `CAPTAE_FULL` 编译）：专用串行队列上启动一次 CPython（`PYTHONHOME` 指到包内
   `python-home`、`SSL_CERT_FILE` 指到随包的 cacert.pem），实现 `YtDlpHost`，
   把 Python 异常原文包成 `MobileError` 给界面（要登录、地区限制这些说法不丢）。
4. **构建**：
   - `scripts/mobile/fetch-python-ios.sh`（新增）：下载钉死版本的 BeeWare
     CPython 3.13-b14 支持包（SHA256 已钉）和 yt-dlp 2026.10.26 zipapp
     （官方 SHA2-256SUMS 校验，和桌面端同版本），放 `target/mobile/`（不入库）。
   - `apps/ios/scripts/install-python-stdlib.sh`（新增）：完整版构建的最后一个
     Run Script 阶段（`project.yml` 里配，上架版构建自动跳过）：标准库拷进
     `python-home/lib/python3.13`、二进制模块转成签名的 `.framework`、
     `yt-dlp.pyz` 和 `cacert.pem` 放 App 根目录。
   - `project.yml`：Captae 目标弱链接 `Python.xcframework`（上架版没有符号引用，
     没下载 Python 也能编；完整版构建前必须先跑 fetch 脚本）。
   - `.github/workflows/ios-full.yml`（新增）：macOS 机器上编 Rust 核心 →
     fetch Python → XcodeGen → 模拟器编完整版验编译 → 真机目标出未签名 IPA。

## 现在的进度和没做的

已做（本机能验的都验了）：
- Rust 侧接口和 probe / add 两条路接完，`cargo test -p captae-mobile` 通过
  （含新增的格式挑选、probe 映射两个单测）。
- `captae_ytdlp.py` 在桌面 Python + 官方 yt-dlp 上实测：格式过滤和排序有单测式
  验证；真站读取在笔者这台机器的出口 IP 上被 YouTube / B 站的机器人和地区
  检查挡了（报错原文能完整传回来），**真机实测还没做**。
- fetch 脚本实跑通过（两个下载的校验都过）。

没做 / 已知的坎：
- **整个 iOS 构建还没在 Mac 上跑过**：Swift 桥和工程配置要等 GitHub Actions
  （`ios-full.yml`）或本地 Mac 的第一次构建结果，按报错迭代。
- **只下单流格式**：YouTube 的 1080p 及以上大多是音视频分开的流，没 ffmpeg
  合不了——`visionos` 客户端能给到部分合一的高清格式，给不到时最高就是
  合一格式的最高一档（常见 720p）。要突破就得接 FFmpegKit 做合并（下一阶段）。
- **要登录的网站**：yt-dlp 的 cookies 还没接（Captae 桌面版的登录窗口在手机上
  没有对应物），会员 / 年龄限制内容暂时下不了。
- **yt-dlp 不能自更新**：随 App 打包，网站改版时要重新打包发版（自签使用
  影响不大，重新签一次就行）。
- 语音转文字、转换格式、剪辑这些桌面端靠外部程序的功能，手机完整版也还没有。
- 上架版（`CAPTAE_FULL` 关）行为不变：以上全部只在完整版构建里出现。
  这个完整版本来也不是上架的形态（App Store 2.5.2 和下载类应用的审核问题），
  定位是自签自用。

## 本地构建（Mac）

```sh
scripts/mobile/build-rust-ios.sh            # Rust 核心 → target/mobile/CaptaeCore.xcframework
scripts/mobile/fetch-python-ios.sh          # CPython + yt-dlp → target/mobile/
cd apps/ios && xcodegen generate
xcodebuild -project Captae.xcodeproj -scheme Captae \
  -destination 'generic/platform=iOS' \
  SWIFT_ACTIVE_COMPILATION_CONDITIONS="CAPTAE_FULL" build
```

许可证：yt-dlp 是 Unlicense，BeeWare Python-Apple-support 是 MIT（CPython 本体是
PSF 许可），随包分发时把 `licenses/` 里补上这两份（发版前跑
`scripts/gen-licenses.py` 时一并核对）。
