//! 解析网易云桌面版的播放记录和同步歌词。
use crate::lyrics::{self, Song};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub id: u64,
    pub started_ms: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub cover: Option<String>,
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

/// 限制封面请求到网易云图片域名。
fn thumbnail(url: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?.split_once('/')?;
    let n = host.strip_suffix(".music.126.net")?.strip_prefix('p')?;
    let path = path.split('?').next()?;
    if n.is_empty() || !n.bytes().all(|v| v.is_ascii_digit()) || !path.ends_with(".jpg")
        || !path.bytes().all(|c| c.is_ascii_alphanumeric() || b"=_-/+.".contains(&c)) || path.contains("..") {
        return None;
    }
    Some(format!("https://{host}/{path}?param=300y300"))
}

impl Recording {
    /// 核对当前窗口，避免把上次退出前的歌曲显示成正在播放。
    pub fn read(json: &str, caption: &str, started_ms: i64) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        Self::from_track(&v, caption, started_ms)
    }

    /// 在历史记录尚未写入时，只接受播放队列中唯一匹配的歌曲。
    pub fn queued(json: &str, caption: &str) -> Option<Self> {
        let queue: Value = serde_json::from_str(json).ok()?;
        let mut matches = queue["list"].as_array()?.iter().filter_map(|row| Self::from_track(&row["track"], caption, 0));
        let first = matches.next()?;
        matches.all(|r| r.id == first.id).then_some(first)
    }

    fn from_track(v: &Value, caption: &str, started_ms: i64) -> Option<Self> {
        let title = v["name"].as_str()?.trim();
        let artists = v["artists"].as_array()?.iter().filter_map(|a| a["name"].as_str()).map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>();
        let shown = caption.strip_prefix(title)?.strip_prefix(" - ")?;
        let first = *artists.first()?;
        if title.is_empty() || !shown.starts_with(first) || !matches!(shown[first.len()..].chars().next(), None | Some(' ' | '/' | ',' | '&' | '、')) {
            return None;
        }
        let duration = number(&v["duration"])? as f64 / 1000.0;
        let id = number(&v["id"])?;
        if id == 0 || !(0.1..=86400.0).contains(&duration) {
            return None;
        }
        Some(Self {
            id, started_ms, title: title.into(), artist: artists.join(" / "), duration,
            album: v["album"]["name"].as_str().unwrap_or_default().into(),
            cover: v["album"]["picUrl"].as_str().and_then(thumbnail),
        })
    }

    pub fn lyrics(&self, json: &str) -> Option<Song> {
        let v: Value = serde_json::from_str(json).ok()?;
        if v["code"] != 200 || v["nolyric"] == true || v["noLyric"] == true {
            return None;
        }
        let lines = lyrics::parse(v["lrc"]["lyric"].as_str()?);
        if lines.iter().filter(|l| !l.text.is_empty()).count() < 2 || lines.last()?.at > self.duration + 3.0 {
            return None;
        }
        Some(Song { duration: self.duration, lines: lines.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TRACK: &str = r#"{"name":"A - B","artists":[{"name":"甲"},{"name":"乙"}],"id":"1234","duration":208123,"album":{"name":"丙","picUrl":"http://p3.music.126.net/Ab_d==/1234.jpg"}} "#;

    #[test]
    fn matches_current_title_artist_and_recording() {
        let r = Recording::read(TRACK, "A - B - 甲 / 乙", 123).unwrap();
        assert_eq!((r.id, r.duration, r.started_ms), (1234, 208.123, 123));
        assert_eq!((&*r.title, &*r.artist, &*r.album), ("A - B", "甲 / 乙", "丙"));
        assert_eq!(r.cover.as_deref(), Some("https://p3.music.126.net/Ab_d==/1234.jpg?param=300y300"));
        for title in ["网易云音乐", "A - B - 乙", "A - B - 甲某", "C - 甲"] {
            assert!(Recording::read(TRACK, title, 0).is_none());
        }
        assert!(thumbnail("https://p3.music.126.net@other.dev/x.jpg").is_none());
        assert!(thumbnail("https://p1.music.126.net/../x.jpg").is_none());
        assert!(Recording::read("{", "A - 甲", 0).is_none());
    }

    #[test]
    fn queue_rejects_ambiguous_recordings() {
        let row = format!(r#"{{"track":{TRACK}}}"#);
        let title = "A - B - 甲";
        assert_eq!(Recording::queued(&format!(r#"{{"list":[{row}]}}"#), title).unwrap().id, 1234);
        let another = row.replace("1234", "2345");
        assert!(Recording::queued(&format!(r#"{{"list":[{row},{another}]}}"#), title).is_none());
    }

    #[test]
    fn reads_only_timed_lyrics_for_the_recording() {
        let r = Recording::read(TRACK, "A - B - 甲", 0).unwrap();
        let song = r.lyrics(r#"{"code":200,"lrc":{"lyric":"[00:01]甲\n[00:05.50]乙"}}"#).unwrap();
        assert_eq!(lyrics::line_at(&song.lines, 5.51), Some(1));
        assert_eq!(song.duration, r.duration);
        assert!(r.lyrics(r#"{"code":200,"lrc":{"lyric":"[00:01]甲\n[05:00]乙"}}"#).is_none());
        assert!(r.lyrics(r#"{"code":200,"nolyric":true}"#).is_none());
    }
}
