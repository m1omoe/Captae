//! iOS 完整版（M6，见 docs/IOS-FULL.md）：yt-dlp 在 App 进程里跑（嵌进去的 CPython），
//! Rust 这边只留一个宿主接口 `YtDlpHost`：Swift 侧实现它（`PythonBridge.swift`），
//! 进程内跑 `captae_ytdlp.py` 的 `probe()`，把 yt-dlp 读到的信息以 JSON 交回来。
//!
//! 为什么只读取信息、不让 yt-dlp 自己下载：
//! - yt-dlp 的下载器要起子进程调 ffmpeg 合并音视频流，iOS 起不了子进程；
//! - 合一的单个格式直接拿直链下；分开的流（MP4 的 H.264 + AAC，宿主 AVFoundation
//!   能无损封装的那种）下两条，齐了由宿主合并（见 mux.rs），再把成品导入素材库；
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

/// yt-dlp 的一个格式（Python 侧按合一 / 可合并分好组，这里再核一遍）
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
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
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
    /// 音视频合一的格式
    #[serde(default)]
    pub formats: Vec<YtDlpFormat>,
    /// 只有画面、能和音频流合并的格式（MP4 / H.264，Python 侧筛过）
    #[serde(default)]
    pub video_formats: Vec<YtDlpFormat>,
    /// 只有声音、能和视频流合并的格式（AAC，Python 侧筛过）
    #[serde(default)]
    pub audio_formats: Vec<YtDlpFormat>,
}

/// 挑格式的结果：一条直链下完，或者两条分开下、齐了合并
pub enum Pick<'a> {
    Single(&'a YtDlpFormat),
    Merge(&'a YtDlpFormat, &'a YtDlpFormat),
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
        pick_capped(&v, quality)
    }

    /// 可合并的视频流从高到低
    fn sorted_videos(&self) -> Vec<&YtDlpFormat> {
        let mut v: Vec<&YtDlpFormat> = self.video_formats.iter().filter(|f| !f.url.is_empty()).collect();
        v.sort_by(|a, b| (b.height.unwrap_or(0), b.tbr.unwrap_or(0.0) as u64).cmp(&(a.height.unwrap_or(0), a.tbr.unwrap_or(0.0) as u64)));
        v
    }

    /// 最好的可合并音频流（码率最高）
    pub fn pick_audio(&self) -> Option<&YtDlpFormat> {
        self.audio_formats.iter().filter(|f| !f.url.is_empty()).max_by(|a, b| (a.tbr.unwrap_or(0.0) as u64).cmp(&(b.tbr.unwrap_or(0.0) as u64)))
    }

    /// 按清晰度挑一对可合并的流（视频按清晰度挑，音频拿最好的一条）
    pub fn pick_merge(&self, quality: Option<&str>) -> Option<(&YtDlpFormat, &YtDlpFormat)> {
        let v = pick_capped(&self.sorted_videos(), quality)?;
        let a = self.pick_audio()?;
        Some((v, a))
    }

    /// 总挑法：合一格式够高就一条下完；分开流更高（或根本没有合一的）就下两条合并；
    /// 只要音频时优先拿纯音频流。都没有返回 None。
    pub fn plan(&self, quality: Option<&str>, audio_only: bool) -> Option<Pick<'_>> {
        if audio_only {
            if let Some(a) = self.pick_audio() {
                return Some(Pick::Single(a));
            }
        }
        let combined = self.pick(quality);
        let merge = self.pick_merge(quality);
        match (combined, merge) {
            (Some(c), Some((v, a))) => {
                let (ch, vh) = (c.height.unwrap_or(0), v.height.unwrap_or(0));
                // 没给上限：哪边高下哪边。给了上限：不超上限里挑最高的（合并别把 360p 的
                // 选择顶成 720p）；两边都超时挑超得最少的；一样高时一条下完更省事
                let merge_wins = match quality_cap(quality) {
                    None => vh > ch,
                    Some(h) => {
                        let key = |x: u32| (x > h, if x > h { x as i64 } else { -(x as i64) });
                        key(vh) < key(ch)
                    }
                };
                if merge_wins {
                    Some(Pick::Merge(v, a))
                } else {
                    Some(Pick::Single(c))
                }
            }
            (Some(c), None) => Some(Pick::Single(c)),
            (None, Some((v, a))) => Some(Pick::Merge(v, a)),
            (None, None) => None,
        }
    }

    /// 交给界面的读取信息：清晰度是合一格式和可合并视频流的并集（能合并的高度也让用户选），
    /// `resolved_url` 先放合一的最好一档、没有合一的放可合并视频流的最好一档。
    /// 界面照上架版读网页的流程办：`add` 传 `resolved_url`、原链接放 `page_url`；
    /// `add` 那边会按用户选的清晰度重新读一次信息、再决定一条下还是两条合并。
    pub fn to_probe(&self, page_url: &str) -> MobileProbe {
        let combined = self.sorted();
        let videos = self.sorted_videos();
        let audio = self.pick_audio();
        // 清晰度按高度去重：合一的用它自己的大小，可合并的用视频 + 音频的大小
        let mut qualities: Vec<MobileQuality> = Vec::new();
        for f in &combined {
            let Some(h) = f.height else { continue };
            if qualities.iter().any(|q: &MobileQuality| q.height == Some(h)) {
                continue;
            }
            qualities.push(MobileQuality { label: format!("{h}p"), height: Some(h), bytes: f.filesize });
        }
        for f in &videos {
            let Some(h) = f.height else { continue };
            if qualities.iter().any(|q: &MobileQuality| q.height == Some(h)) {
                continue;
            }
            let bytes = match (f.filesize, audio.and_then(|a| a.filesize)) {
                (Some(v), Some(a)) => Some(v + a),
                (v, _) => v,
            };
            qualities.push(MobileQuality { label: format!("{h}p"), height: Some(h), bytes });
        }
        qualities.sort_by(|a, b| b.height.unwrap_or(0).cmp(&a.height.unwrap_or(0)));
        let best_c = combined.first().copied();
        let best_v = videos.first().copied();
        // 展示用的宽高、大小：哪边最高用哪边（合并时成品就是视频流的宽高）
        let (width, height, size, resolved_url) = match (best_c, best_v) {
            (Some(c), Some(v)) if v.height.unwrap_or(0) > c.height.unwrap_or(0) => {
                let size = match (v.filesize, audio.and_then(|a| a.filesize)) {
                    (Some(x), Some(y)) => Some(x + y),
                    (x, _) => x,
                };
                (v.width, v.height, size, Some(v.url.clone()))
            }
            (Some(c), _) => (c.width, c.height, c.filesize, Some(c.url.clone())),
            (None, Some(v)) => (v.width, v.height, v.filesize, Some(v.url.clone())),
            (None, None) => (None, None, None, None),
        };
        MobileProbe {
            kind: "page".into(),
            title: self.title.clone(),
            duration: self.duration,
            thumbnail: self.thumbnail.clone(),
            site: detect::known_site(page_url).map(|s| s.to_string()).or_else(|| self.extractor.clone()),
            width,
            height,
            qualities,
            audio_bytes: audio.and_then(|a| a.filesize),
            size,
            choose: false,
            entries: vec![],
            playlist: None,
            is_live: self.is_live,
            resolved_url,
            media_urls: combined.iter().map(|f| f.url.clone()).collect(),
        }
    }
}

