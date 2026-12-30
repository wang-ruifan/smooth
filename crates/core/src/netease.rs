//! 按系统媒体会话匹配网易云的本地歌曲、封面和同步歌词。
use crate::lyrics::{self, Song};
use serde_json::Value;

mod yrc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recording {
    pub id: u64,
    pub started_ms: i64,
    pub duration: f64,
}

pub struct LocalTrack {
    pub recording: Recording,
    pub cover: Option<String>,
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

/// 只向网易云图片服务器请求专辑缩略图。
fn thumbnail(url: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?.split_once('/')?;
    let n = host.strip_suffix(".music.126.net")?.strip_prefix('p')?;
    let path = path.split('?').next()?;
    if n.is_empty() || !n.bytes().all(|v| v.is_ascii_digit()) || !path.ends_with(".jpg")
        || !path.bytes().all(|c| c.is_ascii_alphanumeric() || b"=_-/+.".contains(&c)) || path.contains("..") {
        return None;
    }
    Some(format!("https://{host}/{path}?param=400y400"))
}

impl LocalTrack {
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
        matches.all(|r| r.recording.id == first.recording.id).then_some(first)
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
        let recording = Recording { id, started_ms, duration: length };
        Some(Self { recording, cover: v["album"]["picUrl"].as_str().and_then(thumbnail) })
    }
}

