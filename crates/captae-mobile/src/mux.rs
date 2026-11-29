//! iOS 完整版的合并宿主：音视频分开的两条流下齐以后，宿主（Swift）用 AVFoundation 的
//! passthrough 导出把它们无损封装成一个 MP4（流复制、不转码，等同 ffmpeg -c copy）。
//!
//! 为什么不用 ffmpeg 库：AVFoundation 是系统框架，零依赖、零体积；代价是只吃
//! MP4 容器的 H.264 + AAC，所以可合并的流在 Python 桥那边就筛好了（见 captae_ytdlp.py）。
//! 合并的编排在 lib.rs：两个分开的任务都下完 → 调这里 → 成品导入素材库 → 分开的素材删掉。
//! 合并失败不报错到界面：两个分开的素材留着，用户至少还有画面和声音文件。

use crate::MobileError;

/// 宿主（Swift）实现的合并入口。在宿主自己的线程上跑（几秒到几分钟），
/// 把 `video` 和 `audio` 两个文件合并成 `out`（MP4）。出错抛 `MobileError`，说法由宿主给。
#[uniffi::export(with_foreign)]
pub trait MuxHost: Send + Sync {
    fn mux(&self, video: String, audio: String, out: String) -> Result<(), MobileError>;
}