/// 清晰度字符串（`1080p`）里的高度上限；「最清晰」这类没有数字的是 None
fn quality_cap(quality: Option<&str>) -> Option<u32> {
    quality.and_then(|q| {
        let digits: String = q.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    })
}

/// 在已经从高到低排好的列表里按清晰度挑：不高于上限的最高一档；上限比所有档都低时挑最低一档（总比下不了好）
fn pick_capped<'a>(v: &[&'a YtDlpFormat], quality: Option<&str>) -> Option<&'a YtDlpFormat> {
    match quality_cap(quality) {
        Some(h) => v.iter().find(|f| f.height.unwrap_or(0) <= h).copied().or_else(|| v.last().copied()),
        None => v.first().copied(),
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

    const MERGE_JSON: &str = r#"{
        "title": "只有分开流的视频", "duration": 60.0, "is_live": false, "extractor": "youtube",
        "formats": [
            {"format_id": "18", "url": "https://cdn/360.mp4", "ext": "mp4", "height": 360, "width": 640, "filesize": 1000, "tbr": 500.0, "vcodec": "avc1", "acodec": "mp4a"}
        ],
        "video_formats": [
            {"format_id": "136", "url": "https://cdn/720v.mp4", "ext": "mp4", "height": 720, "width": 1280, "filesize": 4000, "tbr": 1500.0, "vcodec": "avc1", "acodec": "none"},
            {"format_id": "137", "url": "https://cdn/1080v.mp4", "ext": "mp4", "height": 1080, "width": 1920, "filesize": 8000, "tbr": 2600.0, "vcodec": "avc1", "acodec": "none"}
        ],
        "audio_formats": [
            {"format_id": "140", "url": "https://cdn/a.m4a", "ext": "m4a", "filesize": 300, "tbr": 128.0, "vcodec": "none", "acodec": "mp4a"}
        ]
    }"#;

    #[test]
    fn plan_merges_when_split_is_taller() {
        let info = YtDlpInfo::parse(MERGE_JSON).unwrap();
        // 不指定清晰度：1080 的分开流比 360 的合一高，走合并
        match info.plan(None, false) {
            Some(Pick::Merge(v, a)) => {
                assert_eq!(v.height, Some(1080));
                assert_eq!(a.format_id.as_deref(), Some("140"));
            }
            _ => panic!("应该走合并"),
        }
        // 指定 720p：合并 720 那档
        match info.plan(Some("720p"), false) {
            Some(Pick::Merge(v, _)) => assert_eq!(v.height, Some(720)),
            _ => panic!("720p 应该走合并"),
        }
        // 指定 360p：合一的就够了，一条下完
        match info.plan(Some("360p"), false) {
            Some(Pick::Single(f)) => assert_eq!(f.height, Some(360)),
            _ => panic!("360p 应该一条下完"),
        }
        // 只要音频：拿纯音频流
        match info.plan(None, true) {
            Some(Pick::Single(f)) => assert_eq!(f.format_id.as_deref(), Some("140")),
            _ => panic!("只要音频应该拿纯音频流"),
        }
        // 读取信息里能选到 1080p，大小是视频 + 音频
        let p = info.to_probe("https://www.youtube.com/watch?v=x");
        assert_eq!(p.qualities.iter().map(|q| q.label.as_str()).collect::<Vec<_>>(), ["1080p", "720p", "360p"]);
        assert_eq!(p.size, Some(8300));
        assert_eq!(p.height, Some(1080));
    }

    #[test]
    fn plan_none_when_nothing_usable() {
        let info = YtDlpInfo::parse(r#"{"title": "x", "formats": [], "video_formats": [], "audio_formats": []}"#).unwrap();
        assert!(info.plan(None, false).is_none());
        assert!(info.plan(None, true).is_none());
    }
}