impl Recording {
    pub fn lyrics(&self, json: &str) -> Option<Song> {
        let v: Value = serde_json::from_str(json).ok()?;
        if v["code"] != 200 || v["nolyric"] == true || v["noLyric"] == true {
            return None;
        }
        let lrc = lyrics::parse(v["lrc"]["lyric"].as_str().unwrap_or_default());
        let lines = v["yrc"]["lyric"].as_str().and_then(|s| yrc::parse(s, &lrc, self.duration)).unwrap_or(lrc);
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
            let r = LocalTrack::read(TRACK, "A - B", artist, "", 208.0, 123).unwrap().recording;
            assert_eq!((r.id, r.duration, r.started_ms), (1234, 208.123, 123));
        }
        for artist in ["", "乙", "甲某", "甲 / 丙"] {
            assert!(LocalTrack::read(TRACK, "A - B", artist, "", 208.0, 0).is_none());
        }
        for duration in [0.0, 150.0, f64::NAN] {
            assert!(LocalTrack::read(TRACK, "A - B", "甲", "", duration, 0).is_none());
        }
        assert!(LocalTrack::read(TRACK, "C", "甲", "", 208.0, 0).is_none());
        assert!(LocalTrack::read("{", "A - B", "甲", "", 208.0, 0).is_none());
    }

    #[test]
    fn netease_cover_uses_only_the_matched_album_and_image_host() {
        let with = |url| TRACK.replace(r#""单曲""#, &format!(r#""单曲","picUrl":"{url}""#));
        let json = with("http://p3.music.126.net/Ab_d-==/1234.jpg?param=20y20");
        let read = |s: &str| LocalTrack::read(s, "A - B", "甲", "单曲", 208.0, 100).unwrap();
        let expected = Some("https://p3.music.126.net/Ab_d-==/1234.jpg?param=400y400");
        assert_eq!(read(&json).cover.as_deref(), expected);
        let queue = format!(r#"{{"list":[{{"track":{json}}}]}}"#);
        assert_eq!(LocalTrack::queued(&queue, "A - B", "甲", "单曲", 208.0).unwrap().cover.as_deref(), expected);
        assert!(LocalTrack::queued(&queue, "A - B", "甲", "专辑", 208.0).is_none());
        for url in ["https://p3.music.126.net@other.dev/x.jpg", "https://p1.music.126.net/../x.jpg", "https://p1.music.126.net/x.mp3"] {
            let track = read(&with(url));
            assert!(track.cover.is_none());
            assert_eq!(track.recording.id, 1234);
        }
    }

    #[test]
    fn queue_rejects_ambiguous_recordings() {
        let row = format!(r#"{{"track":{TRACK}}}"#);
        let lookup = |s: &str| LocalTrack::queued(s, "A - B", "甲", "", 208.0);
        assert_eq!(lookup(&format!(r#"{{"list":[{row}]}}"#)).unwrap().recording.id, 1234);
        let another = row.replace("1234", "2345");
        assert!(lookup(&format!(r#"{{"list":[{row},{another}]}}"#)).is_none());
    }

    #[test]
    fn smtc_album_distinguishes_same_length_recordings() {
        let a = TRACK;
        let b = a.replace("单曲", "专辑").replace("1234", "5678");
        let q = format!(r#"{{"list":[{{"track":{a}}},{{"track":{b}}}]}}"#);
        assert_eq!(LocalTrack::queued(&q, "A - B", "甲 / 乙", "专辑", 208.0).unwrap().recording.id, 5678);
        assert!(LocalTrack::read(&a, "A - B", "甲", "专辑", 208.0, 0).is_none());
    }

    #[test]
    fn reads_only_timed_lyrics_for_the_recording() {
        let r = LocalTrack::read(TRACK, "A - B", "甲", "", 208.0, 0).unwrap().recording;
        let song = r.lyrics(r#"{"code":200,"lrc":{"lyric":"[00:01]甲\n[00:05.50]乙"}}"#).unwrap();
        assert_eq!(lyrics::line_at(&song.lines, 5.51), Some(1));
        assert_eq!(song.duration, r.duration);
        assert!(r.lyrics(r#"{"code":200,"lrc":{"lyric":"[00:01]甲\n[05:00]乙"}}"#).is_none());
        assert!(r.lyrics(r#"{"code":200,"nolyric":true}"#).is_none());
    }

    #[test]
    fn netease_prefers_word_times_and_preserves_instrumental_breaks() {
        let r = Recording { id: 7, started_ms: 1, duration: 20. };
        let data = r#"{
            "code":200,
            "lrc":{"lyric":"[00:01]甲乙\n[00:04]♪\n[00:08]丙丁\n[00:14]戊"},
            "yrc":{"lyric":"{\"t\":0,\"c\":[]}\n[1100,6900](1100,300,0)甲(1400,2500,0)乙(3900,4100,0) \n[8000,6000](8000,500,0)丙(8500,1000,0)丁\n[14000,6000](14000,6000,0)戊"}
        }"#;
        let song = r.lyrics(data).unwrap();
        let at = |t| {
            let p = lyrics::progress(&song.lines, t, song.duration);
            (p.text, p.sung, p.next)
        };
        assert_eq!(at(1.), ("...", 0, Some(1.1)));
        assert_eq!(at(1.2), ("甲乙", 3, Some(1.4)));
        assert_eq!(at(1.4), ("甲乙", 6, Some(4.)));
        assert_eq!(at(4.), ("...", 0, Some(8.)));
        assert_eq!(at(8.), ("丙丁", 3, Some(8.5)));
        assert_eq!(at(10.), ("...", 0, Some(14.)));
        assert_eq!(at(14.), ("戊", 3, None));
    }

    #[test]
    fn netease_sweep_uses_word_duration_and_holds_until_the_next_word() {
        let r = Recording { id: 7, started_ms: 1, duration: 8. };
        let data = r#"{"code":200,"yrc":{"lyric":"[1000,5000](1000,500,0)甲(3000,2500,0)乙(5000,0,0)丙\n[6000,2000](6000,2000,0)丁"}}"#;
        let song = r.lyrics(data).unwrap();
        let at = |t| lyrics::progress(&song.lines, t, r.duration);
        assert_eq!((at(1.25).fraction, at(1.25).remaining.as_millis()), (0.5, 250));
        assert_eq!((at(2.).fraction, at(2.).remaining.as_millis(), at(2.).next), (1., 0, Some(3.)));
        assert_eq!((at(4.).from, at(4.).fraction, at(4.).remaining.as_millis()), (3, 0.5, 1000));
        assert_eq!((at(5.).sung, at(5.).fraction, at(5.).remaining.as_millis()), (9, 1., 0));
        assert_eq!((at(7.).sung, at(7.).fraction), (3, 0.5));
    }

    #[test]
    fn partial_word_times_keep_the_other_lines_and_the_intro() {
        let r = Recording { id: 7, started_ms: 1, duration: 10. };
        let data = r#"{
            "code":200,
            "lrc":{"lyric":"[00:00]♪\n[00:02]甲乙\n[00:06]丙丁"},
            "yrc":{"lyric":"[2000,4000](2000,300,0)甲(2300,3700,0)乙"}
        }"#;
        let song = r.lyrics(data).unwrap();
        let at = |t| lyrics::progress(&song.lines, t, r.duration);
        assert_eq!((at(0.).text, at(0.).index), ("...", Some(0)));
        assert_eq!(at(2.).next, Some(2.3));
        assert_eq!((at(6.).text, at(6.).next), ("丙丁", Some(8.)));
    }

    #[test]
    fn invalid_word_times_keep_the_plain_lines() {
        let r = Recording { id: 7, started_ms: 1, duration: 20. };
        for invalid in ["[3000,2000](3000,400,0)丙(2900,500,0)丁", "[3000,2000]丙", "[32000,1000](32000,500,0)丙"] {
            let data = serde_json::json!({
                "code": 200,
                "lrc": {"lyric": "[00:01]甲乙\n[00:03]丙丁"},
                "yrc": {"lyric": format!("[1100,1800](1100,200,0)甲(1300,1600,0)乙\n{invalid}")}
            });
            let song = r.lyrics(&data.to_string()).unwrap();
            assert_eq!(song.lines, lyrics::parse("[00:01]甲乙\n[00:03]丙丁").into());
        }
    }
}
