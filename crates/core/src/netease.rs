//! 按系统媒体会话匹配网易云的本地歌曲和同步歌词。
use crate::lyrics::{self, Song};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recording {
    pub id: u64,
    pub started_ms: i64,
    pub duration: f64,
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

impl Recording {
    /// 核对歌名、歌手、专辑和时长，避免同名歌曲串词。
    pub fn read(json: &str, title: &str, artist: &str, album: &str, duration: f64, started_ms: i64) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        Self::from_track(&v, title, artist, album, duration, started_ms)
    }

    /// 在历史记录尚未写入时，只接受播放队列中唯一匹配的歌曲。
    pub fn queued(json: &str, title: &str, artist: &str, album: &str, duration: f64) -> Option<Self> {
        let queue: Value = serde_json::from_str(json).ok()?;
        let mut matches = queue["list"].as_array()?.iter().filter_map(|row| Self::from_track(&row["track"], title, artist, album, duration, 0));
        let first = matches.next()?;
        matches.all(|r| r.id == first.id).then_some(first)
    }

    fn from_track(v: &Value, title: &str, artist: &str, album: &str, duration: f64, started_ms: i64) -> Option<Self> {
        if title.trim().is_empty() || v["name"].as_str()?.trim() != title.trim() || !(0.1..=86400.0).contains(&duration) {
            return None;
        }
        if !album.is_empty() && v["album"]["name"].as_str()?.trim() != album.trim() {
            return None;
        }
        let mut rest = artist.trim();
        for a in v["artists"].as_array()? {
            let name = a["name"].as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            rest = rest.strip_prefix(name)?.trim_start();
            if rest.is_empty() {
                break;
            }
            rest = rest.strip_prefix(['/', ',', '&', '、'])?.trim_start();
        }
        let id = number(&v["id"])?;
        let length = number(&v["duration"])? as f64 / 1000.0;
        if id == 0 || artist.trim().is_empty() || !rest.is_empty() || !(0.1..=86400.0).contains(&length) || (duration - length).abs() > 3.0 {
            return None;
        }
        Some(Self { id, started_ms, duration: length })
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
    const TRACK: &str = r#"{"name":"A - B","artists":[{"name":"甲"},{"name":"乙"}],"id":"1234","album":{"name":"单曲"},"duration":208123}"#;

    #[test]
    fn matches_current_title_artist_and_recording() {
        for artist in ["甲 / 乙", "甲/乙", "甲, 乙", "甲"] {
            let r = Recording::read(TRACK, "A - B", artist, "", 208.0, 123).unwrap();
            assert_eq!((r.id, r.duration, r.started_ms), (1234, 208.123, 123));
        }
        for artist in ["", "乙", "甲某", "甲 / 丙"] {
            assert!(Recording::read(TRACK, "A - B", artist, "", 208.0, 0).is_none());
        }
        for duration in [0.0, 150.0, f64::NAN] {
            assert!(Recording::read(TRACK, "A - B", "甲", "", duration, 0).is_none());
        }
        assert!(Recording::read(TRACK, "C", "甲", "", 208.0, 0).is_none());
        assert!(Recording::read("{", "A - B", "甲", "", 208.0, 0).is_none());
    }

    #[test]
    fn queue_rejects_ambiguous_recordings() {
        let row = format!(r#"{{"track":{TRACK}}}"#);
        let lookup = |s: &str| Recording::queued(s, "A - B", "甲", "", 208.0);
        assert_eq!(lookup(&format!(r#"{{"list":[{row}]}}"#)).unwrap().id, 1234);
        let another = row.replace("1234", "2345");
        assert!(lookup(&format!(r#"{{"list":[{row},{another}]}}"#)).is_none());
    }

    #[test]
    fn smtc_album_distinguishes_same_length_recordings() {
        let a = TRACK;
        let b = a.replace("单曲", "专辑").replace("1234", "5678");
        let q = format!(r#"{{"list":[{{"track":{a}}},{{"track":{b}}}]}}"#);
        assert_eq!(Recording::queued(&q, "A - B", "甲 / 乙", "专辑", 208.0).unwrap().id, 5678);
        assert!(Recording::read(&a, "A - B", "甲", "专辑", 208.0, 0).is_none());
    }

    #[test]
    fn reads_only_timed_lyrics_for_the_recording() {
        let r = Recording::read(TRACK, "A - B", "甲", "", 208.0, 0).unwrap();
        let song = r.lyrics(r#"{"code":200,"lrc":{"lyric":"[00:01]甲\n[00:05.50]乙"}}"#).unwrap();
        assert_eq!(lyrics::line_at(&song.lines, 5.51), Some(1));
        assert_eq!(song.duration, r.duration);
        assert!(r.lyrics(r#"{"code":200,"lrc":{"lyric":"[00:01]甲\n[05:00]乙"}}"#).is_none());
        assert!(r.lyrics(r#"{"code":200,"nolyric":true}"#).is_none());
    }
}
