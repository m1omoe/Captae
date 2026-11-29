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
| ffmpeg / ffprobe | 编成库：FFmpegKit 那套（把 `ffmpeg main` 改成进程内调用）；或系统 AVFoundation 的 passthrough 导出（流复制，只吃 H.264 + AAC） | ✅ 合并走 AVFoundation（见下）；FFmpegKit 留给 VP9 / AV1 转码 |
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
  本分支的合并最后没走它（AVFoundation passthrough 够用且零依赖，见下文），
  它留给以后要吃 VP9 / AV1 的转封装 / 转码时再接。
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
     返回的格式映射成 `MobileProbe`：清晰度是合一格式与可合并视频流的并集，
     `resolved_url` 先放合一的最高一档、没有合一的放可合并视频流的最高一档，
     界面现有的「先 probe 再 add 直链」流程直接能用。
   - `add`：两个入口（直接拿网页链接加任务——分享扩展待发列表那条路；或界面
     先 probe 再 add、原网页在 `page_url` 里且是报得上名字的网站）都重新经宿主
     读一次信息，按用户选的清晰度用 `YtDlpInfo::plan` 决定怎么下：
     合一格式够高就把任务换成那条直链（原网页记成来源、带 Referer，下载走核心
     的直链引擎）；分开的流更高就走合并（见下条）；只要音频优先拿纯音频流。
   - **合并**（`crates/captae-mobile/src/mux.rs` + `lib.rs` 的合并编排）：
     分开的画面、声音各建一个普通任务（队列、暂停、进度都是现成的），登记成一组；
     `MobileCore` 里常驻一个看门任务盯核心的完成事件，两条都下完就调宿主
     `MuxHost::mux`（Swift 用 AVFoundation passthrough 无损封装，见第 3 条），
     成品经现成的 `import_path` 进素材库，再把两个分开的素材、文件、任务删掉。
     宿主没给或合并失败时什么都不删：两个分开的素材留着，至少画面、声音都在。
2. **Python 侧**（`apps/ios/Captae/Python/captae_ytdlp.py`，新增）：
   只做 `extract_info(download=False)`。返回三组格式：音视频合一的、可合并的
   视频流（只留 MP4 容器的 H.264）、可合并的音频流（只留 AAC）——后两组的筛选
   是按 AVFoundation passthrough 的能力来的。YouTube 客户端按上面调研的结论
   指定（2026-11-29 真机首测后补了 ios / android / mweb / web：合一格式靠它们
   带出，只用 visionos 那组时合一格式为 0）。不用 yt-dlp 的下载器和后处理器
   （它们要子进程）。
3. **Swift 侧**（只在 `CAPTAE_FULL` 编译）：
   - `apps/ios/Captae/Engine/PythonYtDlpHost.swift`（新增）：专用串行队列上启动
     一次 CPython（`PYTHONHOME` 指到包内 `python-home`、`SSL_CERT_FILE` 指到
     随包的 cacert.pem），实现 `YtDlpHost`，把 Python 异常原文包成
     `MobileError` 给界面（要登录、地区限制这些说法不丢）。
   - `apps/ios/Captae/Engine/AVFoundationMuxHost.swift`（新增）：实现 `MuxHost`，
     用 `AVMutableComposition` + `AVAssetExportPresetPassthrough` 把两条流封装
     成一个 MP4（流复制、不转码，等同 `ffmpeg -c copy`，moov 前置）。
     选它而不是 FFmpegKit：系统框架零依赖、零体积，代价是只吃 H.264 + AAC。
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

已做：
- Rust 侧接口和 probe / add 两条路接完，`cargo test -p captae-mobile` 通过
  （含格式挑选、合并决策、probe 映射的单测；`remote::convert` 有一个和语言
  全局状态有关的既有 flaky 单测，干净树上也挂，与本分支无关）。
- `captae_ytdlp.py` 在桌面 Python + 官方 yt-dlp 上实测：格式过滤和排序有单测式
  验证；真站读取在笔者这台机器的出口 IP 上会被 YouTube 的机器人检查挡
  （多跑几次就触发），报错原文能完整传回来。
- fetch 脚本实跑通过（两个下载的校验都过）。
- **CI 已全绿、出未签名 IPA**（2026-11-29，Actions 第 22 跑）：模拟器、真机
  打包、上传产物都通过。构建中踩平的坑记在提交历史里：API 推文件没有可执行位、
  模拟器只编 arm64、BeeWare 的 modulemap 要补 `framework` 声明、Xcode 脚本沙盒、
  shell 脚本里 `$变量` 紧贴全角标点会被 macOS 老 bash 吞字节（须写 `${变量}`）、
  Python 小框架的 Bundle ID 不能带下划线。
- **真机首测通过一半**（2026-11-29，用户自签装机）：进程内 yt-dlp 在真机上
  提取成功（没被机器人墙、没缺 JS 运行时），界面正确显示了「没有合一格式」
  的提示——也就是合并这条路当时还不存在。合并已按本文接法补上，等下一包真机复测。

没做 / 已知的坎：
- **合并只吃 H.264 + AAC**：某些视频的高档只有 VP9 / AV1 流（YouTube 新视频
  的 1080p 一般仍有 H.264，4K 基本只有 VP9 / AV1），那种档位选不到合并，
  会退回低一档的 H.264 合并或合一格式。要吃 VP9 / AV1 得接 FFmpegKit 做
  转封装 / 转码（再下一阶段）。
- 合并中的任务在队列里是两条（画面、声音各一条），下完才合成一条素材；
  中途杀掉 App 时合并登记会丢（登记只在内存里），两个分开的素材会留下来。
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
