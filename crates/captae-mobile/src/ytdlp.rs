//! iOS 完整版（M6，见 docs/IOS-FULL.md）：yt-dlp 在 App 进程里跑（嵌进去的 CPython），
//! Rust 这边只留一个宿主接口 `YtDlpHost`：Swift 侧实现它（`PythonBridge.swift`），
//! 进程内跑 `captae_ytdlp.py` 的 `probe()`，把 yt-dlp 读到的信息以 JSON 交回来。
//!
//! 为什么只读取信息、不让 yt-dlp 自己下载：
//! - yt-dlp 的下载器要起子进程调 ffmpeg 合并音视频流，iOS 起不了子进程；
//! - 这里只拿音视频合一的单个格式的直链，下载交给核心自己的直链 / HLS 引擎，
//!   任务、队列、素材库都还是核心那一套，不另起炉灶。
//!
//! Android 不用这个：它有原生库目录里的真程序（`AndroidRunner`）。

use crate::{MobileError, MobileProbe, MobileQuality};
use captae_core::detect;
use captae_core::tr;
use serde::Deserialize;

/// 宿主（Swift）实现的 yt-dlp 入口。`probe` 在宿主自己的线程上跑（要几秒），
/// 返回 `captae_ytdlp.py` 的 JSON（字段见那个文件头）。出错抛 `MobileError`，说法由宿主给。
#[uniffi::export(with_foreign)]
pub trait YtDlpHost: Send + Sync {
    fn probe(&self, url: String) -> Result<String, MobileError>;
}

/// yt-dlp 一个音视频合一的格式（Python 侧已经过滤过，这里再核一遍）
#[derive(Debug, Clone, Deserialize)]
pub struct YtDlpFormat {
    pub format_id: Option<String>,
    pub url: String,
    pub ext: Option<String>,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub filesize: Option<u64>,
    #[serde(default)]
    pub tbr: Option<f64>,
}

/// `captae_ytdlp.probe()` 的返回
#[derive(Debug, Clone, Deserialize)]
pub struct YtDlpInfo {
    pub title: Option<String>,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub uploader: Option<String>,
    #[serde(default)]
    pub is_live: bool,
    pub extractor: Option<String>,
    pub webpage_url: Option<String>,
    #[serde(default)]
    pub formats: Vec<YtDlpFormat>,
}

impl YtDlpInfo {
    pub fn parse(json: &str) -> Result<YtDlpInfo, MobileError> {
        serde_json::from_str(json).map_err(|e| {
            crate::fail(anyhow::anyhow!(tr!("yt-dlp 返回的信息读不懂：{err}", err = e.to_string())), "")
        })
    }

    /// 格式从高到低（高度优先，其次码率）
    fn sorted(&self) -> Vec<&YtDlpFormat> {
        let mut v: Vec<&YtDlpFormat> = self.formats.iter().filter(|f| !f.url.is_empty()).collect();
        v.sort_by(|a, b| (b.height.unwrap_or(0), b.tbr.unwrap_or(0.0) as u64).cmp(&(a.height.unwrap_or(0), a.tbr.unwrap_or(0.0) as u64)));
        v
    }

    /// 按界面给的清晰度挑一个格式：`1080p` / `720p` 挑不高于它的最高一档，没有就挑最高一档；
    /// 不给清晰度（「最清晰」）挑最高一档。
    pub fn pick(&self, quality: Option<&str>) -> Option<&YtDlpFormat> {
        let v = self.sorted();
        let want: Option<u32> = quality.and_then(|q| {
            let digits: String = q.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().ok()
        });
        match want {
            Some(h) => v.iter().find(|f| f.height.unwrap_or(0) <= h).copied().or_else(|| v.last().copied()),
            None => v.first().copied(),
        }
    }

    /// 交给界面的读取信息：`resolved_url` 是挑好的那一档的直链，
    /// 界面照上架版读网页的流程办：`add` 传 `resolved_url`、原链接放 `page_url`。
    /// （`add` 那边会按用户选的清晰度再挑一次，所以这里先按最高一档放。）
    pub fn to_probe(&self, page_url: &str) -> MobileProbe {
        let v = self.sorted();
        let best = v.first().copied();
        // 清晰度按高度去重（同一高度留文件最大的那一档）
        let mut qualities: Vec<MobileQuality> = Vec::new();
        for f in &v {
            let Some(h) = f.height else { continue };
            if qualities.iter().any(|q: &MobileQuality| q.height == Some(h)) {
                continue;
            }
            qualities.push(MobileQuality { label: format!("{h}p"), height: Some(h), bytes: f.filesize });
        }
        MobileProbe {
            kind: "page".into(),
            title: self.title.clone(),
            duration: self.duration,
            thumbnail: self.thumbnail.clone(),
            site: detect::known_site(page_url).map(|s| s.to_string()).or_else(|| self.extractor.clone()),
            width: best.and_then(|f| f.width),
            height: best.and_then(|f| f.height),
            qualities,
            audio_bytes: None,
            size: best.and_then(|f| f.filesize),
            choose: false,
            entries: vec![],
            playlist: None,
            is_live: self.is_live,
            resolved_url: best.map(|f| f.url.clone()),
            media_urls: v.iter().map(|f| f.url.clone()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{
        "title": "测试视频", "duration": 95.0, "thumbnail": "https://x/t.jpg",
        "uploader": "UP", "is_live": false, "extractor": "bilibili",
        "webpage_url": "https://www.bilibili.com/video/BV1",
        "formats": [
            {"format_id": "18", "url": "https://cdn/360.mp4", "ext": "mp4", "height": 360, "width": 640, "filesize": 1000, "tbr": 500.0},
            {"format_id": "22", "url": "https://cdn/720.mp4", "ext": "mp4", "height": 720, "width": 1280, "filesize": 3000, "tbr": 1200.0},
            {"format_id": "hd", "url": "https://cdn/1080.mp4", "ext": "mp4", "height": 1080, "width": 1920, "filesize": 6000, "tbr": 2000.0}
        ]
    }"#;

    #[test]
    fn probe_maps_qualities_and_best() {
        let info = YtDlpInfo::parse(JSON).unwrap();
        let p = info.to_probe("https://www.bilibili.com/video/BV1");
        assert_eq!(p.title.as_deref(), Some("测试视频"));
        assert_eq!(p.resolved_url.as_deref(), Some("https://cdn/1080.mp4"));
        assert_eq!(p.qualities.iter().map(|q| q.label.as_str()).collect::<Vec<_>>(), ["1080p", "720p", "360p"]);
        assert_eq!(p.site.as_deref(), Some("哔哩哔哩"));
    }

    #[test]
    fn pick_respects_quality_cap() {
        let info = YtDlpInfo::parse(JSON).unwrap();
        assert_eq!(info.pick(Some("720p")).unwrap().height, Some(720));
        assert_eq!(info.pick(Some("480p")).unwrap().height, Some(360));
        assert_eq!(info.pick(None).unwrap().height, Some(1080));
        // 比所有档都低时挑最低一档（总比下不了好）
        assert_eq!(info.pick(Some("144p")).unwrap().height, Some(360));
    }
}
